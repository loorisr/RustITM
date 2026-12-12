use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::dem::DemError;

#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub message: String,
    pub itm_code: Option<i32>,
}

impl AppError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.into(),
            itm_code: None,
        }
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: msg.into(),
            itm_code: None,
        }
    }
    pub fn unavailable(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: msg.into(),
            itm_code: None,
        }
    }
}

impl From<itm::ItmError> for AppError {
    fn from(e: itm::ItmError) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: e.message().into(),
            itm_code: Some(e.code()),
        }
    }
}

impl From<DemError> for AppError {
    fn from(e: DemError) -> Self {
        match &e {
            DemError::TooManyTiles { .. } => Self::bad_request(e.to_string()),
            DemError::Download { .. } => {
                tracing::error!(error = %e, "accès MNE");
                Self {
                    status: StatusCode::BAD_GATEWAY,
                    message: format!("accès MNE : {e}"),
                    itm_code: None,
                }
            }
            DemError::Decode { .. } | DemError::Io { .. } => {
                tracing::error!(error = %e, "données MNE");
                Self::internal(format!("MNE : {e}"))
            }
        }
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        let msg = format!("{e:#}");
        tracing::error!(error = %msg, "erreur interne");
        Self::internal(msg)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let body = json!({ "error": self.message, "itm_code": self.itm_code });
        (self.status, Json(body)).into_response()
    }
}
