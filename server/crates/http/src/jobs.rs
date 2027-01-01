//! Job routes: the running jobs and one job's state.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use domain::{Job, JobId, JobStatus};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::ApiPath;
use crate::state::AppState;

/// Where a job stands.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobStatusDto {
    Running,
    Succeeded,
    Failed,
    /// The server stopped while the job ran.
    Interrupted,
}

impl From<JobStatus> for JobStatusDto {
    fn from(status: JobStatus) -> JobStatusDto {
        match status {
            JobStatus::Running => JobStatusDto::Running,
            JobStatus::Succeeded => JobStatusDto::Succeeded,
            JobStatus::Failed => JobStatusDto::Failed,
            JobStatus::Interrupted => JobStatusDto::Interrupted,
        }
    }
}

/// A long operation and its progress.
#[derive(Debug, Serialize, ToSchema)]
pub struct JobDto {
    pub id: i64,
    pub kind: String,
    pub status: JobStatusDto,
    /// Items processed, the failed ones included.
    pub done: u64,
    /// Items that failed, among those processed.
    pub failed: u64,
    /// Always present, `null` while the number of items is unknown.
    #[schema(required = true, nullable)]
    pub total: Option<u64>,
    /// Named totals of the job; absent when it has none. Per kind:
    /// `resync`, summed over its accounts: `new` (mails stored), `moved`,
    /// `read`, `gone`, `back` (mail state taken from the mailbox),
    /// `inventory_cut` and `inventory_failed` (accounts whose inventory
    /// was cut or failed, per pass), then the label check's: `labeled`
    /// (labels written again or after a classification), `relabeled`
    /// (labels a label sync replaced because they disagreed with the
    /// stored category), `adopted`
    /// (mailbox labels taken as the category), `classified`,
    /// `unclassified` (mails left without a classification), `simulated`
    /// (labels dry-run did not write), `label_failed` (failed writes,
    /// fetches or label listings, and mails the classifier rejected or
    /// gave up on; a mail's failed write counts once per run),
    /// `label_listing_cut` (accounts whose label listing was cut at
    /// least once during the job, so the mails absent from it were left
    /// until a complete listing) and
    /// `label_abandoned` (accounts whose label check ended without the
    /// classifier), then the prune's: `pruned` (rows removed from the index), `prune_waiting`
    /// (gone rows still within the delay) and `prune_suspended`
    /// (accounts whose prune the breaker suspended). `history_index`
    /// (one account's history pass): `indexed` (mails stored), `skipped`
    /// (mails left out: sent, junk, trash, a mail the account sent, an
    /// inbox mail inside the sync window, or gone meanwhile) and `known`
    /// (listed but already stored, mostly before the pass, plus mails the
    /// sync passes stored meanwhile).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counters: Option<BTreeMap<String, u64>>,
    /// Always present, `null` unless the job failed.
    #[schema(required = true, nullable)]
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Always present, `null` while the job runs.
    #[schema(required = true, nullable)]
    pub finished_at: Option<DateTime<Utc>>,
}

impl From<Job> for JobDto {
    fn from(job: Job) -> JobDto {
        JobDto {
            id: job.id.get(),
            kind: job.kind.as_str().to_owned(),
            status: job.status.into(),
            done: job.progress.done,
            failed: job.progress.failed,
            total: job.progress.total,
            counters: (!job.progress.counters.is_empty()).then_some(job.progress.counters),
            error: job.error,
            created_at: job.created_at,
            finished_at: job.finished_at,
        }
    }
}

/// Lists the running jobs, oldest first.
#[utoipa::path(get, path = "/jobs", operation_id = "list_jobs",
    responses(
        (status = 200, description = "The running jobs", body = Vec<JobDto>),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<Vec<JobDto>>, ApiError> {
    let jobs = state.list_active_jobs.execute().await?;
    Ok(Json(jobs.into_iter().map(JobDto::from).collect()))
}

/// Returns one job, running or finished.
#[utoipa::path(get, path = "/jobs/{id}", operation_id = "get_job",
    params(("id" = i64, Path, description = "Job id")),
    responses(
        (status = 200, description = "The job", body = JobDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown job", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn get(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<JobDto>, ApiError> {
    match state.get_job.execute(JobId::new(id)).await? {
        Some(job) => Ok(Json(job.into())),
        None => Err(ApiError::new(ErrorCode::NotFound, "job not found")),
    }
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(get))
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::{JobKind, JobProgress};

    use super::*;

    fn job(counters: &[(&str, u64)]) -> Job {
        Job {
            id: JobId::new(1),
            kind: JobKind::new("resync").unwrap(),
            status: JobStatus::Running,
            progress: JobProgress {
                counters: counters
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), *v))
                    .collect(),
                ..JobProgress::default()
            },
            error: None,
            created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            finished_at: None,
        }
    }

    #[test]
    fn job_dto_has_counters_only_when_some() {
        let empty = serde_json::to_value(JobDto::from(job(&[]))).unwrap();
        assert!(empty.get("counters").is_none());
        let some = serde_json::to_value(JobDto::from(job(&[("moved", 2)]))).unwrap();
        assert_eq!(some["counters"], serde_json::json!({ "moved": 2 }));
    }
}
