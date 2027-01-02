pub mod cover;
pub mod downsample;
pub mod page_dimensions;
pub mod rekey;
pub mod repo;
pub mod routed;

use crate::error::{ApiError, ApiResult};
use crate::model::{
	ChapterRow, MangaRow, PageRow, chapter_from_row, json_to_default_value, manga_from_row, unix_now,
};
use crate::state::{AppState, load_cookies, load_defaults};
use aidoku::{Chapter, Manga, PageContext};
use aidoku_wasm::{DefaultValue, SourceConfig, SourceHandle};
use serde::Serialize;
use sqlx::SqlitePool;
use unicode_normalization::UnicodeNormalization;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOutcome {
	pub installed: Vec<String>,
	pub updated: Vec<String>,
	pub skipped: Vec<SkippedSource>,
}

/// What a registration did to the registry: a brand-new source, a version change on an existing
/// row, or a refresh of an unchanged package (metadata re-stamped; the scan reports nothing for it)
#[derive(Debug, PartialEq, Eq)]
pub enum RegisterOutcome {
	Installed,
	Updated,
	Refreshed,
}

#[derive(Debug, Serialize)]
pub struct SkippedSource {
	pub dir: String,
	pub reason: String,
}

/// source.key allows only this character set (reserved prefixes local/komga/kavita/suwayomi)
pub(crate) fn valid_source_key(key: &str) -> bool {
	!key.is_empty()
		&& key
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// The key a manifest declares; the import endpoint validates it before the key names a file on disk
pub(crate) fn manifest_key(doc: &serde_json::Value) -> Result<String, String> {
	let info = doc.get("info").ok_or("missing info")?;
	let key = info
		.get("id")
		.and_then(|v| v.as_str())
		.ok_or("missing info.id")?
		.to_string();
	if !valid_source_key(&key) {
		return Err(format!("invalid source key {key:?}"));
	}
	if key == crate::model::LOCAL_SOURCE_KEY {
		return Err(format!("source key {key:?} is reserved for the built-in local source"));
	}
	Ok(key)
}

/// Directory-mount scan: first-level subdirectories (source.json + main.wasm) and .aix packages (zip, Payload/ layout) both count as source packages
pub async fn scan_sources_dir(state: &AppState, dir: &Path) -> ApiResult<ScanOutcome> {
	let mut outcome_report = ScanOutcome {
		installed: Vec::new(),
		updated: Vec::new(),
		skipped: Vec::new(),
	};
	let mut read_dir = match tokio::fs::read_dir(dir).await {
		Ok(read_dir) => read_dir,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(outcome_report),
		Err(e) => return Err(ApiError::from(sqlx::Error::Io(e))),
	};
	let mut candidates = Vec::new();
	while let Some(entry) = read_dir
		.next_entry()
		.await
		.map_err(|e| ApiError::from(sqlx::Error::Io(e)))?
	{
		let file_type = entry.file_type().await;
		let is_aix = entry
			.path()
			.extension()
			.is_some_and(|ext| ext.eq_ignore_ascii_case("aix"));
		if file_type.map(|t| t.is_dir()).unwrap_or(false) || is_aix {
			candidates.push(entry.path());
		}
	}
	candidates.sort();
	for path in candidates {
		let dir_name = path
			.file_name()
			.map(|n| n.to_string_lossy().into_owned())
			.unwrap_or_else(|| path.display().to_string());
		let result = if path.is_dir() {
			scan_one_dir(state, &path).await
		} else {
			register_aix(state, &path).await
		};
		match result {
			Ok((key, outcome)) => match outcome {
				RegisterOutcome::Installed => outcome_report.installed.push(key),
				RegisterOutcome::Updated => outcome_report.updated.push(key),
				// unchanged package re-registered: nothing worth reporting
				RegisterOutcome::Refreshed => {}
			},
			Err(reason) => outcome_report.skipped.push(SkippedSource {
				dir: dir_name,
				reason,
			}),
		}
	}
	Ok(outcome_report)
}

/// The manifest parse result and the payload location; directory sources and .aix share one registration path
struct SourcePackage {
	doc: serde_json::Value,
	wasm_path: String,
	icon_path: Option<String>,
	settings: Option<serde_json::Value>,
}

async fn scan_one_dir(state: &AppState, path: &Path) -> Result<(String, RegisterOutcome), String> {
	let json_path = path.join("source.json");
	let wasm_path = path.join("main.wasm");
	if !json_path.is_file() || !wasm_path.is_file() {
		return Err("missing source.json or main.wasm".into());
	}
	let raw = tokio::fs::read(&json_path)
		.await
		.map_err(|e| format!("read source.json: {e}"))?;
	let doc: serde_json::Value =
		serde_json::from_slice(&raw).map_err(|e| format!("parse source.json: {e}"))?;
	let settings = read_dir_settings(path).await;
	let icon_path = path
		.join("icon.png")
		.is_file()
		.then(|| path.join("icon.png").display().to_string());
	register_source(
		state,
		SourcePackage {
			doc,
			wasm_path: wasm_path.display().to_string(),
			icon_path,
			settings,
		},
	)
	.await
}

/// The single entry for .aix registration: shared by directory scan and repo install; on success returns (key, the registration outcome)
pub(crate) async fn register_aix(state: &AppState, path: &Path) -> Result<(String, RegisterOutcome), String> {
	let path_buf = path.to_path_buf();
	// Zip parsing is synchronous IO, offloaded to the blocking pool; package contents stay in memory, never extracted to disk
	let (doc, settings, icon) = tokio::task::spawn_blocking(move || read_aix_package(&path_buf))
		.await
		.map_err(|e| format!("join: {e}"))??;
	// The embedded icon lands next to the package for /sources/{id}/icon to read (Aidoku reads icon.png from the unpacked directory)
	let icon_path = write_aix_icon(path, icon).await;
	register_source(
		state,
		SourcePackage {
			doc,
			wasm_path: path.display().to_string(),
			icon_path,
			settings,
		},
	)
	.await
}

/// Writes the .aix's `Payload/icon.png` to `<name>.png` next to the package; without an icon, removes any leftover file.
/// A write failure only warns and does not block registration
async fn write_aix_icon(aix_path: &Path, icon: Option<Vec<u8>>) -> Option<String> {
	let icon_path = aix_path.with_extension("png");
	let Some(bytes) = icon else {
		let _ = tokio::fs::remove_file(&icon_path).await;
		return None;
	};
	if let Err(e) = tokio::fs::write(&icon_path, &bytes).await {
		tracing::warn!(path = %aix_path.display(), "write source icon failed: {e}");
		return None;
	}
	Some(icon_path.display().to_string())
}

/// Reads only the manifest from an in-memory package: the import endpoint learns the key (and so the
/// landed file's name) before the upload touches disk; register_aix re-validates the whole package afterwards
pub(crate) fn read_aix_manifest(bytes: &[u8]) -> Result<serde_json::Value, String> {
	use aidoku_wasm::package::{JSON_ENTRY_MAX, MANIFEST_ENTRY, read_zip_entry};
	let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
		.map_err(|e| format!("invalid archive: {e}"))?;
	let raw = read_zip_entry(&mut archive, MANIFEST_ENTRY, JSON_ENTRY_MAX)?;
	serde_json::from_slice(&raw).map_err(|e| format!("parse {MANIFEST_ENTRY}: {e}"))
}

type AixPackage = (serde_json::Value, Option<serde_json::Value>, Option<Vec<u8>>);

fn read_aix_package(path: &Path) -> Result<AixPackage, String> {
	use aidoku_wasm::package::{
		ICON_ENTRY, ICON_ENTRY_MAX, JSON_ENTRY_MAX, MANIFEST_ENTRY, SETTINGS_ENTRY, WASM_ENTRY,
		WASM_PAYLOAD_MAX, read_optional_zip_entry, read_zip_entry,
	};
	let file = std::fs::File::open(path).map_err(|e| format!("open: {e}"))?;
	let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("invalid archive: {e}"))?;
	let raw = read_zip_entry(&mut archive, MANIFEST_ENTRY, JSON_ENTRY_MAX)?;
	let doc: serde_json::Value =
		serde_json::from_slice(&raw).map_err(|e| format!("parse {MANIFEST_ENTRY}: {e}"))?;
	// The payload must be genuinely readable (CRC checked along the way); the scan does not retain the bytes
	read_zip_entry(&mut archive, WASM_ENTRY, WASM_PAYLOAD_MAX)?;
	// The icon is optional: old packages or bare wasm packages may not have one
	let icon = read_optional_zip_entry(&mut archive, ICON_ENTRY, ICON_ENTRY_MAX)?;
	let settings = read_zip_entry(&mut archive, SETTINGS_ENTRY, JSON_ENTRY_MAX)
		.ok()
		.and_then(|raw| match serde_json::from_slice(&raw) {
			Ok(settings) => Some(settings),
			Err(e) => {
				tracing::warn!(path = %path.display(), "skip unparsable settings.json: {e}");
				None
			}
		});
	Ok((doc, settings, icon))
}

async fn read_dir_settings(path: &Path) -> Option<serde_json::Value> {
	let raw = tokio::fs::read(path.join("settings.json")).await.ok()?;
	match serde_json::from_slice(&raw) {
		Ok(settings) => Some(settings),
		Err(e) => {
			tracing::warn!(path = %path.display(), "skip unparsable settings.json: {e}");
			None
		}
	}
}

/// On success returns (key, the registration outcome); an existing row only counts as Updated
/// when the package version changed — a same-version rescan merely refreshes metadata in place
async fn register_source(
	state: &AppState,
	package: SourcePackage,
) -> Result<(String, RegisterOutcome), String> {
	let pool = &state.pool;
	let doc = &package.doc;
	let key = manifest_key(doc)?;
	let info = doc.get("info").ok_or("missing info")?;
	let name = info
		.get("name")
		.and_then(|v| v.as_str())
		.unwrap_or(&key)
		.to_string();
	let version = info.get("version").and_then(|v| v.as_i64()).unwrap_or(0);
	// Aidoku's breakingChangeVersion lives in the manifest's config section (SourceInfo.Configuration)
	let breaking_change_version = doc
		.get("config")
		.and_then(|c| c.get("breakingChangeVersion"))
		.and_then(|v| v.as_i64())
		.unwrap_or(0);
	// The raw config section lands in the DB: the DTO exposure and the per-source concurrency cap both read it
	let config = doc
		.get("config")
		.filter(|c| c.is_object())
		.map(|c| c.to_string());
	let base_url = info
		.get("url")
		.and_then(|v| v.as_str())
		.map(str::to_string);
	let content_rating = info
		.get("contentRating")
		.and_then(|v| v.as_i64())
		.unwrap_or(0);
	// languages allows the {"code","isDefault"} object form, but the column stores only language codes: every
	// consumer decodes [String], and storing the raw form would 500 the source list and other queries; isDefault is
	// consumed by the synthesis/seeding paths that read the manifest text
	let languages = serde_json::json!(source_languages(doc)
		.into_iter()
		.map(|(code, _)| code)
		.collect::<Vec<_>>())
	.to_string();
	let icon_path = package.icon_path;
	let wasm = package.wasm_path;
	let now = unix_now();

	let existing: Option<(i64, i64)> = sqlx::query_as("SELECT id, version FROM source WHERE key = ?")
		.bind(&key)
		.fetch_optional(pool)
		.await
		.map_err(|e| format!("db: {e}"))?;
	// The dynamic value is the source of truth for base_url: once stored, the synthesized setting's candidates and seed and the login host fallback all come from the row
	let (dynamic, features) = resolve_dynamic_base_url(state, &key, &wasm, existing.map(|(id, _)| id), doc)
		.await
		.unwrap_or_else(|| (String::new(), "{}".to_string()));
	let base_url = if dynamic.is_empty() { base_url } else { Some(dynamic) };
	let (id, outcome) = if let Some((id, old_version)) = existing {
		// An existing source keeps enabled and source_setting; only the metadata is refreshed
		sqlx::query(
			"UPDATE source SET name = ?, version = ?, languages = ?, content_rating = ?,
			 base_url = ?, breaking_change_version = ?, config = ?, wasm_path = ?, icon_path = ?, updated_at = ?, features = ? WHERE id = ?",
		)
		.bind(name)
		.bind(version)
		.bind(languages)
		.bind(content_rating)
		.bind(base_url)
		.bind(breaking_change_version)
		.bind(config)
		.bind(wasm)
		.bind(icon_path)
		.bind(now)
		.bind(&features)
		.bind(id)
		.execute(pool)
		.await
		.map_err(|e| format!("db: {e}"))?;
		(id, if old_version == version { RegisterOutcome::Refreshed } else { RegisterOutcome::Updated })
	} else {
		let result = sqlx::query(
			"INSERT INTO source (key, name, version, languages, content_rating, base_url,
			 breaking_change_version, config, wasm_path, icon_path, enabled, installed_at, updated_at, features)
			 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?)",
		)
		.bind(&key)
		.bind(name)
		.bind(version)
		.bind(languages)
		.bind(content_rating)
		.bind(base_url)
		.bind(breaking_change_version)
		.bind(config)
		.bind(wasm)
		.bind(icon_path)
		.bind(now)
		.bind(now)
		.bind(&features)
		.execute(pool)
		.await
		.map_err(|e| format!("db: {e}"))?;
		(result.last_insert_rowid(), RegisterOutcome::Installed)
	};
	seed_source_defaults(pool, id, package.settings.as_ref(), doc).await?;
	Ok((key, outcome))
}

/// Old rows installed before #147/0010 may miss manifest-derived metadata: config (installed before the config
/// column), features (before the 0010 column), and breaking_change_version (always 0 from old registrations that
/// never parsed the manifest, which breaks the rekey check on cross-breaking updates). Read each package and stamp
/// them, COALESCE/MAX filling only the gaps: config/features only fill NULL columns, breaking takes the monotonic
/// MAX (never regressing an existing value). Runs serially in the background after startup without blocking the
/// service; a single source's failure (corrupt package/compile failure) leaves NULL, and the DTO treats that as
/// unknown (the home entry point is not hidden). Newly installed sources are stamped at registration and are not in this pass
pub async fn backfill_source_metadata(pool: &sqlx::SqlitePool) {
	let rows: Vec<(i64, String)> = match sqlx::query_as(
		"SELECT id, wasm_path FROM source WHERE (config IS NULL OR features IS NULL) AND kind = 'aidoku'",
	)
	.fetch_all(pool)
	.await
	{
		Ok(rows) => rows,
		Err(e) => {
			tracing::warn!("backfill source metadata select failed: {e}");
			return;
		}
	};
	for (id, wasm_path) in rows {
		let stamped = tokio::task::spawn_blocking(
			move || -> Result<(Option<String>, String, i64), String> {
				let path = std::path::Path::new(&wasm_path);
				let (config, breaking) = read_manifest_config(path)?;
				let bytes = aidoku_wasm::package::read_wasm_payload(path).map_err(|e| e.to_string())?;
				let features = aidoku_wasm::SourceFeatures::from_wasm_bytes(&bytes)?;
				let features = serde_json::to_string(&features).map_err(|e| e.to_string())?;
				Ok((config, features, breaking))
			},
		)
		.await;
		match stamped {
			Ok(Ok((config, features, breaking))) => {
				if let Err(e) = sqlx::query(
					"UPDATE source SET config = COALESCE(config, ?), features = COALESCE(features, ?),
					 breaking_change_version = MAX(breaking_change_version, ?) WHERE id = ?",
				)
				.bind(config)
				.bind(features)
				.bind(breaking)
				.bind(id)
				.execute(pool)
				.await
				{
					tracing::warn!(source_id = id, "backfill source metadata update failed: {e}");
				}
			}
			Ok(Err(e)) => tracing::warn!(source_id = id, "backfill source metadata failed: {e}"),
			Err(e) => tracing::warn!(source_id = id, "backfill source metadata join failed: {e}"),
		}
	}
}

/// For backfill: reads the manifest's raw config section from the package (pass-through convention identical to
/// registration, unknown keys kept) and config.breakingChangeVersion (the rekey check depends on it; old
/// registrations may never have parsed it). A bare wasm package has no manifest, so return (None, 0) — that row's config stays NULL
fn read_manifest_config(path: &Path) -> Result<(Option<String>, i64), String> {
	use aidoku_wasm::package::{JSON_ENTRY_MAX, MANIFEST_ENTRY, read_zip_entry};
	let is_zip = std::fs::File::open(path)
		.and_then(|mut f| {
			let mut magic = [0u8; 2];
			std::io::Read::read_exact(&mut f, &mut magic).map(|_| magic == *b"PK")
		})
		.unwrap_or(false);
	if !is_zip {
		return Ok((None, 0));
	}
	let file = std::fs::File::open(path).map_err(|e| format!("open: {e}"))?;
	let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("invalid archive: {e}"))?;
	let raw = read_zip_entry(&mut archive, MANIFEST_ENTRY, JSON_ENTRY_MAX).map_err(|e| e.to_string())?;
	let doc: serde_json::Value =
		serde_json::from_slice(&raw).map_err(|e| format!("parse {MANIFEST_ENTRY}: {e}"))?;
	let config = doc.get("config").filter(|c| c.is_object());
	let breaking = config
		.and_then(|c| c.get("breakingChangeVersion"))
		.and_then(|v| v.as_i64())
		.unwrap_or(0);
	Ok((config.map(|c| c.to_string()), breaking))
}

/// Mirrors the register(defaults:) semantics of Aidoku installing a source: seeds the language list and settings.json defaults.
/// The source reads these keys at runtime via defaults.get (e.g. mangadex's contentRating) and fails outright when they are missing
pub(crate) async fn seed_source_defaults(
	pool: &SqlitePool,
	source_id: i64,
	settings: Option<&serde_json::Value>,
	doc: &serde_json::Value,
) -> Result<(), String> {
	let mut seeds: Vec<(String, DefaultValue)> = Vec::new();
	if let Some((key, langs)) = default_languages(doc) {
		seeds.push((key, langs));
	}
	// With allowsBaseUrlSelect the app synthesizes a base-url setting defaulting to the first candidate
	// (the dynamically resolved value prepended to info.url + info.urls); sources like copymanga always read defaults.get("url")
	let allows_select = doc
		.get("config")
		.and_then(|c| c.get("allowsBaseUrlSelect"))
		.and_then(|v| v.as_bool())
		.unwrap_or(false);
	if allows_select {
		let persisted: Option<(Option<String>,)> = sqlx::query_as("SELECT base_url FROM source WHERE id = ?")
			.bind(source_id)
			.fetch_optional(pool)
			.await
			.map_err(|e| format!("db: {e}"))?;
		let urls = candidate_urls(doc, persisted.and_then(|row| row.0).as_deref());
		if urls.len() > 1 {
			seeds.push(("url".to_string(), DefaultValue::String(urls[0].clone())));
		}
	}
	if let Some(settings) = settings {
		collect_setting_defaults(settings, &mut seeds);
	}
	seed_defaults(pool, source_id, seeds).await
}

/// Called after a successful `get_settings`: seeds the defaults the source declares in code into the DB, mirroring
/// AidokuRunner's `register(defaults:)` inside getSettings()
pub(crate) async fn seed_dynamic_defaults(
	pool: &SqlitePool,
	source_id: i64,
	settings: &[serde_json::Value],
) -> Result<(), String> {
	let mut seeds = Vec::new();
	collect_dynamic_defaults(settings, &mut seeds);
	seed_defaults(pool, source_id, seeds).await
}

/// Seeds defaults: a missing row is seeded directly; an existing row gets the new default only when its current
/// value still equals the previously seeded one (a materialized UserDefaults register(defaults:) — a key never set
/// always resolves to the current default); user-changed values are kept. Rows stored before the migration have
/// seeded_value NULL and are conservatively treated as user values
async fn seed_defaults(
	pool: &SqlitePool,
	source_id: i64,
	seeds: Vec<(String, DefaultValue)>,
) -> Result<(), String> {
	for (key, value) in seeds {
		let raw = serde_json::to_string(&value).map_err(|e| format!("encode default: {e}"))?;
		sqlx::query(
			"INSERT INTO source_setting (source_id, key, value, seeded_value) VALUES (?, ?, ?, ?)
			 ON CONFLICT (source_id, key) DO UPDATE SET
			 value = CASE WHEN source_setting.value IS source_setting.seeded_value THEN excluded.value
			              ELSE source_setting.value END,
			 seeded_value = excluded.seeded_value",
		)
		.bind(source_id)
		.bind(&key)
		.bind(&raw)
		.bind(&raw)
		.execute(pool)
		.await
		.map_err(|e| format!("db: {e}"))?;
	}
	Ok(())
}

/// The source-declared base url list: info.url first, then info.urls in order (mirroring AidokuRunner's urls assembly)
pub(crate) fn source_urls(doc: &serde_json::Value) -> Vec<String> {
	let info = doc.get("info");
	let mut urls: Vec<String> = info
		.and_then(|i| i.get("url"))
		.and_then(|v| v.as_str())
		.map(str::to_string)
		.into_iter()
		.collect();
	if let Some(more) = info.and_then(|i| i.get("urls")).and_then(|v| v.as_array()) {
		urls.extend(more.iter().filter_map(|u| u.as_str()).map(str::to_string));
	}
	urls
}

/// The candidate list for the synthesized base-url setting: the persisted base_url (dynamically resolved value or
/// the package's static value) is prepended per AidokuRunner semantics, unless already in the package list. At
/// registration the row's base_url is always the current package's resolution, and the settings endpoint and seeding
/// share this assembly, so candidates and the default never diverge
pub(crate) fn candidate_urls(doc: &serde_json::Value, persisted: Option<&str>) -> Vec<String> {
	let mut urls = source_urls(doc);
	if let Some(persisted) = persisted
		&& !urls.iter().any(|u| u == persisted)
	{
		urls.insert(0, persisted.to_string());
	}
	urls
}

/// Resolves the dynamic base URL at install/update (gated on features.base_url, mirroring AidokuRunner init's
/// `try? getBaseUrl()`: a missing export, a failed call, or an invalid return value only warns and falls back to the
/// package's static value). The one-shot instance carries the DB's current defaults/cookies — Runner resolves with
/// UserDefaults already holding the last registration's values; a fresh install has none. features is returned too,
/// so registration can store it for the DTO capability bits (e.g. hasHome)
async fn resolve_dynamic_base_url(
	state: &AppState,
	key: &str,
	wasm_path: &str,
	existing_id: Option<i64>,
	doc: &serde_json::Value,
) -> Option<(String, String)> {
	let mut config = SourceConfig::new(key, wasm_path);
	config.limits = state.config.wasm_limits();
	config.policy = state.policy.clone();
	let langs: Vec<String> = source_languages(doc).into_iter().map(|(code, _)| code).collect();
	config.accept_language = aidoku_wasm::default_accept_language(&langs);
	if let Some(id) = existing_id {
		config.defaults = load_defaults(&state.pool, id).await.ok()?;
		config.cookies = load_cookies(&state.pool, id).await.ok()?;
	}
	let (handle, features) = match SourceHandle::spawn(config, state.call_semaphore.clone()).await {
		Ok(spawned) => spawned,
		Err(e) => {
			tracing::warn!(key, "spawn for base url resolution failed: {e}");
			return None;
		}
	};
	let resolved = if features.base_url {
		match handle.get_base_url().await {
			Ok(url) => Some(url),
			Err(e) => {
				tracing::warn!(key, "get_base_url failed: {e}");
				None
			}
		}
	} else {
		None
	};
	handle.shutdown().await;
	let resolved = resolved.filter(|url| {
		let valid = url::Url::parse(url).is_ok();
		if !valid {
			tracing::warn!(key, url, "ignore invalid dynamic base url");
		}
		valid
	});
	let features = serde_json::to_string(&features).unwrap_or_else(|e| {
		tracing::warn!(key, "serialize source features failed: {e}");
		"{}".into()
	});
	Some((resolved.unwrap_or_default(), features))
}

/// The source-declared language list: (code, isDefault), in declaration order; string entries carry no isDefault mark
pub(crate) fn source_languages(doc: &serde_json::Value) -> Vec<(String, bool)> {
	let Some(langs) = doc
		.get("info")
		.and_then(|i| i.get("languages"))
		.and_then(|v| v.as_array())
	else {
		return Vec::new();
	};
	let mut codes: Vec<(String, bool)> = Vec::new();
	for lang in langs {
		match lang {
			serde_json::Value::String(code) => codes.push((code.clone(), false)),
			serde_json::Value::Object(_) => {
				let code = lang
					.get("code")
					.or_else(|| lang.get("value"))
					.and_then(|v| v.as_str());
				if let Some(code) = code {
					let is_default = lang
						.get("isDefault")
						.and_then(|v| v.as_bool())
						.unwrap_or(false);
					codes.push((code.to_string(), is_default));
				}
			}
			_ => {}
		}
	}
	codes
}

/// With languageSelectType == "single" the language setting is single-choice (key language), otherwise multi-choice (key languages)
pub(crate) fn language_select_single(doc: &serde_json::Value) -> bool {
	doc.get("config")
		.and_then(|c| c.get("languageSelectType"))
		.and_then(|v| v.as_str())
		== Some("single")
}

/// The server has no device language, so the default degrades to isDefault-first, falling back to the first entry
/// (AidokuRunner intersects with the device language; the difference is recorded in docs/architecture.md)
pub(crate) fn default_language_pick(langs: &[(String, bool)]) -> Vec<String> {
	let picked: Vec<String> = langs
		.iter()
		.filter(|(_, is_default)| *is_default)
		.map(|(code, _)| code.clone())
		.collect();
	if picked.is_empty() {
		langs
			.first()
			.map(|(code, _)| vec![code.clone()])
			.unwrap_or_default()
	} else {
		picked
	}
}

/// The language-setting seed for multi-language sources: the setting exists only with >1 language; key and value
/// type follow languageSelectType (multiple → languages: StringArray, single → language: String).
fn default_languages(doc: &serde_json::Value) -> Option<(String, DefaultValue)> {
	let langs = source_languages(doc);
	if langs.len() < 2 {
		return None;
	}
	let picked = default_language_pick(&langs);
	if language_select_single(doc) {
		Some(("language".to_string(), DefaultValue::String(picked[0].clone())))
	} else {
		Some(("languages".to_string(), DefaultValue::StringArray(picked)))
	}
}

fn collect_setting_defaults(
	items: &serde_json::Value,
	out: &mut Vec<(String, DefaultValue)>,
) {
	let Some(items) = items.as_array() else { return };
	for item in items {
		let ty = item.get("type").and_then(|v| v.as_str());
		// group and page are both containers: AidokuRunner's loadSettingsDefaults recurses into both
		if matches!(ty, Some("group") | Some("page")) {
			if let Some(children) = item.get("items") {
				collect_setting_defaults(children, out);
			}
			continue;
		}
		// Mirroring AidokuRunner loadSettingsDefaults: an explicit default wins (null counts as absent);
		// when absent, select/picker fall to the first candidate, switch to false, the rest are not seeded
		let default = item
			.get("default")
			.filter(|v| !v.is_null())
			.cloned()
			.or_else(|| match ty {
				Some("select") | Some("picker") => item
					.get("values")
					.and_then(|v| v.as_array())
					.and_then(|v| v.first())
					.cloned(),
				Some("switch") => Some(serde_json::Value::Bool(false)),
				_ => None,
			});
		let (Some(key), Some(default)) =
			(item.get("key").and_then(|v| v.as_str()), default)
		else {
			continue;
		};
		// Seeding Null would still be an invalid value for defaults.get, so don't waste a row
		let value = json_to_default_value(&default);
		if !matches!(value, DefaultValue::Null) {
			out.push((key.to_string(), value));
		}
	}
}

/// Defaults of dynamic settings (the nested shape exported by `get_settings`), same rules as `collect_setting_defaults`:
/// group/page recurse, select/picker without an explicit default fall to the first candidate, the rest are taken only when a default exists
fn collect_dynamic_defaults(
	items: &[serde_json::Value],
	out: &mut Vec<(String, DefaultValue)>,
) {
	for item in items {
		let Some(value) = item.get("value") else { continue };
		if let Some(container) = value.get("Group").or_else(|| value.get("Page")) {
			if let Some(children) = container.get("items").and_then(|v| v.as_array()) {
				collect_dynamic_defaults(children, out);
			}
			continue;
		}
		let Some(key) = item.get("key").and_then(|v| v.as_str()) else {
			continue;
		};
		let Some(default) = dynamic_default(value) else {
			continue;
		};
		let value = json_to_default_value(&default);
		if !matches!(value, DefaultValue::Null) {
			out.push((key.to_string(), value));
		}
	}
}

/// The default of one dynamic setting item; without an explicit default, select/picker degrade to the first candidate
fn dynamic_default(value: &serde_json::Value) -> Option<serde_json::Value> {
	let (kind, body) = value.as_object()?.iter().next()?;
	if let Some(default) = body.get("default").filter(|v| !v.is_null()) {
		return Some(default.clone());
	}
	match kind.as_str() {
		"Select" | "Picker" => body
			.get("values")
			.and_then(|v| v.as_array())
			.and_then(|v| v.first())
			.cloned(),
		_ => None,
	}
}

/// Upserts the detail fields by (source_id, key); timestamps are stamped by the caller as needed.
/// Takes a connection rather than the pool: migration and similar flows wrap the upsert in their own transaction
pub async fn upsert_manga(
	conn: &mut sqlx::SqliteConnection,
	source_id: i64,
	manga: &Manga,
	initialized: bool,
	fetched_details: bool,
	fetched_chapters: bool,
) -> ApiResult<i64> {
	let now = unix_now();
	let authors = serde_json::to_string(&manga.authors.clone().unwrap_or_default())?;
	let artists = serde_json::to_string(&manga.artists.clone().unwrap_or_default())?;
	let tags = serde_json::to_string(&manga.tags.clone().unwrap_or_default())?;
	crate::store::manga::upsert_from_source(
		conn,
		source_id,
		&manga.key,
		&crate::store::manga::MangaFields {
			title: &manga.title,
			authors: &authors,
			artists: &artists,
			description: manga.description.as_deref(),
			tags: &tags,
			status: manga.status as i64,
			content_rating: manga.content_rating as i64,
			viewer: manga.viewer as i64,
			cover_url: manga.cover.as_deref(),
			url: manga.url.as_deref(),
			initialized,
			update_strategy: manga.update_strategy as i64,
		},
		&crate::store::manga::FetchTimes {
			next_update_time: manga.next_update_time,
			last_fetched_at: fetched_details.then_some(now),
			chapters_last_fetched_at: fetched_chapters.then_some(now),
			now,
		},
	)
	.await?;

	let (id,): (i64,) = sqlx::query_as("SELECT id FROM manga WHERE source_id = ? AND key = ?")
		.bind(source_id)
		.bind(&manga.key)
		.fetch_one(&mut *conn)
		.await?;
	if fetched_details {
		crate::store::manga::set_last_fetched_at(conn, id, now).await?;
	}
	if fetched_chapters {
		crate::store::manga::set_chapters_fetched_at(conn, id, now).await?;
	}
	Ok(id)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReconcileOutcome {
	pub new_ids: Vec<i64>,
	pub previous_latest_chapter_number: Option<f64>,
	/// Trash-mode tallies (0 in delete mode): vanished chapters flagged trashed, and previously trashed
	/// chapters whose key reappeared (restored in place by the upsert clearing trashed_at)
	pub trashed: i64,
	pub restored: i64,
}

#[derive(Debug, sqlx::FromRow)]
struct ExistingChapter {
	id: i64,
	key: String,
	number: Option<f64>,
	source_order: i64,
	trashed_at: Option<i64>,
}

/// Chapter reconciliation: source_order takes the index in the source's response; a vanished chapter with a
/// download row is locked and kept, otherwise deleted. Chapter keys in protected are never treated as vanished
/// (entries the local source's scan failed to read — kmrs's failed-directory protection); a protected entry also
/// covers the keys below it, since a container that failed to read was never walked and its chapters cannot enter
/// the set one by one.
/// `chapters` is `None` when the source returned no chapter data and `Some([])` when it explicitly returned an
/// empty list. In delete mode neither may remove existing untrashed chapters: while any exist the call fails with
/// 502 and changes nothing; with none present an empty/absent list is a no-op (absent data logs a warning).
pub async fn reconcile_chapters(
	conn: &mut sqlx::SqliteConnection,
	manga_id: i64,
	chapters: Option<&[Chapter]>,
	protected: &[String],
) -> ApiResult<Vec<i64>> {
	Ok(reconcile_chapters_detailed(conn, manga_id, chapters, protected, false).await?.new_ids)
}

/// `trash` switches the vanished-chapter handling to the local source's kmrs-style trash bin: instead of
/// deleting, the row is flagged trashed_at and keeps its page cache and progress until purged; an incoming
/// key always clears the flag, so a reappearing entry restores in place (a same-dir rename needs no user action)
pub async fn reconcile_chapters_detailed(
	conn: &mut sqlx::SqliteConnection,
	manga_id: i64,
	chapters: Option<&[Chapter]>,
	protected: &[String],
	trash: bool,
) -> ApiResult<ReconcileOutcome> {
	let now = unix_now();
	// When the source has exactly one language, fill it into language-less chapters (mirroring AidokuRunner)
	let fill_language: Option<String> =
		sqlx::query_as::<_, (sqlx::types::Json<Vec<String>>,)>(
			"SELECT s.languages FROM manga m JOIN source s ON s.id = m.source_id WHERE m.id = ?",
		)
		.bind(manga_id)
		.fetch_optional(&mut *conn)
		.await?
		.and_then(|(languages,)| match languages.0.as_slice() {
			[only] => Some(only.clone()),
			_ => None,
		});
	let existing: Vec<ExistingChapter> = sqlx::query_as(
		"SELECT id, key, number, source_order, trashed_at FROM chapter WHERE manga_id = ?",
	)
	.bind(manga_id)
	.fetch_all(&mut *conn)
	.await?;
	let previous_latest_chapter_number = existing
		.iter()
		.min_by_key(|chapter| (chapter.source_order, chapter.id))
		.and_then(|chapter| chapter.number);
	if !trash {
		let untrashed = existing.iter().filter(|chapter| chapter.trashed_at.is_none()).count();
		let absent = chapters.is_none();
		let empty = chapters.is_some_and(|chapters| chapters.is_empty());
		if (absent || empty) && untrashed > 0 {
			let source_id: Option<i64> = sqlx::query_scalar("SELECT source_id FROM manga WHERE id = ?")
				.bind(manga_id)
				.fetch_optional(&mut *conn)
				.await?;
			let returned = if absent { "None" } else { "Some([])" };
			tracing::warn!(
				manga_id,
				source_id,
				existing_chapters = untrashed,
				returned,
				"source returned no chapters; keeping existing chapters"
			);
			return Err(ApiError::bad_gateway("source returned no chapters; keeping existing chapters"));
		}
		if absent {
			let source_id: Option<i64> = sqlx::query_scalar("SELECT source_id FROM manga WHERE id = ?")
				.bind(manga_id)
				.fetch_optional(&mut *conn)
				.await?;
			tracing::warn!(
				manga_id,
				source_id,
				existing_chapters = untrashed,
				returned = "None",
				"source returned no chapter data; treating as empty"
			);
		}
		if absent || empty {
			return Ok(ReconcileOutcome {
				new_ids: Vec::new(),
				previous_latest_chapter_number,
				trashed: 0,
				restored: 0,
			});
		}
	}
	let chapters = chapters.unwrap_or(&[]);
	let known: HashSet<String> = existing.iter().map(|chapter| chapter.key.clone()).collect();
	let incoming: HashSet<String> = chapters.iter().map(|chapter| chapter.key.clone()).collect();
	let is_protected = |key: &str| {
		protected
			.iter()
			.any(|entry| key == entry || key.starts_with(&format!("{entry}/")))
	};
	let mut seen = HashSet::with_capacity(chapters.len());
	let mut new_chapters = Vec::new();
	for chapter in chapters {
		if seen.insert(chapter.key.clone()) && !known.contains(&chapter.key) {
			new_chapters.push(chapter);
		}
	}
	let mut rekeyed_ids = HashSet::new();
	for chapter in &new_chapters {
		let Some(number) = chapter.chapter_number.map(|n| n as f64) else {
			continue;
		};
		let mut old_matches = existing.iter().filter(|old| {
			!incoming.contains(&old.key) && !is_protected(&old.key) && old.number == Some(number)
		});
		let Some(old) = old_matches.next() else {
			continue;
		};
		if old_matches.next().is_some()
			|| new_chapters
				.iter()
				.filter(|candidate| candidate.chapter_number.map(|n| n as f64) == Some(number))
				.count() != 1
		{
			continue;
		}
		sqlx::query("DELETE FROM page WHERE chapter_id = ?")
			.bind(old.id)
			.execute(&mut *conn)
			.await?;
		crate::store::chapter::rekey(conn, old.id, &chapter.key).await?;
		rekeyed_ids.insert(old.id);
	}
	for (index, chapter) in chapters.iter().enumerate() {
		let scanlators = serde_json::to_string(&chapter.scanlators.clone().unwrap_or_default())?;
		// whitespace-only titles fold to NULL, matching the Aidoku host's "" -> nil
		// normalization; the webui treats both as "no title" either way
		let title = chapter
			.title
			.as_ref()
			.filter(|t| !t.trim().is_empty())
			.cloned();
		let language = chapter
			.language
			.as_ref()
			.filter(|l| !l.is_empty())
			.cloned()
			.or_else(|| fill_language.clone());
		crate::store::chapter::upsert_from_source(
			conn,
			manga_id,
			&crate::store::chapter::ChapterFields {
				key: &chapter.key,
				title: title.as_deref(),
				number: chapter.chapter_number.map(|n| n as f64),
				volume: chapter.volume_number.map(|n| n as f64),
				scanlators: &scanlators,
				language: language.as_deref(),
				thumbnail: chapter.thumbnail.as_deref(),
				url: chapter.url.as_deref(),
				date_uploaded: chapter.date_uploaded,
				source_order: index as i64,
				page_count: 0,
				locked: chapter.locked,
			},
			now,
		)
		.await?;
	}
	let mut trashed_count = 0;
	for old in &existing {
		if seen.contains(&old.key) || rekeyed_ids.contains(&old.id) || is_protected(&old.key) {
			continue;
		}
		let has_download: Option<(i64,)> =
			sqlx::query_as("SELECT 1 FROM download WHERE chapter_id = ? LIMIT 1")
				.bind(old.id)
				.fetch_optional(&mut *conn)
				.await?;
		if has_download.is_some() {
			crate::store::chapter::lock(conn, old.id).await?;
		} else if trash {
			trashed_count += crate::store::chapter::trash(conn, old.id, now).await? as i64;
		} else {
			crate::store::chapter::delete(conn, old.id).await?;
		}
	}
	let restored_count = existing
		.iter()
		.filter(|old| old.trashed_at.is_some() && (seen.contains(&old.key) || rekeyed_ids.contains(&old.id)))
		.count() as i64;
	let mut new_ids = Vec::with_capacity(new_chapters.len());
	for chapter in new_chapters {
		let (id,): (i64,) = sqlx::query_as("SELECT id FROM chapter WHERE manga_id = ? AND key = ?")
			.bind(manga_id)
			.bind(&chapter.key)
			.fetch_one(&mut *conn)
			.await?;
		new_ids.push(id);
	}
	Ok(ReconcileOutcome {
		new_ids,
		previous_latest_chapter_number,
		trashed: trashed_count,
		restored: restored_count,
	})
}

pub async fn manga_row(pool: &SqlitePool, id: i64) -> ApiResult<MangaRow> {
	let row: Option<MangaRow> = sqlx::query_as(
		"SELECT id, source_id, key, title, authors, artists, description, tags, status,
		 content_rating, viewer, cover_url, url, initialized, update_strategy, next_update_time,
		 last_fetched_at, chapters_last_fetched_at, trashed_at, scan_mtime, created_at, updated_at
		 FROM manga WHERE id = ?",
	)
	.bind(id)
	.fetch_optional(pool)
	.await?;
	row.ok_or_else(|| ApiError::not_found("manga not found"))
}

/// Batch row fetch for list endpoints: one IN query instead of a manga_row per row
pub async fn manga_rows_by_ids(pool: &SqlitePool, ids: &[i64]) -> ApiResult<HashMap<i64, MangaRow>> {
	if ids.is_empty() {
		return Ok(HashMap::new());
	}
	let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
	let sql = format!(
		"SELECT id, source_id, key, title, authors, artists, description, tags, status,
		 content_rating, viewer, cover_url, url, initialized, update_strategy, next_update_time,
		 last_fetched_at, chapters_last_fetched_at, trashed_at, scan_mtime, created_at, updated_at
		 FROM manga WHERE id IN ({placeholders})"
	);
	let mut q = sqlx::query_as::<_, MangaRow>(&sql);
	for id in ids {
		q = q.bind(id);
	}
	Ok(q
		.fetch_all(pool)
		.await?
		.into_iter()
		.map(|row| (row.id, row))
		.collect())
}

pub async fn chapter_row(pool: &SqlitePool, id: i64) -> ApiResult<ChapterRow> {
	let row: Option<ChapterRow> = sqlx::query_as(
		"SELECT id, manga_id, key, title, number, volume, scanlators, language, thumbnail, url,
		 date_uploaded, source_order, page_count, locked, fetched_at, created_at, trashed_at
		 FROM chapter WHERE id = ?",
	)
	.bind(id)
	.fetch_optional(pool)
	.await?;
	row.ok_or_else(|| ApiError::not_found("chapter not found"))
}

/// Derives an instance slug from a display name: lowercase alphanumeric runs joined with -; no usable
/// character at all means no key can be built. Alphanumeric is Unicode-aware — a CJK name like 漫画
/// slugs to 漫画 rather than failing. Shared by the internal-source registrations (opds/local).
/// Names are NFC-normalized before lowercasing so canonically equivalent spellings share a slug.
pub(crate) fn slugify(name: &str) -> Option<String> {
	let mut slug = String::new();
	let mut dash = false;
	for c in name.nfc().flat_map(char::to_lowercase) {
		if c.is_alphanumeric() {
			if dash && !slug.is_empty() {
				slug.push('-');
			}
			slug.push(c);
			dash = false;
		} else {
			dash = true;
		}
	}
	(!slug.is_empty()).then_some(slug)
}

/// The built-in local source (kind = local) has no wasm instance; chapters/pages/covers all take the filesystem branch
pub(crate) async fn source_is_local(pool: &SqlitePool, source_id: i64) -> ApiResult<bool> {	Ok(source_kind(pool, source_id).await? == crate::model::SOURCE_KIND_LOCAL)
}

/// The natural key of a source instance; `None` if the row is gone. Instance ids are
/// local to one database, so anything a backup or a sync event carries across
/// databases — journal identities, metadata locks — names the source by this key.
pub(crate) async fn source_key(pool: &SqlitePool, source_id: i64) -> ApiResult<Option<String>> {
	Ok(sqlx::query_scalar("SELECT key FROM source WHERE id = ?")
		.bind(source_id)
		.fetch_optional(pool)
		.await?)
}

/// The built-in OPDS source (kind = opds) likewise has no wasm instance; catalog fetches take the opds_source branch
pub(crate) async fn source_is_opds(pool: &SqlitePool, source_id: i64) -> ApiResult<bool> {
	Ok(source_kind(pool, source_id).await? == crate::model::SOURCE_KIND_OPDS)
}

async fn source_kind(pool: &SqlitePool, source_id: i64) -> ApiResult<String> {
	let kind: Option<(String,)> = sqlx::query_as("SELECT kind FROM source WHERE id = ?")
		.bind(source_id)
		.fetch_optional(pool)
		.await?;
	Ok(kind.map(|(k,)| k).unwrap_or_default())
}

/// Reads the page cache; on miss or refresh, pulls get_page_list from the source and stores the batch in the cache
pub async fn load_pages(
	state: &Arc<AppState>,
	chapter_id: i64,
	refresh: bool,
) -> ApiResult<Vec<PageRow>> {
	let _lease = state.chapter_cache_gate.read().await;
	let lock = state.chapter_cache_lock(chapter_id).await;
	let _chapter_read = if refresh {
		None
	} else {
		Some(lock.read().await)
	};
	let _chapter_write = if refresh {
		Some(lock.write().await)
	} else {
		None
	};
	load_pages_under_lease(state, chapter_id, refresh).await
}

/// Caller holds `chapter_cache_gate` for reading. Use from a request or whole-download operation
/// that already owns the lease, avoiding a second read-lock acquisition behind a waiting clearer.
pub async fn load_pages_under_lease(
	state: &Arc<AppState>,
	chapter_id: i64,
	refresh: bool,
) -> ApiResult<Vec<PageRow>> {
	if !refresh {
		let cached: Vec<PageRow> = sqlx::query_as(
			"SELECT idx, content, width, height, dimensions_checked FROM page WHERE chapter_id = ? ORDER BY idx ASC",
		)
		.bind(chapter_id)
		.fetch_all(&state.pool)
		.await?;
		if !cached.is_empty() {
			crate::cache::touch_best_effort(&state.pool, chapter_id).await;
			return Ok(cached);
		}
	}
	let build_lock = state.chapter_cache_build_lock(chapter_id).await;
	let _build = build_lock.lock().await;
	if !refresh {
		let cached: Vec<PageRow> = sqlx::query_as("SELECT idx, content, width, height, dimensions_checked FROM page WHERE chapter_id = ? ORDER BY idx ASC")
			.bind(chapter_id).fetch_all(&state.pool).await?;
		if !cached.is_empty() {
			crate::cache::touch_best_effort(&state.pool, chapter_id).await;
			return Ok(cached);
		}
	}
	let chapter = chapter_row(&state.pool, chapter_id).await?;
	let manga = manga_row(&state.pool, chapter.manga_id).await?;
	if source_is_local(&state.pool, manga.source_id).await? {
		let (entries, compatible) = crate::internal::local::chapter_pages(
			&state.local_dirs(manga.source_id).await?,
			&state.local_zip,
			&manga.key,
			&chapter.key,
		)
		.await?;
		// A local chapter has no materialized blobs, but may have cached page assets from its prior generation.
		let blob_dir = state.config.page_blobs_dir().join(chapter_id.to_string());
		let previous = blob_dir.with_extension("previous");
		let _ = tokio::fs::remove_dir_all(&previous).await;
		let had_previous = match tokio::fs::rename(&blob_dir, &previous).await {
			Ok(()) => true,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
			Err(error) => {
				return Err(ApiError::internal(format!("stage old local page blobs: {error}")));
			}
		};
		let rows: Vec<serde_json::Value> = entries
			.iter()
			.map(|entry| crate::internal::local::page_content_json(entry))
			.collect();
		if let Err(error) = store_page_rows(&state.pool, chapter_id, &rows, compatible).await {
			if had_previous { let _ = tokio::fs::rename(&previous, &blob_dir).await; }
			return Err(error);
		}
		let _ = tokio::fs::remove_dir_all(previous).await;
	} else if source_is_opds(&state.pool, manga.source_id).await? {
		let cbz = crate::internal::opds_source::cbz_path(state, chapter_id);
		let previous = cbz.with_extension("previous");
		let _ = tokio::fs::remove_file(&previous).await;
		let had_previous = match tokio::fs::rename(&cbz, &previous).await {
			Ok(()) => true,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
			Err(error) => return Err(ApiError::internal(format!("stage old OPDS CBZ: {error}"))),
		};
		let rows = match crate::internal::opds_source::chapter_page_rows(state, &manga, &chapter).await {
			Ok(rows) => rows,
			Err(error) => {
				let _ = tokio::fs::remove_file(&cbz).await;
				if had_previous { let _ = tokio::fs::rename(&previous, &cbz).await; }
				return Err(error);
			}
		};
		if let Err(error) = store_page_rows(&state.pool, chapter_id, &rows, None).await {
			let _ = tokio::fs::remove_file(&cbz).await;
			if had_previous { let _ = tokio::fs::rename(&previous, &cbz).await; }
			return Err(error);
		}
		let _ = tokio::fs::remove_dir_all(state.config.page_blobs_dir().join(chapter_id.to_string())).await;
		let _ = tokio::fs::remove_file(previous).await;
	} else {
		let handle = state.get_handle(manga.source_id).await?;
		let mut pages = handle
			.get_page_list(manga_from_row(&manga), chapter_from_row(&chapter))
			.await?;
		fetch_page_descriptions(&handle, &mut pages).await?;
		let contents = materialize_image_pages(state, &handle, chapter_id, &pages).await?;
		let rows: Vec<serde_json::Value> = contents
			.iter()
			.enumerate()
			.map(|(index, content)| {
				let page = &pages[index];
				serde_json::json!({
					"content": content,
					"thumbnail": page.thumbnail,
					"hasDescription": page.has_description,
					"description": page.description,
				})
			})
			.collect();
		if let Err(error) = store_page_rows(&state.pool, chapter_id, &rows, None).await {
			let blob_dir = state.config.page_blobs_dir().join(chapter_id.to_string());
			let previous = blob_dir.with_extension("previous");
			let _ = tokio::fs::remove_dir_all(&blob_dir).await;
			let _ = tokio::fs::rename(previous, blob_dir).await;
			return Err(error);
		}
		let _ = tokio::fs::remove_dir_all(state.config.page_blobs_dir().join(chapter_id.to_string()).with_extension("previous")).await;
	}
	let stored: Vec<PageRow> = sqlx::query_as(
		"SELECT idx, content, width, height, dimensions_checked FROM page WHERE chapter_id = ? ORDER BY idx ASC",
	)
	.bind(chapter_id)
	.fetch_all(&state.pool)
	.await?;
	crate::cache::publish_chapter(state, chapter_id).await?;
	let _ = crate::cache::enforce_limit(state).await;
	Ok(stored)
}

/// Detects cached actor-materialized pages whose bytes were intentionally discarded after a
/// finished download. Callers must hold the chapter read lease, then upgrade to its write lease
/// and recheck before refreshing.
pub async fn has_missing_materialized_page(state: &Arc<AppState>, chapter_id: i64, pages: &[PageRow]) -> ApiResult<bool> {
	for page in pages {
		let stored: serde_json::Value = serde_json::from_str(&page.content)?;
		let Some(name) = stored.get("content").and_then(|content| content.get("Image")).and_then(serde_json::Value::as_str) else { continue; };
		let path = state.config.page_blobs_dir().join(chapter_id.to_string()).join(name);
		match tokio::fs::try_exists(path).await {
			Ok(false) => return Ok(true),
			Ok(true) => {},
			Err(error) => return Err(ApiError::internal(format!("check materialized page: {error}"))),
		}
	}
	Ok(false)
}

/// Rewrites a chapter's page rows wholesale: delete and re-insert, writing back page_count and divina compatibility
async fn store_page_rows(pool: &SqlitePool, chapter_id: i64, rows: &[serde_json::Value], compatible: Option<bool>) -> ApiResult<()> {
	let mut tx = crate::db::begin_write(pool).await?;
	sqlx::query("DELETE FROM page WHERE chapter_id = ?")
		.bind(chapter_id)
		.execute(&mut *tx)
		.await?;
	for (index, stored) in rows.iter().enumerate() {
		sqlx::query(
			"INSERT INTO page (chapter_id, idx, content, width, height, dimensions_checked)
			 VALUES (?, ?, ?, NULL, NULL, 0)",
		)
		.bind(chapter_id)
		.bind(index as i64)
		.bind(serde_json::to_string(stored)?)
		.execute(&mut *tx)
		.await?;
	}
	crate::store::chapter::set_page_info(&mut tx, chapter_id, rows.len() as i64, compatible).await?;
	tx.commit().await?;
	Ok(())
}

/// Pages with has_description but no inlined description call back to the source's get_page_description for the
/// text, per Aidoku semantics; same discipline as image materialization: any page's failure fails the chapter, and the next wholesale rewrite clears the half-done state
async fn fetch_page_descriptions(handle: &SourceHandle, pages: &mut [aidoku::Page]) -> ApiResult<()> {
	for page in pages.iter_mut() {
		if !page.has_description || page.description.is_some() {
			continue;
		}
		page.description = Some(handle.get_page_description(clone_page(page)?).await?);
	}
	Ok(())
}

/// Page does not implement Clone while host calls consume by value: deep-copy via a JSON round trip (the four
/// content variants' serde representations are symmetric, and an Image rid deserializes back as externally_managed, triggering no recycling)
fn clone_page(page: &aidoku::Page) -> ApiResult<aidoku::Page> {
	Ok(serde_json::from_value(serde_json::to_value(page)?)?)
}

/// Image page materialization: an RID is valid only in the current actor session, so once the bytes land in a blob
/// file the JSON stores just the file name ({"Image": "<idx>.png"}) — the only form that still resolves after a
/// restart or actor rebuild. Any page's byte fetch failing fails the whole chapter, and the blob directory's next wholesale rewrite clears the half-done state
async fn materialize_image_pages(
	state: &Arc<AppState>,
	handle: &SourceHandle,
	chapter_id: i64,
	pages: &[aidoku::Page],
) -> ApiResult<Vec<serde_json::Value>> {
	let dir = state.config.page_blobs_dir().join(chapter_id.to_string());
	let staging = dir.with_extension("staging");
	let previous = dir.with_extension("previous");
	let _ = tokio::fs::remove_dir_all(&staging).await;
	let _ = tokio::fs::remove_dir_all(&previous).await;
	tokio::fs::create_dir_all(&staging).await
		.map_err(|e| ApiError::internal(format!("create staged page blob dir: {e}")))?;
	let built = async {
		let mut contents = Vec::with_capacity(pages.len());
		for (index, page) in pages.iter().enumerate() {
			let mut content = serde_json::to_value(&page.content)?;
			if let Some(rid) = content.get("Image").and_then(serde_json::Value::as_i64) {
				let bytes = handle.take_page_image(rid as i32).await?;
				let name = format!("{index}.png");
				tokio::fs::write(staging.join(&name), &bytes).await
					.map_err(|e| ApiError::internal(format!("write page blob: {e}")))?;
				content = serde_json::json!({"Image": name});
			}
			contents.push(content);
		}
		Ok::<_, ApiError>(contents)
	}.await;
	let contents = match built {
		Ok(contents) => contents,
		Err(error) => { let _ = tokio::fs::remove_dir_all(&staging).await; return Err(error); }
	};
	let had_previous = tokio::fs::try_exists(&dir).await.unwrap_or(false);
	if had_previous { tokio::fs::rename(&dir, &previous).await.map_err(|e| ApiError::internal(format!("stage old page blobs: {e}")))?; }
	if let Err(error) = tokio::fs::rename(&staging, &dir).await {
		if had_previous { let _ = tokio::fs::rename(&previous, &dir).await; }
		let _ = tokio::fs::remove_dir_all(&staging).await;
		return Err(ApiError::internal(format!("publish page blobs: {error}")));
	}
	Ok(contents)
}

/// Reads the bytes of a materialized Image page: blob file names are only ever written by load_pages (<idx>.png),
/// but the name is still validated as a single path component against traversal
pub async fn page_image_blob(state: &Arc<AppState>, chapter_id: i64, name: &str) -> ApiResult<Vec<u8>> {
	if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.') {
		return Err(ApiError::bad_request("invalid page blob name"));
	}
	let path = state
		.config
		.page_blobs_dir()
		.join(chapter_id.to_string())
		.join(name);
	tokio::fs::read(&path)
		.await
		.map_err(|_| ApiError::not_found("page blob not found"))
}

/// Bounded response-body read: a header-declared length over the cap fails fast; compressed/unannounced lengths are
/// stopped by streaming accumulation (the repo::fetch_capped pattern). max = 0 means unlimited
pub(crate) async fn read_body(response: reqwest::Response, max: u64) -> ApiResult<(Vec<u8>, Option<String>)> {
	let mime = response
		.headers()
		.get(reqwest::header::CONTENT_TYPE)
		.and_then(|v| v.to_str().ok())
		.map(str::to_string);
	let too_large = || ApiError::bad_gateway(format!("upstream body exceeds the {max} byte limit"));
	if max > 0
		&& let Some(len) = response.content_length()
		&& len > max
	{
		return Err(too_large());
	}
	let mut response = response;
	let mut bytes = Vec::new();
	while let Some(chunk) = response
		.chunk()
		.await
		.map_err(|e| ApiError::bad_gateway(format!("read upstream body failed: {e}")))?
	{
		if max > 0 && bytes.len() as u64 + chunk.len() as u64 > max {
			return Err(too_large());
		}
		bytes.extend_from_slice(&chunk);
	}
	Ok((bytes, mime))
}

fn fetch_err(e: crate::source::routed::FetchError) -> ApiError {
	ApiError::bad_gateway(format!("upstream request failed: {e}"))
}

/// A bare GET without the source's image_request transformation. Every caller is a zip page: a whole-chapter
/// archive is a single large body, so it takes the dedicated higher net_zip_body_max_mb cap instead of the page-image cap
pub async fn http_get(
	state: &Arc<AppState>,
	source_id: i64,
	url: &str,
) -> ApiResult<(Vec<u8>, Option<String>)> {
	let max = state.config.net_zip_body_max_mb * 1024 * 1024;
	if source_is_opds(&state.pool, source_id).await? {
		let catalog = crate::internal::opds_source::Catalog::load(state, source_id).await?;
		return catalog.get_bytes(state, url, max).await;
	}
	let url = reqwest::Url::parse(url).map_err(|_| ApiError::bad_request("invalid upstream url"))?;
	let handle = state.get_handle(source_id).await?;
	let accept_language = handle.accept_language();
	let response = state
		.http
		.get_with(&url, Some(accept_language.as_str()))
		.await
		.map_err(fetch_err)?;
	read_body(response, max).await
}

/// A bare GET for an image whose URL did not come from the source that owns the entry: a tracker cover (or a
/// metadata match from another source) never went through that source's image_request, so its hotlink rules do
/// not apply and running its cover processor could mangle bytes it does not understand
pub async fn fetch_direct_image(
	state: &Arc<AppState>,
	url: &str,
) -> ApiResult<(Vec<u8>, Option<String>)> {
	let parsed = reqwest::Url::parse(url).map_err(|_| ApiError::bad_request("invalid image url"))?;
	let response = state.http.get(&parsed).await.map_err(fetch_err)?;
	if !response.status().is_success() {
		return Err(ApiError::bad_gateway(format!("upstream returned status {}", response.status())));
	}
	read_body(response, state.config.net_body_max_mb * 1024 * 1024).await
}

/// The complete result of an image fetch: bytes plus status and headers, which process_*_image needs to build the ImageResponse
pub struct RemoteImage {
	pub bytes: Vec<u8>,
	pub mime: Option<String>,
	pub status: u16,
	pub response_headers: Vec<(String, String)>,
	pub request_headers: Vec<(String, String)>,
}

fn flatten_headers(headers: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
	let mut flat: Vec<(String, String)> = headers
		.iter()
		.filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string())))
		.collect();
	flat.sort();
	flat.dedup();
	flat
}

/// Fetches an image per the source's capabilities: with image_request, send the request from the source-given spec; otherwise a bare GET
pub async fn fetch_remote(
	state: &Arc<AppState>,
	source_id: i64,
	url: &str,
	context: Option<PageContext>,
) -> ApiResult<RemoteImage> {
	let handle = state.get_handle(source_id).await?;
	let accept_language = handle.accept_language();
	if !handle.features().image_request {
		let parsed = reqwest::Url::parse(url).map_err(|_| ApiError::bad_request("invalid upstream url"))?;
		let response = state
			.http
			.get_with(&parsed, Some(accept_language.as_str()))
			.await
			.map_err(fetch_err)?;
		let status = response.status().as_u16();
		let response_headers = flatten_headers(response.headers());
		let (bytes, mime) = read_body(response, state.config.net_body_max_mb * 1024 * 1024).await?;
		return Ok(RemoteImage {
			bytes,
			mime,
			status,
			response_headers,
			request_headers: Vec::new(),
		});
	}
	let spec = handle.get_image_request(url.to_string(), context).await?;
	let spec_url =
		reqwest::Url::parse(&spec.url).map_err(|_| ApiError::bad_request("invalid image url"))?;
	let mut builder = state
		.http
		.request_with(
			spec.method.into(),
			&spec_url,
			&spec.headers,
			Some(accept_language.as_str()),
		)
		.map_err(fetch_err)?;
	if let Some(body) = &spec.body {
		builder = builder.body(body.clone());
	}
	let response = builder
		.send()
		.await
		.map_err(|e| ApiError::bad_gateway(format!("upstream request failed: {e}")))?;
	if !response.status().is_success() {
		return Err(ApiError::bad_gateway(format!(
			"upstream returned status {}",
			response.status()
		)));
	}
	let status = response.status().as_u16();
	let response_headers = flatten_headers(response.headers());
	let (bytes, mime) = read_body(response, state.config.net_body_max_mb * 1024 * 1024).await?;
	Ok(RemoteImage {
		bytes,
		mime,
		status,
		response_headers,
		request_headers: spec.headers,
	})
}

/// Processor output is uniformly encoded as PNG (lossless, and the source-side decode chain already exists)
const PROCESSED_MIME: &str = "image/png";

/// Page-image fetch: after fetch_remote, run it through the source's page_image_processor when present;
/// an opds source has neither processor nor instance, so page images take a bare GET with basic credentials
pub async fn fetch_page_image(
	state: &Arc<AppState>,
	source_id: i64,
	url: &str,
	context: Option<PageContext>,
) -> ApiResult<(Vec<u8>, Option<String>)> {
	if source_is_opds(&state.pool, source_id).await? {
		let catalog = crate::internal::opds_source::Catalog::load(state, source_id).await?;
		return catalog.get_bytes(state, url, state.config.net_body_max_mb * 1024 * 1024).await;
	}
	let handle = state.get_handle(source_id).await?;
	if !handle.features().page_image_processor {
		let image = fetch_remote(state, source_id, url, context).await?;
		return Ok((image.bytes, image.mime));
	}
	let image = fetch_remote(state, source_id, url, context.clone()).await?;
	let bytes = handle
		.process_page_image(process_input(image, url), context)
		.await?;
	Ok((bytes, Some(PROCESSED_MIME.into())))
}

/// Cover fetch: same as above, through cover_image_processor; opds sources take the page-image arm
pub async fn fetch_cover_image(
	state: &Arc<AppState>,
	source_id: i64,
	url: &str,
) -> ApiResult<(Vec<u8>, Option<String>)> {
	if source_is_opds(&state.pool, source_id).await? {
		let catalog = crate::internal::opds_source::Catalog::load(state, source_id).await?;
		return catalog.get_bytes(state, url, state.config.net_body_max_mb * 1024 * 1024).await;
	}
	let handle = state.get_handle(source_id).await?;
	if !handle.features().cover_image_processor {
		let image = fetch_remote(state, source_id, url, None).await?;
		return Ok((image.bytes, image.mime));
	}
	let image = fetch_remote(state, source_id, url, None).await?;
	let bytes = handle.process_cover_image(process_input(image, url)).await?;
	Ok((bytes, Some(PROCESSED_MIME.into())))
}

fn process_input(image: RemoteImage, url: &str) -> aidoku_wasm::ProcessImageInput {
	aidoku_wasm::ProcessImageInput {
		bytes: image.bytes,
		url: url.to_string(),
		status: image.status,
		response_headers: image.response_headers,
		request_headers: image.request_headers,
	}
}


#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::{Value, json};

	#[test]
	fn candidate_urls_prepend_and_dedup() {
		let doc = json!({"info": {"url": "https://a.example", "urls": ["https://b.example"]}});
		assert_eq!(
			candidate_urls(&doc, Some("https://dyn.example")),
			vec!["https://dyn.example", "https://a.example", "https://b.example"]
		);
		// A persisted value already in the package list is not duplicated (when unresolved, the persisted value is info.url)
		assert_eq!(
			candidate_urls(&doc, Some("https://a.example")),
			vec!["https://a.example", "https://b.example"]
		);
		assert_eq!(
			candidate_urls(&doc, None),
			vec!["https://a.example", "https://b.example"]
		);
		// With no url in the package, the persisted value alone becomes a candidate
		let bare = json!({"info": {}});
		assert_eq!(candidate_urls(&bare, Some("https://dyn.example")), vec!["https://dyn.example"]);
	}

	#[test]
	fn clone_page_round_trips_all_content_variants() {
		// The Image variant can only be constructed by serde deserialization (ImageRef::from is private to the vendor crate)
		let raws = [
			json!({"content": {"Text": "body"}, "thumbnail": null, "has_description": true, "description": null}),
			json!({"content": {"Url": ["https://x.test/p.png", null]}, "thumbnail": "https://x.test/t.png",
				"has_description": true, "description": null}),
			json!({"content": {"Zip": ["https://x.test/a.zip", "p.png"]}, "thumbnail": null,
				"has_description": false, "description": "inline"}),
			json!({"content": {"Image": 7}, "thumbnail": null, "has_description": true, "description": null}),
		];
		for raw in raws {
			let page: aidoku::Page = serde_json::from_value(raw.clone()).expect("page");
			let cloned = clone_page(&page).expect("clone");
			assert_eq!(serde_json::to_value(&cloned).expect("json"), raw);
		}
	}

	fn as_json(value: &DefaultValue) -> Value {
		crate::model::default_value_to_json(value)
	}

	fn flat_defaults(raw: &Value) -> std::collections::HashMap<String, Value> {
		let mut seeds = Vec::new();
		collect_setting_defaults(raw, &mut seeds);
		seeds
			.into_iter()
			.map(|(key, value)| (key, as_json(&value)))
			.collect()
	}

	fn dynamic_defaults(raw: &Value) -> std::collections::HashMap<String, Value> {
		let mut seeds = Vec::new();
		collect_dynamic_defaults(raw.as_array().expect("array"), &mut seeds);
		seeds
			.into_iter()
			.map(|(key, value)| (key, as_json(&value)))
			.collect()
	}

	#[test]
	fn flat_defaults_recurse_page_and_match_runner_rules() {
		let raw = json!([{"type": "group", "title": "G", "items": [
			{"type": "switch", "key": "plain", "title": "S"},
			{"type": "select", "key": "sel", "title": "Sel", "values": ["a", "b"]},
			{"type": "multi-select", "key": "multi", "title": "M", "values": ["x", "y"]},
			{"type": "page", "title": "P", "items": [
				{"type": "group", "items": [
					{"type": "switch", "key": "nested", "title": "N", "default": true}
				]}
			]},
			{"type": "picker", "key": "pick", "title": "Pk", "values": ["dark", "light"]},
			{"type": "segment", "key": "seg", "title": "Sg", "options": ["a", "b"]}
		]}]);
		let m = flat_defaults(&raw);
		assert_eq!(m.get("plain").cloned(), Some(json!(false)));
		assert_eq!(m.get("sel").cloned(), Some(json!("a")));
		assert!(!m.contains_key("multi"));
		assert_eq!(m.get("nested").cloned(), Some(json!(true)));
		assert_eq!(m.get("pick").cloned(), Some(json!("dark")));
		assert!(!m.contains_key("seg"));
	}

	#[test]
	fn dynamic_defaults_recurse_page_and_match_runner_rules() {
		let raw = json!([{"type": "group", "key": "g", "title": "G", "value": {"Group": {"footer": null, "items": [
			{"type": "select", "key": "sel", "title": "Sel", "value": {"Select": {"values": ["a", "b"], "titles": null, "auth_to_open": null, "default": null}}},
			{"type": "select", "key": "sel2", "title": "Sel2", "value": {"Select": {"values": ["a", "b"], "titles": null, "auth_to_open": null, "default": "b"}}},
			{"type": "multi-select", "key": "multi", "title": "M", "value": {"MultiSelect": {"values": ["x", "y"], "titles": null, "auth_to_open": null, "default": null}}},
			{"type": "toggle", "key": "tog", "title": "T", "value": {"Toggle": {"subtitle": null, "auth_to_disable": null, "default": false}}},
			{"type": "picker", "key": "pick", "title": "Pk", "value": {"Picker": {"values": ["dark", "light"], "titles": null, "default": null}}},
			{"type": "page", "key": "p", "title": "P", "value": {"Page": {"items": [
				{"type": "group", "key": "ig", "title": "I", "value": {"Group": {"footer": null, "items": [
					{"type": "switch", "key": "nested", "title": "N", "value": {"Toggle": {"subtitle": null, "auth_to_disable": null, "default": true}}}
				]}}}
			], "inline_title": null, "auth_to_open": null, "icon": null, "info": null}}},
			{"type": "segment", "key": "seg", "title": "Sg", "value": {"Segment": {"options": ["a", "b"], "default": null}}}
		]}}}]);
		let m = dynamic_defaults(&raw);
		assert_eq!(m.get("sel").cloned(), Some(json!("a")));
		assert_eq!(m.get("sel2").cloned(), Some(json!("b")));
		assert!(!m.contains_key("multi"));
		assert_eq!(m.get("tog").cloned(), Some(json!(false)));
		assert_eq!(m.get("pick").cloned(), Some(json!("dark")));
		assert_eq!(m.get("nested").cloned(), Some(json!(true)));
		assert!(!m.contains_key("seg"));
	}

	/// Bare HTTP/1.1 mock: with announce_length=false it writes no content-length,
	/// closing the connection instead, to exercise the streaming accumulation path
	fn body_server(body: Vec<u8>, announce_length: bool) -> String {
		use std::io::{Read, Write};
		let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock");
		let port = listener.local_addr().expect("local addr").port();
		std::thread::spawn(move || {
			for stream in listener.incoming() {
				let Ok(mut stream) = stream else { break };
				let mut head = Vec::new();
				let mut chunk = [0u8; 4096];
				loop {
					match stream.read(&mut chunk) {
						Ok(0) | Err(_) => break,
						Ok(n) => {
							head.extend_from_slice(&chunk[..n]);
							if head.windows(4).any(|w| w == b"\r\n\r\n") {
								break;
							}
						}
					}
				}
				let mut out = b"HTTP/1.1 200 OK\r\nconnection: close\r\n".to_vec();
				if announce_length {
					out.extend_from_slice(format!("content-length: {}\r\n", body.len()).as_bytes());
				}
				out.extend_from_slice(b"\r\n");
				out.extend_from_slice(&body);
				if stream.write_all(&out).is_err() {
					break;
				}
			}
		});
		format!("127.0.0.1:{port}")
	}

	async fn get_response(addr: &str) -> reqwest::Response {
		reqwest::Client::new()
			.get(format!("http://{addr}/x"))
			.send()
			.await
			.expect("send")
	}

	#[tokio::test]
	async fn read_body_at_cap_passes_over_cap_fails() {
		// Boundary pinned: exactly the cap passes, one byte over fails
		let addr = body_server(vec![b'x'; 1024], true);
		let (bytes, _) = read_body(get_response(&addr).await, 1024).await.expect("恰好在帽内");
		assert_eq!(bytes.len(), 1024);

		let addr = body_server(vec![b'x'; 1025], true);
		let err = read_body(get_response(&addr).await, 1024)
			.await
			.expect_err("超一字节必须失败而不是无界缓冲");
		assert!(err.message().contains("exceeds the 1024 byte limit"), "got: {}", err.message());
	}

	#[tokio::test]
	async fn read_body_unannounced_over_cap_fails() {
		// No content-length: stopped by streaming accumulation
		let addr = body_server(vec![b'x'; 2048], false);
		let err = read_body(get_response(&addr).await, 1024)
			.await
			.expect_err("无头长度也必须被帽截停");
		assert!(err.message().contains("exceeds the 1024 byte limit"), "got: {}", err.message());
	}

	#[tokio::test]
	async fn read_body_zero_cap_is_unlimited() {
		// 0 is the explicit escape hatch: a contract documented on the config surface, pinned here
		let addr = body_server(vec![b'x'; 2048], true);
		let (bytes, _) = read_body(get_response(&addr).await, 0).await.expect("0 不设限");
		assert_eq!(bytes.len(), 2048);
	}

	#[tokio::test]
	async fn missing_materialized_image_is_detected_but_remote_and_local_pages_are_not() {
		let tmp = tempfile::tempdir().expect("tempdir");
		let config = crate::config::Config {
			config_dir: tmp.path().to_path_buf(),
			database_url: format!("sqlite://{}/test.db?mode=rwc", tmp.path().display()),
			..crate::config::Config::default()
		};
		let pool = crate::db::create_pool(&config.database_url).await.expect("pool");
		let (defaults_tx, _) = tokio::sync::mpsc::unbounded_channel();
		let (cookie_tx, _) = tokio::sync::mpsc::unbounded_channel();
		let state = crate::state::AppState::new(pool, config, defaults_tx, cookie_tx);
		let chapter_id = 81;
		let image = PageRow { idx: 0, content: r#"{"content":{"Image":"0.png"}}"#.into(), width: None, height: None, dimensions_checked: false };
		assert!(has_missing_materialized_page(&state, chapter_id, std::slice::from_ref(&image)).await.expect("check missing image"));
		let path = state.config.page_blobs_dir().join(chapter_id.to_string()).join("0.png");
		tokio::fs::create_dir_all(path.parent().expect("blob parent")).await.expect("blob dir");
		tokio::fs::write(&path, b"page bytes").await.expect("blob bytes");
		assert!(!has_missing_materialized_page(&state, chapter_id, std::slice::from_ref(&image)).await.expect("check available image"));
		let remote = PageRow { idx: 1, content: r#"{"content":{"Url":["https://example.invalid/page.jpg",null]}}"#.into(), width: None, height: None, dimensions_checked: false };
		let local = PageRow { idx: 2, content: r#"{"content":{"Local":"page.jpg"}}"#.into(), width: None, height: None, dimensions_checked: false };
		assert!(!has_missing_materialized_page(&state, chapter_id, &[remote, local]).await.expect("nonmaterialized pages"));
	}

	async fn reconcile_db() -> (SqlitePool, i64, tempfile::TempDir) {
		let tmp = tempfile::tempdir().expect("tempdir");
		let pool = crate::db::create_pool(&format!("sqlite://{}/test.db?mode=rwc", tmp.path().display()))
			.await
			.expect("pool");
		let source_id: i64 = sqlx::query_scalar(
			"INSERT INTO source (key, name, wasm_path) VALUES ('reconcile-source', 'Source', '') RETURNING id",
		)
		.fetch_one(&pool)
		.await
		.expect("source row");
		let manga_id: i64 = sqlx::query_scalar("INSERT INTO manga (source_id, key) VALUES (?, 'manga') RETURNING id")
			.bind(source_id)
			.fetch_one(&pool)
			.await
			.expect("manga row");
		(pool, manga_id, tmp)
	}

	fn reconcile_chapter(key: &str, number: Option<f32>, volume: Option<f32>) -> Chapter {
		Chapter {
			key: key.into(),
			chapter_number: number,
			volume_number: volume,
			..Chapter::default()
		}
	}

	async fn run_reconcile(pool: &SqlitePool, manga_id: i64, chapters: &[Chapter]) -> ReconcileOutcome {
		run_reconcile_opt(pool, manga_id, Some(chapters))
			.await
			.expect("reconcile")
	}

	async fn run_reconcile_opt(
		pool: &SqlitePool,
		manga_id: i64,
		chapters: Option<&[Chapter]>,
	) -> ApiResult<ReconcileOutcome> {
		let mut tx = crate::db::begin_write(pool).await.expect("write transaction");
		let outcome = reconcile_chapters_detailed(&mut tx, manga_id, chapters, &[], false).await?;
		tx.commit().await.expect("commit reconcile");
		Ok(outcome)
	}

	#[tokio::test]
	async fn empty_or_absent_chapter_list_keeps_existing_chapters_and_progress() {
		let cases: [Option<&[Chapter]>; 2] = [Some(&[]), None];
		for chapters in cases {
			let (pool, manga_id, _tmp) = reconcile_db().await;
			let chapter_id: i64 = sqlx::query_scalar(
				"INSERT INTO chapter (manga_id, key, number, source_order) VALUES (?, 'keep', 1, 0) RETURNING id",
			)
			.bind(manga_id)
			.fetch_one(&pool)
			.await
			.expect("existing chapter");
			sqlx::query(
				"INSERT INTO chapter_user (chapter_id, user_id, last_page_read, is_read, is_bookmarked, last_read_at)
				 VALUES (?, 1, 7, 1, 1, 99)",
			)
			.bind(chapter_id)
			.execute(&pool)
			.await
			.expect("existing progress");
			// Raw SQL inserts skip the store journal; publish so a deletion would write tombstones
			{
				let mut conn = pool.acquire().await.expect("connection");
				crate::store::chapter::publish(&mut conn, chapter_id).await.expect("publish chapter");
				crate::store::progress::publish(&mut conn, chapter_id, 1).await.expect("publish progress");
			}
			let changes_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sync_change")
				.fetch_one(&pool)
				.await
				.expect("changes before");

			let mut tx = crate::db::begin_write(&pool).await.expect("write transaction");
			let err = reconcile_chapters_detailed(&mut tx, manga_id, chapters, &[], false)
				.await
				.expect_err("empty or absent chapter list must not delete chapters");
			assert_eq!(err.code(), "bad_gateway");
			assert_eq!(err.message(), "source returned no chapters; keeping existing chapters");
			drop(tx);

			let kept: (String, i64, i64, i64, i64) = sqlx::query_as(
				"SELECT c.key, cu.last_page_read, cu.is_read, cu.is_bookmarked, cu.last_read_at
				 FROM chapter c JOIN chapter_user cu ON cu.chapter_id = c.id WHERE c.id = ?",
			)
			.bind(chapter_id)
			.fetch_one(&pool)
			.await
			.expect("chapter and progress kept");
			assert_eq!(kept, ("keep".into(), 7, 1, 1, 99));
			let changes_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sync_change")
				.fetch_one(&pool)
				.await
				.expect("changes after");
			assert_eq!(changes_after, changes_before, "guard must not journal deletions");
		}
	}

	#[tokio::test]
	async fn empty_or_absent_chapter_list_without_existing_chapters_is_noop() {
		let cases: [Option<&[Chapter]>; 2] = [Some(&[]), None];
		for chapters in cases {
			let (pool, manga_id, _tmp) = reconcile_db().await;
			let outcome = run_reconcile_opt(&pool, manga_id, chapters)
				.await
				.expect("empty source with no existing chapters is a no-op");
			assert!(outcome.new_ids.is_empty());
			let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chapter WHERE manga_id = ?")
				.bind(manga_id)
				.fetch_one(&pool)
				.await
				.expect("chapter count");
			assert_eq!(count, 0);
		}
	}

	#[tokio::test]
	async fn non_empty_chapter_list_still_deletes_vanished_and_keeps_locked_or_protected() {
		let (pool, manga_id, _tmp) = reconcile_db().await;
		let vanished: i64 = sqlx::query_scalar(
			"INSERT INTO chapter (manga_id, key, number, source_order) VALUES (?, 'vanished', 9, 0) RETURNING id",
		)
		.bind(manga_id)
		.fetch_one(&pool)
		.await
		.expect("vanished chapter");
		let locked: i64 = sqlx::query_scalar(
			"INSERT INTO chapter (manga_id, key, number, source_order) VALUES (?, 'locked', 8, 1) RETURNING id",
		)
		.bind(manga_id)
		.fetch_one(&pool)
		.await
		.expect("locked chapter");
		sqlx::query("INSERT INTO download (chapter_id, user_id, status, format, path) VALUES (?, 1, 'finished', 'cbz', 'locked.cbz')")
			.bind(locked)
			.execute(&pool)
			.await
			.expect("download row");
		let protected: i64 = sqlx::query_scalar(
			"INSERT INTO chapter (manga_id, key, number, source_order) VALUES (?, 'protected', 7, 2) RETURNING id",
		)
		.bind(manga_id)
		.fetch_one(&pool)
		.await
		.expect("protected chapter");

		let mut tx = crate::db::begin_write(&pool).await.expect("write transaction");
		let outcome = reconcile_chapters_detailed(
			&mut tx,
			manga_id,
			Some(&[reconcile_chapter("incoming", Some(1.0), None)]),
			&["protected".into()],
			false,
		)
		.await
		.expect("non-empty reconcile");
		tx.commit().await.expect("commit reconcile");
		assert_eq!(outcome.new_ids.len(), 1);
		let vanished_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chapter WHERE id = ?")
			.bind(vanished)
			.fetch_one(&pool)
			.await
			.expect("vanished count");
		assert_eq!(vanished_exists, 0);
		for id in [locked, protected] {
			let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chapter WHERE id = ?")
				.bind(id)
				.fetch_one(&pool)
				.await
				.expect("kept count");
			assert_eq!(exists, 1);
		}
	}

	#[tokio::test]
	async fn trash_mode_with_empty_list_still_trashes_existing() {
		let (pool, manga_id, _tmp) = reconcile_db().await;
		let chapter_id: i64 = sqlx::query_scalar(
			"INSERT INTO chapter (manga_id, key, source_order) VALUES (?, 'trash-me', 0) RETURNING id",
		)
		.bind(manga_id)
		.fetch_one(&pool)
		.await
		.expect("chapter");
		let mut tx = crate::db::begin_write(&pool).await.expect("write transaction");
		let outcome = reconcile_chapters_detailed(&mut tx, manga_id, Some(&[]), &[], true)
			.await
			.expect("trash reconcile");
		tx.commit().await.expect("commit trash");
		assert_eq!(outcome.trashed, 1);
		let trashed_at: Option<i64> = sqlx::query_scalar("SELECT trashed_at FROM chapter WHERE id = ?")
			.bind(chapter_id)
			.fetch_one(&pool)
			.await
			.expect("trashed chapter");
		assert!(trashed_at.is_some());
	}

	#[tokio::test]
	async fn rekey_preserves_state_and_fetched_at_while_new_chapters_get_now() {
		let (pool, manga_id, tmp) = reconcile_db().await;
		let old_id: i64 = sqlx::query_scalar(
			"INSERT INTO chapter (manga_id, key, number, volume, source_order, page_count, fetched_at)
			 VALUES (?, 'old', 1, 2, 0, 4, 123) RETURNING id",
		)
		.bind(manga_id)
		.fetch_one(&pool)
		.await
		.expect("old chapter");
		sqlx::query(
			"INSERT INTO chapter_user (chapter_id, user_id, last_page_read, is_read, is_bookmarked, last_read_at, is_downloaded)
			 VALUES (?, 1, 3, 1, 1, 99, 1)",
		)
		.bind(old_id)
		.execute(&pool)
		.await
		.expect("progress");
		sqlx::query("INSERT INTO download (chapter_id, user_id, status, format, path) VALUES (?, 1, 'finished', 'cbz', 'old.cbz')")
			.bind(old_id)
			.execute(&pool)
			.await
			.expect("download");
		sqlx::query("INSERT INTO page (chapter_id, idx, content) VALUES (?, 0, '{\"content\":{\"Text\":\"old\"}}')")
			.bind(old_id)
			.execute(&pool)
			.await
			.expect("cached page");
		let artifact = tmp.path().join("old.cbz");
		std::fs::write(&artifact, b"downloaded").expect("artifact");

		let first = run_reconcile(&pool, manga_id, &[reconcile_chapter("new", Some(1.0), Some(2.0))]).await;
		assert_eq!(first.new_ids, vec![old_id]);
		assert_eq!(first.previous_latest_chapter_number, Some(1.0));
		let row: (i64, String, i64, i64) = sqlx::query_as(
			"SELECT id, key, fetched_at, page_count FROM chapter WHERE id = ?",
		)
		.bind(old_id)
		.fetch_one(&pool)
		.await
		.expect("rekeyed chapter");
		assert_eq!(row, (old_id, "new".into(), 123, 0));
		let cached_pages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page WHERE chapter_id = ?")
			.bind(old_id)
			.fetch_one(&pool)
			.await
			.expect("cached pages");
		assert_eq!(cached_pages, 0);
		assert!(artifact.exists());
		let progress: (i64, i64, i64, i64, i64) = sqlx::query_as(
			"SELECT last_page_read, is_read, is_bookmarked, last_read_at, is_downloaded FROM chapter_user WHERE chapter_id = ?",
		)
		.bind(old_id)
		.fetch_one(&pool)
		.await
		.expect("preserved progress");
		assert_eq!(progress, (3, 1, 1, 99, 1));
		let path: String = sqlx::query_scalar("SELECT path FROM download WHERE chapter_id = ?")
			.bind(old_id)
			.fetch_one(&pool)
			.await
			.expect("preserved download");
		assert_eq!(path, "old.cbz");

		let second = run_reconcile(&pool, manga_id, &[reconcile_chapter("new", Some(1.0), Some(2.0))]).await;
		assert!(second.new_ids.is_empty());
		let fetched_at: i64 = sqlx::query_scalar("SELECT fetched_at FROM chapter WHERE id = ?")
			.bind(old_id)
			.fetch_one(&pool)
			.await
			.expect("same-key timestamp");
		assert_eq!(fetched_at, 123);

		let third = run_reconcile(
			&pool,
			manga_id,
			&[
				reconcile_chapter("brand-new", Some(2.0), Some(2.0)),
				reconcile_chapter("new", Some(1.0), Some(2.0)),
			],
		)
		.await;
		assert_eq!(third.new_ids.len(), 1);
		let new_fetched_at: i64 = sqlx::query_scalar("SELECT fetched_at FROM chapter WHERE id = ?")
			.bind(third.new_ids[0])
			.fetch_one(&pool)
			.await
			.expect("new timestamp");
		assert!(new_fetched_at > 123);
		let old_fetched_at: i64 = sqlx::query_scalar("SELECT fetched_at FROM chapter WHERE id = ?")
			.bind(old_id)
			.fetch_one(&pool)
			.await
			.expect("rekey timestamp");
		assert_eq!(old_fetched_at, 123);
	}

	#[tokio::test]
	async fn rekey_matches_number_across_volume_change() {
		let (pool, manga_id, _tmp) = reconcile_db().await;
		let old_id: i64 = sqlx::query_scalar(
			"INSERT INTO chapter (manga_id, key, number, volume, page_count, fetched_at)
			 VALUES (?, 'old', 1, 2, 4, 123) RETURNING id",
		)
		.bind(manga_id)
		.fetch_one(&pool)
		.await
		.expect("old chapter");

		let outcome = run_reconcile(&pool, manga_id, &[reconcile_chapter("new", Some(1.0), Some(3.0))]).await;
		assert_eq!(outcome.new_ids, vec![old_id]);
		let row: (String, Option<f64>, i64) =
			sqlx::query_as("SELECT key, volume, page_count FROM chapter WHERE id = ?")
				.bind(old_id)
				.fetch_one(&pool)
				.await
				.expect("rekeyed chapter");
		assert_eq!(row, ("new".into(), Some(3.0), 0));
	}

	#[tokio::test]
	async fn rekey_requires_a_unique_vanished_number_match() {
		let (pool, manga_id, _tmp) = reconcile_db().await;
		for key in ["old-a", "old-b"] {
			sqlx::query("INSERT INTO chapter (manga_id, key, number, volume, fetched_at) VALUES (?, ?, 1, 1, 123)")
				.bind(manga_id)
				.bind(key)
				.execute(&pool)
				.await
				.expect("old chapter");
		}
		let outcome = run_reconcile(&pool, manga_id, &[reconcile_chapter("new", Some(1.0), Some(1.0))]).await;
		assert_eq!(outcome.new_ids.len(), 1);
		let old_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chapter WHERE key IN ('old-a', 'old-b')")
			.fetch_one(&pool)
			.await
			.expect("old rows");
		assert_eq!(old_count, 0);
		let new_key: String = sqlx::query_scalar("SELECT key FROM chapter WHERE id = ?")
			.bind(outcome.new_ids[0])
			.fetch_one(&pool)
			.await
			.expect("new row");
		assert_eq!(new_key, "new");
	}
}
