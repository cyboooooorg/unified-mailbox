//! Sync routes: the status of the loop, its pause, a manual sync and a
//! full resync.

use application::sync::{ResyncOptions, SyncStatus};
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
    /// A sync cycle (the incremental passes) is running. A resync round
    /// running on its own does not count.
    pub running: bool,
    /// When the next cycle starts; `null` when unknown (paused, or the
    /// loop has not started a wait yet).
    #[schema(required = true, inline)]
    pub next_sync_at: Option<DateTime<Utc>>,
    /// The inbox mails found in the mailboxes that are not in the index
    /// yet, because the classifier is paused or the sync is catching up.
    /// No list shows them. `sync_changed` says when it changes.
    pub waiting: u64,
}

impl From<SyncStatus> for SyncStatusDto {
    fn from(status: SyncStatus) -> Self {
        SyncStatusDto {
            paused: status.paused,
            running: status.running,
            next_sync_at: status.next_sync_at,
            waiting: status.waiting,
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

/// Says that a client waits for a mail, such as a one-time code.
///
/// For 90 seconds, the mailboxes are read every 15 seconds at least, instead
/// of `POLL_INTERVAL`, and at once when they were to wait longer. Send it
/// again while it is true. Nothing changes while the sync is paused.
#[utoipa::path(post, path = "/sync/watch", operation_id = "watch_mails",
    responses(
        (status = 204, description = "Noted"),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
    ))]
async fn watch_mails(_: CurrentDevice, State(state): State<AppState>) -> StatusCode {
    state.watch_mails.execute();
    StatusCode::NO_CONTENT
}

/// Options of a resync request.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct ResyncRequest {
    /// Accept the missing mails of every suspended prune. Defaults to
    /// `false`.
    #[serde(default)]
    pub confirm_prune: bool,
    /// Make the label check walk every stored mail outside the trash
    /// and the gone mails, and replace the label that disagrees with the
    /// stored category. Defaults to `false`.
    #[serde(default)]
    pub sync_labels: bool,
}

/// Asks for a full resync of every account: each re-reads its mailbox's
/// inventory in the next resync round, even while the sync is paused,
/// then checks its labels, classifying the mails stored without a
/// category. Requests made before a resync round starts share one job, which takes one
/// step per account and sums the accounts' counters (`new`, `moved`,
/// `read`, `gone`, `back`, `inventory_cut`, `inventory_failed`,
/// `labeled`, `relabeled` (labels replaced because they disagreed with
/// the stored category), `adopted`, `classified`, `unclassified`, `simulated`,
/// `label_failed` (failed writes, fetches or label listings, and mails
/// the classifier rejected or gave up on; a mail's failed write counts
/// once per run), `label_listing_cut` (accounts whose label listing was
/// cut at least once during the job, so the mails absent from it were
/// left until a complete listing), `label_abandoned`
/// (accounts whose label check ended without the classifier), then the prune's: `pruned` (rows removed from the
/// index), `prune_waiting` (gone rows still within the 12 hour delay) and
/// `prune_suspended` (accounts whose prune the breaker suspended)):
/// follow it with the `job` events and `GET /api/v1/jobs/{id}`.
///
/// The optional body `{"confirm_prune": true}` accepts, before the
/// request, the missing mails of every account whose last prune is
/// `suspended` (see `prune` of an account): one audited confirmation per
/// such account, by this device. The 12 hour delay and the inventory
/// checks still apply, and a run that finds more missing mails than were
/// accepted suspends again. Without a body, or with `false`, nothing is
/// accepted.
///
/// The optional body `{"sync_labels": true}` makes the label check walk
/// every stored mail outside the trash and the gone mails, the stored
/// category replacing a label that disagrees with it. It writes in dry-run
/// too, sets at most 5,000 labels per pass and resumes over the next passes.
/// A request made during a run applies to the next run.
#[utoipa::path(post, path = "/sync/resync", operation_id = "request_resync",
    request_body(content = ResyncRequest, description = "Optional"),
    responses(
        (status = 202, description = "Resync requested", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn request_resync(
    device: CurrentDevice,
    State(state): State<AppState>,
    body: Option<ApiJson<ResyncRequest>>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    let options = body.map_or_else(ResyncOptions::default, |ApiJson(body)| ResyncOptions {
        confirm_prune: body.confirm_prune,
        sync_labels: body.sync_labels,
    });
    let id = state
        .request_resync
        .execute(&device.actor(), options)
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobStartedDto { job_id: id.get() }),
    ))
}

/// Marks the resync body optional: `request_body(content = ...)` cannot
/// say so without a `null` alternative, which the route rejects. Applied
/// to the merged document, once the routes are in it.
pub(crate) fn make_resync_body_optional(openapi: &mut utoipa::openapi::OpenApi) {
    let body = openapi
        .paths
        .paths
        .get_mut("/api/v1/sync/resync")
        .and_then(|item| item.post.as_mut())
        .and_then(|operation| operation.request_body.as_mut())
        .expect("the resync request body is declared");
    body.required = None;
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_sync, request_sync))
        .routes(routes!(request_resync))
        .routes(routes!(set_sync_paused))
        .routes(routes!(watch_mails))
}
