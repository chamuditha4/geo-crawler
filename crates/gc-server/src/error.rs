//! HTTP errors with botasaurus_server's exact bodies: `{"message": ...}` (400, `JsonHTTPResponseWithMessage`) and
//! `{"status": 404, "message": ...}` (`JsonHTTPResponse`).

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use gc_utils::py_json_dumps;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub body: Value,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    /// `JsonHTTPResponseWithMessage(message)` — status 400.
    pub fn msg(message: impl Into<String>) -> Self {
        ApiError {
            status: 400,
            body: json!({ "message": message.into() }),
        }
    }

    /// `create_task_not_found_error`.
    pub fn task_not_found(task_id: i64) -> Self {
        ApiError {
            status: 404,
            body: json!({ "status": 404, "message": format!("Task {task_id} not found") }),
        }
    }

    /// Unexpected server-side failure (Python: an unhandled exception → 500).
    pub fn internal(e: impl std::fmt::Display) -> Self {
        ApiError {
            status: 500,
            body: json!({ "message": e.to_string() }),
        }
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        ApiError::internal(e)
    }
}

impl From<gc_utils::Error> for ApiError {
    fn from(e: gc_utils::Error) -> Self {
        ApiError::internal(e)
    }
}

/// CORS headers botasaurus adds to every response.
pub fn add_cors(h: &mut axum::http::HeaderMap, download: bool) {
    use axum::http::HeaderValue as V;
    h.insert("Access-Control-Allow-Origin", V::from_static("*"));
    h.insert(
        "Access-Control-Allow-Methods",
        V::from_static(if download {
            "GET, POST, PUT, OPTIONS"
        } else {
            "GET, POST, PUT, PATCH, DELETE, OPTIONS"
        }),
    );
    h.insert(
        "Access-Control-Allow-Headers",
        V::from_static("Origin, Accept, Content-Type, X-Requested-With, X-CSRF-Token"),
    );
    if download {
        h.insert(
            "Access-Control-Expose-Headers",
            V::from_static("Content-Disposition"),
        );
    }
}

/// A JSON body as Python's `json.dumps` writes it.
pub fn json_response(status: u16, v: &Value) -> Response {
    let mut r = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        py_json_dumps(v),
    )
        .into_response();
    r.headers_mut().insert(
        "Content-Type",
        axum::http::HeaderValue::from_static("application/json"),
    );
    add_cors(r.headers_mut(), false);
    r
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        json_response(self.status, &self.body)
    }
}
