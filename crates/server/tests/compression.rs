mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use common::{
	TestApp, connect_db, install_fixture_source, partial_wasm_path, point_page_at_local, register_example_manga,
	request, serve_bytes, test_app,
};
use serde_json::Value;
use std::io::{Read, Write};
use tower::ServiceExt;

async fn send(
	app: &Router,
	method: &str,
	path: &str,
	headers: &[(&str, &str)],
	body: Option<Value>,
) -> Response {
	let mut builder = Request::builder().method(method).uri(path);
	if body.is_some() {
		builder = builder.header("content-type", "application/json");
	}
	for (name, value) in headers {
		builder = builder.header(*name, *value);
	}
	let request = builder
		.body(match body {
			Some(value) => Body::from(serde_json::to_vec(&value).expect("serialize body")),
			None => Body::empty(),
		})
		.expect("build request");
	app.clone().oneshot(request).await.expect("response")
}

async fn raw_request(
	app: &Router,
	method: &str,
	path: &str,
	headers: &[(&str, &str)],
	body: Option<Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
	let response = send(app, method, path, headers, body).await;
	let status = response.status();
	let headers = response.headers().clone();
	let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
		.await
		.expect("read body");
	(status, headers, bytes.to_vec())
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
	let mut out = Vec::new();
	flate2::read::GzDecoder::new(bytes)
		.read_to_end(&mut out)
		.expect("gunzip body");
	out
}

async fn large_downloads_app() -> TestApp {
	let t = test_app().await;
	let manga_id = register_example_manga(&t.app).await;
	let (status, chapters) = request(&t.app, "GET", &format!("/api/v1/manga/{manga_id}/chapters"), None).await;
	assert_eq!(status, StatusCode::OK);
	let chapter_ids: Vec<i64> = chapters
		.as_array()
		.expect("chapters")
		.iter()
		.map(|chapter| chapter["id"].as_i64().expect("chapter id"))
		.collect();
	assert!(chapter_ids.len() >= 4, "fixture must have enough chapters: {chapters}");
	let pool = connect_db(&t.db_path).await;
	for (index, chapter_id) in chapter_ids.iter().enumerate() {
		sqlx::query(
			"INSERT INTO download (chapter_id, user_id, status, format, created_at, updated_at)
			 VALUES (?, 1, 'finished', 'cbz', ?, ?)",
		)
		.bind(chapter_id)
		.bind(index as i64)
		.bind(index as i64)
		.execute(&pool)
		.await
		.expect("download row");
	}
	t
}

#[tokio::test]
async fn large_json_answer_compresses_with_gzip_and_unpacks_identically() {
	let t = large_downloads_app().await;
	let (status, plain_headers, plain) = raw_request(&t.app, "GET", "/api/v1/downloads", &[], None).await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(plain_headers["content-type"], "application/json");
	assert!(plain.len() > 1024, "seeded JSON must exceed the threshold, got {}", plain.len());
	let (status, headers, compressed) = raw_request(
		&t.app,
		"GET",
		"/api/v1/downloads",
		&[("accept-encoding", "gzip")],
		None,
	)
	.await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(headers.get(header::CONTENT_ENCODING).and_then(|value| value.to_str().ok()), Some("gzip"));
	assert_ne!(compressed, plain);
	assert_eq!(gunzip(&compressed), plain, "gzip must unpack to the exact bytes without Accept-Encoding");
}

#[tokio::test]
async fn large_json_answer_without_accept_encoding_is_not_compressed() {
	let t = large_downloads_app().await;
	let (status, headers, bytes) = raw_request(&t.app, "GET", "/api/v1/downloads", &[], None).await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(headers["content-type"], "application/json");
	assert!(headers.get(header::CONTENT_ENCODING).is_none(), "unexpected encoding header: {headers:?}");
	assert!(bytes.len() > 1024);
	let parsed: Value = serde_json::from_slice(&bytes).expect("uncompressed JSON answer");
	assert!(parsed.as_array().is_some_and(|rows| rows.len() >= 4));
}

#[tokio::test]
async fn event_stream_is_not_compressed() {
	let t = test_app().await;
	let response = send(&t.app, "GET", "/api/v1/events", &[("accept-encoding", "gzip")], None).await;
	assert_eq!(response.status(), StatusCode::OK);
	assert_eq!(response.headers()["content-type"], "text/event-stream");
	assert!(
		response.headers().get(header::CONTENT_ENCODING).is_none(),
		"SSE must not be compressed: {:?}",
		response.headers()
	);
}

#[tokio::test]
async fn ndjson_answer_is_not_compressed() {
	let t = test_app().await;
	install_fixture_source(&t.tmp, "en.partial", "Partial Source", &partial_wasm_path());
	let (status, _) = request(&t.app, "POST", "/api/v1/sources/scan", None).await;
	assert_eq!(status, StatusCode::OK);
	let (status, sources) = request(&t.app, "GET", "/api/v1/sources", None).await;
	assert_eq!(status, StatusCode::OK);
	let source_id = sources
		.as_array()
		.expect("sources")
		.iter()
		.find(|source| source["key"] == "en.partial")
		.and_then(|source| source["id"].as_i64())
		.expect("partial source id");
	let (status, headers, bytes) = raw_request(
		&t.app,
		"GET",
		&format!("/api/v1/sources/{source_id}/home"),
		&[("accept", "application/x-ndjson"), ("accept-encoding", "gzip")],
		None,
	)
	.await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(headers["content-type"], "application/x-ndjson");
	assert!(headers.get(header::CONTENT_ENCODING).is_none(), "NDJSON must stream uncompressed: {headers:?}");
	let first_line = bytes.split(|byte| *byte == b'\n').next().expect("first NDJSON line");
	let event: Value = serde_json::from_slice(first_line).expect("plain NDJSON line");
	assert_eq!(event["type"], "layout");
}

fn noisy_png() -> Vec<u8> {
	let image = image::RgbImage::from_fn(64, 64, |x, y| {
		let n = x
			.wrapping_mul(374_761_393)
			.wrapping_add(y.wrapping_mul(668_265_263));
		image::Rgb([(n >> 13) as u8, (n >> 7) as u8, n as u8])
	});
	let mut out = Vec::new();
	let encoder = image::codecs::png::PngEncoder::new_with_quality(
		&mut out,
		image::codecs::png::CompressionType::Fast,
		image::codecs::png::FilterType::Adaptive,
	);
	image::ImageBuffer::write_with_encoder(&image, encoder).expect("encode png");
	assert!(out.len() > 1024, "page image fixture must exceed the threshold, got {}", out.len());
	out
}

#[tokio::test]
async fn page_image_is_not_compressed() {
	let t = test_app().await;
	let manga_id = register_example_manga(&t.app).await;
	let (status, chapters) = request(&t.app, "GET", &format!("/api/v1/manga/{manga_id}/chapters"), None).await;
	assert_eq!(status, StatusCode::OK);
	let chapter_id = chapters[0]["id"].as_i64().expect("chapter id");
	let (status, _) = request(&t.app, "GET", &format!("/api/v1/chapter/{chapter_id}/pages"), None).await;
	assert_eq!(status, StatusCode::OK);
	let png = noisy_png();
	let (port, _upstream) = serve_bytes(vec![("/img.png", "image/png", png.clone())]).await;
	let pool = connect_db(&t.db_path).await;
	point_page_at_local(&pool, chapter_id, port).await;
	let (status, headers, bytes) = raw_request(
		&t.app,
		"GET",
		&format!("/api/v1/chapter/{chapter_id}/page/0"),
		&[("accept-encoding", "gzip")],
		None,
	)
	.await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(headers["content-type"], "image/png");
	assert!(headers.get(header::CONTENT_ENCODING).is_none(), "page image must not be compressed: {headers:?}");
	assert_eq!(bytes, png);
}

fn chapter_archive() -> Vec<u8> {
	let mut cursor = std::io::Cursor::new(Vec::new());
	{
		let mut zip = zip::ZipWriter::new(&mut cursor);
		zip.start_file(
			"000.bin",
			zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
		)
		.expect("zip entry");
		let payload: Vec<u8> = (0..4096).map(|i: usize| ((i * 31 + i / 7) % 251) as u8).collect();
		zip.write_all(&payload).expect("zip payload");
		zip.finish().expect("finish zip");
	}
	let bytes = cursor.into_inner();
	assert!(bytes.len() > 1024);
	bytes
}

#[tokio::test]
async fn chapter_file_is_not_compressed_and_keeps_content_length() {
	let t = test_app().await;
	let manga_id = register_example_manga(&t.app).await;
	let (status, chapters) = request(&t.app, "GET", &format!("/api/v1/manga/{manga_id}/chapters"), None).await;
	assert_eq!(status, StatusCode::OK);
	let chapter_id = chapters[0]["id"].as_i64().expect("chapter id");
	let archive = chapter_archive();
	let relative = "Manga/chapter.cbz";
	let artifact = t.tmp.path().join("downloads").join(relative);
	std::fs::create_dir_all(artifact.parent().expect("artifact parent")).expect("downloads dir");
	std::fs::write(&artifact, &archive).expect("write chapter file");
	let pool = connect_db(&t.db_path).await;
	sqlx::query("INSERT INTO download (chapter_id, user_id, status, format, path) VALUES (?, 1, 'finished', 'cbz', ?)")
		.bind(chapter_id)
		.bind(relative)
		.execute(&pool)
		.await
		.expect("download row");
	let (status, headers, bytes) = raw_request(
		&t.app,
		"GET",
		&format!("/api/v1/chapter/{chapter_id}/file"),
		&[("accept-encoding", "gzip")],
		None,
	)
	.await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(headers["content-type"], "application/zip");
	assert!(headers.get(header::CONTENT_ENCODING).is_none(), "chapter file must not be compressed: {headers:?}");
	let expected_length = archive.len().to_string();
	assert_eq!(
		headers.get(header::CONTENT_LENGTH).and_then(|value| value.to_str().ok()),
		Some(expected_length.as_str()),
		"chapter file must keep its Content-Length"
	);
	assert_eq!(bytes, archive);
}

#[tokio::test]
async fn small_json_answer_is_not_compressed() {
	let t = test_app().await;
	let (status, headers, bytes) = raw_request(
		&t.app,
		"GET",
		"/api/v1/version",
		&[("accept-encoding", "gzip")],
		None,
	)
	.await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(headers["content-type"], "application/json");
	assert!(headers.get(header::CONTENT_ENCODING).is_none(), "small JSON must not be compressed: {headers:?}");
	assert!(bytes.len() < 1024);
	let body: Value = serde_json::from_slice(&bytes).expect("small JSON answer");
	assert!(body["version"].is_string());
}

async fn webui_script_app(script: &str) -> TestApp {
	let tmp = tempfile::tempdir().expect("tempdir");
	let webui = tmp.path().join("webui");
	std::fs::create_dir_all(webui.join("assets")).expect("webui assets dir");
	std::fs::write(webui.join("index.html"), "<!doctype html><html><body></body></html>").expect("index");
	std::fs::write(webui.join("assets/app.js"), script).expect("script");
	let config = common::base_config(&tmp);
	let db_path = tmp.path().join("test.db");
	let app = sumidoku_server::build_app(config).await.expect("build app");
	TestApp::new(app, tmp, db_path)
}

#[tokio::test]
async fn webui_script_from_fallback_is_compressed() {
	let script = "console.log('sumidoku compression test');\n".repeat(200);
	let t = webui_script_app(&script).await;
	let (status, headers, bytes) = raw_request(
		&t.app,
		"GET",
		"/assets/app.js",
		&[("accept-encoding", "gzip")],
		None,
	)
	.await;
	assert_eq!(status, StatusCode::OK);
	let content_type = headers["content-type"].to_str().expect("content-type");
	assert!(
		content_type.starts_with("text/javascript") || content_type.starts_with("application/javascript"),
		"unexpected script content type: {content_type}"
	);
	assert_eq!(headers.get(header::CONTENT_ENCODING).and_then(|value| value.to_str().ok()), Some("gzip"));
	assert!(bytes.len() < script.len(), "compressed script should be smaller");
	assert_eq!(String::from_utf8(gunzip(&bytes)).expect("utf8 script"), script);
}
