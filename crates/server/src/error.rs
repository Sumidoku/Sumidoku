use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

#[derive(Debug, thiserror::Error)]
pub enum Error {
	#[error(transparent)]
	Db(#[from] sqlx::Error),
	#[error(transparent)]
	Migrate(#[from] sqlx::migrate::MigrateError),
	#[error(transparent)]
	Io(#[from] std::io::Error),
	#[error(transparent)]
	Source(#[from] aidoku_wasm::Error),
	#[error("auth: {0}")]
	Auth(String),
	#[error("sync: {0}")]
	Sync(String),
	#[error("local: {0}")]
	Local(String),
}

#[derive(Debug)]
pub struct ApiError {
	status: StatusCode,
	code: &'static str,
	message: String,
	/// Server-side cause kept out of the response: database and serialization error text can carry SQL,
	/// schema names and file paths, so the client gets the generic message and the log gets this
	detail: Option<String>,
}

impl ApiError {
	fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
		Self {
			status,
			code,
			message: message.into(),
			detail: None,
		}
	}

	fn hidden(detail: String) -> Self {
		Self {
			detail: Some(detail),
			..Self::internal("internal server error")
		}
	}

	pub fn not_found(message: impl Into<String>) -> Self {
		Self::new(StatusCode::NOT_FOUND, "not_found", message)
	}

	/// No credential, bad token, and wrong password share one outward shape, with no reason given
	pub fn unauthorized() -> Self {
		Self::new(
			StatusCode::UNAUTHORIZED,
			"unauthorized",
			"authentication required",
		)
	}

	pub fn bad_request(message: impl Into<String>) -> Self {
		Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
	}

	pub fn too_many_requests(message: impl Into<String>) -> Self {
		Self::new(StatusCode::TOO_MANY_REQUESTS, "too_many_requests", message)
	}

	pub fn tracker_rate_limited(message: impl Into<String>) -> Self {
		Self::new(StatusCode::TOO_MANY_REQUESTS, "tracker_rate_limited", message)
	}

	pub fn payload_too_large(message: impl Into<String>) -> Self {
		Self::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
	}

	pub fn source_disabled(key: &str) -> Self {
		Self::new(
			StatusCode::CONFLICT,
			"source_disabled",
			format!("source {key} is disabled"),
		)
	}

	pub fn duplicate(message: impl Into<String>) -> Self {
		Self::new(StatusCode::CONFLICT, "duplicate", message)
	}

	pub fn no_update(message: impl Into<String>) -> Self {
		Self::new(StatusCode::CONFLICT, "no_update", message)
	}

	pub fn resync_required(message: impl Into<String>) -> Self {
		Self::new(StatusCode::CONFLICT, "resync_required", message)
	}

	/// Generic state conflict for cases with no dedicated constructor (e.g. cancelling a finished task)
	pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
		Self::new(StatusCode::CONFLICT, code, message)
	}

	/// The full cause for server-side logs and task results; the response carries only the public message
	pub fn message(&self) -> &str {
		self.detail.as_deref().unwrap_or(&self.message)
	}

	pub fn code(&self) -> &'static str {
		self.code
	}

	pub fn not_in_library(message: impl Into<String>) -> Self {
		Self::new(StatusCode::CONFLICT, "not_in_library", message)
	}

	pub fn unsupported_501(message: impl Into<String>) -> Self {
		Self::new(StatusCode::NOT_IMPLEMENTED, "unsupported", message)
	}

	pub fn bad_gateway(message: impl Into<String>) -> Self {
		Self::new(StatusCode::BAD_GATEWAY, "bad_gateway", message)
	}

	/// A chapter refresh whose source returned no chapters while stored chapters exist; the stored list is kept
	pub fn empty_chapter_list(message: impl Into<String>) -> Self {
		Self::new(StatusCode::BAD_GATEWAY, "empty_chapter_list", message)
	}

	pub fn internal(message: impl Into<String>) -> Self {
		Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
	}
}

impl From<aidoku_wasm::Error> for ApiError {
	fn from(e: aidoku_wasm::Error) -> Self {
		use aidoku_wasm::Error as E;
		match e {
			E::Message(m) => Self::new(StatusCode::BAD_GATEWAY, "source_error", m),
			E::Unimplemented => Self::new(StatusCode::BAD_REQUEST, "unsupported", "feature not supported by source"),
			E::Unsupported(name) => Self::new(
				StatusCode::BAD_REQUEST,
				"unsupported",
				format!("feature not supported by source: {name}"),
			),
			E::Timeout => Self::new(StatusCode::GATEWAY_TIMEOUT, "timeout", "source call timed out"),
			E::Trap(m) => Self::new(StatusCode::BAD_GATEWAY, "source_error", format!("wasm trap: {m}")),
			E::Instance(m) => Self::new(StatusCode::BAD_GATEWAY, "source_error", m),
			other => Self::new(StatusCode::BAD_GATEWAY, "source_error", other.to_string()),
		}
	}
}

impl From<sqlx::Error> for ApiError {
	fn from(e: sqlx::Error) -> Self {
		Self::hidden(format!("database: {e}"))
	}
}

impl From<serde_json::Error> for ApiError {
	fn from(e: serde_json::Error) -> Self {
		Self::hidden(format!("json: {e}"))
	}
}

impl IntoResponse for ApiError {
	fn into_response(self) -> Response {
		if let Some(detail) = &self.detail {
			tracing::error!(status = self.status.as_u16(), "request failed: {detail}");
		}
		(
			self.status,
			Json(serde_json::json!({
				"error": { "code": self.code, "message": self.message }
			})),
		)
			.into_response()
	}
}

pub type ApiResult<T> = std::result::Result<T, ApiError>;
