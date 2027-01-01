//! Moving mails and putting them back.

use application::{MailJob, TrustPreview};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use domain::{EmailAddress, JobId, MailId, UserMove};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::accounts::JobStartedDto;
use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::senders::TrustedSenderKindDto;
use crate::state::AppState;

/// Most mails `POST /mails/move` takes at once.
const MOVE_MAX: usize = 1_000;

/// Where the user may send mails.
#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MoveTargetDto {
    Archive,
    Inbox,
    Junk,
    Trash,
}

impl From<MoveTargetDto> for UserMove {
    fn from(to: MoveTargetDto) -> Self {
        match to {
            MoveTargetDto::Archive => UserMove::Archive,
            MoveTargetDto::Inbox => UserMove::Inbox,
            MoveTargetDto::Junk => UserMove::Junk,
            MoveTargetDto::Trash => UserMove::Trash,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MoveMailsRequest {
    /// 1 to 1,000 mails.
    #[schema(min_items = 1, max_items = 1000)]
    pub ids: Vec<i64>,
    pub to: MoveTargetDto,
}

#[derive(Debug, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct ArchiveSenderDto {
    /// One address, whatever its case.
    pub sender: String,
}

impl ArchiveSenderDto {
    fn address(&self) -> Result<EmailAddress, ApiError> {
        EmailAddress::parse(&self.sender)
            .map_err(|_| ApiError::new(ErrorCode::InvalidRequest, "sender must be an address"))
    }
}

/// The mails "archive all" would take now.
#[derive(Debug, Serialize, ToSchema)]
pub struct ArchivableDto {
    pub count: u64,
}

/// What trusting the sender of a mail would do now.
#[derive(Debug, Serialize, ToSchema)]
pub struct TrustSenderDto {
    /// What would be trusted: the domain of the sender, without `@`, or its
    /// address when the domain is a public one.
    pub pattern: String,
    pub kind: TrustedSenderKindDto,
    /// Already trusted, itself or through a parent domain.
    pub trusted: bool,
    /// This mail would come back to the inbox.
    pub rescues_mail: bool,
    /// How many other mails would.
    pub others: u64,
}

impl From<TrustPreview> for TrustSenderDto {
    fn from(preview: TrustPreview) -> Self {
        TrustSenderDto {
            pattern: preview.pattern.as_str().to_owned(),
            kind: preview.pattern.kind().into(),
            trusted: preview.trusted,
            rescues_mail: preview.rescues_mail,
            others: preview.others as u64,
        }
    }
}

fn started(job: MailJob) -> (StatusCode, Json<JobStartedDto>) {
    tokio::spawn(job.work);
    let job_id = job.job_id.get();
    (StatusCode::ACCEPTED, Json(JobStartedDto { job_id }))
}

/// Moves mails, in a `mails_move` job.
///
/// The job counts what became of them: `moved`, `skipped` (already there, in
/// the trash unless the inbox is asked for, or sent by the user) and
/// `failed` (refused, out of reach, or no longer stored; not tried again).
/// What Claude had planned for these mails is dropped. Applies in dry-run
/// mode and to locked mails too.
#[utoipa::path(post, path = "/mails/move", operation_id = "move_mails",
    request_body = MoveMailsRequest,
    responses(
        (status = 202, description = "Job started", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body, no mail, or more than 1,000", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn move_mails(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<MoveMailsRequest>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    if body.ids.is_empty() || body.ids.len() > MOVE_MAX {
        let message = format!("ids must hold 1 to {MOVE_MAX} mails");
        return Err(ApiError::new(ErrorCode::InvalidRequest, message));
    }
    let ids: Vec<MailId> = body.ids.into_iter().map(MailId::new).collect();
    let actor = device.actor();
    let job = state.move_mails.execute(&ids, body.to.into(), &actor);
    Ok(started(job.await?))
}

/// Puts back the mails a `mails_move` job moved, in a `mails_move_undo` job.
///
/// Once per job, running or not: the mails it has not reached stay where
/// they are. A mail moved since is left alone (`skipped`). Undoing a job of
/// `POST /mails/{id}/trust-sender` also stops trusting the sender, unless it
/// was trusted before.
#[utoipa::path(post, path = "/mails/moves/{job_id}/undo", operation_id = "undo_move",
    params(("job_id" = i64, Path, description = "The `mails_move` job")),
    responses(
        (status = 202, description = "Job started", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Not a job that moves mails, or one forgotten (30 days)", body = ErrorBody),
        (status = 409, description = "Already undone (`move_already_undone`)", body = ErrorBody),
        (status = 422, description = "Malformed id", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn undo_move(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(job): ApiPath<i64>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    let actor = device.actor();
    let undo = state.undo_move.execute(JobId::new(job), &actor);
    Ok(started(undo.await?))
}

/// Counts the mails of a sender that archiving them all would take.
///
/// Those in the inbox of any account, whatever their age, but the locked
/// ones and those missing from their mailbox.
#[utoipa::path(get, path = "/mails/archive-sender", operation_id = "count_sender_to_archive",
    params(ArchiveSenderDto),
    responses(
        (status = 200, description = "The count", body = ArchivableDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 422, description = "Not an address", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn count_sender_to_archive(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<ArchiveSenderDto>,
) -> Result<Json<ArchivableDto>, ApiError> {
    let count = state.archive_sender.count(&query.address()?).await?;
    Ok(Json(ArchivableDto {
        count: count as u64,
    }))
}

/// Archives the mails of a sender that are in the inbox, in a `mails_move`
/// job that can be undone like any other.
#[utoipa::path(post, path = "/mails/archive-sender", operation_id = "archive_sender",
    request_body = ArchiveSenderDto,
    responses(
        (status = 202, description = "Job started", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body, or not an address", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn archive_sender(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<ArchiveSenderDto>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    let sender = body.address()?;
    let actor = device.actor();
    Ok(started(
        state.archive_sender.execute(&sender, &actor).await?,
    ))
}

/// Tells what trusting the sender of a mail would do.
#[utoipa::path(get, path = "/mails/{id}/trust-sender", operation_id = "preview_trust_sender",
    params(("id" = i64, Path, description = "The mail")),
    responses(
        (status = 200, description = "What it would do", body = TrustSenderDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "No such mail", body = ErrorBody),
        (status = 409, description = "Sent by the user (`mail_sent`), or its sender may not be trusted from it (`sender_not_verified`)", body = ErrorBody),
        (status = 422, description = "Malformed id", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn preview_trust_sender(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<TrustSenderDto>, ApiError> {
    let preview = state.trust_sender.preview(MailId::new(id)).await?;
    Ok(Json(preview.into()))
}

/// Trusts the sender of a mail, and takes its mails out of the junk.
///
/// In a `mails_move` job, empty when there is none to move. The mail itself
/// comes back, then the others of every account that passed DMARC, unless
/// flagged as phishing, confirmed as spam or locked. A sender already trusted
/// is no error. Undoing the job also stops trusting the sender, unless it was
/// trusted before. Applies in dry-run mode too.
#[utoipa::path(post, path = "/mails/{id}/trust-sender", operation_id = "trust_sender",
    params(("id" = i64, Path, description = "The mail")),
    responses(
        (status = 202, description = "Sender trusted, job started", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "No such mail", body = ErrorBody),
        (status = 409, description = "Sent by the user (`mail_sent`), or its sender may not be trusted from it (`sender_not_verified`)", body = ErrorBody),
        (status = 422, description = "Malformed id", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn trust_sender(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    let actor = device.actor();
    let job = state.trust_sender.execute(MailId::new(id), &actor);
    Ok(started(job.await?))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(move_mails))
        .routes(routes!(undo_move))
        .routes(routes!(count_sender_to_archive, archive_sender))
        .routes(routes!(preview_trust_sender, trust_sender))
}
