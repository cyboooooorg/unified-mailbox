//! Correcting what Claude said of a mail.

use application::tag_of;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use domain::{MailId, TagKey};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::{ApiJson, ApiPath};
use crate::state::AppState;

/// The most mails one request confirms.
const CONFIRM_MAX: usize = 1000;

#[derive(Debug, Deserialize, ToSchema)]
pub struct CorrectTagRequest {
    /// The key of the tag. Null puts back no tag: refused on a mail that has
    /// one and was never corrected.
    #[schema(required = true)]
    // Required: a body without it would otherwise read as null.
    #[serde(deserialize_with = "Option::deserialize")]
    pub tag: Option<String>,
    /// To undo a correction: what the phishing flag was. Left out, a tag
    /// other than spam clears it.
    #[serde(default)]
    pub is_phishing: Option<bool>,
}

/// What a correction replaced: the same body undoes it.
#[derive(Debug, Serialize, ToSchema)]
pub struct TagBeforeDto {
    /// Null when the mail had no tag.
    #[schema(required = true)]
    pub tag: Option<String>,
    pub is_phishing: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TagCorrectedDto {
    pub before: TagBeforeDto,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FlagPhishingRequest {
    /// `false` clears the flag.
    pub phishing: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ConfirmSpamRequest {
    /// 1 to 1,000 mails.
    pub ids: Vec<i64>,
    /// `false` takes the confirmation back.
    pub confirmed: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SpamConfirmedDto {
    /// The mails that changed: the ones to undo.
    pub changed: Vec<i64>,
}

/// Changes the tag of a mail.
///
/// In its mailbox, then here; the mail does not move, and the move Claude had
/// planned for it is dropped. A tag other than spam clears the phishing flag.
/// Once corrected away from spam, the later mails of its sender that pass
/// DMARC no longer go to the junk. Applies in dry-run mode too.
#[utoipa::path(put, path = "/mails/{id}/tag", operation_id = "correct_tag",
    params(("id" = i64, Path, description = "Mail id")),
    request_body = CorrectTagRequest,
    responses(
        (status = 200, description = "Changed", body = TagCorrectedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or missing from its mailbox", body = ErrorBody),
        (status = 409, description = "The user sent the mail (`mail_sent`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body, or no such tag for this mail (`unknown_tag`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "The mailbox did not take the tag, or its answer was lost: nothing changed here (`provider_unavailable`)", body = ErrorBody),
    ))]
async fn correct_tag(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<CorrectTagRequest>,
) -> Result<Json<TagCorrectedDto>, ApiError> {
    // On its own: a client that leaves meanwhile must not stop it between the
    // mailbox and the index.
    let correction = tokio::spawn(async move {
        let (tag, actor) = (body.tag.as_deref(), device.actor());
        let correct = &state.correct_tag;
        correct
            .execute(MailId::new(id), tag, body.is_phishing, &actor)
            .await
    });
    let before = correction
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "the correction stopped"))??;
    Ok(Json(TagCorrectedDto {
        before: TagBeforeDto {
            tag: tag_of(&before).map(TagKey::as_str).map(str::to_owned),
            is_phishing: before.is_phishing,
        },
    }))
}

/// Flags a mail as phishing, or clears the flag.
///
/// Neither its mailbox nor its tag changes. The move Claude had planned for
/// it is dropped. A flagged mail may only be shown as text.
#[utoipa::path(put, path = "/mails/{id}/phishing", operation_id = "flag_phishing",
    params(("id" = i64, Path, description = "Mail id")),
    request_body = FlagPhishingRequest,
    responses(
        (status = 204, description = "Flagged or cleared"),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or missing from its mailbox", body = ErrorBody),
        (status = 409, description = "The user sent the mail (`mail_sent`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn flag_phishing(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<FlagPhishingRequest>,
) -> Result<StatusCode, ApiError> {
    let flag = &state.flag_phishing;
    flag.execute(MailId::new(id), body.phishing, &device.actor())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Confirms that mails of the junk are spam, or takes it back.
///
/// They stay in the junk, and nothing changes in their mailbox. A mail
/// outside the junk, unknown, missing from its mailbox, sent by the user or
/// already so is left alone.
#[utoipa::path(post, path = "/mails/confirm-spam", operation_id = "confirm_spam",
    request_body = ConfirmSpamRequest,
    responses(
        (status = 200, description = "The mails that changed", body = SpamConfirmedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body, no mail, or more than 1,000", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn confirm_spam(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<ConfirmSpamRequest>,
) -> Result<Json<SpamConfirmedDto>, ApiError> {
    if body.ids.is_empty() || body.ids.len() > CONFIRM_MAX {
        let message = format!("ids must hold 1 to {CONFIRM_MAX} mails");
        return Err(ApiError::new(ErrorCode::InvalidRequest, message));
    }
    let ids: Vec<MailId> = body.ids.into_iter().map(MailId::new).collect();
    let confirm = &state.confirm_spam;
    let changed = confirm
        .execute(&ids, body.confirmed, &device.actor())
        .await?;
    Ok(Json(SpamConfirmedDto {
        changed: changed.into_iter().map(|id| id.get()).collect(),
    }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(correct_tag))
        .routes(routes!(flag_phishing))
        .routes(routes!(confirm_spam))
}
