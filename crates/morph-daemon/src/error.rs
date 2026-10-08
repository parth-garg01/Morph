//! Errors as FastAPI shaped them: `{"detail": ...}` with the right status.

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use morph_service::ServiceError;
use serde::de::DeserializeOwned;
use serde_json::json;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: serde_json::Value,
}

impl ApiError {
    pub fn new(status: u16, detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            detail: json!(detail.into()),
        }
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(404, detail)
    }

    /// A request body that does not validate: FastAPI's 422 list shape.
    pub fn validation(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            detail: json!([{"type": "value_error", "loc": ["body"], "msg": msg.into()}]),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({"detail": self.detail}))).into_response()
    }
}

/// Map a service error to a status: setup errors are 422 (never a verdict),
/// invalid input `invalid_status`, cancellation 409.
pub fn service_error(e: ServiceError, invalid_status: u16) -> ApiError {
    match e {
        ServiceError::Invalid(m) => ApiError::new(invalid_status, m),
        ServiceError::Setup(m) => ApiError::new(422, m),
        ServiceError::NotFound(m) => ApiError::new(404, m),
        ServiceError::Cancelled(m) => ApiError::new(409, m),
        ServiceError::Unavailable(m) => ApiError::new(503, m),
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// `Json<T>` whose rejection is a 422 in FastAPI's shape.
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Body(v)),
            Err(JsonRejection::MissingJsonContentType(_)) => Err(ApiError::validation(
                "expected a JSON body (Content-Type: application/json)",
            )),
            Err(e) => Err(ApiError::validation(e.body_text())),
        }
    }
}

/// A JSON body that may be absent (an empty body means the defaults).
pub struct OptionalBody<T>(pub Option<T>);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for OptionalBody<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|e| ApiError::validation(e.body_text()))?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(OptionalBody(None));
        }
        serde_json::from_slice(&bytes)
            .map(|v| OptionalBody(Some(v)))
            .map_err(|e| ApiError::validation(e.to_string()))
    }
}

/// `^[A-Za-z0-9._-]{1,64}$` and not `.` or `..`.
pub fn is_valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub fn require_id(id: &str, what: &str) -> ApiResult<()> {
    if is_valid_id(id) {
        Ok(())
    } else {
        Err(ApiError::new(
            422,
            format!("Invalid {what} '{id}': use 1-64 letters, digits, '.', '_' or '-' (no path separators)."),
        ))
    }
}

/// Run blocking work (trials, captures) off the async workers.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::new(500, format!("worker failed: {e}")))
}
