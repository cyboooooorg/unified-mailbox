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
    /// The provider connects with a password, not through OAuth: use
    /// `POST /accounts/imap`.
    ProviderUsesPassword,
    /// The mail server refused the user name or the password.
    LoginRefused,
    /// The mail server lacks what the server needs: `STARTTLS` when asked
    /// for, or `MOVE`.
    ServerUnsupported,
    /// The mail server cannot be reached or used now: try again later.
    ProviderUnavailable,
    /// The address is already connected: reconnect that account.
    AccountExists,
    /// The account with that address is being removed: try again once it is.
    AccountRemoving,
    /// Going active needs `confirm: true`; a link to a file that has a
    /// warning needs `confirmed: true`.
    ConfirmationRequired,
    /// The mail may only be shown as text.
    FormattedViewRefused,
    /// The mailbox no longer has the mail; its text is still here.
    MailMissing,
    /// The move was undone before.
    MoveAlreadyUndone,
    /// The mail belongs to no known conversation.
    NoConversation,
    /// The user sent the mail: it is never sorted.
    MailSent,
    /// The mail failed DMARC, has no sender or is flagged as phishing: its
    /// sender cannot be trusted from it.
    SenderNotVerified,
    /// No tag has that key; or none was asked for, and the mail had one.
    UnknownTag,
    /// The mail has no such file.
    AttachmentNotFound,
    /// The file is over 50 MB.
    AttachmentTooLarge,
    /// The file is a link to one kept elsewhere: open it in its mailbox.
    AttachmentNotDownloadable,
    Internal,
}

impl ErrorCode {
    fn status(self) -> StatusCode {
        match self {
            ErrorCode::InvalidPairingCode => StatusCode::BAD_REQUEST,
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::FormattedViewRefused => StatusCode::FORBIDDEN,
            ErrorCode::NotFound | ErrorCode::AttachmentNotFound => StatusCode::NOT_FOUND,
            ErrorCode::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            ErrorCode::PayloadTooLarge | ErrorCode::AttachmentTooLarge => {
                StatusCode::PAYLOAD_TOO_LARGE
            }
            ErrorCode::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::InvalidRequest
            | ErrorCode::ProviderNotConfigured
            | ErrorCode::ProviderUsesPassword
            | ErrorCode::LoginRefused
            | ErrorCode::ServerUnsupported
            | ErrorCode::UnknownTag => StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::ProviderUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::TagNameTaken
            | ErrorCode::TagProtected
            | ErrorCode::TagInUse
            | ErrorCode::TrustedSenderExists
            | ErrorCode::TrustedSenderFromConfig
            | ErrorCode::AccountExists
            | ErrorCode::AccountRemoving
            | ErrorCode::ConfirmationRequired
            | ErrorCode::MailMissing
            | ErrorCode::MoveAlreadyUndone
            | ErrorCode::NoConversation
            | ErrorCode::MailSent
            | ErrorCode::SenderNotVerified
            | ErrorCode::AttachmentNotDownloadable => StatusCode::CONFLICT,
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
            E::UsesPassword => ApiError::new(
                ErrorCode::ProviderUsesPassword,
                "this provider connects with a password",
            ),
            E::NotFound => ApiError::new(ErrorCode::NotFound, "account not found"),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::PasswordConnectError> for ApiError {
    fn from(err: application::PasswordConnectError) -> ApiError {
        use application::PasswordConnectError as E;
        use ports::ConnectFailure as F;
        match err {
            E::ProviderNotConfigured => ApiError::new(
                ErrorCode::ProviderNotConfigured,
                "provider not configured on the server",
            ),
            E::InvalidEmail => ApiError::new(ErrorCode::InvalidRequest, "invalid email"),
            E::AccountExists => ApiError::new(
                ErrorCode::AccountExists,
                "this address is already connected",
            ),
            E::AccountRemoving => {
                ApiError::new(ErrorCode::AccountRemoving, "this account is being removed")
            }
            E::NotFound => ApiError::new(ErrorCode::NotFound, "account not found"),
            E::Refused(F::LoginRefused) => ApiError::new(
                ErrorCode::LoginRefused,
                "the mail server refused the login; Proton Mail Bridge also does while it loads",
            ),
            E::Refused(F::Unsupported { detail }) => {
                ApiError::new(ErrorCode::ServerUnsupported, detail)
            }
            E::Refused(F::Invalid { field }) => {
                ApiError::new(ErrorCode::InvalidRequest, format!("invalid {field}"))
            }
            E::Refused(F::Unavailable { detail }) => {
                ApiError::new(ErrorCode::ProviderUnavailable, detail)
            }
            // The use case answers it as a step, not as an error.
            E::Refused(F::CertificateUnknown { .. }) => {
                ApiError::new(ErrorCode::ProviderUnavailable, "unknown certificate")
            }
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::LockMailError> for ApiError {
    fn from(err: application::LockMailError) -> ApiError {
        use application::LockMailError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "mail not found"),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::MarkReadError> for ApiError {
    fn from(err: application::MarkReadError) -> ApiError {
        use application::MarkReadError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "mail not found"),
            E::Unavailable { .. } => ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox cannot be reached or must be reconnected",
            ),
            E::Refused => ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox did not take the change",
            ),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::MuteError> for ApiError {
    fn from(err: application::MuteError) -> ApiError {
        use application::MuteError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "mail not found"),
            E::NoConversation => ApiError::new(
                ErrorCode::NoConversation,
                "the mail belongs to no known conversation",
            ),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::CorrectionError> for ApiError {
    fn from(err: application::CorrectionError) -> ApiError {
        use application::CorrectionError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "mail not found"),
            E::Sent => ApiError::new(ErrorCode::MailSent, "a sent mail is never sorted"),
            E::UnknownTag => ApiError::new(ErrorCode::UnknownTag, "no such tag for this mail"),
            E::Unavailable => ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox cannot be reached or must be reconnected",
            ),
            E::Refused => ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox did not take the change",
            ),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::TrustSenderError> for ApiError {
    fn from(err: application::TrustSenderError) -> ApiError {
        use application::TrustSenderError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "mail not found"),
            E::Sent => ApiError::new(ErrorCode::MailSent, "the user sent this mail"),
            E::NotVerified => ApiError::new(
                ErrorCode::SenderNotVerified,
                "the sender of this mail is not verified",
            ),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::UndoMoveError> for ApiError {
    fn from(err: application::UndoMoveError) -> ApiError {
        use application::UndoMoveError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "no such move"),
            E::AlreadyUndone => {
                ApiError::new(ErrorCode::MoveAlreadyUndone, "the move was already undone")
            }
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::OpenViewError> for ApiError {
    fn from(err: application::OpenViewError) -> ApiError {
        use application::OpenViewError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "mail not found"),
            E::Refused => ApiError::new(
                ErrorCode::FormattedViewRefused,
                "this mail may only be shown as text",
            ),
            E::Missing => ApiError::new(
                ErrorCode::MailMissing,
                "the mailbox no longer has this mail",
            ),
            E::Unavailable => ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox cannot be reached, refuses or must be reconnected",
            ),
            E::Repository(e) => e.into(),
        }
    }
}

impl From<application::AttachmentError> for ApiError {
    fn from(err: application::AttachmentError) -> ApiError {
        use application::AttachmentError as E;
        match err {
            E::NotFound => ApiError::new(ErrorCode::NotFound, "mail not found"),
            E::Missing => ApiError::new(
                ErrorCode::MailMissing,
                "the mailbox no longer has this mail",
            ),
            E::UnknownAttachment => {
                ApiError::new(ErrorCode::AttachmentNotFound, "the mail has no such file")
            }
            E::CloudLink => ApiError::new(
                ErrorCode::AttachmentNotDownloadable,
                "this file is a link to one kept elsewhere",
            ),
            E::TooLarge => ApiError::new(ErrorCode::AttachmentTooLarge, "the file is too large"),
            E::ConfirmationRequired(_) => ApiError::new(
                ErrorCode::ConfirmationRequired,
                "downloading this file needs a confirmation",
            ),
            E::Unavailable => ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox cannot be reached, is too slow or must be reconnected",
            ),
            E::Refused => ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox refused to give it",
            ),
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
