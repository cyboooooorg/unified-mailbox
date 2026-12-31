//! The prune of gone mails, end to end: the real SQLite store, the real
//! use cases (`RequestResync`, `ResyncAll`, `SyncAll`, `ListAccounts`) and a fake
//! mailbox whose inventory the test controls, with a clock moved by hand.
//!
//! Expected behavior comes from the spec
//! (`docs/superpowers/specs/2026-12-10-prune-gone-design.md`) and the
//! README sync section, not from the code's output. All data is invented.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::{Arc, Once};

use application::sync::{RequestResync, ResyncAll, ResyncOptions, SyncAll, SyncRuntime};
use application::testing::{
    FakeMailConnector, FakeMailProvider, FakeSleeper, FixedClock, RecordingBus, RecordingWaker,
    SleepMode, StopFlag, idle_gate,
};
use application::{
    Deps, ListAccounts, MailConnectorEntry, MailConnectors, MailFailures, PendingAuthorizations,
    UnsavedJobEnds,
};
use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use domain::{
    Account, Actor, AiOutcome, AuditAction, AuditEntry, AuditRetention, Category, DeviceId,
    DeviceName, EmailAddress, Location, MailMeta, Mode, ProviderKind, ProviderMailId, PruneState,
    PruneStatus, Resource, SystemTask,
};
use ports::{
    AccountRepository, FetchedMail, Inserted, MailRepository, NewMail, ProviderCredentials, Secret,
    Upserted,
};
use sqlx::SqlitePool;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 10, 10, 0, 0).unwrap()
}

fn hours(n: i64) -> TimeDelta {
    TimeDelta::hours(n)
}

// Logs: one global subscriber (a scoped one would lose the callsites the
// other tests cached), writing into a buffer per thread.
thread_local! {
    static LOGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy)]
struct ThreadLogs;

impl std::io::Write for ThreadLogs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        LOGS.with(|logs| logs.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ThreadLogs {
    type Writer = ThreadLogs;

    fn make_writer(&'a self) -> ThreadLogs {
        *self
    }
}

fn capture_logs() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(ThreadLogs)
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
    });
    LOGS.with(|logs| logs.borrow_mut().clear());
}

fn logs() -> String {
    LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap())
}

/// The real store in a temporary directory, the real use cases over it,
/// and a fake mailbox.
struct Env {
    _dir: tempfile::TempDir,
    store: Arc<sqlite::Store>,
    pool: SqlitePool,
    deps: Deps,
    provider: Arc<FakeMailProvider>,
    clock: Arc<FixedClock>,
    account: Account,
}

const ACCOUNT_EMAIL: &str = "owner-7731@example.test";

async fn env() -> Env {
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
    let provider = FakeMailProvider::new();
    let connector = Arc::new(FakeMailConnector::new(provider.clone()));
    let clock = Arc::new(FixedClock::new(t0()));
    let deps = Deps {
        repo: store.clone(),
        clock: clock.clone(),
        secrets: Arc::new(application::testing::SeqSecrets::new()),
        jobs: store.clone(),
        events: Arc::new(RecordingBus::new()),
        settings: store.clone(),
        tags: store.clone(),
        archive_tags: BTreeSet::new(),
        job_ends: Arc::new(UnsavedJobEnds::new()),
        trusted_senders: store.clone(),
        known_senders: store.clone(),
        trusted_config: BTreeSet::new(),
        audit: store.clone(),
        audit_retention: AuditRetention::DEFAULT,
        classifier: idle_gate(),
        classifier_spend: store.clone(),
        mail: MailConnectors::default().with(
            ProviderKind::Gmail,
            MailConnectorEntry {
                connector,
                oauth: None,
                password: None,
            },
        ),
        accounts: store.clone(),
        pending: Arc::new(PendingAuthorizations::new()),
        sleeper: FakeSleeper::new(SleepMode::Never),
        mails: store.clone(),
        moves: store.clone(),
        corrections: store.clone(),
        mail_queries: application::testing::InMemoryMailQueries::new(),
        sanitizer: std::sync::Arc::new(application::testing::PlainSanitizer),
        remote_images: application::testing::FakeRemoteImages::new(),
        views: Default::default(),
        attachments: Default::default(),
        codes: Default::default(),
        default_mode: Mode::Active,
        follow_up: domain::FollowUpPolicy::default(),
        spam_policy: application::testing::spam_policy(),
        classifier_identity: application::testing::classifier_identity(),
        mail_failures: Arc::new(MailFailures::new()),
        sync_state: store.clone(),
        resync: store.clone(),
        sync_policy: application::testing::sync_policy(),
        sync: Arc::<SyncRuntime>::default(),
        waker: Arc::new(RecordingWaker::new()),
        resync_waker: Arc::new(RecordingWaker::new()),
        history_waker: Arc::new(RecordingWaker::new()),
    };
    let upserted = store
        .upsert_connected(
            ProviderKind::Gmail,
            &EmailAddress::parse(ACCOUNT_EMAIL).unwrap(),
            &ProviderCredentials::new(Secret::new("r-test".into())),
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
    let account = store.get(id).await.unwrap().unwrap();
    Env {
        _dir: dir,
        store,
        pool,
        deps,
        provider,
        clock,
        account,
    }
}

/// What a test sets for a mail; the rest is fixed.
struct Seed<'a> {
    id: &'a str,
    subject: &'a str,
    sender: &'a str,
    location: Location,
    locked: bool,
}

impl<'a> Seed<'a> {
    fn inbox(id: &'a str) -> Seed<'a> {
        Seed {
            id,
            subject: "Invented subject",
            sender: "news@example.test",
            location: Location::Inbox,
            locked: false,
        }
    }
}

impl Env {
    /// Stores the mail and puts it in the mailbox, unread, at the same
    /// place.
    async fn seed(&self, seed: Seed<'_>) {
        let meta = MailMeta {
            account: self.account.id,
            provider_id: ProviderMailId::new(seed.id).unwrap(),
            thread: None,
            received_at: t0() - hours(24 * 30),
            sender: Some(EmailAddress::parse(seed.sender).unwrap()),
            sender_name: None,
            recipients: vec![],
            subject: seed.subject.to_owned(),
            dmarc_passed: true,
            is_read: Some(false),
            locked: seed.locked,
            location: seed.location,
        };
        self.provider.insert(FetchedMail {
            meta: meta.clone(),
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: None,
            has_unsubscribe: false,
        });
        let new = NewMail {
            meta,
            message_key: None,
            body: "Invented body.".to_owned(),
            source: Location::Inbox,
            // Already classified: the label check classifies nothing.
            category: Some(Category::Unknown),
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::NotAsked,
            ai_tried_at: None,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        };
        let Inserted::Stored(_) = self.store.insert(new, None).await.unwrap() else {
            panic!("not stored");
        };
    }

    /// One full resync request and the resync round that runs it.
    async fn resync(&self, confirm_prune: bool) {
        let device = Actor::device(
            DeviceId::new(1),
            &DeviceName::new("Invented phone").unwrap(),
        );
        RequestResync::new(self.deps.clone())
            .execute(
                &device,
                ResyncOptions {
                    confirm_prune,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        self.round().await;
    }

    /// One resync round: the full pass of an account whose run is due or
    /// under way.
    async fn round(&self) {
        ResyncAll::new(self.deps.clone())
            .execute(&StopFlag::new())
            .await
            .unwrap();
    }

    /// One sync cycle: incremental passes only.
    async fn cycle(&self) {
        SyncAll::new(self.deps.clone())
            .execute(None, &StopFlag::new())
            .await
            .unwrap();
    }

    async fn prune_state(&self) -> Option<PruneState> {
        let mut list = ListAccounts::new(self.deps.clone())
            .execute()
            .await
            .unwrap();
        list.prune.remove(&self.account.id)
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
    }

    async fn rows(&self) -> i64 {
        self.count("SELECT count(*) FROM mails").await
    }

    async fn gone_rows(&self) -> i64 {
        self.count("SELECT count(*) FROM mails WHERE gone_since IS NOT NULL")
            .await
    }

    async fn gone_since(&self, provider_id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT gone_since FROM mails WHERE provider_id = ?")
            .bind(provider_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn audit_count(&self, action: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit WHERE action = ?")
            .bind(action)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

/// Stores `total` inbox mails `{prefix}{n}` and removes the first
/// `missing` of them from the mailbox.
async fn bulk(env: &Env, prefix: &str, total: usize, missing: usize) {
    for n in 0..total {
        env.seed(Seed::inbox(&format!("{prefix}{n:02}"))).await;
    }
    for n in 0..missing {
        env.provider.remove_from_box(&format!("{prefix}{n:02}"));
    }
}

#[tokio::test]
async fn absent_mail_is_marked_gone_and_waits() {
    let env = env().await;
    env.seed(Seed::inbox("keep01")).await;
    env.seed(Seed::inbox("lost01")).await;
    env.provider.remove_from_box("lost01");

    env.resync(false).await;

    assert!(env.gone_since("lost01").await.is_some());
    assert_eq!(env.gone_since("keep01").await, None);
    assert_eq!(env.rows().await, 2, "nothing removed on the first run");
    let state = env.prune_state().await.expect("a prune state");
    assert_eq!(state.status, PruneStatus::Done);
    assert_eq!(state.waiting, 1);
    assert_eq!(state.removed, 0);
    assert_eq!(state.total, 0);
    assert_eq!(env.audit_count("pruned").await, 0);
}

#[tokio::test]
async fn mail_is_removed_only_after_the_delay() {
    let env = env().await;
    env.seed(Seed::inbox("keep01")).await;
    env.seed(Seed {
        subject: "Zebra quarterly report",
        ..Seed::inbox("lost01")
    })
    .await;
    let fts = "SELECT count(*) FROM mails_fts WHERE mails_fts MATCH 'zebra'";
    assert_eq!(env.count(fts).await, 1, "indexed before the prune");
    env.provider.remove_from_box("lost01");

    env.resync(false).await;
    assert!(env.gone_since("lost01").await.is_some());

    // Under 12 hours later: still absent, nothing removed.
    env.clock.advance(hours(11));
    env.resync(false).await;
    assert_eq!(env.rows().await, 2);
    assert_eq!(env.prune_state().await.unwrap().waiting, 1);
    assert_eq!(env.audit_count("pruned").await, 0);

    // More than 12 hours after the mark.
    env.clock.advance(hours(2));
    env.resync(false).await;

    assert_eq!(env.rows().await, 1);
    assert_eq!(
        env.count("SELECT count(*) FROM mails WHERE provider_id = 'lost01'")
            .await,
        0
    );
    assert_eq!(env.count(fts).await, 0, "gone from the search index");
    let state = env.prune_state().await.unwrap();
    assert_eq!(state.status, PruneStatus::Done);
    assert_eq!(state.removed, 1);
    assert_eq!(state.waiting, 0);
    assert_eq!(state.total, 1);
    assert_eq!(env.audit_count("pruned").await, 1);
    let (actor, actor_id, resource): (String, Option<String>, String) =
        sqlx::query_as("SELECT actor, actor_id, resource FROM audit WHERE action = 'pruned'")
            .fetch_one(&env.pool)
            .await
            .unwrap();
    assert_eq!(actor, "system");
    assert_eq!(actor_id.as_deref(), Some(SystemTask::Prune.code()));
    assert_eq!(resource, "mail");
}

#[tokio::test]
async fn deleted_locked_mail_is_marked_gone_not_unlocked() {
    let env = env().await;
    // A first round ends the due run; the cycle is incremental, so only
    // the lock mirror can see the absence.
    env.round().await;
    env.seed(Seed {
        locked: true,
        ..Seed::inbox("lock01")
    })
    .await;
    env.seed(Seed::inbox("keep01")).await;
    // Deleted for good in the webmail: the lock listing no longer has it
    // and `locate` finds nothing.
    env.provider.remove_from_box("lock01");

    env.cycle().await;

    assert!(env.gone_since("lock01").await.is_some());
    assert_eq!(env.audit_count("unlocked").await, 0);
    assert_eq!(env.rows().await, 2, "marked only, not removed");
}

#[tokio::test]
async fn breaker_suspends_then_confirmation_lets_the_prune_through() {
    let env = env().await;
    // 40 mails outside trash and junk, 22 of them missing: above 10 % and
    // at least 20.
    bulk(&env, "b", 40, 22).await;

    env.resync(false).await;

    let state = env.prune_state().await.unwrap();
    assert_eq!(state.status, PruneStatus::Suspended);
    assert_eq!((state.kept, state.missing), (40, 22));
    assert_eq!(state.accepted, None);
    assert_eq!(env.gone_rows().await, 0, "nothing marked gone");
    assert_eq!(env.rows().await, 40);

    // Still suspended, and still nothing removed, 13 hours later.
    env.clock.advance(hours(13));
    env.resync(false).await;
    assert_eq!(
        env.prune_state().await.unwrap().status,
        PruneStatus::Suspended
    );
    assert_eq!(env.rows().await, 40);

    // The user confirms: the accepted mails are marked, then removed
    // after the delay without a second confirmation.
    env.clock.advance(hours(1));
    env.resync(true).await;
    let state = env.prune_state().await.unwrap();
    assert_eq!(state.status, PruneStatus::Done);
    assert_eq!(state.waiting, 22);
    assert_eq!(state.accepted, Some(22));
    assert_eq!(env.gone_rows().await, 22);
    assert_eq!(env.rows().await, 40);
    let confirmations: i64 = env
        .count("SELECT count(*) FROM audit WHERE action = 'updated' AND resource = 'account' AND actor = 'device'")
        .await;
    assert_eq!(confirmations, 1, "one entry for the confirmation");

    env.clock.advance(hours(13));
    env.resync(false).await;
    let state = env.prune_state().await.unwrap();
    assert_eq!(state.removed, 22);
    assert_eq!(state.total, 22);
    assert_eq!(env.rows().await, 18);
    assert_eq!(env.audit_count("pruned").await, 22);
    // The run that removes the accepted mails clears the confirmation.
    assert_eq!(state.status, PruneStatus::Done);
    assert_eq!(state.accepted, None);
}

#[tokio::test]
async fn confirmation_without_a_suspension_accepts_nothing() {
    let env = env().await;
    env.seed(Seed::inbox("keep01")).await;
    env.resync(true).await;
    let state = env.prune_state().await.unwrap();
    assert_eq!(state.status, PruneStatus::Done);
    assert_eq!(state.accepted, None);
    assert_eq!(
        env.count("SELECT count(*) FROM audit WHERE resource = 'account' AND action = 'updated'")
            .await,
        0
    );
}

#[tokio::test]
async fn prune_logs_carry_no_mail_id_subject_or_address() {
    capture_logs();
    let env = env().await;
    for n in 0..40 {
        env.seed(Seed {
            subject: "Confidential walrus subject",
            sender: "walrus.sender@example.test",
            ..Seed::inbox(&format!("secretid{n:02}"))
        })
        .await;
    }
    for n in 0..22 {
        env.provider.remove_from_box(&format!("secretid{n:02}"));
    }

    // Suspended, then confirmed, marked and removed.
    env.resync(false).await;
    env.clock.advance(hours(1));
    env.resync(true).await;
    env.clock.advance(hours(13));
    env.resync(false).await;
    assert_eq!(env.prune_state().await.unwrap().removed, 22);

    let logs = logs();
    assert!(logs.contains("prune_suspended"), "no prune log: {logs}");
    for forbidden in ["secretid", "walrus", "example.test", "owner-7731"] {
        assert!(!logs.contains(forbidden), "{forbidden} in the logs: {logs}");
    }
}
