//! The one error format of the API: `{"error": {"code", "message"}}`.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ports::RepositoryError;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Machine-readable error code, stable across versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidPairingCode,
    Unauthorized,
    NotFound,
    MethodNotAllowed,
    PayloadTooLarge,
    UnsupportedMediaType,
    InvalidRequest,
    TagNameTaken,
    TagProtected,
    TagInUse,
    TrustedSenderExists,
    TrustedSenderFromConfig,
    /// The provider has no OAuth client configured on the server.
    ProviderNotConfigured,
    /// Going active needs `confirm: true`.
    ConfirmationRequired,
    Internal,
}

impl ErrorCode {
    fn status(self) -> StatusCode {
        match self {
            ErrorCode::InvalidPairingCode => StatusCode::BAD_REQUEST,
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::NotFound => StatusCode::NOT_FOUND,
            ErrorCode::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            ErrorCode::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::InvalidRequest | ErrorCode::ProviderNotConfigured => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            ErrorCode::TagNameTaken
            | ErrorCode::TagProtected
            | ErrorCode::TagInUse
            | ErrorCode::TrustedSenderExists
            | ErrorCode::TrustedSenderFromConfig
            | ErrorCode::ConfirmationRequired => StatusCode::CONFLICT,
            ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

/// The error body of every non-2xx response.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ErrorDetail {
    pub code: ErrorCode,
    /// Human-readable, English; not meant to be parsed.
    pub message: String,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: ErrorCode,
    message: String,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ApiError {
        ApiError {
            status: code.status(),
            code,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            error: ErrorDetail {
                code: self.code,
                message: self.message,
            },
        };
        let mut response = (self.status, Json(body)).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

impl From<RepositoryError> for ApiError {
    fn from(err: RepositoryError) -> ApiError {
        tracing::error!(error = %err, "storage error");
        ApiError::new(ErrorCode::Internal, "internal error")
    }
}

impl From<application::TagUseCaseError> for ApiError {
    fn from(err: application::TagUseCaseError) -> ApiError {
        use application::TagUseCaseError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "tag not found"),
            E::NameTaken => ApiError::new(ErrorCode::TagNameTaken, "tag name taken"),
            E::Protected => ApiError::new(ErrorCode::TagProtected, "tag is protected"),
            E::InUse => ApiError::new(ErrorCode::TagInUse, "tag is in use"),
            E::Invalid(e) => ApiError::new(ErrorCode::InvalidRequest, e.to_string()),
            E::InvalidMoveTo => ApiError::new(ErrorCode::InvalidRequest, "invalid move_to"),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::SetModeError> for ApiError {
    fn from(err: application::SetModeError) -> ApiError {
        use application::SetModeError as E;
        match err {
            E::ConfirmationRequired => ApiError::new(
                ErrorCode::ConfirmationRequired,
                "switching to active mode needs a confirmation",
            ),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::SenderUseCaseError> for ApiError {
    fn from(err: application::SenderUseCaseError) -> ApiError {
        use application::SenderUseCaseError as E;
        match err {
            E::Invalid(e) => ApiError::new(ErrorCode::InvalidRequest, e.to_string()),
            E::Exists => ApiError::new(ErrorCode::TrustedSenderExists, "trusted sender exists"),
            E::FromConfig => ApiError::new(
                ErrorCode::TrustedSenderFromConfig,
                "trusted sender is set in the configuration",
            ),
            E::NotFound => ApiError::new(ErrorCode::NotFound, "trusted sender not found"),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::ConnectError> for ApiError {
    fn from(err: application::ConnectError) -> ApiError {
        use application::ConnectError as E;
        match err {
            E::ProviderNotConfigured => ApiError::new(
                ErrorCode::ProviderNotConfigured,
                "provider not configured on the server",
            ),
            E::NotFound => ApiError::new(ErrorCode::NotFound, "account not found"),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::RemoveError> for ApiError {
    fn from(err: application::RemoveError) -> ApiError {
        use application::RemoveError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "account not found"),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::HistoryError> for ApiError {
    fn from(err: application::HistoryError) -> ApiError {
        use application::HistoryError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "account not found"),
            E::Repository(e) => e.into(),
        }
    }
}
