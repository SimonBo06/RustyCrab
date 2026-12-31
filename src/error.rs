use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

pub enum ApiError {
    NotFound,
    /// 400 with error code + message
    BadRequest(&'static str, String),
    /// 409 with error code + message
    Conflict(&'static str, String),
    /// 412: If-Match does not match the current ETag
    PreconditionFailed,
    Internal(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            ApiError::NotFound => (
                StatusCode::NOT_FOUND,
                "not_found",
                "reservation not found".to_string(),
            ),
            ApiError::BadRequest(code, msg) => (StatusCode::BAD_REQUEST, code, msg),
            ApiError::Conflict(code, msg) => (StatusCode::CONFLICT, code, msg),
            ApiError::PreconditionFailed => (
                StatusCode::PRECONDITION_FAILED,
                "etag_mismatch",
                "The given `If-Match` header does not match the current `ETag` of the reservation."
                    .to_string(),
            ),
            ApiError::Internal(detail) => {
                tracing::error!(error = %detail, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "internal server error".to_string(),
                )
            }
        };
        let body = json!({ "errors": [{ "code": code, "message": message }] });
        (status, Json(body)).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        ApiError::Internal(err.to_string())
    }
}
