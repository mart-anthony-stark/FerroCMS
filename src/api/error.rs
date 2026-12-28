//! API errors and their JSON representation.

use axum::{
    Json,
    extract::rejection::JsonRejection,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

use crate::schema::validator::FieldError;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(String),
    #[error("payload does not match the collection schema")]
    Validation(Vec<FieldError>),
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Body(#[from] JsonRejection),
    #[error("internal server error")]
    Internal(#[source] sqlx::Error),
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        let Some(db) = error.as_database_error() else {
            return Self::Internal(error);
        };
        if db.is_unique_violation() {
            return Self::Conflict("a unique value is already in use".into());
        }
        // Class 22 (data exception) covers values JSON allows but PostgreSQL does
        // not, such as NUL in JSON; 54000 is a unique value too large to index. SQLite
        // codes are shorter than these five characters.
        match db.code().as_deref() {
            Some(code) if (code.len() == 5 && code.starts_with("22")) || code == "54000" => {
                Self::BadRequest("a value cannot be stored by the database".into())
            }
            _ => Self::Internal(error),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, name) = match &self {
            Self::NotFound => (StatusCode::NOT_FOUND, "NotFound"),
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "BadRequest"),
            Self::Validation(_) => (StatusCode::BAD_REQUEST, "ValidationError"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "Conflict"),
            Self::Body(rejection) => (rejection.status(), "InvalidBody"),
            Self::Internal(source) => {
                tracing::error!(error = %source, "request failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "InternalError")
            }
        };
        let mut error = json!({
            "status": status.as_u16(),
            "name": name,
            "message": self.to_string(),
        });
        if let Self::Validation(details) = &self {
            error["details"] = json!(details);
        }
        (status, Json(json!({ "error": error }))).into_response()
    }
}
