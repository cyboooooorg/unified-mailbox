//! Sync routes: the status of the loop, its pause, a manual sync and a
//! full resync.

use application::sync::SyncStatus;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::accounts::JobStartedDto;
use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::extract::ApiJson;
use crate::state::AppState;

/// What the sync loop is doing.
#[derive(Debug, Serialize, ToSchema)]
pub struct SyncStatusDto {
    /// The automatic sync is paused, for every device.
    pub paused: bool,
    /// A cycle is running.
    pub running: bool,
    /// When the next cycle starts; `null` when unknown (paused, or the
    /// loop has not started a wait yet).
    #[schema(required = true, inline)]
    pub next_sync_at: Option<DateTime<Utc>>,
}

impl From<SyncStatus> for SyncStatusDto {
    fn from(status: SyncStatus) -> Self {
        SyncStatusDto {
            paused: status.paused,
            running: status.running,
            next_sync_at: status.next_sync_at,
        }
    }
}

/// The pause to set.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SyncPausedDto {
    pub paused: bool,
}

/// Returns the state of the sync loop.
#[utoipa::path(get, path = "/sync", operation_id = "get_sync",
    responses(
        (status = 200, description = "The sync status", body = SyncStatusDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn get_sync(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<SyncStatusDto>, ApiError> {
    Ok(Json(state.get_sync_status.execute().await?.into()))
}

/// Pauses or resumes the automatic sync; every client is told through the
/// event stream. A manual sync still works while paused.
#[utoipa::path(put, path = "/sync/paused", operation_id = "set_sync_paused",
    request_body = SyncPausedDto,
    responses(
        (status = 200, description = "The status after the change", body = SyncStatusDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn set_sync_paused(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(update): ApiJson<SyncPausedDto>,
) -> Result<Json<SyncStatusDto>, ApiError> {
    let status = state
        .set_sync_paused
        .execute(&device.actor(), update.paused)
        .await?;
    Ok(Json(status.into()))
}

/// Asks for a sync now. Requests made before a cycle takes them share one
/// job: follow it with the `job` events and `GET /api/v1/jobs/{id}`.
#[utoipa::path(post, path = "/sync", operation_id = "request_sync",
    responses(
        (status = 202, description = "Sync requested", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn request_sync(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    let id = state.request_sync.execute().await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobStartedDto { job_id: id.get() }),
    ))
}

/// Asks for a full resync of every account: each re-reads its mailbox's
/// inventory on its next cycle, even while the sync is paused, then
/// checks its labels, classifying the mails stored without a category.
/// Requests made before a cycle starts share one job, which takes one
/// step per account and sums the accounts' counters (`new`, `moved`,
/// `read`, `gone`, `back`, `inventory_cut`, `inventory_failed`,
/// `labeled`, `adopted`, `classified`, `unclassified`, `simulated`,
/// `label_failed`): follow it with the `job` events and
/// `GET /api/v1/jobs/{id}`.
#[utoipa::path(post, path = "/sync/resync", operation_id = "request_resync",
    responses(
        (status = 202, description = "Resync requested", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn request_resync(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    let id = state.request_resync.execute().await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobStartedDto { job_id: id.get() }),
    ))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_sync, request_sync))
        .routes(routes!(request_resync))
        .routes(routes!(set_sync_paused))
}
