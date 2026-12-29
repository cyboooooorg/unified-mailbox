//! Moving mails and putting them back.

use application::MailJob;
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
/// they are. A mail moved since is left alone (`skipped`).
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

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(move_mails))
        .routes(routes!(undo_move))
        .routes(routes!(count_sender_to_archive, archive_sender))
}
