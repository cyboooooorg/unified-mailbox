//! Muting conversations.

use application::Archiving;
use axum::Json;
use axum::extract::State;
use domain::MailId;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiPath};
use crate::state::AppState;

#[derive(Debug, Deserialize, ToSchema)]
pub struct MuteMailRequest {
    /// `false` unmutes the conversation.
    pub muted: bool,
}

/// What muting a conversation archives.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailMuteDto {
    /// The `mails_move` job that archives them, to undo it; null when there
    /// is nothing to archive.
    #[schema(required = true)]
    pub job_id: Option<i64>,
    /// The mails it archives.
    pub archiving: Vec<i64>,
}

/// Mutes or unmutes the conversation of a mail.
///
/// Muting archives what the conversation left in the inbox, but the locked
/// mails; what comes next in it is archived without Claude. Unmuting moves
/// nothing: to take a mute back, unmute, then undo its job. Applies in
/// dry-run mode too.
#[utoipa::path(put, path = "/mails/{id}/mute", operation_id = "mute_mail",
    params(("id" = i64, Path, description = "Mail id")),
    request_body = MuteMailRequest,
    responses(
        (status = 200, description = "Muted or unmuted", body = MailMuteDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail", body = ErrorBody),
        (status = 409, description = "The mail belongs to no known conversation (`no_conversation`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn mute_mail(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<MuteMailRequest>,
) -> Result<Json<MailMuteDto>, ApiError> {
    let Archiving { mails, job } = state
        .mute_conversation
        .execute(MailId::new(id), body.muted, &device.actor())
        .await?;
    let job_id = job.map(|job| {
        tokio::spawn(job.work);
        job.job_id.get()
    });
    Ok(Json(MailMuteDto {
        job_id,
        archiving: mails.into_iter().map(|id| id.get()).collect(),
    }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(mute_mail))
}
