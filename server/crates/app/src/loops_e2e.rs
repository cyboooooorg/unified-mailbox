//! End to end: the sync loop and the resync loop together (the real
//! `spawn_sync` and `spawn_resync`) over the real SQLite store, with fake
//! providers. It proves what the spec
//! (`docs/superpowers/specs/2026-12-11-resync-outside-cycle-design.md`,
//! Goals and "The resync loop") promises once both loops are wired:
//!
//! - an account's full pass blocked in its inventory delays neither
//!   another account's new mail nor a manual sync; the blocked account is
//!   skipped by the cycle, and its resync job ends once the pass does;
//! - while sync is paused, a requested resync runs one round and no sync
//!   cycle;
//! - at shutdown, both loops end within `STOP_GRACE`, the cut round is
//!   logged (`resync_cut`), its run stays resumable and its job running;
//! - an account's label check waiting on Claude delays none of the
//!   account's own new mail: the check runs outside the account's lock
//!   (`docs/superpowers/specs/2026-12-11-label-check-outside-lock-design.md`).
//!
//! All data is invented.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use application::sync::{RequestResync, RequestSync, ResyncOptions, SetSyncPaused, SyncRuntime};
use application::testing::{FakeMailProvider, FixedClock, SeqSecrets};
use application::{
    Deps, GetJob, MailConnectorEntry, MailConnectors, MailFailures, PendingAuthorizations,
    UnsavedJobEnds,
};
use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use domain::{
    AccountId, Actor, AuditAction, AuditEntry, AuditRetention, EmailAddress, FolderPath, JobId,
    JobStatus, Location, MailMeta, Mode, Move, ProviderKind, ProviderMailId, Resource, SystemTask,
    TagKey,
};
use ports::{
    AccountRepository, CredentialsSink, FetchedMail, ListScope, Listing, MailConnector, MailHtml,
    MailProvider, MailProviderError, ProviderCredentials, Secret, Upserted,
};
use sqlx::SqlitePool;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::resync::spawn_resync;
use crate::sync::{STOP_GRACE, spawn_sync};
use crate::system::NotifyWaker;
use crate::test_logs::{capture_logs, logs};

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 11, 9, 0, 0).unwrap()
}

/// A provider whose `inventory` waits for its gate; counts inventories.
struct Gated {
    inner: Arc<FakeMailProvider>,
    gate: watch::Sender<bool>,
    entered: AtomicBool,
    inventories: AtomicUsize,
    lists: AtomicUsize,
}

impl Gated {
    fn new(open: bool) -> Arc<Gated> {
        Arc::new(Gated {
            inner: FakeMailProvider::new(),
            gate: watch::channel(open).0,
            entered: AtomicBool::new(false),
            inventories: AtomicUsize::new(0),
            lists: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl MailProvider for Gated {
    async fn list(
        &self,
        scope: ListScope,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Listing, MailProviderError> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.inner.list(scope, since, limit).await
    }
    async fn fetch(&self, id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
        self.inner.fetch(id).await
    }
    async fn fetch_html(&self, id: &ProviderMailId) -> Result<Option<MailHtml>, MailProviderError> {
        self.inner.fetch_html(id).await
    }
    async fn move_to(
        &self,
        id: &ProviderMailId,
        from: &Location,
        to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        self.inner.move_to(id, from, to).await
    }
    async fn set_tag(
        &self,
        id: &ProviderMailId,
        tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError> {
        self.inner.set_tag(id, tag).await
    }
    async fn set_tag_many(
        &self,
        ids: &[ProviderMailId],
        tag: &TagKey,
    ) -> Result<(), MailProviderError> {
        self.inner.set_tag_many(ids, tag).await
    }
    async fn set_locked(
        &self,
        id: &ProviderMailId,
        locked: bool,
    ) -> Result<ports::LockWritten, MailProviderError> {
        self.inner.set_locked(id, locked).await
    }
    async fn set_read(&self, id: &ProviderMailId, read: bool) -> Result<(), MailProviderError> {
        self.inner.set_read(id, read).await
    }
    async fn tagged(&self, keys: &[TagKey]) -> Result<ports::Tagged, MailProviderError> {
        self.inner.tagged(keys).await
    }
    async fn attachments(
        &self,
        id: &ProviderMailId,
    ) -> Result<Vec<ports::ListedAttachment>, MailProviderError> {
        self.inner.attachments(id).await
    }
    async fn attachment(
        &self,
        id: &ProviderMailId,
        attachment: &domain::AttachmentId,
        max: usize,
    ) -> Result<ports::AttachmentContent, MailProviderError> {
        self.inner.attachment(id, attachment, max).await
    }
    async fn locate(
        &self,
        id: &ProviderMailId,
        key: Option<&domain::MessageKey>,
    ) -> Result<domain::Located, MailProviderError> {
        self.inner.locate(id, key).await
    }
    async fn locked_ids(&self) -> Result<ports::LockedIds, MailProviderError> {
        self.inner.locked_ids().await
    }
    async fn inventory(&self, limit: usize) -> Result<ports::Inventory, MailProviderError> {
        self.inventories.fetch_add(1, Ordering::SeqCst);
        self.entered.store(true, Ordering::SeqCst);
        let mut gate = self.gate.subscribe();
        let _ = gate.wait_for(|open| *open).await;
        self.inner.inventory(limit).await
    }
    async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError> {
        self.inner.folders().await
    }
}

/// Opens each account's own provider; counts the opens.
#[derive(Default)]
struct Routing {
    providers: Mutex<HashMap<AccountId, Arc<Gated>>>,
    opens: Mutex<Vec<AccountId>>,
}

#[async_trait]
impl MailConnector for Routing {
    async fn open(
        &self,
        account: AccountId,
        _credentials: ProviderCredentials,
        _sink: Arc<dyn CredentialsSink>,
    ) -> Result<Arc<dyn MailProvider>, MailProviderError> {
        self.opens.lock().unwrap().push(account);
        let provider = self.providers.lock().unwrap().get(&account).cloned();
        match provider {
            Some(p) => Ok(p),
            None => Err(MailProviderError::NotFound),
        }
    }
}

struct Env {
    _dir: tempfile::TempDir,
    pool: SqlitePool,
    deps: Deps,
    routing: Arc<Routing>,
    sync_notify: Arc<Notify>,
    resync_notify: Arc<Notify>,
    shutdown: watch::Sender<bool>,
    a: AccountId,
    b: AccountId,
    pa: Arc<Gated>,
    pb: Arc<Gated>,
}

async fn env(accounts: usize) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("mailbox.db");
    let store = Arc::new(
        sqlite::Store::open(sqlite::StoreConfig {
            database: database.clone(),
            key_file: dir.path().join("secret.key"),
        })
        .await
        .unwrap(),
    );
    let pool = SqlitePool::connect(&format!("sqlite://{}?mode=ro", database.display()))
        .await
        .unwrap();
    let routing = Arc::new(Routing::default());
    let sync_notify = Arc::new(Notify::new());
    let resync_notify = Arc::new(Notify::new());
    let deps = Deps {
        repo: store.clone(),
        clock: Arc::new(FixedClock::new(t0())),
        secrets: Arc::new(SeqSecrets::new()),
        jobs: store.clone(),
        events: Arc::new(events_memory::MemoryBus::new(events_memory::CAPACITY)),
        settings: store.clone(),
        tags: store.clone(),
        archive_tags: BTreeSet::new(),
        job_ends: Arc::new(UnsavedJobEnds::new()),
        trusted_senders: store.clone(),
        known_senders: store.clone(),
        trusted_config: BTreeSet::new(),
        audit: store.clone(),
        audit_retention: AuditRetention::DEFAULT,
        classifier: answering_gate(),
        classifier_spend: store.clone(),
        mail: MailConnectors::default().with(
            ProviderKind::Gmail,
            MailConnectorEntry {
                connector: routing.clone(),
                oauth: None,
                password: None,
            },
        ),
        accounts: store.clone(),
        pending: Arc::new(PendingAuthorizations::new()),
        sleeper: application::testing::FakeSleeper::new(application::testing::SleepMode::Never),
        mails: store.clone(),
        moves: store.clone(),
        corrections: store.clone(),
        mail_queries: store.clone(),
        sanitizer: std::sync::Arc::new(application::testing::PlainSanitizer),
        remote_images: application::testing::FakeRemoteImages::new(),
        views: Default::default(),
        attachments: Default::default(),
        codes: Default::default(),
        default_mode: Mode::DryRun,
        follow_up: domain::FollowUpPolicy::default(),
        spam_policy: application::testing::spam_policy(),
        classifier_identity: application::testing::classifier_identity(),
        mail_failures: Arc::new(MailFailures::new()),
        sync_state: store.clone(),
        resync: store.clone() as Arc<dyn ports::ResyncRepository>,
        sync_policy: application::testing::sync_policy(),
        sync: Arc::<SyncRuntime>::default(),
        waker: Arc::new(NotifyWaker(sync_notify.clone())),
        resync_waker: Arc::new(NotifyWaker(resync_notify.clone())),
        history_waker: Arc::new(NotifyWaker(Arc::new(tokio::sync::Notify::new()))),
    };
    let mut ids = Vec::new();
    for email in ["alpha-4410@example.test", "bravo-5521@example.test"]
        .iter()
        .take(accounts)
    {
        let upserted = store
            .upsert_connected(
                ProviderKind::Gmail,
                &EmailAddress::parse(email).unwrap(),
                &ProviderCredentials::new(Secret::new("invented-token".into())),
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
        let Upserted::Added(id) = upserted else {
            panic!("account not added");
        };
        ids.push(id);
    }
    let pa = Gated::new(false);
    let pb = Gated::new(true);
    let a = ids[0];
    let b = *ids.get(1).unwrap_or(&ids[0]);
    routing.providers.lock().unwrap().insert(a, pa.clone());
    if accounts > 1 {
        routing.providers.lock().unwrap().insert(b, pb.clone());
    }
    // Paused time only now, not `start_paused`: sqlx runs SQLite on
    // threads of its own, which the runtime does not see. Paused from the
    // start, an idle runtime waiting on SQLite jumps the clock to the
    // pool's acquire timeout (`PoolTimedOut`). The store is opened first,
    // in real time; then a 1 ms ticker keeps a timer always due within
    // 1 ms, so the paused clock only creeps while SQLite answers, and the
    // long waits of the loops (poll interval, `STOP_GRACE`) take no real
    // time.
    tokio::time::pause();
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let (shutdown, _) = watch::channel(false);
    Env {
        _dir: dir,
        pool,
        deps,
        routing,
        sync_notify,
        resync_notify,
        shutdown,
        a,
        b,
        pa,
        pb,
    }
}

impl Env {
    fn spawn(&self) -> (JoinHandle<()>, JoinHandle<()>) {
        (
            spawn_sync(
                self.deps.clone(),
                self.sync_notify.clone(),
                self.shutdown.subscribe(),
            ),
            spawn_resync(
                self.deps.clone(),
                self.resync_notify.clone(),
                self.shutdown.subscribe(),
            ),
        )
    }

    fn opens(&self, id: AccountId) -> usize {
        self.routing
            .opens
            .lock()
            .unwrap()
            .iter()
            .filter(|x| **x == id)
            .count()
    }

    async fn job(&self, id: JobId) -> domain::Job {
        GetJob::new(self.deps.clone())
            .execute(id)
            .await
            .unwrap()
            .unwrap()
    }

    async fn rows(&self, account: AccountId, provider_id: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM mails WHERE account_id = ? AND provider_id = ?")
            .bind(account.get())
            .bind(provider_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn resync_state(&self, account: AccountId) -> domain::ResyncState {
        self.deps.resync.get(account).await.unwrap()
    }

    fn new_mail(&self, provider: &Gated, account: AccountId, id: &str) {
        provider.inner.insert(FetchedMail {
            meta: MailMeta {
                account,
                provider_id: ProviderMailId::new(id).unwrap(),
                thread: None,
                received_at: t0() - TimeDelta::minutes(5),
                sender: Some(EmailAddress::parse("sender-9001@example.test").unwrap()),
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: Some(false),
                locked: false,
                location: Location::Inbox,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: None,
            has_unsubscribe: false,
        });
    }
}

/// Polls `cond` every millisecond of (paused) time; panics after `max`.
async fn wait_until<F, Fut>(what: &str, max: Duration, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let start = Instant::now();
    while !cond().await {
        assert!(start.elapsed() <= max, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// The classifier's answer in these tests: "work" (invented).
fn work() -> ports::ClassifierOutcome {
    ports::ClassifierOutcome::Classified {
        classification: domain::Classification {
            category: TagKey::from_stored("work").unwrap(),
            priority: domain::Priority::Low,
            needs_reply: false,
            is_phishing: false,
            spam_confidence: domain::SpamConfidence::clamped(0),
            summary: "Invented summary.".to_owned(),
            reason: "Invented reason.".to_owned(),
        },
        usage: ports::Usage {
            input_tokens: 10,
            output_tokens: 5,
            served_model: None,
            billing: ports::Billing::Api,
            cost: None,
        },
    }
}

fn gate_over(classifier: Arc<dyn ports::Classifier>) -> Arc<application::ClassifierGate> {
    Arc::new(application::ClassifierGate::new(
        classifier,
        Arc::new(FixedClock::new(t0())),
        Arc::new(application::testing::InMemoryClassifierSpend::new()),
        Arc::new(application::testing::RecordingBus::new()),
        domain::Budget::Unlimited,
    ))
}

/// A classifier gate that answers "work" a few times, in place of
/// `idle_gate()`: the passes classify the mails they index.
fn answering_gate() -> Arc<application::ClassifierGate> {
    let classifier = Arc::new(application::testing::ScriptedClassifier::new());
    for _ in 0..10 {
        classifier.push(Ok(work()));
    }
    gate_over(classifier)
}

/// A classifier whose first call waits for its gate, then answers
/// "work"; the later calls answer at once.
struct HeldFirst {
    gate: watch::Sender<bool>,
    calls: AtomicUsize,
}

#[async_trait]
impl ports::Classifier for HeldFirst {
    async fn classify(
        &self,
        _request: &ports::ClassifyRequest,
    ) -> Result<ports::ClassifierOutcome, ports::ClassifierError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut gate = self.gate.subscribe();
            let _ = gate.wait_for(|open| *open).await;
        }
        Ok(work())
    }
}

const MAX: Duration = Duration::from_secs(30);

impl Env {
    /// Sends the shutdown and waits for both loops, within `STOP_GRACE`
    /// (plus a few ticks: the loop's grace starts after this timeout).
    async fn stop(&self, sync: JoinHandle<()>, resync: JoinHandle<()>) {
        self.shutdown.send(true).unwrap();
        tokio::time::timeout(STOP_GRACE + Duration::from_millis(50), async {
            sync.await.unwrap();
            resync.await.unwrap();
        })
        .await
        .expect("both loops stop");
    }
}

#[tokio::test]
async fn a_blocked_full_pass_delays_neither_new_mail_nor_a_manual_sync() {
    let e = env(2).await;
    let job = RequestResync::new(e.deps.clone())
        .execute(&Actor::system(SystemTask::Sync), ResyncOptions::default())
        .await
        .unwrap();
    let (sync, resync) = e.spawn();
    wait_until("A's inventory", MAX, || async {
        e.pa.entered.load(Ordering::SeqCst)
    })
    .await;
    wait_until("B's full pass", MAX, || async {
        e.resync_state(e.b).await.last_done_at.is_some()
    })
    .await;
    wait_until("B's lock", MAX, || async {
        e.deps.sync.try_account(e.b).is_some()
    })
    .await;

    // A's full pass is still blocked: new mail in B, a manual sync.
    e.new_mail(&e.pb, e.b, "b-new-1");
    let a_opens = e.opens(e.a);
    let sync_job = RequestSync::new(e.deps.clone()).execute().await.unwrap();
    wait_until("the sync job", MAX, || async {
        e.job(sync_job).await.status != JobStatus::Running
    })
    .await;
    assert_eq!(e.job(sync_job).await.status, JobStatus::Succeeded);
    assert_eq!(e.rows(e.b, "b-new-1").await, 1);
    assert_eq!(e.opens(e.a), a_opens, "A is skipped (busy)");
    assert!(!*e.pa.gate.borrow());
    assert_eq!(e.job(job).await.status, JobStatus::Running);

    e.pa.gate.send_replace(true);
    wait_until("the resync job", MAX, || async {
        e.job(job).await.status != JobStatus::Running
    })
    .await;
    assert_eq!(e.job(job).await.status, JobStatus::Succeeded);
    assert!(e.resync_state(e.a).await.last_done_at.is_some());

    e.stop(sync, resync).await;
}

#[tokio::test]
async fn while_paused_a_requested_resync_runs_one_round_and_no_cycle() {
    let e = env(1).await;
    e.pa.gate.send_replace(true);
    SetSyncPaused::new(e.deps.clone())
        .execute(&Actor::system(SystemTask::Sync), true)
        .await
        .unwrap();
    let (sync, resync) = e.spawn();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(e.opens(e.a), 0, "paused: no pass at start");

    let job = RequestResync::new(e.deps.clone())
        .execute(&Actor::system(SystemTask::Sync), ResyncOptions::default())
        .await
        .unwrap();
    wait_until("the resync job", MAX, || async {
        e.job(job).await.status != JobStatus::Running
    })
    .await;
    assert_eq!(e.job(job).await.status, JobStatus::Succeeded);
    // Past the poll interval: still one full pass (one open, one
    // inventory), no incremental pass.
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(e.opens(e.a), 1);
    assert_eq!(e.pa.inventories.load(Ordering::SeqCst), 1);

    e.stop(sync, resync).await;
}

#[tokio::test]
async fn shutdown_cuts_a_blocked_full_pass_after_the_grace() {
    capture_logs();
    let e = env(2).await;
    let job = RequestResync::new(e.deps.clone())
        .execute(&Actor::system(SystemTask::Sync), ResyncOptions::default())
        .await
        .unwrap();
    let (sync, resync) = e.spawn();
    wait_until("A's inventory", MAX, || async {
        e.pa.entered.load(Ordering::SeqCst)
    })
    .await;

    let sent = Instant::now();
    e.stop(sync, resync).await;
    // The round under way got its whole grace, then was dropped.
    assert!(sent.elapsed() >= STOP_GRACE, "{:?}", sent.elapsed());
    assert!(logs().contains("resync_cut"), "{}", logs());
    // The cut pass keeps its phase: the run resumes at the next start,
    // and the job is left running for `RecoverJobs`.
    let state = e.resync_state(e.a).await;
    assert!(state.started_at.is_some());
    assert_eq!(state.last_done_at, None);
    assert_eq!(e.job(job).await.status, JobStatus::Running);
}

#[tokio::test]
async fn a_label_check_in_progress_delays_no_new_mail_of_its_account() {
    let mut e = env(1).await;
    e.pa.gate.send_replace(true);
    // Active, so that the check writes the label it classifies.
    e.deps.default_mode = Mode::Active;
    let held = Arc::new(HeldFirst {
        gate: watch::channel(false).0,
        calls: AtomicUsize::new(0),
    });
    e.deps.classifier = gate_over(held.clone());
    // Received before the ask window, inside the index window: stored
    // without a category, left to the requested check to classify.
    e.pa.inner.insert(FetchedMail {
        meta: MailMeta {
            account: e.a,
            provider_id: ProviderMailId::new("a-old-1").unwrap(),
            thread: None,
            received_at: t0() - TimeDelta::days(10),
            sender: Some(EmailAddress::parse("sender-9002@example.test").unwrap()),
            sender_name: None,
            recipients: vec![],
            subject: "Invented old subject".to_owned(),
            dmarc_passed: true,
            is_read: Some(true),
            locked: false,
            location: Location::Inbox,
        },
        message_key: None,
        body: "Invented old body.".to_owned(),
        tag: None,
        has_unsubscribe: false,
    });
    let job = RequestResync::new(e.deps.clone())
        .execute(&Actor::system(SystemTask::Sync), ResyncOptions::default())
        .await
        .unwrap();
    let (sync, resync) = e.spawn();
    wait_until("the check's classifier call", MAX, || async {
        held.calls.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(e.rows(e.a, "a-old-1").await, 1);
    assert_eq!(e.job(job).await.status, JobStatus::Running);

    // The check waits on Claude: the account's own new mail is indexed
    // meanwhile, by the sync loop.
    e.new_mail(&e.pa, e.a, "a-new-1");
    e.sync_notify.notify_one();
    wait_until("A's new mail", MAX, || async {
        e.rows(e.a, "a-new-1").await == 1
    })
    .await;
    assert_eq!(e.job(job).await.status, JobStatus::Running);
    assert_eq!(e.resync_state(e.a).await.last_done_at, None);

    held.gate.send_replace(true);
    wait_until("the resync job", MAX, || async {
        e.job(job).await.status != JobStatus::Running
    })
    .await;
    assert_eq!(e.job(job).await.status, JobStatus::Succeeded);
    assert!(e.resync_state(e.a).await.last_done_at.is_some());
    let category: Option<String> = sqlx::query_scalar(
        "SELECT category FROM mails WHERE account_id = ? AND provider_id = 'a-old-1'",
    )
    .bind(e.a.get())
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(category.as_deref(), Some("work"));
    let calls = e.pa.inner.calls();
    assert!(
        calls.iter().any(|c| c == "set_tag a-old-1 Some(\"work\")"),
        "{calls:?}"
    );

    e.stop(sync, resync).await;
}
