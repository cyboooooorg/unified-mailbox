//! Pause, manual sync and status: what the client drives the loop with.

use std::sync::atomic::Ordering;

use chrono::{DateTime, Utc};
use domain::{Actor, AuditAction, AuditEntry, Event, JobId, JobKind, Resource};
use ports::RepositoryError;

use super::SYNC_JOB;
use crate::Deps;
use crate::jobs::StartJob;

/// What the loop is doing, for the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncStatus {
    pub paused: bool,
    /// A cycle is running.
    pub running: bool,
    /// When the next cycle starts, when known.
    pub next_sync_at: Option<DateTime<Utc>>,
}

/// Reads the pause and the loop's in-memory state.
pub struct GetSyncStatus(Deps);

impl GetSyncStatus {
    pub fn new(deps: Deps) -> Self {
        GetSyncStatus(deps)
    }

    pub async fn execute(&self) -> Result<SyncStatus, RepositoryError> {
        status(&self.0).await
    }
}

async fn status(deps: &Deps) -> Result<SyncStatus, RepositoryError> {
    Ok(SyncStatus {
        paused: deps.settings.sync_paused().await?,
        running: deps.sync.running.load(Ordering::SeqCst),
        next_sync_at: *deps.sync.next_sync_at.lock().unwrap(),
    })
}

/// Pauses or resumes the automatic sync, for all devices.
pub struct SetSyncPaused(Deps);

impl SetSyncPaused {
    pub fn new(deps: Deps) -> Self {
        SetSyncPaused(deps)
    }

    /// The adapter decides whether the value changes and writes the audit
    /// entry. A change publishes [`Event::SyncChanged`]; pausing clears
    /// the next sync time (no cycle is due while paused), lifting the
    /// pause wakes the loop. Returns the status after the change.
    pub async fn execute(
        &self,
        actor: &Actor,
        paused: bool,
    ) -> Result<SyncStatus, RepositoryError> {
        let deps = &self.0;
        let now = deps.clock.now();
        let audit = AuditEntry::new(now, actor, Resource::Setting, AuditAction::Updated)
            .resource_id("autosync_paused");
        if deps.settings.set_sync_paused(paused, now, audit).await? {
            if paused {
                deps.sync.set_next_sync(None);
            } else {
                deps.waker.wake();
            }
            deps.events.publish(Event::SyncChanged);
        }
        status(deps).await
    }
}

/// Asks for a sync now, as a job the client can follow.
pub struct RequestSync(Deps);

impl RequestSync {
    pub fn new(deps: Deps) -> Self {
        RequestSync(deps)
    }

    /// Requests share one job until a cycle takes it
    /// ([`SyncRuntime::take_waiting`](super::SyncRuntime::take_waiting)):
    /// the waiting job's id, or a new job's. Wakes the loop either way.
    pub async fn execute(&self) -> Result<JobId, RepositoryError> {
        let deps = &self.0;
        let id = {
            let _serial = deps.sync.request.lock().await;
            let waiting = deps.sync.waiting.lock().unwrap().as_ref().map(|h| h.id());
            match waiting {
                Some(id) => id,
                None => {
                    let kind =
                        JobKind::new(SYNC_JOB).map_err(|err| RepositoryError(Box::new(err)))?;
                    let handle = StartJob::new(deps.clone()).execute(kind, None).await?;
                    let id = handle.id();
                    *deps.sync.waiting.lock().unwrap() = Some(handle);
                    id
                }
            }
        };
        deps.waker.wake();
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::TimeZone;
    use domain::SystemTask;
    use ports::JobRepository;

    use super::*;
    use crate::sync::account::tests::{Fixture, fixture, t0};
    use crate::testing::{InMemorySettings, RecordingWaker};

    fn setup() -> (Fixture, Arc<RecordingWaker>, Arc<InMemorySettings>) {
        let mut f = fixture();
        let waker = Arc::new(RecordingWaker::new());
        let settings = Arc::new(InMemorySettings::new());
        f.deps.waker = waker.clone();
        f.deps.settings = settings.clone();
        (f, waker, settings)
    }

    fn actor() -> Actor {
        Actor::system(SystemTask::Sync)
    }

    fn changed(f: &Fixture) -> usize {
        f.bus
            .events()
            .iter()
            .filter(|e| matches!(e, Event::SyncChanged))
            .count()
    }

    #[tokio::test]
    async fn pause_is_stored_audited_and_announced() {
        let (f, _, settings) = setup();
        let status = SetSyncPaused::new(f.deps.clone())
            .execute(&actor(), true)
            .await
            .unwrap();
        assert!(status.paused);
        assert!(f.deps.settings.sync_paused().await.unwrap());
        assert_eq!(changed(&f), 1);
        let entries = settings.audit_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].resource, Resource::Setting);
        assert_eq!(entries[0].action, AuditAction::Updated);
        assert_eq!(entries[0].resource_id.as_deref(), Some("autosync_paused"));
    }

    #[tokio::test]
    async fn same_pause_twice_writes_once() {
        let (f, _, settings) = setup();
        let set = SetSyncPaused::new(f.deps.clone());
        set.execute(&actor(), true).await.unwrap();
        set.execute(&actor(), true).await.unwrap();
        assert_eq!(changed(&f), 1);
        assert_eq!(settings.audit_entries().len(), 1);
    }

    #[tokio::test]
    async fn resume_wakes() {
        let (f, waker, _) = setup();
        let set = SetSyncPaused::new(f.deps.clone());
        set.execute(&actor(), true).await.unwrap();
        let status = set.execute(&actor(), false).await.unwrap();
        assert!(!status.paused);
        assert_eq!(waker.wakes(), 1);
        // Resuming when not paused changes nothing and wakes nobody.
        set.execute(&actor(), false).await.unwrap();
        assert_eq!(waker.wakes(), 1);
    }

    #[tokio::test]
    async fn pausing_clears_next_sync_at() {
        let (f, _, _) = setup();
        f.deps.sync.set_next_sync(Some(t0()));
        let status = SetSyncPaused::new(f.deps.clone())
            .execute(&actor(), true)
            .await
            .unwrap();
        assert_eq!(status.next_sync_at, None);
        assert_eq!(*f.deps.sync.next_sync_at.lock().unwrap(), None);
    }

    #[tokio::test]
    async fn pause_does_not_wake() {
        let (f, waker, _) = setup();
        SetSyncPaused::new(f.deps.clone())
            .execute(&actor(), true)
            .await
            .unwrap();
        assert_eq!(waker.wakes(), 0);
    }

    #[tokio::test]
    async fn two_requests_share_one_job() {
        let (f, waker, _) = setup();
        let request = RequestSync::new(f.deps.clone());
        let first = request.execute().await.unwrap();
        let second = request.execute().await.unwrap();
        assert_eq!(first, second);
        assert_eq!(f.jobs.list_running().await.unwrap().len(), 1);
        assert_eq!(waker.wakes(), 2);
    }

    /// Jobs whose `create` yields once before storing, so that two
    /// requests overlap.
    struct YieldingJobs(Arc<crate::testing::InMemoryJobs>);

    #[async_trait::async_trait]
    impl ports::JobRepository for YieldingJobs {
        async fn create(&self, job: ports::NewJob) -> Result<domain::Job, ports::RepositoryError> {
            let mut yielded = false;
            std::future::poll_fn(|cx| {
                if yielded {
                    std::task::Poll::Ready(())
                } else {
                    yielded = true;
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                }
            })
            .await;
            self.0.create(job).await
        }
        async fn save_progress(
            &self,
            id: domain::JobId,
            progress: domain::JobProgress,
        ) -> Result<(), ports::RepositoryError> {
            self.0.save_progress(id, progress).await
        }
        async fn finish(
            &self,
            id: domain::JobId,
            status: domain::JobStatus,
            progress: domain::JobProgress,
            error: Option<String>,
            at: chrono::DateTime<chrono::Utc>,
        ) -> Result<(), ports::RepositoryError> {
            self.0.finish(id, status, progress, error, at).await
        }
        async fn get(
            &self,
            id: domain::JobId,
        ) -> Result<Option<domain::Job>, ports::RepositoryError> {
            self.0.get(id).await
        }
        async fn list_running(&self) -> Result<Vec<domain::Job>, ports::RepositoryError> {
            self.0.list_running().await
        }
        async fn interrupt_running(
            &self,
            at: chrono::DateTime<chrono::Utc>,
        ) -> Result<u64, ports::RepositoryError> {
            self.0.interrupt_running(at).await
        }
        async fn delete_finished_before(
            &self,
            before: chrono::DateTime<chrono::Utc>,
        ) -> Result<u64, ports::RepositoryError> {
            self.0.delete_finished_before(before).await
        }
    }

    #[tokio::test]
    async fn concurrent_requests_create_one_job() {
        let (mut f, _, _) = setup();
        f.deps.jobs = Arc::new(YieldingJobs(f.jobs.clone()));
        let request = RequestSync::new(f.deps.clone());
        let (a, b) = futures_util::join!(request.execute(), request.execute());
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(f.jobs.list_running().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn request_after_take_starts_a_new_job() {
        let (f, _, _) = setup();
        let request = RequestSync::new(f.deps.clone());
        let first = request.execute().await.unwrap();
        let taken = f.deps.sync.take_waiting().unwrap();
        assert_eq!(taken.id(), first);
        assert!(f.deps.sync.take_waiting().is_none());
        let second = request.execute().await.unwrap();
        assert_ne!(first, second);
        assert_eq!(f.jobs.list_running().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn status_reads_pause_running_and_next_sync() {
        let (f, _, _) = setup();
        let get = GetSyncStatus::new(f.deps.clone());
        assert_eq!(
            get.execute().await.unwrap(),
            SyncStatus {
                paused: false,
                running: false,
                next_sync_at: None
            }
        );
        let at = chrono::Utc.with_ymd_and_hms(2026, 12, 9, 10, 0, 0).unwrap();
        f.deps.sync.set_next_sync(Some(at));
        f.deps.sync.running.store(true, Ordering::SeqCst);
        f.deps
            .settings
            .set_sync_paused(
                true,
                t0(),
                AuditEntry::new(t0(), &actor(), Resource::Setting, AuditAction::Updated),
            )
            .await
            .unwrap();
        assert_eq!(
            get.execute().await.unwrap(),
            SyncStatus {
                paused: true,
                running: true,
                next_sync_at: Some(at)
            }
        );
    }
}
