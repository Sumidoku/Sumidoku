//! Full backup: export/import of the admin's library, categories, progress, settings, and source settings.
//! BackupDoc is the external contract (evolves via the version field); the .aib/.tachibk importers map onto it too.
//! New exports are gzip-compressed BackupDoc v1 (`.json.gz`) streamed row-by-row (`stream`); legacy plain
//! JSON documents remain accepted on import.

mod stream;

pub(crate) use stream::write_backup_gzip;

use crate::error::{ApiError, ApiResult};
use crate::model::json_to_default_value;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Json, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Sqlite, Transaction};
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

pub const BACKUP_VERSION: i64 = 1;
/// A large-library backup can reach tens of MB, so this route's body cap is raised
pub const BODY_MAX: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupDoc {
	pub version: i64,
	#[serde(default)]
	pub created_at: i64,
	#[serde(default)]
	pub sources: Vec<BackupSource>,
	#[serde(default)]
	pub library: Vec<BackupManga>,
	#[serde(default)]
	pub categories: Vec<BackupCategory>,
	#[serde(default)]
	pub progress: Vec<BackupProgress>,
	#[serde(default)]
	pub settings: BTreeMap<String, Value>,
	#[serde(default)]
	pub source_settings: BTreeMap<String, BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSource {
	pub key: String,
	pub name: String,
	pub version: i64,
	#[serde(default)]
	pub repo_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManga {
	pub source_key: String,
	pub key: String,
	#[serde(default)]
	pub title: String,
	#[serde(default)]
	pub authors: Vec<String>,
	#[serde(default)]
	pub artists: Vec<String>,
	#[serde(default)]
	pub description: Option<String>,
	#[serde(default)]
	pub tags: Vec<String>,
	#[serde(default)]
	pub status: i64,
	#[serde(default)]
	pub content_rating: i64,
	#[serde(default)]
	pub viewer: i64,
	#[serde(default)]
	pub cover_url: Option<String>,
	#[serde(default)]
	pub url: Option<String>,
	#[serde(default)]
	pub initialized: bool,
	#[serde(default)]
	pub update_strategy: i64,
	/// Metadata ownership map (field -> provider/remoteId/appliedAt); older backups
	/// have none, and a missing map leaves the target's own locks untouched
	#[serde(default)]
	pub metadata_locks: Option<crate::metadata::Locks>,
	#[serde(default)]
	pub in_library: bool,
	#[serde(default)]
	pub in_library_at: Option<i64>,
	#[serde(default)]
	pub viewer_flags: i64,
	#[serde(default)]
	pub incognito: bool,
	#[serde(default)]
	pub sort_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupMangaRef {
	pub source_key: String,
	pub manga_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupCategory {
	pub name: String,
	#[serde(default)]
	pub sort_order: i64,
	#[serde(default)]
	pub is_default: bool,
	/// Instance-local category ids are not portable, so `2` carries the exclusion on this named category
	/// and restore translates it to the target's category id.
	#[serde(default)]
	pub include_in_update: i64,
	#[serde(default)]
	pub include_in_download: i64,
	#[serde(default)]
	pub manga: Vec<BackupMangaRef>,
}

/// Chapter metadata snapshot: a fresh instance has no chapter rows yet, so restoring progress creates rows from it (existing rows are untouched; the source refresh overwrites)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupChapter {
	pub key: String,
	#[serde(default)]
	pub title: Option<String>,
	#[serde(default)]
	pub number: Option<f64>,
	#[serde(default)]
	pub volume: Option<f64>,
	#[serde(default)]
	pub scanlators: Vec<String>,
	#[serde(default)]
	pub language: Option<String>,
	#[serde(default)]
	pub thumbnail: Option<String>,
	#[serde(default)]
	pub url: Option<String>,
	#[serde(default)]
	pub date_uploaded: Option<i64>,
	#[serde(default)]
	pub source_order: i64,
	#[serde(default)]
	pub page_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProgress {
	pub source_key: String,
	pub manga_key: String,
	pub chapter: BackupChapter,
	#[serde(default)]
	pub last_page_read: i64,
	#[serde(default)]
	pub is_read: bool,
	#[serde(default)]
	pub is_bookmarked: bool,
	#[serde(default)]
	pub last_read_at: Option<i64>,
}

/// Streams the gzip-compressed BackupDoc through a bounded pipe so neither the server nor a slow
/// download holds the whole document in memory; a client disconnect closes the pipe and stops the query.
pub async fn export_backup(
	State(state): State<Arc<AppState>>,
) -> ApiResult<Response> {
	let (reader, writer) = tokio::io::duplex(64 * 1024);
	let pool = state.pool.clone();
	tokio::spawn(async move {
		if let Err(e) = write_backup_gzip(&pool, writer).await {
			tracing::warn!("backup export failed: {}", e.message());
		}
	});
	let date = chrono::Utc::now().format("%Y%m%d");
	let disposition = format!("attachment; filename=\"sumidoku-backup-{date}.json.gz\"");
	Ok((
		[
			(header::CONTENT_TYPE, "application/gzip".to_string()),
			(header::CONTENT_DISPOSITION, disposition),
		],
		Body::from_stream(ReaderStream::new(reader)),
	)
		.into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportQuery {
	pub sections: Option<String>,
	/// Validate and run the restore inside the transaction, then roll it back and report what would change
	#[serde(default)]
	pub dry_run: bool,
}

/// Existing backups in the server backup directory, newest first
pub async fn list_backups(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
	let dir = crate::backup::backups_dir(&state.pool, &state.config).await?;
	let files: Vec<Value> = crate::backup::list_backup_files(&dir)
		.await?
		.into_iter()
		.map(|f| json!({"name": f.name, "size": f.size, "createdAt": f.created_at}))
		.collect();
	Ok(Json(json!({ "dir": dir.display().to_string(), "files": files })))
}

#[derive(Debug, Deserialize)]
pub struct RestoreRequest {
	pub name: String,
}

/// Restores from a file already in the backup directory: the server streams the file, taking the same validate+transaction path as an upload import
pub async fn restore_backup(
	State(state): State<Arc<AppState>>,
	Json(body): Json<RestoreRequest>,
) -> ApiResult<Json<Value>> {
	if crate::backup::parse_backup_name(&body.name).is_none() {
		return Err(ApiError::bad_request("invalid backup file name"));
	}
	let dir = crate::backup::backups_dir(&state.pool, &state.config).await?;
	let sections = parse_sections(None)?;
	let result = import_backup_file(&state, &sections, false, &dir.join(&body.name)).await?;
	Ok(Json(result))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
	Library,
	Categories,
	Progress,
	Settings,
	SourceSettings,
}

fn parse_sections(raw: Option<&str>) -> ApiResult<HashSet<Section>> {
	const ALL: [Section; 5] = [
		Section::Library,
		Section::Categories,
		Section::Progress,
		Section::Settings,
		Section::SourceSettings,
	];
	let Some(raw) = raw else {
		return Ok(ALL.into_iter().collect());
	};
	let mut out = HashSet::new();
	for token in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
		out.insert(match token {
			"library" => Section::Library,
			"categories" => Section::Categories,
			"progress" => Section::Progress,
			"settings" => Section::Settings,
			"sourceSettings" => Section::SourceSettings,
			other => return Err(ApiError::bad_request(format!("invalid section: {other}"))),
		});
	}
	Ok(out)
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Restored {
	library: i64,
	categories: i64,
	progress: i64,
	settings: i64,
	source_settings: i64,
}

static UPLOAD_NONCE: AtomicU64 = AtomicU64::new(0);

/// Removes the spooled upload on every exit path, including validation errors and cancellation
struct TempUpload(PathBuf);

impl TempUpload {
	fn path(&self) -> &Path {
		&self.0
	}
}

impl Drop for TempUpload {
	fn drop(&mut self) {
		let _ = std::fs::remove_file(&self.0);
	}
}

async fn spool_upload(config_dir: &Path, body: Body) -> ApiResult<TempUpload> {
	tokio::fs::create_dir_all(config_dir)
		.await
		.map_err(|e| ApiError::internal(format!("create config dir: {e}")))?;
	let path = config_dir.join(format!(
		".backup-upload-{}-{}.tmp",
		std::process::id(),
		UPLOAD_NONCE.fetch_add(1, Ordering::Relaxed)
	));
	let file = tokio::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(&path)
		.await
		.map_err(|e| ApiError::internal(format!("create upload spool: {e}")))?;
	let guard = TempUpload(path);
	let mut writer = tokio::io::BufWriter::new(file);
	let mut stream = body.into_data_stream();
	let mut total = 0usize;
	while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
		let chunk = chunk.map_err(|e| ApiError::bad_request(format!("read upload: {e}")))?;
		total += chunk.len();
		if total > BODY_MAX {
			return Err(ApiError::payload_too_large(format!(
				"backup exceeds the {BODY_MAX} byte upload limit"
			)));
		}
		writer
			.write_all(&chunk)
			.await
			.map_err(|e| ApiError::internal(format!("spool upload: {e}")))?;
	}
	writer
		.flush()
		.await
		.map_err(|e| ApiError::internal(format!("spool upload: {e}")))?;
	Ok(guard)
}

pub async fn import_backup(
	State(state): State<Arc<AppState>>,
	Query(query): Query<ImportQuery>,
	headers: HeaderMap,
	body: Body,
) -> ApiResult<Json<Value>> {
	if let Some(len) = headers
		.get(header::CONTENT_LENGTH)
		.and_then(|v| v.to_str().ok())
		.and_then(|v| v.parse::<u64>().ok())
		&& len > BODY_MAX as u64
	{
		return Err(ApiError::payload_too_large(format!(
			"backup exceeds the {BODY_MAX} byte upload limit"
		)));
	}
	// Reject an unknown section before accepting any upload bytes
	let sections = parse_sections(query.sections.as_deref())?;
	// Spool the upload first so a slow client never holds SQLite's write lock during the transfer
	let upload = spool_upload(&state.config.config_dir, body).await?;
	let result = import_backup_file(&state, &sections, query.dry_run, upload.path()).await?;
	Ok(Json(result))
}

/// Buffered entry point for callers that already hold a plain JSON document in memory
pub async fn import_backup_doc(state: &AppState, sections_query: Option<&str>, body: &[u8]) -> ApiResult<Value> {
	let sections = parse_sections(sections_query)?;
	import_backup_bytes(state, &sections, false, body).await
}

/// Sniffs the container by magic bytes: `1f 8b` is streamed gzip, anything else is a legacy plain JSON document
async fn import_backup_file(
	state: &AppState,
	sections: &HashSet<Section>,
	dry_run: bool,
	path: &Path,
) -> ApiResult<Value> {
	let file = match tokio::fs::File::open(path).await {
		Ok(file) => file.into_std().await,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
			return Err(ApiError::not_found("backup not found"));
		}
		Err(e) => return Err(ApiError::internal(format!("read backup: {e}"))),
	};
	let mut reader = std::io::BufReader::new(file);
	let is_gzip = reader
		.fill_buf()
		.map(|buf| buf.starts_with(&[0x1f, 0x8b]))
		.unwrap_or(false);
	if is_gzip {
		import_backup_gzip(state, sections, dry_run, reader).await
	} else {
		// Keep the bytes already buffered by fill_buf rather than seeking or reopening
		let bytes = tokio::task::spawn_blocking(move || {
			let mut bytes = Vec::new();
			reader.read_to_end(&mut bytes)?;
			Ok::<_, std::io::Error>(bytes)
		})
		.await
		.map_err(|e| ApiError::internal(format!("read backup join: {e}")))?
		.map_err(|e| ApiError::internal(format!("read backup: {e}")))?;
		import_backup_bytes(state, sections, dry_run, &bytes).await
	}
}

fn check_backup_version(raw: &Value) -> ApiResult<()> {
	let version = raw.get("version").and_then(Value::as_i64);
	if version != Some(BACKUP_VERSION) {
		let message = match version {
			Some(v) => format!("unsupported backup version: {v}"),
			None => "missing backup version".to_string(),
		};
		return Err(ApiError::bad_request(message));
	}
	Ok(())
}

/// Legacy plain-JSON import: keeps the buffered v1 document reader (and its arbitrary field order)
async fn import_backup_bytes(
	state: &AppState,
	sections: &HashSet<Section>,
	dry_run: bool,
	body: &[u8],
) -> ApiResult<Value> {
	let user_id = crate::USER_ID;
	let raw: Value = serde_json::from_slice(body)
		.map_err(|e| ApiError::bad_request(format!("invalid backup document: {e}")))?;
	check_backup_version(&raw)?;
	let doc: BackupDoc = serde_json::from_value(raw)
		.map_err(|e| ApiError::bad_request(format!("invalid backup document: {e}")))?;

	let mut restored = Restored::default();
	let mut warnings: Vec<String> = Vec::new();
	let mut touched_sources: HashSet<i64> = HashSet::new();
	{
		let mut tx = crate::db::begin_write(&state.pool).await?;
		if sections.contains(&Section::Library) {
			for entry in &doc.library {
				restore_manga(&mut tx, user_id, entry, &mut restored, &mut warnings).await?;
			}
		}
		if sections.contains(&Section::Categories) {
			restore_categories(&mut tx, user_id, &doc, &mut restored, &mut warnings).await?;
		}
		if sections.contains(&Section::Progress) {
			for entry in &doc.progress {
				restore_progress_entry(&mut tx, user_id, entry, &mut restored, &mut warnings).await?;
			}
		}
		if sections.contains(&Section::Settings) {
			for (key, value) in &doc.settings {
				restore_setting(&mut tx, key, value, &mut restored).await?;
			}
		}
		if sections.contains(&Section::SourceSettings) {
			for (source_key, values) in &doc.source_settings {
				restore_source_setting_group(
					&mut tx,
					source_key,
					values,
					&mut restored,
					&mut warnings,
					&mut touched_sources,
				)
				.await?;
			}
		}
		// Must run after settings restore so an include-only category overrides auto_download_new_chapters = true
		if sections.contains(&Section::Categories) {
			disable_auto_download_for_include_only(
				&mut tx,
				doc.categories.iter().any(|c| c.include_in_download == 1),
			)
			.await?;
		}
		if dry_run {
			tx.rollback().await?;
		} else {
			tx.commit().await?;
		}
	}
	if !dry_run {
		after_import_commit(state, touched_sources).await;
	}
	Ok(backup_report(&restored, warnings, doc.created_at, dry_run))
}

/// Streaming gzip import: a blocking thread gunzips and deserializes one record at a time into a
/// bounded channel while the async side applies each record inside one write transaction.
async fn import_backup_gzip(
	state: &AppState,
	sections: &HashSet<Section>,
	dry_run: bool,
	reader: std::io::BufReader<std::fs::File>,
) -> ApiResult<Value> {
	let user_id = crate::USER_ID;
	let (item_tx, mut item_rx) = tokio::sync::mpsc::channel::<stream::BackupItem>(16);
	let limit_hit = Arc::new(AtomicBool::new(false));
	let parser_limit = Arc::clone(&limit_hit);
	let parser =
		tokio::task::spawn_blocking(move || stream::parse_gzip_backup(reader, item_tx, parser_limit));

	let mut restored = Restored::default();
	let mut warnings: Vec<String> = Vec::new();
	let mut touched_sources: HashSet<i64> = HashSet::new();
	let mut migrated_update: Vec<i64> = Vec::new();
	let mut migrated_download: Vec<i64> = Vec::new();
	let mut has_include_only_download = false;
	let mut tx = crate::db::begin_write(&state.pool).await?;

	while let Some(item) = item_rx.recv().await {
		let step: ApiResult<()> = async {
			match item {
				stream::BackupItem::Manga(entry) => {
					if sections.contains(&Section::Library) {
						restore_manga(&mut tx, user_id, &entry, &mut restored, &mut warnings).await?;
					}
				}
				stream::BackupItem::Category(category) => {
					if sections.contains(&Section::Categories) {
						if category.include_in_download == 1 {
							has_include_only_download = true;
						}
						restore_category(
							&mut tx,
							user_id,
							&category,
							&mut migrated_update,
							&mut migrated_download,
							&mut restored,
							&mut warnings,
						)
						.await?;
					}
				}
				stream::BackupItem::Progress(entry) => {
					if sections.contains(&Section::Progress) {
						restore_progress_entry(&mut tx, user_id, &entry, &mut restored, &mut warnings).await?;
					}
				}
				stream::BackupItem::Setting(key, value) => {
					if sections.contains(&Section::Settings) {
						restore_setting(&mut tx, &key, &value, &mut restored).await?;
					}
				}
				stream::BackupItem::SourceSettings(source_key, values) => {
					if sections.contains(&Section::SourceSettings) {
						restore_source_setting_group(
							&mut tx,
							&source_key,
							&values,
							&mut restored,
							&mut warnings,
							&mut touched_sources,
						)
						.await?;
					}
				}
			}
			Ok(())
		}
		.await;
		if let Err(e) = step {
			// Closing the receiver stops the parser's blocking_send so it unwinds without reading the rest
			drop(item_rx);
			let _ = parser.await;
			return Err(e);
		}
	}

	let created_at = match parser.await {
		Ok(Ok(created_at)) => created_at,
		Ok(Err(e)) => return Err(e),
		Err(e) => return Err(ApiError::internal(format!("backup parser join: {e}"))),
	};
	if sections.contains(&Section::Categories) {
		finish_categories(&mut tx, migrated_update, migrated_download).await?;
		disable_auto_download_for_include_only(&mut tx, has_include_only_download).await?;
	}
	if dry_run {
		tx.rollback().await?;
	} else {
		tx.commit().await?;
		after_import_commit(state, touched_sources).await;
	}
	Ok(backup_report(&restored, warnings, created_at, dry_run))
}

async fn disable_auto_download_for_include_only(
	tx: &mut Transaction<'_, Sqlite>,
	has_include_only: bool,
) -> ApiResult<()> {
	if has_include_only {
		// Include-only categories have no exclusion-list equivalent, so automatic downloads must stay conservative.
		crate::settings::AUTO_DOWNLOAD_NEW_CHAPTERS.set(&mut **tx, &false).await?;
	}
	Ok(())
}

async fn after_import_commit(state: &AppState, touched_sources: HashSet<i64>) {
	// Source settings may have changed credentials, so hot-restart running instances; a failure does not roll back (the import is committed; the restart waits for the next lazy load)
	for id in touched_sources {
		if let Err(e) = crate::api::restart_if_loaded(state, id).await {
			tracing::warn!(source_id = id, "restart after backup import failed: {}", e.message());
		}
	}
	// Restored local instance settings (roots/oneshots/exclusions) may no longer match the index: converge
	// with a rescan rather than leaving the old rows authoritative
	if let Err(e) = crate::internal::local::scan::enqueue_scan(state, None, crate::task::PRIORITY_MANUAL, true).await {
		tracing::warn!("enqueue rescan after backup import failed: {}", e.message());
	}
}

fn backup_report(restored: &Restored, warnings: Vec<String>, created_at: i64, dry_run: bool) -> Value {
	json!({
		"version": BACKUP_VERSION,
		"createdAt": created_at,
		"dryRun": dry_run,
		"restored": restored,
		"warnings": warnings,
	})
}

async fn source_id_by_key(tx: &mut Transaction<'_, Sqlite>, key: &str) -> ApiResult<Option<i64>> {
	let row: Option<(i64,)> = sqlx::query_as("SELECT id FROM source WHERE key = ?")
		.bind(key)
		.fetch_optional(&mut **tx)
		.await?;
	Ok(row.map(|(id,)| id))
}

async fn restore_manga(
	tx: &mut Transaction<'_, Sqlite>,
	user_id: i64,
	entry: &BackupManga,
	restored: &mut Restored,
	warnings: &mut Vec<String>,
) -> ApiResult<()> {
	if entry.source_key.is_empty() || entry.key.is_empty() {
		return Err(ApiError::bad_request(
			"backup library entry must have non-empty sourceKey and key",
		));
	}
	let Some(source_id) = source_id_by_key(tx, &entry.source_key).await? else {
		warnings.push(format!(
			"source not installed: {}; skipped manga {}",
			entry.source_key, entry.key
		));
		return Ok(());
	};
	let locks = entry.metadata_locks.as_ref().map(crate::metadata::serialize_locks);
	crate::store::manga::upsert_from_backup(
		tx,
		source_id,
		&entry.key,
		&crate::store::manga::MangaFields {
			title: &entry.title,
			authors: &serde_json::to_string(&entry.authors)?,
			artists: &serde_json::to_string(&entry.artists)?,
			description: entry.description.as_deref(),
			tags: &serde_json::to_string(&entry.tags)?,
			status: entry.status,
			content_rating: entry.content_rating,
			viewer: entry.viewer,
			cover_url: entry.cover_url.as_deref(),
			url: entry.url.as_deref(),
			initialized: entry.initialized,
			update_strategy: entry.update_strategy,
		},
		locks.as_deref(),
	)
	.await?;
	let (manga_id,): (i64,) =
		sqlx::query_as("SELECT id FROM manga WHERE source_id = ? AND key = ?")
			.bind(source_id)
			.bind(&entry.key)
			.fetch_one(&mut **tx)
			.await?;
	crate::store::library::upsert(
		tx,
		&crate::store::library::LibraryEntry {
			manga_id,
			user_id,
			in_library: entry.in_library,
			in_library_at: entry.in_library_at,
			viewer_flags: entry.viewer_flags,
			incognito: entry.incognito,
			sort_key: &entry.sort_key,
		},
	)
	.await?;
	restored.library += 1;
	Ok(())
}

fn check_include_in(category: &str, field: &str, value: i64) -> ApiResult<i64> {
	match value {
		v @ 0..=2 => Ok(v),
		v => Err(ApiError::bad_request(format!(
			"backup category {category} {field} must be 0, 1 or 2, got {v}"
		))),
	}
}

async fn merge_excluded_categories(
	tx: &mut Transaction<'_, Sqlite>,
	setting: crate::settings::Key<Vec<i64>>,
	migrated: Vec<i64>,
) -> ApiResult<()> {
	if migrated.is_empty() {
		return Ok(());
	}
	let mut existing = setting.get(&mut **tx).await?.unwrap_or_default();
	for id in migrated {
		if !existing.contains(&id) {
			existing.push(id);
		}
	}
	setting.set(&mut **tx, &existing).await
}

async fn restore_category(
	tx: &mut Transaction<'_, Sqlite>,
	user_id: i64,
	category: &BackupCategory,
	migrated_update: &mut Vec<i64>,
	migrated_download: &mut Vec<i64>,
	restored: &mut Restored,
	warnings: &mut Vec<String>,
) -> ApiResult<()> {
	if category.name.trim().is_empty() {
		return Err(ApiError::bad_request("backup category name must not be empty"));
	}
	check_include_in(&category.name, "includeInUpdate", category.include_in_update)?;
	check_include_in(&category.name, "includeInDownload", category.include_in_download)?;
	let existing: Option<(i64,)> =
		sqlx::query_as("SELECT id FROM category WHERE user_id = ? AND name = ?")
			.bind(user_id)
			.bind(&category.name)
			.fetch_optional(&mut **tx)
			.await?;
	let category_id = match existing {
		Some((id,)) => {
			crate::store::category::set_placement(tx, id, category.sort_order, category.is_default).await?;
			id
		}
		None => {
			crate::store::category::create(tx, user_id, &category.name, category.sort_order, category.is_default).await?
		}
	};
	if category.include_in_update == 2 {
		migrated_update.push(category_id);
	}
	if category.include_in_download == 2 {
		migrated_download.push(category_id);
	}
	for member in &category.manga {
		let Some(source_id) = source_id_by_key(tx, &member.source_key).await? else {
			warnings.push(format!(
				"source not installed: {}; skipped category {} membership for manga {}",
				member.source_key, category.name, member.manga_key
			));
			continue;
		};
		let manga: Option<(i64,)> =
			sqlx::query_as("SELECT id FROM manga WHERE source_id = ? AND key = ?")
				.bind(source_id)
				.bind(&member.manga_key)
				.fetch_optional(&mut **tx)
				.await?;
		let Some((manga_id,)) = manga else {
			warnings.push(format!(
				"manga not found: {}/{}; skipped category {} membership",
				member.source_key, member.manga_key, category.name
			));
			continue;
		};
		crate::store::category::add_manga(tx, category_id, manga_id, user_id).await?;
	}
	restored.categories += 1;
	Ok(())
}

async fn finish_categories(
	tx: &mut Transaction<'_, Sqlite>,
	migrated_update: Vec<i64>,
	migrated_download: Vec<i64>,
) -> ApiResult<()> {
	merge_excluded_categories(
		tx,
		crate::settings::EXCLUDED_UPDATE_CATEGORIES,
		migrated_update,
	)
	.await?;
	merge_excluded_categories(
		tx,
		crate::settings::EXCLUDED_DOWNLOAD_CATEGORIES,
		migrated_download,
	)
	.await?;
	Ok(())
}

async fn restore_categories(
	tx: &mut Transaction<'_, Sqlite>,
	user_id: i64,
	doc: &BackupDoc,
	restored: &mut Restored,
	warnings: &mut Vec<String>,
) -> ApiResult<()> {
	let mut migrated_update: Vec<i64> = Vec::new();
	let mut migrated_download: Vec<i64> = Vec::new();
	for category in &doc.categories {
		restore_category(
			tx,
			user_id,
			category,
			&mut migrated_update,
			&mut migrated_download,
			restored,
			warnings,
		)
		.await?;
	}
	finish_categories(tx, migrated_update, migrated_download).await
}

async fn restore_progress_entry(
	tx: &mut Transaction<'_, Sqlite>,
	user_id: i64,
	entry: &BackupProgress,
	restored: &mut Restored,
	warnings: &mut Vec<String>,
) -> ApiResult<()> {
	if entry.source_key.is_empty() || entry.manga_key.is_empty() || entry.chapter.key.is_empty() {
		return Err(ApiError::bad_request(
			"backup progress entry must have non-empty sourceKey, mangaKey and chapter.key",
		));
	}
	let Some(source_id) = source_id_by_key(tx, &entry.source_key).await? else {
		warnings.push(format!(
			"source not installed: {}; skipped progress for manga {}",
			entry.source_key, entry.manga_key
		));
		return Ok(());
	};
	let manga: Option<(i64,)> =
		sqlx::query_as("SELECT id FROM manga WHERE source_id = ? AND key = ?")
			.bind(source_id)
			.bind(&entry.manga_key)
			.fetch_optional(&mut **tx)
			.await?;
	let Some((manga_id,)) = manga else {
		warnings.push(format!(
			"manga not found: {}/{}; skipped progress for chapter {}",
			entry.source_key, entry.manga_key, entry.chapter.key
		));
		return Ok(());
	};
	// fetched_at = 0 marks a row created by the backup, to be overwritten by the source refresh; existing chapters keep their newer metadata
	crate::store::chapter::insert_from_backup(
		tx,
		manga_id,
		&crate::store::chapter::ChapterFields {
			key: &entry.chapter.key,
			title: entry.chapter.title.as_deref(),
			number: entry.chapter.number,
			volume: entry.chapter.volume,
			scanlators: &serde_json::to_string(&entry.chapter.scanlators)?,
			language: entry.chapter.language.as_deref(),
			thumbnail: entry.chapter.thumbnail.as_deref(),
			url: entry.chapter.url.as_deref(),
			date_uploaded: entry.chapter.date_uploaded,
			source_order: entry.chapter.source_order,
			page_count: entry.chapter.page_count,
			locked: false,
		},
	)
	.await?;
	let (chapter_id,): (i64,) =
		sqlx::query_as("SELECT id FROM chapter WHERE manga_id = ? AND key = ?")
			.bind(manga_id)
			.bind(&entry.chapter.key)
			.fetch_one(&mut **tx)
			.await?;
	crate::store::progress::set(
		tx,
		chapter_id,
		user_id,
		&crate::model::ChapterProgress {
			last_page_read: entry.last_page_read,
			is_read: entry.is_read,
			is_bookmarked: entry.is_bookmarked,
			last_read_at: entry.last_read_at,
		},
	)
	.await?;
	restored.progress += 1;
	Ok(())
}

async fn restore_setting(
	tx: &mut Transaction<'_, Sqlite>,
	key: &str,
	value: &Value,
	restored: &mut Restored,
) -> ApiResult<()> {
	// Literal user.* keys are rejected (same rule as /settings PUT)
	// Instance-owned values must not overwrite the target; category restoration handles raw exclusion ids separately.
	if key.starts_with("user.") || crate::settings::omitted_from_backup(key) {
		return Ok(());
	}
	crate::settings::write_value(&mut **tx, key, value).await?;
	restored.settings += 1;
	Ok(())
}

async fn restore_source_setting_group(
	tx: &mut Transaction<'_, Sqlite>,
	source_key: &str,
	values: &BTreeMap<String, Value>,
	restored: &mut Restored,
	warnings: &mut Vec<String>,
	touched_sources: &mut HashSet<i64>,
) -> ApiResult<()> {
	let Some(source_id) = source_id_by_key(tx, source_key).await? else {
		warnings.push(format!(
			"source not installed: {source_key}; skipped {} source settings",
			values.len()
		));
		return Ok(());
	};
	for (key, value) in values {
		let encoded = serde_json::to_string(&json_to_default_value(value))?;
		sqlx::query(
			"INSERT INTO source_setting (source_id, key, value) VALUES (?, ?, ?)
			 ON CONFLICT (source_id, key) DO UPDATE SET value = excluded.value",
		)
		.bind(source_id)
		.bind(key)
		.bind(encoded)
		.execute(&mut **tx)
		.await?;
		restored.source_settings += 1;
	}
	touched_sources.insert(source_id);
	Ok(())
}
