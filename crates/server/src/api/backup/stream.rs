//! Streaming `.json.gz` codec for BackupDoc v1: the JSON schema is unchanged, wrapped in gzip.
//! Export pulls one row at a time from a consistent SQLite read snapshot through an async gzip
//! encoder; import decompresses and parses on a blocking thread, handing one record at a time to
//! the async transaction over a bounded channel so peak memory stays independent of library size.

use super::{
	BACKUP_VERSION, BackupCategory, BackupChapter, BackupManga, BackupMangaRef, BackupProgress,
	BackupSource,
};
use crate::error::{ApiError, ApiResult};
use crate::model::{default_value_to_json, unix_now};
use crate::source::repo;
use aidoku_wasm::DefaultValue;
use async_compression::tokio::write::GzipEncoder;
use futures_util::TryStreamExt;
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer as _, Serialize};
use serde_json::Value;
use sqlx::{SqlitePool, types::Json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::{self, BufReader, Read};
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

/// Cap on the decompressed JSON stream, guarding against gzip bombs while allowing large libraries
/// (the compressed upload itself is capped separately at `BODY_MAX`).
pub const DECOMPRESSED_MAX: u64 = 512 * 1024 * 1024;

#[derive(Debug, sqlx::FromRow)]
struct ExportMangaRow {
	source_key: String,
	key: String,
	title: String,
	authors: Json<Vec<String>>,
	artists: Json<Vec<String>>,
	description: Option<String>,
	tags: Json<Vec<String>>,
	status: i64,
	content_rating: i64,
	viewer: i64,
	cover_url: Option<String>,
	url: Option<String>,
	initialized: bool,
	update_strategy: i64,
	metadata_locks: String,
	in_library: bool,
	in_library_at: Option<i64>,
	viewer_flags: i64,
	incognito: bool,
	sort_key: String,
}

#[derive(Debug, sqlx::FromRow)]
struct ExportProgressRow {
	source_key: String,
	manga_key: String,
	key: String,
	title: Option<String>,
	number: Option<f64>,
	volume: Option<f64>,
	scanlators: Json<Vec<String>>,
	language: Option<String>,
	thumbnail: Option<String>,
	url: Option<String>,
	date_uploaded: Option<i64>,
	source_order: i64,
	page_count: i64,
	last_page_read: i64,
	is_read: bool,
	is_bookmarked: bool,
	last_read_at: Option<i64>,
}

#[derive(Debug)]
struct CountingWriter<W> {
	inner: W,
	written: u64,
}

impl<W> CountingWriter<W> {
	fn new(inner: W) -> Self {
		Self { inner, written: 0 }
	}

	fn count(&self) -> u64 {
		self.written
	}
}

impl<W: AsyncWrite + Unpin> AsyncWrite for CountingWriter<W> {
	fn poll_write(
		mut self: Pin<&mut Self>,
		cx: &mut Context<'_>,
		buf: &[u8],
	) -> Poll<io::Result<usize>> {
		match Pin::new(&mut self.inner).poll_write(cx, buf) {
			Poll::Ready(Ok(n)) => {
				self.written += n as u64;
				Poll::Ready(Ok(n))
			}
			other => other,
		}
	}

	fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
		Pin::new(&mut self.inner).poll_flush(cx)
	}

	fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
		Pin::new(&mut self.inner).poll_shutdown(cx)
	}
}

async fn write_raw<W: AsyncWrite + Unpin>(out: &mut W, bytes: &[u8]) -> ApiResult<()> {
	out.write_all(bytes)
		.await
		.map_err(|e| ApiError::internal(format!("write backup: {e}")))?;
	Ok(())
}

async fn write_json<W: AsyncWrite + Unpin, T: Serialize + ?Sized>(out: &mut W, value: &T) -> ApiResult<()> {
	// One record at a time: the buffer holds a single row, never a whole section
	let mut buf = Vec::with_capacity(512);
	serde_json::to_writer(&mut buf, value)?;
	write_raw(out, &buf).await
}

async fn write_array_item<W: AsyncWrite + Unpin, T: Serialize + ?Sized>(
	out: &mut W,
	item: &T,
	first: &mut bool,
) -> ApiResult<()> {
	if !*first {
		write_raw(out, b",").await?;
	}
	*first = false;
	write_json(out, item).await
}

/// Streams a complete BackupDoc v1 as gzip into `writer` and returns the compressed byte count.
/// All sections are read inside one deferred transaction so concurrent writes cannot mix snapshots.
pub async fn write_backup_gzip<W: AsyncWrite + Unpin>(pool: &SqlitePool, writer: W) -> ApiResult<u64> {
	let user_id = crate::USER_ID;
	// Pool-level lookups run before the snapshot transaction so a single-connection pool never
	// waits on a second connection while the transaction holds its only handle.
	let repos = repo::list_repos(pool).await?;
	let mut repo_of: HashMap<String, String> = HashMap::new();
	for row in &repos {
		for entry in repo::cached_entries(row) {
			repo_of.entry(entry.key).or_insert_with(|| row.url.clone());
		}
	}
	let excluded_update_categories: HashSet<i64> = crate::update::LibraryUpdateSettings::load(pool, 0)
		.await?
		.excluded_update_categories
		.into_iter()
		.collect();
	let excluded_download_categories: HashSet<i64> = crate::settings::EXCLUDED_DOWNLOAD_CATEGORIES
		.get(pool)
		.await?
		.unwrap_or_default()
		.into_iter()
		.collect();

	let mut tx = pool.begin().await?;
	let mut out = GzipEncoder::new(CountingWriter::new(writer));
	write_raw(
		&mut out,
		format!(r#"{{"version":{BACKUP_VERSION},"createdAt":{},"sources":["#, unix_now()).as_bytes(),
	)
	.await?;

	let mut source_rows =
		sqlx::query_as::<_, (String, String, i64)>("SELECT key, name, version FROM source ORDER BY id")
			.fetch(&mut *tx);
	let mut first = true;
	while let Some((key, name, version)) = source_rows.try_next().await? {
		let item = BackupSource {
			repo_url: repo_of.get(&key).cloned(),
			key,
			name,
			version,
		};
		write_array_item(&mut out, &item, &mut first).await?;
	}
	drop(source_rows);

	write_raw(&mut out, br#"],"library":["#).await?;
	let mut manga_rows = sqlx::query_as::<_, ExportMangaRow>(
		"SELECT s.key AS source_key, m.key, m.title, m.authors, m.artists, m.description, m.tags,
		 m.status, m.content_rating, m.viewer, m.cover_url, m.url, m.initialized, m.update_strategy,
		 m.metadata_locks,
		 mu.in_library, mu.in_library_at, mu.viewer_flags, mu.incognito, mu.sort_key
		 FROM manga m
		 JOIN source s ON s.id = m.source_id
		 JOIN manga_user mu ON mu.manga_id = m.id AND mu.user_id = ?
		 ORDER BY m.id",
	)
	.bind(user_id)
	.fetch(&mut *tx);
	first = true;
	while let Some(row) = manga_rows.try_next().await? {
		let locks = crate::metadata::parse_locks(&row.metadata_locks);
		let item = BackupManga {
			source_key: row.source_key,
			key: row.key,
			title: row.title,
			authors: row.authors.0,
			artists: row.artists.0,
			description: row.description,
			tags: row.tags.0,
			status: row.status,
			content_rating: row.content_rating,
			viewer: row.viewer,
			cover_url: row.cover_url,
			url: row.url,
			initialized: row.initialized,
			update_strategy: row.update_strategy,
			metadata_locks: (!locks.is_empty()).then_some(locks),
			in_library: row.in_library,
			in_library_at: row.in_library_at,
			viewer_flags: row.viewer_flags,
			incognito: row.incognito,
			sort_key: row.sort_key,
		};
		write_array_item(&mut out, &item, &mut first).await?;
	}
	drop(manga_rows);

	// One flat join in category order lets both the category list and each member list stream
	// without buffering a category's membership in memory.
	write_raw(&mut out, br#"],"categories":["#).await?;
	let mut category_rows = sqlx::query_as::<
		_,
		(i64, String, i64, bool, Option<String>, Option<String>),
	>(
		"SELECT c.id, c.name, c.sort_order, c.is_default, s.key, m.key
		 FROM category c
		 LEFT JOIN category_manga cm ON cm.category_id = c.id AND cm.user_id = c.user_id
		 LEFT JOIN manga m ON m.id = cm.manga_id
		 LEFT JOIN source s ON s.id = m.source_id
		 WHERE c.user_id = ?
		 ORDER BY c.sort_order, c.id, m.id",
	)
	.bind(user_id)
	.fetch(&mut *tx);
	let mut open_category: Option<i64> = None;
	first = true;
	let mut first_member = true;
	while let Some((id, name, sort_order, is_default, source_key, manga_key)) = category_rows.try_next().await? {
		if open_category != Some(id) {
			if open_category.is_some() {
				write_raw(&mut out, b"]}").await?;
			}
			if !first {
				write_raw(&mut out, b",").await?;
			}
			first = false;
			let include_in_update = if excluded_update_categories.contains(&id) { 2 } else { 0 };
			let include_in_download = if excluded_download_categories.contains(&id) { 2 } else { 0 };
			write_raw(&mut out, b"{\"name\":").await?;
			write_json(&mut out, &name).await?;
			write_raw(
				&mut out,
				format!(
					r#","sortOrder":{sort_order},"isDefault":{is_default},"includeInUpdate":{include_in_update},"includeInDownload":{include_in_download},"manga":["#
				)
				.as_bytes(),
			)
			.await?;
			open_category = Some(id);
			first_member = true;
		}
		if let (Some(source_key), Some(manga_key)) = (source_key, manga_key) {
			let member = BackupMangaRef { source_key, manga_key };
			write_array_item(&mut out, &member, &mut first_member).await?;
		}
	}
	if open_category.is_some() {
		write_raw(&mut out, b"]}").await?;
	}
	drop(category_rows);

	write_raw(&mut out, br#"],"progress":["#).await?;
	let mut progress_rows = sqlx::query_as::<_, ExportProgressRow>(
		"SELECT s.key AS source_key, m.key AS manga_key, c.key, c.title, c.number, c.volume,
		 c.scanlators, c.language, c.thumbnail, c.url, c.date_uploaded, c.source_order, c.page_count,
		 cu.last_page_read, cu.is_read, cu.is_bookmarked, cu.last_read_at
		 FROM chapter_user cu
		 JOIN chapter c ON c.id = cu.chapter_id
		 JOIN manga m ON m.id = c.manga_id
		 JOIN source s ON s.id = m.source_id
		 WHERE cu.user_id = ?
		 AND (cu.last_page_read != 0 OR cu.is_read != 0 OR cu.is_bookmarked != 0 OR cu.last_read_at IS NOT NULL)
		 ORDER BY c.id",
	)
	.bind(user_id)
	.fetch(&mut *tx);
	first = true;
	while let Some(row) = progress_rows.try_next().await? {
		let item = BackupProgress {
			source_key: row.source_key,
			manga_key: row.manga_key,
			chapter: BackupChapter {
				key: row.key,
				title: row.title,
				number: row.number,
				volume: row.volume,
				scanlators: row.scanlators.0,
				language: row.language,
				thumbnail: row.thumbnail,
				url: row.url,
				date_uploaded: row.date_uploaded,
				source_order: row.source_order,
				page_count: row.page_count,
			},
			last_page_read: row.last_page_read,
			is_read: row.is_read,
			is_bookmarked: row.is_bookmarked,
			last_read_at: row.last_read_at,
		};
		write_array_item(&mut out, &item, &mut first).await?;
	}
	drop(progress_rows);

	write_raw(&mut out, br#"],"settings":{"#).await?;
	let mut setting_rows = crate::settings::stream_all(&mut *tx);
	first = true;
	while let Some((key, raw)) = setting_rows.try_next().await? {
		if crate::settings::omitted_from_backup(&key) {
			continue;
		}
		// A corrupt row must not fail the whole backup; export it as the raw string
		let value = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
		if !first {
			write_raw(&mut out, b",").await?;
		}
		first = false;
		write_json(&mut out, &key).await?;
		write_raw(&mut out, b":").await?;
		write_json(&mut out, &value).await?;
	}
	drop(setting_rows);

	write_raw(&mut out, br#"},"sourceSettings":{"#).await?;
	let mut source_setting_rows = sqlx::query_as::<_, (String, String, String)>(
		"SELECT s.key, ss.key, ss.value FROM source_setting ss
		 JOIN source s ON s.id = ss.source_id ORDER BY s.key, ss.key",
	)
	.fetch(&mut *tx);
	let mut open_source: Option<String> = None;
	first = true;
	let mut first_value = true;
	while let Some((source_key, key, raw)) = source_setting_rows.try_next().await? {
		let value = match serde_json::from_str::<DefaultValue>(&raw) {
			Ok(value) => default_value_to_json(&value),
			Err(e) => {
				tracing::warn!(source_key, key, "skip unparsable source_setting: {e}");
				continue;
			}
		};
		if open_source.as_deref() != Some(source_key.as_str()) {
			if open_source.is_some() {
				write_raw(&mut out, b"}").await?;
			}
			if !first {
				write_raw(&mut out, b",").await?;
			}
			first = false;
			write_json(&mut out, &source_key).await?;
			write_raw(&mut out, b":{").await?;
			open_source = Some(source_key);
			first_value = true;
		}
		if !first_value {
			write_raw(&mut out, b",").await?;
		}
		first_value = false;
		write_json(&mut out, &key).await?;
		write_raw(&mut out, b":").await?;
		write_json(&mut out, &value).await?;
	}
	if open_source.is_some() {
		write_raw(&mut out, b"}").await?;
	}
	drop(source_setting_rows);
	tx.commit().await?;

	write_raw(&mut out, b"}}").await?;
	// Shutdown writes the gzip trailer (CRC32 + ISIZE) and flushes the underlying writer
	out.shutdown()
		.await
		.map_err(|e| ApiError::internal(format!("finish backup gzip: {e}")))?;
	Ok(out.into_inner().count())
}

/// One validated record from a streamed backup; boxed variants keep the channel element small.
#[derive(Debug)]
pub enum BackupItem {
	Manga(Box<BackupManga>),
	Category(Box<BackupCategory>),
	Progress(Box<BackupProgress>),
	Setting(String, Value),
	SourceSettings(String, BTreeMap<String, Value>),
}

struct LimitedReader<R> {
	inner: R,
	remaining: u64,
	limit_hit: Arc<AtomicBool>,
}

impl<R: Read> Read for LimitedReader<R> {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		if buf.is_empty() {
			return Ok(0);
		}
		if self.remaining == 0 {
			// A stream of exactly the cap is valid; probe one byte to distinguish EOF from overflow
			let mut probe = [0u8; 1];
			return match self.inner.read(&mut probe) {
				Ok(0) => Ok(0),
				Ok(_) => {
					self.limit_hit.store(true, Ordering::Relaxed);
					Err(io::Error::new(
						io::ErrorKind::InvalidData,
						"backup exceeds the decompressed size limit",
					))
				}
				Err(e) => Err(e),
			};
		}
		let cap = buf.len().min(self.remaining as usize);
		let n = self.inner.read(&mut buf[..cap])?;
		self.remaining -= n as u64;
		Ok(n)
	}
}

fn send_item(tx: &mpsc::Sender<BackupItem>, item: BackupItem) -> Result<(), String> {
	tx.blocking_send(item)
		.map_err(|_| "backup import cancelled".to_string())
}

struct SeqSeed<'a, T, F> {
	emit: &'a F,
	_marker: PhantomData<fn() -> T>,
}

impl<'a, T, F> SeqSeed<'a, T, F> {
	fn new(emit: &'a F) -> Self {
		Self { emit, _marker: PhantomData }
	}
}

impl<'de, T, F> serde::de::DeserializeSeed<'de> for SeqSeed<'_, T, F>
where
	T: Deserialize<'de>,
	F: Fn(T) -> Result<(), String>,
{
	type Value = ();

	fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
		deserializer.deserialize_seq(SeqVisitor {
			emit: self.emit,
			_marker: PhantomData,
		})
	}
}

struct SeqVisitor<'a, T, F> {
	emit: &'a F,
	_marker: PhantomData<fn() -> T>,
}

impl<'de, T, F> Visitor<'de> for SeqVisitor<'_, T, F>
where
	T: Deserialize<'de>,
	F: Fn(T) -> Result<(), String>,
{
	type Value = ();

	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("an array")
	}

	fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
		while let Some(item) = seq.next_element::<T>()? {
			(self.emit)(item).map_err(serde::de::Error::custom)?;
		}
		Ok(())
	}
}

struct MapSeed<'a, V, F> {
	emit: &'a F,
	_marker: PhantomData<fn() -> V>,
}

impl<'a, V, F> MapSeed<'a, V, F> {
	fn new(emit: &'a F) -> Self {
		Self { emit, _marker: PhantomData }
	}
}

impl<'de, V, F> serde::de::DeserializeSeed<'de> for MapSeed<'_, V, F>
where
	V: Deserialize<'de>,
	F: Fn(String, V) -> Result<(), String>,
{
	type Value = ();

	fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
		deserializer.deserialize_map(MapVisitor {
			emit: self.emit,
			_marker: PhantomData,
		})
	}
}

struct MapVisitor<'a, V, F> {
	emit: &'a F,
	_marker: PhantomData<fn() -> V>,
}

impl<'de, V, F> Visitor<'de> for MapVisitor<'_, V, F>
where
	V: Deserialize<'de>,
	F: Fn(String, V) -> Result<(), String>,
{
	type Value = ();

	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("an object")
	}

	fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
		while let Some((key, value)) = map.next_entry::<String, V>()? {
			(self.emit)(key, value).map_err(serde::de::Error::custom)?;
		}
		Ok(())
	}
}

const SEEN_VERSION: u8 = 1 << 0;
const SEEN_CREATED_AT: u8 = 1 << 1;
const SEEN_SOURCES: u8 = 1 << 2;
const SEEN_LIBRARY: u8 = 1 << 3;
const SEEN_CATEGORIES: u8 = 1 << 4;
const SEEN_PROGRESS: u8 = 1 << 5;
const SEEN_SETTINGS: u8 = 1 << 6;
const SEEN_SOURCE_SETTINGS: u8 = 1 << 7;

struct BackupVisitor {
	tx: mpsc::Sender<BackupItem>,
	seen: u8,
	created_at: i64,
}

impl BackupVisitor {
	fn mark<A: serde::de::Error>(&mut self, bit: u8, field: &'static str) -> Result<(), A> {
		if self.seen & bit != 0 {
			return Err(A::duplicate_field(field));
		}
		self.seen |= bit;
		Ok(())
	}
}

impl<'de> Visitor<'de> for BackupVisitor {
	type Value = i64;

	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("a Sumidoku backup object")
	}

	fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<i64, A::Error> {
		while let Some(key) = map.next_key::<String>()? {
			match key.as_str() {
				"version" => {
					self.mark::<A::Error>(SEEN_VERSION, "version")?;
					let version: i64 = map.next_value()?;
					if version != BACKUP_VERSION {
						return Err(serde::de::Error::custom(format!(
							"unsupported backup version: {version}"
						)));
					}
				}
				"createdAt" => {
					self.mark::<A::Error>(SEEN_CREATED_AT, "createdAt")?;
					self.created_at = map.next_value()?;
				}
				"sources" => {
					self.mark::<A::Error>(SEEN_SOURCES, "sources")?;
					// Source descriptors are informational on restore, but still shape-validated
					map.next_value_seed(SeqSeed::<BackupSource, _>::new(&|_| Ok(())))?;
				}
				"library" => {
					self.mark::<A::Error>(SEEN_LIBRARY, "library")?;
					if self.seen & (SEEN_CATEGORIES | SEEN_PROGRESS) != 0 {
						return Err(serde::de::Error::custom(
							"library section must precede categories and progress in a streamed backup",
						));
					}
					map.next_value_seed(SeqSeed::<BackupManga, _>::new(&|m| {
						send_item(&self.tx, BackupItem::Manga(Box::new(m)))
					}))?;
				}
				"categories" => {
					self.mark::<A::Error>(SEEN_CATEGORIES, "categories")?;
					map.next_value_seed(SeqSeed::<BackupCategory, _>::new(&|c| {
						send_item(&self.tx, BackupItem::Category(Box::new(c)))
					}))?;
				}
				"progress" => {
					self.mark::<A::Error>(SEEN_PROGRESS, "progress")?;
					map.next_value_seed(SeqSeed::<BackupProgress, _>::new(&|p| {
						send_item(&self.tx, BackupItem::Progress(Box::new(p)))
					}))?;
				}
				"settings" => {
					self.mark::<A::Error>(SEEN_SETTINGS, "settings")?;
					map.next_value_seed(MapSeed::<Value, _>::new(&|k, v| {
						send_item(&self.tx, BackupItem::Setting(k, v))
					}))?;
				}
				"sourceSettings" => {
					self.mark::<A::Error>(SEEN_SOURCE_SETTINGS, "sourceSettings")?;
					map.next_value_seed(MapSeed::<BTreeMap<String, Value>, _>::new(&|k, v| {
						send_item(&self.tx, BackupItem::SourceSettings(k, v))
					}))?;
				}
				_ => {
					map.next_value::<IgnoredAny>()?;
				}
			}
		}
		if self.seen & SEEN_VERSION == 0 {
			return Err(serde::de::Error::custom("missing backup version"));
		}
		Ok(self.created_at)
	}
}

/// Parses a gzip-compressed BackupDoc v1 on a blocking thread, emitting records in canonical
/// dependency order (`library` before `categories`/`progress`) and returning `createdAt`.
/// Restore relies on `library` arriving first so category memberships and progress find their manga.
pub fn parse_gzip_backup(
	reader: BufReader<std::fs::File>,
	tx: mpsc::Sender<BackupItem>,
	limit_hit: Arc<AtomicBool>,
) -> ApiResult<i64> {
	// `reader` may already hold sniffed prefix bytes from `fill_buf`, so wrap it rather than reopening
	let decoder = flate2::read::GzDecoder::new(reader);
	let limited = LimitedReader {
		inner: decoder,
		remaining: DECOMPRESSED_MAX,
		limit_hit: Arc::clone(&limit_hit),
	};
	let mut deserializer = serde_json::Deserializer::from_reader(limited);
	let created_at = deserializer
		.deserialize_map(BackupVisitor {
			tx,
			seen: 0,
			created_at: 0,
		})
		.map_err(|e| stream_error(e, &limit_hit))?;
	deserializer.end().map_err(|e| stream_error(e, &limit_hit))?;
	Ok(created_at)
}

fn stream_error(error: serde_json::Error, limit_hit: &AtomicBool) -> ApiError {
	if limit_hit.load(Ordering::Relaxed) {
		return ApiError::payload_too_large(format!(
			"backup exceeds the {} byte decompressed limit",
			DECOMPRESSED_MAX
		));
	}
	let message = error.to_string();
	if message.starts_with("unsupported backup version:") || message.starts_with("missing backup version") {
		ApiError::bad_request(message)
	} else {
		ApiError::bad_request(format!("invalid backup document: {message}"))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::io::Write;

	#[test]
	fn limited_reader_allows_exact_cap_and_flags_overflow() {
		let exact = Arc::new(AtomicBool::new(false));
		let mut reader = LimitedReader {
			inner: &b"12345"[..],
			remaining: 5,
			limit_hit: Arc::clone(&exact),
		};
		let mut out = Vec::new();
		reader.read_to_end(&mut out).expect("exact cap reads to EOF");
		assert_eq!(out, b"12345");
		assert!(!exact.load(Ordering::Relaxed));

		let overflow = Arc::new(AtomicBool::new(false));
		let mut reader = LimitedReader {
			inner: &b"123456"[..],
			remaining: 5,
			limit_hit: Arc::clone(&overflow),
		};
		let mut out = Vec::new();
		let err = reader.read_to_end(&mut out).expect_err("overflow rejected");
		assert_eq!(err.kind(), io::ErrorKind::InvalidData);
		assert_eq!(out, b"12345");
		assert!(overflow.load(Ordering::Relaxed));
	}

	#[tokio::test]
	async fn parser_rejects_unsupported_version_and_trailing_garbage() {
		for (json, expected) in [
			(r#"{"version":2,"library":[]}"#, "unsupported backup version: 2"),
			(r#"{"library":[]}"#, "missing backup version"),
			(r#"{"version":1} trailing"#, "invalid backup document:"),
		] {
			let dir = tempfile::tempdir().expect("tempdir");
			let path = dir.path().join("backup.json.gz");
			let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
			encoder.write_all(json.as_bytes()).expect("write json");
			let bytes = encoder.finish().expect("finish gzip");
			std::fs::write(&path, bytes).expect("write fixture");
			let (tx, mut rx) = mpsc::channel(4);
			let file = std::fs::File::open(&path).expect("open fixture");
			let err = parse_gzip_backup(BufReader::new(file), tx, Arc::new(AtomicBool::new(false)))
				.expect_err("invalid stream rejected");
			while rx.recv().await.is_some() {}
			assert_eq!(err.code(), "bad_request");
			assert!(err.message().contains(expected), "{}: {}", err.message(), expected);
		}
	}

	#[tokio::test]
	async fn parser_stops_reading_when_receiver_drops() {
		let dir = tempfile::tempdir().expect("tempdir");
		let path = dir.path().join("backup.json.gz");
		let mut json = String::from(r#"{"version":1,"library":["#);
		for i in 0..2_000 {
			if i > 0 {
				json.push(',');
			}
			json.push_str(&format!(
				r#"{{"sourceKey":"en.example","key":"m{i}","title":"Manga {i}"}}"#
			));
		}
		json.push_str("]}");
		let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
		encoder.write_all(json.as_bytes()).expect("write json");
		std::fs::write(&path, encoder.finish().expect("finish gzip")).expect("write fixture");

		let (tx, mut rx) = mpsc::channel(2);
		let file = std::fs::File::open(&path).expect("open fixture");
		let handle = tokio::task::spawn_blocking(move || {
			parse_gzip_backup(BufReader::new(file), tx, Arc::new(AtomicBool::new(false)))
		});
		assert!(rx.recv().await.is_some());
		drop(rx);
		// The blocking parser notices the closed channel and unwinds instead of reading all 2,000 rows
		assert!(handle.await.expect("join parser").is_err());
	}

	/// Accepts at most a few bytes per poll_write to exercise short-write handling in the async encoder
	struct ShortWriter {
		bytes: Vec<u8>,
		max_chunk: usize,
	}

	impl AsyncWrite for ShortWriter {
		fn poll_write(
			mut self: Pin<&mut Self>,
			_cx: &mut Context<'_>,
			buf: &[u8],
		) -> Poll<io::Result<usize>> {
			let n = buf.len().min(self.max_chunk);
			self.bytes.extend_from_slice(&buf[..n]);
			Poll::Ready(Ok(n))
		}

		fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
			Poll::Ready(Ok(()))
		}

		fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
			Poll::Ready(Ok(()))
		}
	}

	#[tokio::test]
	async fn export_streams_on_single_connection_pool_with_short_writes() {
		let dir = tempfile::tempdir().expect("tempdir");
		let db_path = dir.path().join("backup.db");
		let pool = sqlx::sqlite::SqlitePoolOptions::new()
			.max_connections(1)
			.connect_with(
				sqlx::sqlite::SqliteConnectOptions::new()
					.filename(&db_path)
					.create_if_missing(true),
			)
			.await
			.expect("single-connection pool");
		sqlx::migrate!("./migrations").run(&pool).await.expect("migrate");
		sqlx::query("INSERT INTO source (key, name, version, wasm_path) VALUES ('en.single', 'Single', 1, 'main.wasm')")
			.execute(&pool)
			.await
			.expect("insert source");
		for i in 0..50 {
			sqlx::query("INSERT INTO category (user_id, name, sort_order) VALUES (1, ?, ?)")
				.bind(format!("Cat {i}"))
				.bind(i)
				.execute(&pool)
				.await
				.expect("insert category");
		}

		let mut writer = ShortWriter { bytes: Vec::new(), max_chunk: 7 };
		let written = tokio::time::timeout(
			std::time::Duration::from_secs(10),
			write_backup_gzip(&pool, &mut writer),
		)
		.await
			.expect("export must not deadlock on a single-connection pool")
			.expect("export succeeds");
		assert_eq!(written as usize, writer.bytes.len());
		let mut json = String::new();
		flate2::read::GzDecoder::new(&writer.bytes[..])
			.read_to_string(&mut json)
			.expect("valid gzip stream");
		let doc: Value = serde_json::from_str(&json).expect("valid backup json");
		assert_eq!(doc["version"], 1);
		// Migrations seed the built-in `local.local` source first; ours follows it
		assert!(doc["sources"].as_array().expect("sources").iter().any(|s| s["key"] == "en.single"));
		assert_eq!(doc["categories"].as_array().expect("categories").len(), 50);
		pool.close().await;
	}
}
