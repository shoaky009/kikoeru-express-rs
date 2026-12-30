use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),

    #[error("{0}")]
    BadRequestExtra(String, Value),

    #[error("{0}")]
    Unauthorized(String),

    #[error("{0}")]
    Forbidden(String),

    #[error("{0}")]
    NotFound(String),

    #[error("{0}")]
    Conflict(String),

    #[error("{0}")]
    PayloadTooLarge(String),

    #[error("{message}")]
    TooManyRequests {
        message: String,
        retry_after_secs: u64,
    },

    #[error("{0}")]
    UnprocessableEntity(Value),

    #[error("远程只读媒体库不支持「{feature}」（媒体库: {root_folder}）")]
    UnsupportedOnRemote {
        feature: String,
        root_folder: String,
    },

    #[error("{0}")]
    BadGateway(String),

    #[error("{0}")]
    ServiceUnavailable(String),

    #[error("{0}")]
    Internal(String),

    #[error("数据库错误: {0}")]
    Database(#[from] sqlx::Error),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

impl AppError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::BadRequest(msg.into())
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::Unauthorized(msg.into())
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::Forbidden(msg.into())
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::Conflict(msg.into())
    }

    pub fn too_many_requests(msg: impl Into<String>, retry_after_secs: u64) -> Self {
        Self::TooManyRequests {
            message: msg.into(),
            retry_after_secs,
        }
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }

    pub fn unsupported_on_remote(
        feature: impl Into<String>,
        root_folder: impl Into<String>,
    ) -> Self {
        Self::UnsupportedOnRemote {
            feature: feature.into(),
            root_folder: root_folder.into(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::BadRequest(msg) => {
                (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response()
            }
            AppError::BadRequestExtra(msg, extra) => {
                let mut map = match extra {
                    Value::Object(m) => m,
                    _ => serde_json::Map::new(),
                };
                map.insert("error".to_string(), Value::String(msg));
                (StatusCode::BAD_REQUEST, Json(Value::Object(map))).into_response()
            }
            AppError::Unauthorized(msg) => {
                let mut res =
                    (StatusCode::UNAUTHORIZED, Json(json!({ "error": msg }))).into_response();
                res.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static("Bearer realm=\"Authorization Required\""),
                );
                res
            }
            AppError::Forbidden(msg) => {
                (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response()
            }
            AppError::NotFound(msg) => {
                (StatusCode::NOT_FOUND, Json(json!({ "error": msg }))).into_response()
            }
            AppError::Conflict(msg) => {
                (StatusCode::CONFLICT, Json(json!({ "error": msg }))).into_response()
            }
            AppError::PayloadTooLarge(msg) => {
                (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "error": msg }))).into_response()
            }
            AppError::TooManyRequests {
                message,
                retry_after_secs,
            } => {
                let mut res = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({ "error": message })),
                )
                    .into_response();
                if let Ok(val) = HeaderValue::from_str(&retry_after_secs.max(1).to_string()) {
                    res.headers_mut().insert(header::RETRY_AFTER, val);
                }
                res
            }
            AppError::UnprocessableEntity(val) => {
                (StatusCode::UNPROCESSABLE_ENTITY, Json(val)).into_response()
            }
            AppError::UnsupportedOnRemote { .. } => (
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({ "error": self.to_string(), "remoteReadonly": true })),
            )
                .into_response(),
            AppError::BadGateway(msg) => {
                (StatusCode::BAD_GATEWAY, Json(json!({ "error": msg }))).into_response()
            }
            AppError::ServiceUnavailable(msg) => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": msg })),
            )
                .into_response(),
            AppError::Internal(msg) => {
                tracing::error!("Internal error: {msg}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": msg })),
                )
                    .into_response()
            }
            AppError::Database(err) => {
                tracing::error!("Database error: {err}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": format!("数据库错误: {err}") })),
                )
                    .into_response()
            }
            AppError::Io(err) => {
                tracing::error!("IO error: {err}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": format!("文件系统错误: {err}") })),
                )
                    .into_response()
            }
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;
