//! Locking mails.

use application::LockInMailbox;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use domain::MailId;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::accounts::JobStartedDto;
use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::{ApiJson, ApiPath};
use crate::state::AppState;

/// Most mails `POST /mails/lock` takes at once.
const LOCK_MAX: usize = 1_000;

#[derive(Debug, Deserialize, ToSchema)]
pub struct LockMailRequest {
    /// `false` unlocks the mail.
    pub locked: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct LockMailsRequest {
    /// 1 to 1,000 mails.
    #[schema(min_items = 1, max_items = 1000)]
    pub ids: Vec<i64>,
    /// `false` unlocks the mails.
    pub locked: bool,
}

/// Where the mailbox stands on a lock.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LockInMailboxDto {
    /// It holds the same.
    Written,
    /// It did not take it yet: the server tries again at each pass.
    Waiting,
    /// It cannot hold a lock where the mail is: the lock stays on the
    /// server.
    Unsupported,
}

impl From<LockInMailbox> for LockInMailboxDto {
    fn from(state: LockInMailbox) -> Self {
        match state {
            LockInMailbox::Written => LockInMailboxDto::Written,
            LockInMailbox::Waiting => LockInMailboxDto::Waiting,
            LockInMailbox::Unsupported => LockInMailboxDto::Unsupported,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MailLockDto {
    pub mailbox: LockInMailboxDto,
}

/// Locks or unlocks a mail: Claude does not move a locked mail.
///
/// The server holds the lock at once, whatever the mailbox answers;
/// `mailbox` says whether it is there too. Applies in dry-run mode too.
#[utoipa::path(put, path = "/mails/{id}/lock", operation_id = "lock_mail",
    params(("id" = i64, Path, description = "Mail id")),
    request_body = LockMailRequest,
    responses(
        (status = 200, description = "Locked or unlocked", body = MailLockDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or one missing from its mailbox", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn lock_mail(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<LockMailRequest>,
) -> Result<Json<MailLockDto>, ApiError> {
    let mailbox = state
        .lock_mail
        .execute(MailId::new(id), body.locked, &device.actor())
        .await?;
    Ok(Json(MailLockDto {
        mailbox: mailbox.into(),
    }))
}

/// Locks or unlocks mails, in a `mails_lock` job.
///
/// The server holds every lock before it answers; the job writes them to
/// the mailboxes. It counts `waiting` (the server tries again at each pass)
/// and `unsupported` (the mailbox cannot hold it). A mail that no longer
/// exists, or is missing from its mailbox, counts in `failed`. Applies in
/// dry-run mode too.
#[utoipa::path(post, path = "/mails/lock", operation_id = "lock_mails",
    request_body = LockMailsRequest,
    responses(
        (status = 202, description = "Job started", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body, no mail, or more than 1,000", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn lock_mails(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<LockMailsRequest>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    if body.ids.is_empty() || body.ids.len() > LOCK_MAX {
        let message = format!("ids must hold 1 to {LOCK_MAX} mails");
        return Err(ApiError::new(ErrorCode::InvalidRequest, message));
    }
    let ids: Vec<MailId> = body.ids.into_iter().map(MailId::new).collect();
    let started = state
        .lock_many_mails
        .execute(&ids, body.locked, &device.actor())
        .await?;
    tokio::spawn(started.work);
    Ok((
        StatusCode::ACCEPTED,
        Json(JobStartedDto {
            job_id: started.job_id.get(),
        }),
    ))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(lock_mail))
        .routes(routes!(lock_mails))
}
