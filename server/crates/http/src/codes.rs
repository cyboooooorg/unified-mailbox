//! The one-time codes just received.

use application::ReceivedCode;
use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::state::AppState;

/// A sign-in or verification code found in a mail. No `Debug`: the code is
/// a secret.
#[derive(Serialize, ToSchema)]
pub struct CodeDto {
    /// As it is to be typed: digits, or capitals and digits with an
    /// optional hyphen.
    pub code: String,
    pub account_id: i64,
    #[schema(required = true)]
    pub sender: Option<String>,
    /// Written by the sender: untrusted.
    #[schema(required = true)]
    pub sender_name: Option<String>,
    pub received_at: DateTime<Utc>,
    /// When it leaves the list, 15 minutes after its reception.
    pub expires_at: DateTime<Utc>,
    /// `null` until the mail is in the index: Claude may still be reading it.
    #[schema(required = true)]
    pub mail_id: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct CodesDto {
    /// The newest first.
    pub items: Vec<CodeDto>,
}

impl From<ReceivedCode> for CodeDto {
    fn from(code: ReceivedCode) -> Self {
        CodeDto {
            code: code.code.as_str().to_owned(),
            account_id: code.account.get(),
            sender: code.sender.map(|sender| sender.as_str().to_owned()),
            sender_name: code.sender_name,
            received_at: code.received_at,
            expires_at: code.expires_at,
            mail_id: code.mail.map(|id| id.get()),
        }
    }
}

/// Lists the one-time codes received in the last 15 minutes.
///
/// Found by rules when the server reads a mail, before Claude does. Only for a
/// mail of the inbox whose sender passed DMARC; a code leaves the list when its
/// mail turns out to be spam or phishing, or goes to the trash. `codes_changed`
/// says that one came, `mails_changed` that one may have left.
#[utoipa::path(get, path = "/codes", operation_id = "list_codes",
    responses(
        (status = 200, description = "The codes", body = CodesDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_codes(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<CodesDto>, ApiError> {
    let codes = state.list_codes.execute().await?;
    Ok(Json(CodesDto {
        items: codes.into_iter().map(CodeDto::from).collect(),
    }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(list_codes))
}
