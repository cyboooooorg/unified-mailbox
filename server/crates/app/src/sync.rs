//! The sync loop: when the cycles run. `SyncAll` (in `application`) does
//! the work of one cycle, the incremental pass of every account; this
//! module owns the timing: the poll interval, the backlog delay, the
//! pause, the wakes and the graceful stop. The full passes run apart, in
//! the resync loop ([`crate::resync`]), which reuses this timing.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use application::sync::SyncAll;
use application::{Deps, JobError, JobHandle};
use domain::{AccountStatus, Event};
use futures_util::StreamExt;
use ports::{BusMessage, StopSignal};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::system::WatchStop;

/// The wait between two cycles (or two resync rounds) while a backlog
/// remains.
pub const BACKLOG_DELAY: Duration = Duration::from_secs(2);

/// How long a cycle (or a resync round) running at shutdown may take to
/// finish the mails in flight before it is dropped.
pub const STOP_GRACE: Duration = Duration::from_secs(10);

/// Starts the sync loop and the task that wakes it for a new account.
///
/// Each cycle runs the incremental pass of every account whose lock is
/// free: an account busy with its full pass in the resync loop is skipped
/// for that cycle, and a full pass never delays a cycle.
///
/// The first cycle runs at once unless the sync is paused. Then the loop
/// waits `BACKLOG_DELAY` while a backlog remains, the poll interval (or
/// less while a client waits for a mail, `SyncRuntime::pace`) otherwise, and forever while paused; a wake on `notify` (a manual
/// request, the pause lifted, a new account) cuts the wait short. The
/// pause always wins: only a requested sync runs while paused. A new
/// account wakes the resync loop too (`Deps::resync_waker`): it is due
/// for its first full pass.
///
/// Once `true` is sent on `shutdown` (or its sender is gone) the loop ends
/// its wait at once and starts no new cycle, even with a wake pending (a
/// waiting manual job is left to `RecoverJobs`); a cycle under way takes
/// no new mail and gets `STOP_GRACE` to finish the ones in flight before
/// it is dropped. The returned task ends then: await it, do not abort it.
pub fn spawn_sync(
    deps: Deps,
    notify: Arc<Notify>,
    shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    // Subscribed before the loop starts: no `AccountsChanged` is missed.
    let events = deps.events.subscribe();
    let watcher = tokio::spawn(wake_on_new_accounts(deps.clone(), notify.clone(), events));
    tokio::spawn(async move {
        run(deps, notify, shutdown).await;
        watcher.abort();
    })
}

/// Why the loop's wait ended.
enum Woken {
    Timer,
    Notified,
}

async fn run(deps: Deps, notify: Arc<Notify>, mut shutdown: watch::Receiver<bool>) {
    let stop = WatchStop(shutdown.clone());
    let mut paused = read_paused(&deps, false).await;
    let mut backlog = false;
    // The first cycle runs right after startup, unless paused.
    let mut wait_first = paused;
    loop {
        if stop.stopped() {
            break;
        }
        if wait_first {
            // The pause may have been set during the cycle.
            paused = read_paused(&deps, paused).await;
            let wait = if paused {
                None
            } else if backlog {
                Some(BACKLOG_DELAY)
            } else {
                let usual = deps.sync_policy.poll_interval;
                Some(deps.sync.pace(usual, deps.clock.now()))
            };
            deps.sync
                .set_next_sync(wait.map(|wait| deps.clock.now() + wait));
            deps.events.publish(Event::SyncChanged);
            // The shutdown wins over a wake or the timer ready at once.
            let woken = tokio::select! {
                biased;
                () = shutdown_signaled(&mut shutdown) => break,
                () = sleep_or_forever(wait) => Woken::Timer,
                () = notify.notified() => Woken::Notified,
            };
            if stop.stopped() {
                break;
            }
            // The pause may have been set during the wait; only a
            // requested sync runs while paused (a requested resync is the
            // resync loop's).
            paused = read_paused(&deps, paused).await;
            let requested = deps.sync.waiting.lock().unwrap().is_some();
            if paused && !(matches!(woken, Woken::Notified) && requested) {
                continue;
            }
        }
        wait_first = true;
        deps.sync.set_next_sync(None);
        let job = deps.sync.take_waiting();
        let cut = Cut {
            code: "sync_cut",
            message: "sync: cycle dropped at shutdown",
        };
        match within_grace(cycle(&deps, job, &stop), &mut shutdown, cut).await {
            Some(left) => backlog = left,
            None => break,
        }
    }
    deps.sync.set_next_sync(None);
    deps.events.publish(Event::SyncChanged);
    tracing::info!("sync loop stopped");
}

/// The warning logged when work under way is dropped at shutdown.
#[derive(Clone, Copy)]
pub(crate) struct Cut {
    pub(crate) code: &'static str,
    pub(crate) message: &'static str,
}

/// Runs `work` (a cycle or a resync round) to its end, unless the
/// shutdown comes first: then the work (whose stop signal is the same
/// channel) gets `STOP_GRACE` to end, and is dropped with `cut` logged
/// past it. `None` when the shutdown came, whether the work ended or not.
pub(crate) async fn within_grace<F: Future<Output = bool>>(
    work: F,
    shutdown: &mut watch::Receiver<bool>,
    cut: Cut,
) -> Option<bool> {
    let mut work = std::pin::pin!(work);
    tokio::select! {
        backlog = &mut work => return Some(backlog),
        () = shutdown_signaled(shutdown) => {}
    }
    if tokio::time::timeout(STOP_GRACE, work).await.is_err() {
        tracing::warn!(code = cut.code, "{}", cut.message);
    }
    None
}

/// One cycle, inside the requested job when there is one. Returns whether
/// a backlog remains; a cycle that failed (accounts unreadable, already
/// logged by `SyncAll`) leaves none, and fails its job.
async fn cycle(deps: &Deps, job: Option<JobHandle>, stop: &WatchStop) -> bool {
    let sync = SyncAll::new(deps.clone());
    let Some(job) = job else {
        return sync.execute(None, stop).await.is_ok_and(|r| r.backlog);
    };
    let mut backlog = false;
    let left = &mut backlog;
    job.run(move |progress| async move {
        let report = sync
            .execute(Some(&progress), stop)
            .await
            .map_err(|_| JobError("storage_error".to_owned()))?;
        *left = report.backlog;
        Ok(())
    })
    .await;
    backlog
}

/// Reads the stored pause; on a read error, logs it and keeps `previous`.
pub(crate) async fn read_paused(deps: &Deps, previous: bool) -> bool {
    match deps.settings.sync_paused().await {
        Ok(paused) => paused,
        Err(_) => {
            tracing::warn!(code = "sync_pause_unreadable", "sync: pause not read");
            previous
        }
    }
}

pub(crate) async fn sleep_or_forever(wait: Option<Duration>) {
    match wait {
        Some(wait) => tokio::time::sleep(wait).await,
        None => std::future::pending().await,
    }
}

/// Resolves once `true` is sent on the channel or its sender is gone.
pub(crate) async fn shutdown_signaled(shutdown: &mut watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stop| *stop).await;
}

/// Wakes both loops on `AccountsChanged` (or a lag, which may have hidden
/// one) when a connected account was never synced and never failed, and
/// its provider is configured: a new account the cycle will sync, not one
/// whose first pass failed nor one it would skip. The sync loop through
/// `notify`, the resync loop through `Deps::resync_waker`: the account is
/// due for its first full pass too, and whichever loop takes its lock
/// first runs first.
async fn wake_on_new_accounts(
    deps: Deps,
    notify: Arc<Notify>,
    mut events: futures_util::stream::BoxStream<'static, BusMessage>,
) {
    while let Some(message) = events.next().await {
        if !matches!(
            message,
            BusMessage::Event(Event::AccountsChanged) | BusMessage::Lagged
        ) {
            continue;
        }
        match deps.accounts.list().await {
            Ok(accounts) => {
                let new = accounts.iter().any(|account| {
                    account.status == AccountStatus::Connected
                        && account.last_sync_at.is_none()
                        && account.last_error.is_none()
                        && deps.mail.get(account.provider).is_some()
                });
                if new {
                    notify.notify_one();
                    deps.resync_waker.wake();
                }
            }
            Err(_) => tracing::warn!(code = "storage", "sync: accounts not listed for a wake"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use application::sync::{RequestResync, RequestSync, ResyncOptions, SetSyncPaused};
    use application::testing::{
        FakeMailConnector, FixedClock, InMemoryAccounts, InMemoryJobs, InMemoryResync,
        InMemorySettings, SeqSecrets,
    };
    use application::{GetJob, UnsavedJobEnds};
    use async_trait::async_trait;
    use chrono::{DateTime, TimeZone, Utc};
    use domain::{
        AccountId, Actor, AuditAction, AuditEntry, EmailAddress, FolderPath, JobId, JobStatus,
        Location, Move, ProviderKind, ProviderMailId, Resource, SystemTask, TagKey,
    };
    use ports::{
        AccountRepository, FetchedMail, ListScope, Listed, Listing, MailHtml, MailProvider,
        MailProviderError, ProviderCredentials, Secret, SettingsRepository,
    };

    use super::*;
    use crate::system::NotifyWaker;

    /// A mailbox that lists the given inbox ids and answers every fetch
    /// with `NotFound` (the mail is ignored, never stored), after
    /// `fetch_delay`; its inventory (a full pass) answers after
    /// `inventory_delay`. Counts its listings and fetches.
    #[derive(Default)]
    pub(crate) struct CountingProvider {
        pub(crate) inbox: Mutex<Vec<&'static str>>,
        pub(crate) fetch_delay: Mutex<Duration>,
        pub(crate) inventory_delay: Mutex<Duration>,
        pub(crate) fetched: AtomicUsize,
        pub(crate) lists: Mutex<Vec<ListScope>>,
    }

    #[async_trait]
    impl MailProvider for CountingProvider {
        async fn list(
            &self,
            scope: ListScope,
            _since: DateTime<Utc>,
            _limit: usize,
        ) -> Result<Listing, MailProviderError> {
            self.lists.lock().unwrap().push(scope);
            let items = match scope {
                ListScope::Inbox => self
                    .inbox
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|id| Listed {
                        id: ProviderMailId::new(*id).unwrap(),
                        key: None,
                        is_read: Some(false),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Ok(Listing {
                items,
                complete: true,
            })
        }

        async fn fetch(&self, _id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
            let delay = *self.fetch_delay.lock().unwrap();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            self.fetched.fetch_add(1, Ordering::SeqCst);
            Err(MailProviderError::NotFound)
        }

        async fn fetch_html(
            &self,
            _id: &ProviderMailId,
        ) -> Result<Option<MailHtml>, MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn attachments(
            &self,
            _id: &ProviderMailId,
        ) -> Result<Vec<ports::ListedAttachment>, MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn attachment(
            &self,
            _id: &ProviderMailId,
            _attachment: &domain::AttachmentId,
            _max: usize,
        ) -> Result<ports::AttachmentContent, MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn move_to(
            &self,
            _id: &ProviderMailId,
            _from: &Location,
            _to: &Move,
        ) -> Result<ProviderMailId, MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn set_tag(
            &self,
            _id: &ProviderMailId,
            _tag: Option<&TagKey>,
        ) -> Result<(), MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn set_locked(
            &self,
            _id: &ProviderMailId,
            _locked: bool,
        ) -> Result<ports::LockWritten, MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn set_read(
            &self,
            _id: &ProviderMailId,
            _read: bool,
        ) -> Result<(), MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn tagged(&self, _: &[TagKey]) -> Result<ports::Tagged, MailProviderError> {
            Ok(ports::Tagged {
                keys: Vec::new(),
                complete: true,
            })
        }

        async fn locate(
            &self,
            _id: &ProviderMailId,
            _key: Option<&domain::MessageKey>,
        ) -> Result<domain::Located, MailProviderError> {
            Err(MailProviderError::NotFound)
        }

        async fn locked_ids(&self) -> Result<ports::LockedIds, MailProviderError> {
            Ok(ports::LockedIds {
                ids: Vec::new(),
                complete: true,
            })
        }

        async fn inventory(&self, _limit: usize) -> Result<ports::Inventory, MailProviderError> {
            let delay = *self.inventory_delay.lock().unwrap();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Ok(ports::Inventory {
                mails: Vec::new(),
                complete: domain::InventoryComplete {
                    present: true,
                    locations: true,
                    read: true,
                },
            })
        }

        async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError> {
            Ok(Vec::new())
        }
    }

    pub(crate) struct Setup {
        pub(crate) deps: Deps,
        /// The sync loop's.
        pub(crate) notify: Arc<Notify>,
        /// The resync loop's, behind `Deps::resync_waker`.
        pub(crate) resync_notify: Arc<Notify>,
        pub(crate) shutdown: watch::Sender<bool>,
        pub(crate) provider: Arc<CountingProvider>,
        pub(crate) connector: Arc<FakeMailConnector>,
        pub(crate) accounts: Arc<InMemoryAccounts>,
        pub(crate) settings: Arc<InMemorySettings>,
        pub(crate) resync: Arc<InMemoryResync>,
    }

    pub(crate) fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    /// No account; a real bus, so that the wake task gets the events.
    pub(crate) fn setup() -> Setup {
        let provider = Arc::new(CountingProvider::default());
        let connector = Arc::new(FakeMailConnector::over(provider.clone()));
        let accounts = InMemoryAccounts::new();
        let settings = Arc::new(InMemorySettings::new());
        let resync = InMemoryResync::new();
        let notify = Arc::new(Notify::new());
        let resync_notify = Arc::new(Notify::new());
        let deps = Deps {
            repo: Arc::new(application::testing::InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(t0())),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: Arc::new(events_memory::MemoryBus::new(events_memory::CAPACITY)),
            settings: settings.clone(),
            tags: Arc::new(application::testing::InMemoryTags::with_defaults()),
            archive_tags: Default::default(),
            job_ends: Arc::new(UnsavedJobEnds::new()),
            trusted_senders: Arc::new(application::testing::InMemoryTrustedSenders::new()),
            known_senders: Arc::new(application::testing::InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(application::testing::InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: application::testing::idle_gate(),
            classifier_spend: Arc::new(application::testing::InMemoryClassifierSpend::new()),
            mail: application::mail::MailConnectors::default().with(
                ProviderKind::Gmail,
                application::mail::MailConnectorEntry {
                    connector: connector.clone(),
                    oauth: None,
                    password: None,
                },
            ),
            accounts: accounts.clone(),
            pending: Arc::new(application::PendingAuthorizations::new()),
            sleeper: application::testing::FakeSleeper::new(application::testing::SleepMode::Never),
            mails: application::testing::InMemoryMails::new(),
            moves: application::testing::InMemoryMails::new(),
            corrections: application::testing::InMemoryMails::new(),
            mail_queries: application::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(application::testing::PlainSanitizer),
            remote_images: application::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: domain::Mode::DryRun,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: application::testing::spam_policy(),
            classifier_identity: application::testing::classifier_identity(),
            mail_failures: Default::default(),
            sync_state: application::testing::InMemorySyncState::new(),
            resync: resync.clone(),
            sync_policy: application::testing::sync_policy(),
            sync: Default::default(),
            waker: Arc::new(NotifyWaker(notify.clone())),
            resync_waker: Arc::new(NotifyWaker(resync_notify.clone())),
            history_waker: Arc::new(NotifyWaker(Arc::new(tokio::sync::Notify::new()))),
        };
        let (shutdown, _) = watch::channel(false);
        Setup {
            deps,
            notify,
            resync_notify,
            shutdown,
            provider,
            connector,
            accounts,
            settings,
            resync,
        }
    }

    impl Setup {
        pub(crate) fn spawn(&self) -> JoinHandle<()> {
            spawn_sync(
                self.deps.clone(),
                self.notify.clone(),
                self.shutdown.subscribe(),
            )
        }

        /// Passes run so far: one per cycle with one account.
        pub(crate) fn cycles(&self) -> usize {
            self.connector.opened().len()
        }

        pub(crate) async fn connect(&self, email: &str) -> AccountId {
            let audit = AuditEntry::new(
                t0(),
                &Actor::system(SystemTask::Sync),
                Resource::Account,
                AuditAction::Added,
            );
            let upserted = self
                .accounts
                .upsert_connected(
                    ProviderKind::Gmail,
                    &EmailAddress::parse(email).unwrap(),
                    &ProviderCredentials::new(Secret::new("token-a".to_owned())),
                    t0(),
                    audit,
                )
                .await
                .unwrap();
            let ports::Upserted::Added(id) = upserted else {
                panic!("expected a new account");
            };
            id
        }

        /// More unknown mails than one pass takes: every cycle leaves a
        /// backlog (the fetches never store them).
        pub(crate) fn backlog(&mut self) {
            *self.provider.inbox.lock().unwrap() = vec!["m1", "m2"];
            self.deps.sync_policy.index_per_cycle = 1;
        }

        pub(crate) async fn pause(&self, paused: bool) {
            SetSyncPaused::new(self.deps.clone())
                .execute(&Actor::system(SystemTask::Sync), paused)
                .await
                .unwrap();
        }

        pub(crate) async fn job_status(&self, id: JobId) -> JobStatus {
            GetJob::new(self.deps.clone())
                .execute(id)
                .await
                .unwrap()
                .unwrap()
                .status
        }

        fn running(&self) -> bool {
            self.deps.sync.running.load(Ordering::SeqCst)
        }
    }

    /// Lets the spawned tasks run while the paused clock stands still.
    pub(crate) async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    pub(crate) async fn advance(by: Duration) {
        tokio::time::advance(by).await;
        settle().await;
    }

    #[tokio::test(start_paused = true)]
    async fn first_cycle_runs_at_start() {
        let s = setup();
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn next_cycle_after_poll_interval() {
        let s = setup();
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert_eq!(
            *s.deps.sync.next_sync_at.lock().unwrap(),
            Some(t0() + chrono::TimeDelta::seconds(60))
        );
        advance(Duration::from_secs(59)).await;
        assert_eq!(s.cycles(), 1);
        advance(Duration::from_secs(1)).await;
        assert_eq!(s.cycles(), 2);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_watched_loop_runs_at_once_then_every_fifteen_seconds() {
        let s = setup();
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 1);
        let watch = application::sync::WatchMails::new(s.deps.clone());
        watch.execute();
        settle().await;
        assert_eq!(s.cycles(), 2);
        // Said again: the next cycle is near enough.
        watch.execute();
        advance(Duration::from_secs(14)).await;
        assert_eq!(s.cycles(), 2);
        advance(Duration::from_secs(1)).await;
        assert_eq!(s.cycles(), 3);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_watch_does_not_end_the_pause() {
        let s = setup();
        s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn();
        settle().await;
        application::sync::WatchMails::new(s.deps.clone()).execute();
        advance(Duration::from_secs(600)).await;
        assert_eq!(s.cycles(), 0);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn backlog_cycles_every_two_seconds() {
        let mut s = setup();
        s.backlog();
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 1);
        advance(BACKLOG_DELAY - Duration::from_millis(1)).await;
        assert_eq!(s.cycles(), 1);
        advance(Duration::from_millis(1)).await;
        assert_eq!(s.cycles(), 2);
        advance(BACKLOG_DELAY).await;
        assert_eq!(s.cycles(), 3);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn paused_runs_nothing_even_with_backlog() {
        let mut s = setup();
        s.backlog();
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 1);
        // Paused while the loop waits out the backlog delay: the delay
        // ends, and no cycle runs.
        advance(Duration::from_secs(1)).await;
        s.pause(true).await;
        advance(Duration::from_secs(1)).await;
        assert_eq!(s.cycles(), 1);
        advance(Duration::from_secs(600)).await;
        assert_eq!(s.cycles(), 1);
        assert_eq!(*s.deps.sync.next_sync_at.lock().unwrap(), None);
        // Resuming wakes the loop at once.
        s.pause(false).await;
        settle().await;
        assert_eq!(s.cycles(), 2);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn manual_request_runs_while_paused_and_ends_the_job() {
        let s = setup();
        s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 0);

        let id = RequestSync::new(s.deps.clone()).execute().await.unwrap();
        settle().await;
        assert_eq!(s.cycles(), 1);
        assert_eq!(s.job_status(id).await, JobStatus::Succeeded);
        assert!(s.deps.sync.take_waiting().is_none());
        // Still paused: nothing more.
        advance(Duration::from_secs(600)).await;
        assert_eq!(s.cycles(), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn requested_resync_while_paused_runs_no_cycle() {
        let s = setup();
        s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 0);

        RequestResync::new(s.deps.clone())
            .execute(&Actor::system(SystemTask::Sync), ResyncOptions::default())
            .await
            .unwrap();
        // Another wake (a new account) lands while the job waits for its
        // round: the resync is the resync loop's, no cycle runs for it.
        s.notify.notify_one();
        settle().await;
        assert_eq!(s.cycles(), 0);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn wake_while_paused_without_a_request_runs_nothing() {
        let s = setup();
        s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn();
        settle().await;
        // A new account's wake, while paused.
        s.notify.notify_one();
        settle().await;
        assert_eq!(s.cycles(), 0);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn wake_during_cycle_runs_one_more() {
        let s = setup();
        *s.provider.inbox.lock().unwrap() = vec!["m1"];
        *s.provider.fetch_delay.lock().unwrap() = Duration::from_secs(5);
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert!(s.running());

        // Requested during the first cycle: the next one takes it.
        let id = RequestSync::new(s.deps.clone()).execute().await.unwrap();
        advance(Duration::from_secs(5)).await;
        assert_eq!(s.cycles(), 2);
        assert!(s.running());
        assert_eq!(s.job_status(id).await, JobStatus::Running);
        advance(Duration::from_secs(5)).await;
        assert_eq!(s.job_status(id).await, JobStatus::Succeeded);
        assert!(!s.running());
        // Then the poll interval.
        advance(Duration::from_secs(59)).await;
        assert_eq!(s.cycles(), 2);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn new_account_wakes_both_loops() {
        use futures_util::FutureExt;

        let s = setup();
        let task = s.spawn();
        settle().await;
        assert!(s.resync_notify.notified().now_or_never().is_none());
        s.connect("first@example.test").await;
        s.deps.events.publish(Event::AccountsChanged);
        settle().await;
        assert_eq!(s.cycles(), 1);
        // The resync loop's wake is stored until it waits.
        assert!(s.resync_notify.notified().now_or_never().is_some());
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn failed_first_pass_does_not_rewake() {
        let s = setup();
        let id = s.connect("first@example.test").await;
        s.connector.fail_next(MailProviderError::Unavailable {
            detail: "provider_unavailable".to_owned(),
            retry_at: None,
        });
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 1);
        let (last_sync_at, last_error) = s.accounts.synced(id);
        assert_eq!(last_sync_at, None);
        assert!(last_error.is_some());

        s.deps.events.publish(Event::AccountsChanged);
        settle().await;
        assert_eq!(s.cycles(), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_while_waiting_ends_at_once() {
        let s = setup();
        let task = s.spawn();
        settle().await;
        s.shutdown.send(true).unwrap();
        settle().await;
        assert!(task.is_finished());
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_lets_the_mail_in_flight_finish() {
        let s = setup();
        *s.provider.inbox.lock().unwrap() = vec!["m1"];
        *s.provider.fetch_delay.lock().unwrap() = Duration::from_secs(5);
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert!(s.running());

        s.shutdown.send(true).unwrap();
        settle().await;
        assert!(!task.is_finished());
        advance(Duration::from_secs(5)).await;
        assert_eq!(s.provider.fetched.load(Ordering::SeqCst), 1);
        assert!(task.is_finished());
        // Both folders are listed before any mail is indexed.
        assert_eq!(
            *s.provider.lists.lock().unwrap(),
            [ListScope::Inbox, ListScope::Junk]
        );
        assert!(!s.running());
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_drops_the_cycle_after_ten_seconds() {
        let s = setup();
        *s.provider.inbox.lock().unwrap() = vec!["m1"];
        *s.provider.fetch_delay.lock().unwrap() = Duration::from_secs(3600);
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;

        s.shutdown.send(true).unwrap();
        settle().await;
        advance(STOP_GRACE - Duration::from_millis(1)).await;
        assert!(!task.is_finished());
        advance(Duration::from_millis(1)).await;
        assert!(task.is_finished());
        assert_eq!(s.provider.fetched.load(Ordering::SeqCst), 0);
        assert!(!s.running());
    }

    #[test]
    fn delays_are_the_spec_values() {
        assert_eq!(BACKLOG_DELAY, Duration::from_secs(2));
        assert_eq!(STOP_GRACE, Duration::from_secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_with_a_pending_wake_starts_no_cycle() {
        // `select!` without `biased` picks a ready branch at random: try
        // enough times that a cycle would start in one of them.
        for _ in 0..20 {
            let s = setup();
            s.connect("first@example.test").await;
            let task = s.spawn();
            settle().await;
            assert_eq!(s.cycles(), 1);

            // A request and the shutdown land in the same wait.
            let id = RequestSync::new(s.deps.clone()).execute().await.unwrap();
            s.shutdown.send(true).unwrap();
            settle().await;
            assert!(task.is_finished());
            assert_eq!(s.cycles(), 1);
            // The job is left waiting, for `RecoverJobs` at the next start.
            assert_eq!(s.job_status(id).await, JobStatus::Running);
            assert_eq!(s.deps.sync.take_waiting().map(|job| job.id()), Some(id));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn pause_during_a_cycle_leaves_no_next_sync() {
        let s = setup();
        *s.provider.inbox.lock().unwrap() = vec!["m1"];
        *s.provider.fetch_delay.lock().unwrap() = Duration::from_secs(5);
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert!(s.running());
        s.pause(true).await;
        advance(Duration::from_secs(5)).await;
        assert!(!s.running());
        assert_eq!(*s.deps.sync.next_sync_at.lock().unwrap(), None);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn pausing_while_waiting_clears_next_sync() {
        let s = setup();
        s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert!(s.deps.sync.next_sync_at.lock().unwrap().is_some());
        s.pause(true).await;
        settle().await;
        assert_eq!(*s.deps.sync.next_sync_at.lock().unwrap(), None);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn unconfigured_new_account_does_not_wake() {
        let s = setup();
        let first = s.connect("first@example.test").await;
        let task = s.spawn();
        settle().await;
        assert_eq!(s.cycles(), 1);
        // Synced once: no longer new.
        assert!(s.accounts.synced(first).0.is_some());

        // A new account of a provider the server has no connector for.
        s.accounts
            .upsert_connected(
                ProviderKind::Outlook,
                &EmailAddress::parse("second@example.test").unwrap(),
                &ProviderCredentials::new(Secret::new("token-b".to_owned())),
                t0(),
                AuditEntry::new(
                    t0(),
                    &Actor::system(SystemTask::Sync),
                    Resource::Account,
                    AuditAction::Added,
                ),
            )
            .await
            .unwrap();
        s.deps.events.publish(Event::AccountsChanged);
        settle().await;
        assert_eq!(s.cycles(), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn manual_job_fails_when_the_cycle_fails() {
        let s = setup();
        s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn();
        settle().await;
        s.accounts
            .fail_next(ports::RepositoryError("disk full".into()));
        let id = RequestSync::new(s.deps.clone()).execute().await.unwrap();
        settle().await;
        assert_eq!(s.job_status(id).await, JobStatus::Failed);
        assert_eq!(s.cycles(), 0);
        task.abort();
    }

    #[tokio::test]
    async fn paused_setting_is_read() {
        // The fake starts unpaused; the loop reads the repository.
        let s = setup();
        assert!(!s.settings.sync_paused().await.unwrap());
        assert!(!read_paused(&s.deps, false).await);
        s.settings.fail_reads();
        assert!(read_paused(&s.deps, true).await);
        assert!(!read_paused(&s.deps, false).await);
    }
}
