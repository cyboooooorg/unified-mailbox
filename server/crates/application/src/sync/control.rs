//! Pause, manual sync and resync, and status: what the client drives the
//! sync and resync loops with.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    AccountId, Actor, AuditAction, AuditEntry, AuditValue, Changes, Event, JobId, JobKind,
    PruneStatus, Resource,
};
use ports::RepositoryError;
use tracing::warn;

use super::SYNC_JOB;
use super::runtime::{ResyncJob, WATCHED_INTERVAL};
use crate::Deps;
use crate::jobs::{Progress, StartJob};

/// What the loop is doing, for the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncStatus {
    pub paused: bool,
    /// A cycle is running.
    pub running: bool,
    /// When the next cycle starts, when known.
    pub next_sync_at: Option<DateTime<Utc>>,
    /// The inbox mails the passes found and could not store yet: the
    /// classifier is paused, or the sync is catching up.
    pub waiting: u64,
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
    // Before the lock of the next sync time, which no wait may hold.
    let waiting = deps.sync_state.waiting().await?;
    Ok(SyncStatus {
        paused: deps.settings.sync_paused().await?,
        running: deps.sync.running.load(Ordering::SeqCst),
        next_sync_at: *deps.sync.next_sync_at.lock().unwrap(),
        waiting,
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
    /// pause clears every account's label check stall
    /// (`ResyncRepository::clear_label_stalls`) and wakes both loops, the
    /// sync loop and the resync loop. Returns the status after the
    /// change.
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
                // The first round after a long pause must not end a check
                // that had just started waiting. The setting is saved: a
                // failure here must not leave the loops asleep.
                if deps.resync.clear_label_stalls().await.is_err() {
                    warn!(
                        code = "label_stalls_not_cleared",
                        "sync: label check stalls not cleared"
                    );
                }
                deps.waker.wake();
                deps.resync_waker.wake();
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
    /// the waiting job's id, or a new job's. Wakes the sync loop either
    /// way.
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

/// How long a client that waits for a mail is remembered.
pub const WATCH_TTL: TimeDelta = TimeDelta::seconds(90);

/// Says that a client waits for a mail: the loop runs its cycles closer
/// together ([`WATCHED_INTERVAL`]) for [`WATCH_TTL`]. The pause wins.
pub struct WatchMails(Deps);

impl WatchMails {
    pub fn new(deps: Deps) -> Self {
        WatchMails(deps)
    }

    /// Wakes the loop when it was to wait longer than it does now.
    pub fn execute(&self) {
        let deps = &self.0;
        let now = deps.clock.now();
        *deps.sync.watched_until.lock().unwrap() = Some(now + WATCH_TTL);
        let next = *deps.sync.next_sync_at.lock().unwrap();
        if next.is_some_and(|next| next > now + WATCHED_INTERVAL) {
            deps.waker.wake();
        }
    }
}

/// Asks for a full resync of every account now, as a job the client can
/// follow.
pub struct RequestResync(Deps);

/// What a resync request asks for besides the inventory re-read and the
/// classification of the mails stored without a category.
#[derive(Clone, Copy, Debug, Default)]
pub struct ResyncOptions {
    /// Accept the missing mails of every suspended prune.
    pub confirm_prune: bool,
    /// Make the label check walk the whole index and replace the labels
    /// that disagree with the stored category.
    pub sync_labels: bool,
}

impl RequestResync {
    pub fn new(deps: Deps) -> Self {
        RequestResync(deps)
    }

    /// Records a request (`classify` on) for every listed account and
    /// returns the job that follows them: the last job when no resync
    /// round started since it was made (the accounts join it), a new one
    /// otherwise. Wakes the resync loop (not the sync loop), which runs a
    /// round for it even while paused. The job takes one step per account,
    /// when the account's first run started after the job ends; it
    /// succeeds once every account is done.
    ///
    /// The job is registered before the requests are recorded, so that a
    /// run ending in between still counts for it. An account whose
    /// request cannot be recorded counts as failed in the job (and is
    /// logged); the job's id is returned all the same, so the caller can
    /// follow it.
    ///
    /// With `options.sync_labels`, the request also asks the label check
    /// to walk every stored mail (the account's next run, or the one
    /// after when a run is in progress).
    ///
    /// With `options.confirm_prune`, each listed account whose last prune is
    /// `Suspended` first accepts the number of missing mails it shows
    /// ([`ResyncRepository::accept_prune`](ports::ResyncRepository::accept_prune)),
    /// audited as `actor`'s; the other accounts are untouched. A failure
    /// there is logged and the request goes on.
    pub async fn execute(
        &self,
        actor: &Actor,
        options: ResyncOptions,
    ) -> Result<JobId, RepositoryError> {
        let deps = &self.0;
        let result = {
            let _serial = deps.sync.request.lock().await;
            let now = deps.clock.now();
            let listed = deps.accounts.list().await?;
            if options.confirm_prune {
                for account in &listed {
                    self.accept_prune(account, actor, now).await;
                }
            }
            let accounts: Vec<AccountId> = listed.iter().map(|a| a.id).collect();
            let (id, progress) = self.register(&accounts, now).await?;
            let mut failed = Vec::new();
            for &account in &accounts {
                if deps
                    .resync
                    .request(account, now, true, options.sync_labels)
                    .await
                    .is_err()
                {
                    failed.push(account);
                }
            }
            if !failed.is_empty() {
                warn!(
                    code = "storage",
                    accounts = failed.len(),
                    "sync: resync request not recorded"
                );
                {
                    let mut jobs = deps.sync.resync_jobs.lock().unwrap();
                    if let Some(job) = jobs.iter_mut().find(|j| j.job.id() == id) {
                        for account in &failed {
                            job.pending.remove(account);
                        }
                    }
                }
                for _ in &failed {
                    progress.step(false).await;
                }
            }
            Ok(id)
        };
        deps.resync_waker.wake();
        result
    }

    /// Accepts the missing mails of a suspended prune, when the account
    /// has one. Never fails the request: a storage error is logged.
    async fn accept_prune(&self, account: &domain::Account, actor: &Actor, now: DateTime<Utc>) {
        let deps = &self.0;
        let state = match deps.resync.get(account.id).await {
            Ok(state) => state,
            Err(_) => {
                warn!(code = "storage", "sync: prune state not read");
                return;
            }
        };
        let Some(prune) = state.prune.filter(|p| p.status == PruneStatus::Suspended) else {
            return;
        };
        if prune.accepted == Some(prune.missing) {
            // Already confirmed at that number: nothing changes, so no entry.
            return;
        }
        let before = prune
            .accepted
            .map_or(AuditValue::Null, |n| AuditValue::Int(n as i64));
        let after = AuditValue::Int(prune.missing as i64);
        let audit = AuditEntry::new(now, actor, Resource::Account, AuditAction::Updated)
            .resource_id(account.id.get().to_string())
            .resource_label(account.email.as_str())
            .account_id(account.id)
            .changes(Changes::diff([("prune_accepted", before, after)]));
        if deps
            .resync
            .accept_prune(account.id, prune.missing, audit)
            .await
            .is_err()
        {
            warn!(code = "storage", "sync: prune confirmation not recorded");
        }
    }

    /// Adds `accounts` to the last job when no resync round started since
    /// it was made, or starts a new job for them.
    async fn register(
        &self,
        accounts: &[AccountId],
        now: DateTime<Utc>,
    ) -> Result<(JobId, Arc<Progress>), RepositoryError> {
        let deps = &self.0;
        let joined = {
            let mut jobs = deps.sync.resync_jobs.lock().unwrap();
            match jobs.last_mut() {
                Some(job) if !job.started => {
                    let added = accounts
                        .iter()
                        .filter(|account| job.pending.insert(**account))
                        .count();
                    job.total += added as u64;
                    Some((job.job.id(), job.job.progress(), job.total))
                }
                _ => None,
            }
        };
        if let Some((id, progress, total)) = joined {
            progress.set_total(total).await;
            return Ok((id, progress));
        }
        let kind = JobKind::new(JobKind::RESYNC).map_err(|err| RepositoryError(Box::new(err)))?;
        let total = accounts.len() as u64;
        let job = StartJob::new(deps.clone())
            .execute(kind, Some(total))
            .await?
            .start();
        let found = (job.id(), job.progress());
        deps.sync.resync_jobs.lock().unwrap().push(ResyncJob {
            created_at: now,
            started: false,
            pending: accounts.iter().copied().collect(),
            total,
            listing_cut: Default::default(),
            job,
        });
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::TimeZone;
    use domain::SystemTask;
    use ports::JobRepository;

    use ports::SyncStateRepository;

    use super::*;
    use crate::sync::account::tests::{Fixture, fixture, t0};
    use crate::testing::{InMemorySettings, RecordingWaker};

    fn setup() -> (Fixture, Arc<RecordingWaker>, Arc<InMemorySettings>) {
        let (f, waker, _, settings) = setup_both();
        (f, waker, settings)
    }

    /// As `setup`, with the resync loop's waker too.
    fn setup_both() -> (
        Fixture,
        Arc<RecordingWaker>,
        Arc<RecordingWaker>,
        Arc<InMemorySettings>,
    ) {
        let mut f = fixture();
        let waker = Arc::new(RecordingWaker::new());
        let resync_waker = Arc::new(RecordingWaker::new());
        let settings = Arc::new(InMemorySettings::new());
        f.deps.waker = waker.clone();
        f.deps.resync_waker = resync_waker.clone();
        f.deps.settings = settings.clone();
        (f, waker, resync_waker, settings)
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
    async fn a_watch_wakes_a_loop_that_waits_too_long() {
        let (f, waker, _) = setup();
        let watch = WatchMails::new(f.deps.clone());
        let next = |seconds| {
            let at = t0() + TimeDelta::seconds(seconds);
            f.deps.sync.set_next_sync(Some(at));
        };
        // Paused, or in a cycle.
        watch.execute();
        next(15);
        watch.execute();
        assert_eq!(waker.wakes(), 0);
        next(16);
        watch.execute();
        assert_eq!(waker.wakes(), 1);
    }

    #[tokio::test]
    async fn the_pace_is_held_for_the_time_of_a_watch() {
        let (f, _, _) = setup();
        let usual = std::time::Duration::from_secs(60);
        let pace = |seconds| f.deps.sync.pace(usual, t0() + TimeDelta::seconds(seconds));
        assert_eq!(pace(0), usual);
        WatchMails::new(f.deps.clone()).execute();
        assert_eq!((pace(0), pace(89)), (WATCHED_INTERVAL, WATCHED_INTERVAL));
        assert_eq!(pace(90), usual);
        // Said again.
        f.clock.advance(TimeDelta::seconds(60));
        WatchMails::new(f.deps.clone()).execute();
        assert_eq!((pace(149), pace(150)), (WATCHED_INTERVAL, usual));
        // Never slower than what is set.
        let faster = std::time::Duration::from_secs(5);
        assert_eq!(f.deps.sync.pace(faster, t0()), faster);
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

    /// An account whose resync waits for its classifier, and has given
    /// up on it.
    fn stalled(f: &Fixture) -> domain::ResyncState {
        let state = domain::ResyncState {
            started_at: Some(t0()),
            label_stalled_since: Some(t0()),
            label_abandoned: Some(domain::LabelAbandon {
                cause: domain::AbandonCause::Stalled,
                detail: None,
            }),
            ..domain::ResyncState::default()
        };
        f.resync.set(f.id(), state.clone());
        state
    }

    #[tokio::test]
    async fn lifting_the_pause_clears_the_stalls() {
        let (f, _, _) = setup();
        let set = SetSyncPaused::new(f.deps.clone());
        set.execute(&actor(), true).await.unwrap();
        let before = stalled(&f);
        set.execute(&actor(), false).await.unwrap();
        assert_eq!(
            f.resync.state(f.id()),
            domain::ResyncState {
                label_stalled_since: None,
                ..before
            }
        );
    }

    #[tokio::test]
    async fn lifting_the_pause_wakes_even_when_the_stalls_are_not_cleared() {
        let (f, waker, resync_waker, _) = setup_both();
        let set = SetSyncPaused::new(f.deps.clone());
        set.execute(&actor(), true).await.unwrap();
        let before = stalled(&f);
        f.resync
            .fail_next_clear_label_stalls(ports::RepositoryError("invented failure".into()));
        let status = set.execute(&actor(), false).await.unwrap();
        assert!(!status.paused);
        assert_eq!((waker.wakes(), resync_waker.wakes()), (1, 1));
        assert_eq!(changed(&f), 2);
        assert_eq!(f.resync.state(f.id()), before);
    }

    #[tokio::test]
    async fn pausing_keeps_the_stalls() {
        let (f, _, _) = setup();
        let before = stalled(&f);
        SetSyncPaused::new(f.deps.clone())
            .execute(&actor(), true)
            .await
            .unwrap();
        assert_eq!(f.resync.state(f.id()), before);
    }

    #[tokio::test]
    async fn lifting_an_absent_pause_keeps_the_stalls() {
        let (f, _, _) = setup();
        let before = stalled(&f);
        SetSyncPaused::new(f.deps.clone())
            .execute(&actor(), false)
            .await
            .unwrap();
        assert_eq!(f.resync.state(f.id()), before);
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
    async fn resync_request_wakes_without_audit() {
        let (f, _, resync_waker, settings) = setup_both();
        RequestResync::new(f.deps.clone())
            .execute(&actor(), ResyncOptions::default())
            .await
            .unwrap();
        assert_eq!(resync_waker.wakes(), 1);
        assert!(settings.audit_entries().is_empty());
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn resync_request_wakes_the_resync_loop() {
        let (f, waker, resync_waker, _) = setup_both();
        RequestResync::new(f.deps.clone())
            .execute(&actor(), ResyncOptions::default())
            .await
            .unwrap();
        assert_eq!(resync_waker.wakes(), 1);
        assert_eq!(waker.wakes(), 0);
    }

    #[tokio::test]
    async fn sync_request_wakes_the_sync_loop_only() {
        let (f, waker, resync_waker, _) = setup_both();
        RequestSync::new(f.deps.clone()).execute().await.unwrap();
        assert_eq!(waker.wakes(), 1);
        assert_eq!(resync_waker.wakes(), 0);
    }

    #[tokio::test]
    async fn lifting_the_pause_wakes_both_loops() {
        let (f, waker, resync_waker, _) = setup_both();
        let set = SetSyncPaused::new(f.deps.clone());
        set.execute(&actor(), true).await.unwrap();
        assert_eq!((waker.wakes(), resync_waker.wakes()), (0, 0));
        set.execute(&actor(), false).await.unwrap();
        assert_eq!((waker.wakes(), resync_waker.wakes()), (1, 1));
        // Resuming when not paused wakes neither.
        set.execute(&actor(), false).await.unwrap();
        assert_eq!((waker.wakes(), resync_waker.wakes()), (1, 1));
    }

    fn prune_state(status: domain::PruneStatus, missing: u64) -> domain::PruneState {
        domain::PruneState {
            status,
            at: t0(),
            kept: 200,
            missing,
            removed: 0,
            waiting: 0,
            accepted: None,
            total: 0,
        }
    }

    fn device_actor() -> Actor {
        Actor::device(
            domain::DeviceId::new(7),
            &domain::DeviceName::new("Phone").unwrap(),
        )
    }

    /// A second account, so that one is suspended and the other done.
    async fn two_accounts(f: &Fixture) -> (AccountId, AccountId) {
        let other = crate::sync::account::tests::connect(&f.accounts, "other@example.test").await;
        f.resync.set(
            f.id(),
            domain::ResyncState {
                prune: Some(prune_state(domain::PruneStatus::Suspended, 25)),
                ..Default::default()
            },
        );
        f.resync.set(
            other.id,
            domain::ResyncState {
                prune: Some(prune_state(domain::PruneStatus::Done, 3)),
                ..Default::default()
            },
        );
        (f.id(), other.id)
    }

    #[tokio::test]
    async fn confirm_accepts_only_suspended_accounts() {
        let (f, _, _) = setup();
        let (suspended, done) = two_accounts(&f).await;
        let third = crate::sync::account::tests::connect(&f.accounts, "third@example.test").await;
        let skipped = third.id;
        f.resync.set(
            skipped,
            domain::ResyncState {
                prune: Some(prune_state(domain::PruneStatus::Skipped, 25)),
                ..Default::default()
            },
        );
        let id = RequestResync::new(f.deps.clone())
            .execute(
                &device_actor(),
                ResyncOptions {
                    confirm_prune: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(f.resync.state(suspended).prune.unwrap().accepted, Some(25));
        assert_eq!(f.resync.state(done).prune.unwrap().accepted, None);
        assert_eq!(f.resync.state(skipped).prune.unwrap().accepted, None);
        let entries = f.resync.audit();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].account_id, Some(suspended));
        assert_eq!(
            entries[0].resource_label.as_deref(),
            Some("me@example.test")
        );
        assert_eq!(entries[0].resource, Resource::Account);
        assert_eq!(entries[0].action, AuditAction::Updated);
        assert_eq!(entries[0].actor.id, Some("7".to_owned()));
        assert_eq!(
            entries[0].resource_id.as_deref(),
            Some(suspended.get().to_string().as_str())
        );
        let changes: Vec<_> = entries[0]
            .changes
            .as_ref()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        assert_eq!(
            changes,
            vec![(
                "prune_accepted".to_owned(),
                AuditValue::Null,
                AuditValue::Int(25)
            )]
        );
        // Both accounts are requested, in the one job.
        assert!(f.resync.state(suspended).requested_at.is_some());
        assert!(f.resync.state(done).requested_at.is_some());
        assert_eq!(
            f.jobs.get(id).await.unwrap().unwrap().progress.total,
            Some(3)
        );
    }

    #[tokio::test]
    async fn confirm_skips_an_account_already_accepted_at_its_missing() {
        let (f, _, _) = setup();
        let mut state = prune_state(domain::PruneStatus::Suspended, 25);
        state.accepted = Some(25);
        f.resync.set(
            f.id(),
            domain::ResyncState {
                prune: Some(state),
                ..Default::default()
            },
        );
        RequestResync::new(f.deps.clone())
            .execute(
                &device_actor(),
                ResyncOptions {
                    confirm_prune: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(f.resync.state(f.id()).prune.unwrap().accepted, Some(25));
        assert!(f.resync.audit().is_empty());
    }

    #[tokio::test]
    async fn request_with_sync_labels_stores_it() {
        let (f, _, _) = setup();
        RequestResync::new(f.deps.clone())
            .execute(
                &device_actor(),
                ResyncOptions {
                    sync_labels: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(f.resync.state(f.id()).sync_labels);
    }

    #[tokio::test]
    async fn request_without_sync_labels_does_not_store_it() {
        let (f, _, _) = setup();
        RequestResync::new(f.deps.clone())
            .execute(&device_actor(), ResyncOptions::default())
            .await
            .unwrap();
        let state = f.resync.state(f.id());
        assert!(state.requested_at.is_some());
        assert!(!state.sync_labels);
    }

    #[tokio::test]
    async fn no_confirm_accepts_nothing() {
        let (f, _, _) = setup();
        let (suspended, _) = two_accounts(&f).await;
        RequestResync::new(f.deps.clone())
            .execute(&device_actor(), ResyncOptions::default())
            .await
            .unwrap();
        assert_eq!(f.resync.state(suspended).prune.unwrap().accepted, None);
        assert!(f.resync.audit().is_empty());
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
                next_sync_at: None,
                waiting: 0,
            }
        );
        let at = chrono::Utc.with_ymd_and_hms(2026, 12, 9, 10, 0, 0).unwrap();
        f.deps.sync.set_next_sync(Some(at));
        f.deps.sync.running.store(true, Ordering::SeqCst);
        f.state
            .record_waiting(
                f.id(),
                &ports::InboxPass {
                    since: t0(),
                    complete: true,
                    whole: true,
                    settled: vec![],
                    left: ["m1", "m2", "m3"]
                        .map(|id| domain::ProviderMailId::new(id).unwrap())
                        .to_vec(),
                },
            )
            .await
            .unwrap();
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
                next_sync_at: Some(at),
                waiting: 3,
            }
        );
    }
}
