//! Scheduled automatic backups: writes on the backup.* setting cadence, prunes by retention count, catches up overdue runs at startup.
//! The document is streamed as gzip-compressed BackupDoc v1 (.json.gz) by api::backup::write_backup_gzip, the same format GET /api/v1/backups/document serves.

use crate::api::backup::write_backup_gzip;
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use crate::model::unix_now;
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Wake granularity of the due check; intervals are in hours, so minute-level drift is imperceptible
const CHECK_INTERVAL: Duration = Duration::from_secs(60);

pub struct BackupScheduler {
	pool: SqlitePool,
	config: Config,
	tick: Duration,
}

impl BackupScheduler {
	pub fn new(pool: SqlitePool, config: Config) -> Arc<Self> {
		Self::with_tick_interval(pool, config, CHECK_INTERVAL)
	}

	/// Tests inject a short tick to drive run(); production uses new's default granularity
	pub fn with_tick_interval(pool: SqlitePool, config: Config, tick: Duration) -> Arc<Self> {
		Arc::new(Self { pool, config, tick })
	}

	pub async fn run(self: Arc<Self>) {
		let mut ticker = tokio::time::interval(self.tick);
		loop {
			// interval's first tick completes immediately, so the startup overdue check is the first iteration;
			// settings are re-read every round, so runtime config changes take effect next cycle
			ticker.tick().await;
			if let Err(e) = self.run_if_due().await {
				tracing::warn!("scheduled backup failed: {e:?}");
			}
		}
	}

	/// Runs only when due: enabled and (never backed up or a full interval has passed since last_run)
	pub async fn run_if_due(&self) -> ApiResult<bool> {
		let settings = BackupSettings::load(&self.pool, &self.config).await?;
		if !settings.enabled {
			return Ok(false);
		}
		let due = match last_run(&self.pool).await? {
			None => true,
			Some(at) => unix_now() - at >= (settings.interval_hours * 3600) as i64,
		};
		if !due {
			return Ok(false);
		}
		self.write_backup(&settings).await?;
		Ok(true)
	}

	/// Unconditionally produces one backup and prunes (manual trigger and tests; last_run is updated too)
	pub async fn run_once(&self) -> ApiResult<PathBuf> {
		let settings = BackupSettings::load(&self.pool, &self.config).await?;
		self.write_backup(&settings).await
	}

	async fn write_backup(&self, settings: &BackupSettings) -> ApiResult<PathBuf> {
		tokio::fs::create_dir_all(&settings.dir)
			.await
			.map_err(|e| ApiError::internal(format!("create backup dir: {e}")))?;
		let name = format!(
			"sumidoku-backup-{}.json.gz",
			chrono::Utc::now().format("%Y%m%d-%H%M%S")
		);
		let path = settings.dir.join(&name);
		// Write a temp file then rename: a crash midway must not leave a half-written .json.gz the list would treat as restorable
		let tmp = settings.dir.join(format!("{name}.tmp"));
		let written = async {
			let file = tokio::fs::File::create(&tmp)
				.await
				.map_err(|e| ApiError::internal(format!("write backup: {e}")))?;
			write_backup_gzip(&self.pool, file).await
		}
		.await;
		let bytes = match written {
			Ok(bytes) => bytes,
			Err(e) => {
				let _ = tokio::fs::remove_file(&tmp).await;
				return Err(e);
			}
		};
		tokio::fs::rename(&tmp, &path)
			.await
			.map_err(|e| ApiError::internal(format!("rename backup: {e}")))?;
		set_last_run(&self.pool, unix_now()).await?;
		// A prune failure must not sink this backup; retry next cycle
		let pruned = match prune(&settings.dir, settings.retention_count).await {
			Ok(pruned) => pruned,
			Err(e) => {
				tracing::warn!("backup prune failed: {e:?}");
				0
			}
		};
		tracing::info!(path = %path.display(), bytes, pruned, "backup written");
		Ok(path)
	}
}

struct BackupSettings {
	enabled: bool,
	interval_hours: u64,
	retention_count: u32,
	dir: PathBuf,
}

impl BackupSettings {
	/// env (config layer) first, then the setting table, then built-in defaults
	async fn load(pool: &SqlitePool, config: &Config) -> ApiResult<Self> {
		let enabled = match config.backup_enabled {
			Some(v) => v,
			None => crate::settings::BACKUP_ENABLED.get(pool).await?.unwrap_or(false),
		};
		let interval_hours = match config.backup_interval_hours {
			Some(v) => v,
			None => crate::settings::BACKUP_INTERVAL_HOURS.get(pool).await?.unwrap_or(24),
		};
		let retention_count = match config.backup_retention_count {
			Some(v) => v,
			None => crate::settings::BACKUP_RETENTION_COUNT
				.get(pool)
				.await?
				.map(|v| u32::try_from(v).unwrap_or(u32::MAX))
				.unwrap_or(10),
		};
		Ok(Self {
			enabled,
			// 0 would judge every check overdue, writing one backup per minute; the cap prevents u64 multiply overflow
			interval_hours: interval_hours.clamp(1, 8760),
			retention_count,
			dir: backups_dir(pool, config).await?,
		})
	}
}

async fn last_run(pool: &SqlitePool) -> ApiResult<Option<i64>> {
	crate::server_state::time(pool, crate::server_state::BACKUP_LAST_RUN).await
}

async fn set_last_run(pool: &SqlitePool, at: i64) -> ApiResult<()> {
	crate::server_state::set_time(pool, crate::server_state::BACKUP_LAST_RUN, at).await
}

/// Backup destination: env (config.backup_dir) > setting backup.dir > default <config_dir>/backups
pub async fn backups_dir(pool: &SqlitePool, config: &Config) -> ApiResult<PathBuf> {
	if let Some(dir) = &config.backup_dir {
		return Ok(dir.clone());
	}
	if let Some(dir) = crate::settings::BACKUP_DIR.get(pool).await?
		&& !dir.trim().is_empty()
	{
		return Ok(PathBuf::from(dir));
	}
	Ok(config.default_backups_dir())
}

/// Accepts sumidoku-backup-<yyyymmdd>-<HHMMSS>.json.gz and legacy .json (UTC); returns the timestamp from the file name.
/// The restore endpoint uses it as a file-name whitelist: the pattern anchors both ends, so ".." can never match
pub fn parse_backup_name(name: &str) -> Option<i64> {
	let rest = name.strip_prefix("sumidoku-backup-")?;
	let stamp = rest
		.strip_suffix(".json.gz")
		.or_else(|| rest.strip_suffix(".json"))?;
	let dt = chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S").ok()?;
	Some(dt.and_utc().timestamp())
}

#[derive(Debug)]
pub struct BackupFileInfo {
	pub name: String,
	pub size: u64,
	pub created_at: i64,
}

/// Backups in the directory matching the naming format, newest first; a missing directory reads as an empty list
pub async fn list_backup_files(dir: &Path) -> ApiResult<Vec<BackupFileInfo>> {
	let mut read_dir = match tokio::fs::read_dir(dir).await {
		Ok(read_dir) => read_dir,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
		Err(e) => return Err(ApiError::internal(format!("read backup dir: {e}"))),
	};
	let mut out = Vec::new();
	while let Some(entry) = read_dir
		.next_entry()
		.await
		.map_err(|e| ApiError::internal(format!("read backup dir: {e}")))?
	{
		let name = entry.file_name();
		let Some(name) = name.to_str() else { continue };
		let Some(created_at) = parse_backup_name(name) else {
			continue;
		};
		let size = entry.metadata().await.map(|m| m.len()).unwrap_or(0);
		out.push(BackupFileInfo {
			name: name.to_string(),
			size,
			created_at,
		});
	}
	// Timestamp prefix orders both .json.gz and legacy .json by time; the name breaks same-second ties deterministically
	out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.name.cmp(&a.name)));
	Ok(out)
}

/// Keeps the newest max(keep, 1) files and deletes older ones: the newest is never deleted, even with keep=0.
/// A single delete failure is only logged, not fatal; returns the number deleted
pub async fn prune(dir: &Path, keep: u32) -> ApiResult<usize> {
	let files = list_backup_files(dir).await?;
	let keep = (keep as usize).max(1);
	let mut removed = 0;
	for file in files.into_iter().skip(keep) {
		match tokio::fs::remove_file(dir.join(&file.name)).await {
			Ok(()) => removed += 1,
			Err(e) => tracing::warn!(file = file.name, "backup prune remove failed: {e}"),
		}
	}
	Ok(removed)
}
