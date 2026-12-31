#![allow(dead_code)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use application::mail::MailConnectors;
use application::testing::{
    FakeMailConnector, FakeMailProvider, FakeOAuthConnector, FakePasswordConnector,
    FakeRemoteImages, FixedClock, InMemoryAccounts, InMemoryAudit, InMemoryClassifierSpend,
    InMemoryDevices, InMemoryJobs, InMemoryKnownSenders, InMemorySettings, InMemoryTags,
    InMemoryTrustedSenders, ScriptedClassifier, SeqSecrets,
};
use application::{ClassifierGate, Deps, MailConnectorEntry, UnsavedJobEnds};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use chrono::{DateTime, TimeZone, Utc};
use domain::{
    AccountId, Actor, AiOutcome, AuditAction, AuditEntry, Budget, EmailAddress, Location, MailId,
    MailMeta, ProviderKind, ProviderMailId, Resource, SystemTask, TagKey, TrustedPattern,
};
use events_memory::MemoryBus;
use http_api::AppState;
use ports::{
    AccountRepository, FetchedMail, Inserted, MailDetail, MailRepository, MailSummary, NewMail,
    ProviderCredentials, Secret, Upserted,
};
use tower::ServiceExt;

/// Not the defaults: a use case that ignores the settings shows.
pub const FOLLOW_UP: domain::FollowUpPolicy = domain::FollowUpPolicy {
    reply_days: 7,
    followup_days: 2,
};

pub struct Harness {
    pub router: Router,
    pub clock: Arc<FixedClock>,
    pub state: AppState,
    pub jobs: Arc<InMemoryJobs>,
    pub tags: Arc<InMemoryTags>,
    pub settings: Arc<InMemorySettings>,
    pub trusted: Arc<InMemoryTrustedSenders>,
    pub bus: Arc<MemoryBus>,
    pub spend: Arc<InMemoryClassifierSpend>,
    pub classifier: Arc<ScriptedClassifier>,
    pub gate: Arc<ClassifierGate>,
    pub accounts: Arc<InMemoryAccounts>,
    pub resync: Arc<application::testing::InMemoryResync>,
    /// The runtime state shared with the use cases: the running history
    /// jobs, for one.
    pub sync: Arc<application::sync::SyncRuntime>,
    pub mail_queries: Arc<application::testing::InMemoryMailQueries>,
    pub mails: Arc<application::testing::InMemoryMails>,
    pub sync_state: Arc<application::testing::InMemorySyncState>,
    pub remote: Arc<FakeRemoteImages>,
    pub shutdown: tokio::sync::watch::Sender<bool>,
    pub codes: Arc<application::ReceivedCodes>,
}

/// The timer of `app`: a test pauses the time to wait for nothing.
struct TokioSleeper;

#[async_trait::async_trait]
impl ports::Sleeper for TokioSleeper {
    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

pub fn harness() -> Harness {
    harness_with().0
}

/// A harness and its audit log double, to set the page `GET /audit` returns.
pub fn harness_with_audit() -> (Harness, Arc<InMemoryAudit>) {
    let audit = Arc::new(InMemoryAudit::new());
    (
        harness_parts(64, &[], audit.clone(), Budget::Unlimited).0,
        audit,
    )
}

/// A harness and its repository, to make the storage fail.
pub fn harness_with() -> (Harness, Arc<InMemoryDevices>) {
    harness_parts(64, &[], Arc::new(InMemoryAudit::new()), Budget::Unlimited)
}

/// A harness where Gmail is configured with OAuth, and its account
/// repository and OAuth connector doubles.
pub fn harness_with_accounts() -> (Harness, Arc<InMemoryAccounts>, Arc<FakeOAuthConnector>) {
    let oauth = FakeOAuthConnector::new();
    let mail = MailConnectors::default().with(
        ProviderKind::Gmail,
        MailConnectorEntry {
            connector: Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
            oauth: Some(oauth.clone()),
            password: None,
        },
    );
    let h = harness_mail(mail);
    let accounts = h.accounts.clone();
    (h, accounts, oauth)
}

/// A harness where Gmail opens on this mailbox.
pub fn harness_with_mailbox(provider: Arc<FakeMailProvider>) -> Harness {
    harness_mail(MailConnectors::default().with(
        ProviderKind::Gmail,
        MailConnectorEntry {
            connector: Arc::new(FakeMailConnector::new(provider)),
            oauth: None,
            password: None,
        },
    ))
}

/// A harness where IMAP takes a password, and its connector double.
pub fn harness_with_imap() -> (Harness, Arc<FakePasswordConnector>) {
    let password = FakePasswordConnector::new();
    let mail = MailConnectors::default().with(
        ProviderKind::Imap,
        MailConnectorEntry {
            connector: Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
            oauth: None,
            password: Some(password.clone()),
        },
    );
    (harness_mail(mail), password)
}

/// A harness with both providers, each with its own OAuth fake: Google's
/// first, Microsoft's second.
pub fn harness_with_both_providers() -> (Harness, Arc<FakeOAuthConnector>, Arc<FakeOAuthConnector>)
{
    let google = FakeOAuthConnector::new();
    let microsoft = FakeOAuthConnector::new();
    let entry = |oauth: &Arc<FakeOAuthConnector>| MailConnectorEntry {
        connector: Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
        oauth: Some(oauth.clone()),
        password: None,
    };
    let mail = MailConnectors::default()
        .with(ProviderKind::Gmail, entry(&google))
        .with(ProviderKind::Outlook, entry(&microsoft));
    (harness_mail(mail), google, microsoft)
}

fn harness_mail(mail: MailConnectors) -> Harness {
    harness_full(
        64,
        &[],
        Arc::new(InMemoryAudit::new()),
        Budget::Unlimited,
        mail,
    )
    .0
}

/// A harness whose configuration trusts `patterns` (`TRUSTED_SENDERS`).
pub fn harness_trusting(patterns: &[&str]) -> Harness {
    harness_parts(
        64,
        patterns,
        Arc::new(InMemoryAudit::new()),
        Budget::Unlimited,
    )
    .0
}

/// A harness whose event bus keeps only `capacity` events per subscriber.
pub fn harness_with_bus_capacity(capacity: usize) -> Harness {
    harness_parts(
        capacity,
        &[],
        Arc::new(InMemoryAudit::new()),
        Budget::Unlimited,
    )
    .0
}

/// A harness whose classifier gate enforces `budget`.
pub fn harness_with_budget(budget: Budget) -> Harness {
    harness_parts(64, &[], Arc::new(InMemoryAudit::new()), budget).0
}

fn harness_parts(
    capacity: usize,
    trusted: &[&str],
    audit: Arc<InMemoryAudit>,
    budget: Budget,
) -> (Harness, Arc<InMemoryDevices>) {
    harness_full(capacity, trusted, audit, budget, MailConnectors::default())
}

fn harness_full(
    capacity: usize,
    trusted: &[&str],
    audit: Arc<InMemoryAudit>,
    budget: Budget,
    mail: MailConnectors,
) -> (Harness, Arc<InMemoryDevices>) {
    let mails = application::testing::InMemoryMails::new();
    let accounts = InMemoryAccounts::new();
    let repo = Arc::new(InMemoryDevices::new());
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    ));
    let jobs = Arc::new(InMemoryJobs::new());
    let bus = Arc::new(MemoryBus::new(capacity));
    let tags = Arc::new(InMemoryTags::with_defaults());
    let settings = Arc::new(InMemorySettings::new());
    let senders = Arc::new(InMemoryTrustedSenders::new());
    let spend = Arc::new(InMemoryClassifierSpend::new());
    let classifier = Arc::new(ScriptedClassifier::new());
    let gate = Arc::new(ClassifierGate::new(
        classifier.clone(),
        clock.clone(),
        spend.clone(),
        bus.clone(),
        budget,
    ));
    let resync = application::testing::InMemoryResync::new();
    let sync: Arc<application::sync::SyncRuntime> = Default::default();
    let mail_queries = application::testing::InMemoryMailQueries::new();
    let sync_state = application::testing::InMemorySyncState::new();
    let remote = FakeRemoteImages::new();
    let codes: Arc<application::ReceivedCodes> = Default::default();
    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let state = AppState::new(
        Deps {
            repo: repo.clone(),
            clock: clock.clone(),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: jobs.clone(),
            events: bus.clone(),
            settings: settings.clone(),
            tags: tags.clone(),
            archive_tags: BTreeSet::from([TagKey::from_stored("newsletter").unwrap()]),
            job_ends: Arc::new(UnsavedJobEnds::new()),
            trusted_senders: senders.clone(),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: trusted
                .iter()
                .map(|p| TrustedPattern::parse(p).unwrap())
                .collect(),
            audit,
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: gate.clone(),
            classifier_spend: spend.clone(),
            mail,
            accounts: accounts.clone(),
            pending: std::sync::Arc::new(application::PendingAuthorizations::new()),
            sleeper: Arc::new(TokioSleeper),
            mails: mails.clone(),
            moves: mails.clone(),
            corrections: mails.clone(),
            mail_queries: mail_queries.clone(),
            sanitizer: Arc::new(mail_html::HtmlSanitizer::new()),
            remote_images: remote.clone(),
            views: Default::default(),
            attachments: Default::default(),
            codes: codes.clone(),
            default_mode: domain::Mode::DryRun,
            follow_up: FOLLOW_UP,
            spam_policy: application::testing::spam_policy(),
            classifier_identity: application::testing::classifier_identity(),
            mail_failures: Default::default(),
            sync_state: sync_state.clone(),
            resync: resync.clone(),
            sync_policy: application::testing::sync_policy(),
            sync: sync.clone(),
            waker: std::sync::Arc::new(application::testing::RecordingWaker::new()),
            resync_waker: std::sync::Arc::new(application::testing::RecordingWaker::new()),
            history_waker: std::sync::Arc::new(application::testing::RecordingWaker::new()),
        },
        shutdown_rx,
    );
    let harness = Harness {
        router: http_api::router(state.clone()),
        clock,
        state,
        jobs,
        tags,
        settings,
        trusted: senders,
        bus,
        spend,
        classifier,
        gate,
        accounts,
        resync,
        sync,
        mail_queries,
        mails,
        sync_state,
        remote,
        codes,
        shutdown,
    };
    (harness, repo)
}

pub async fn send(router: &Router, method: &str, uri: &str) -> Response<Body> {
    router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

pub async fn json(response: Response<Body>) -> serde_json::Value {
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// Sends a request with the given headers and body.
pub async fn send_with(
    router: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> Response<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    router
        .clone()
        .oneshot(builder.body(body.into()).unwrap())
        .await
        .unwrap()
}

/// Sends a request authenticated with `token`.
pub async fn send_auth(router: &Router, method: &str, uri: &str, token: &str) -> Response<Body> {
    let bearer = format!("Bearer {token}");
    send_with(
        router,
        method,
        uri,
        &[("authorization", &bearer)],
        Body::empty(),
    )
    .await
}

/// `POST /api/v1/pairing` with a JSON body.
pub async fn post_pairing(router: &Router, body: &serde_json::Value) -> Response<Body> {
    send_with(
        router,
        "POST",
        "/api/v1/pairing",
        &[("content-type", "application/json")],
        body.to_string(),
    )
    .await
}

/// A fresh pairing code, as created by the server's subcommand, in its
/// display form (`XXXX-XXXX`).
pub async fn new_code(h: &Harness) -> String {
    h.state
        .create_pairing_code
        .execute(&domain::Actor::system(domain::SystemTask::Cli), None)
        .await
        .unwrap()
        .code
        .to_string()
}

/// Pairs a device through the API; returns its id and token.
pub async fn pair(h: &Harness, name: &str) -> (i64, String) {
    let code = new_code(h).await;
    let res = post_pairing(&h.router, &serde_json::json!({"code": code, "name": name})).await;
    assert_eq!(res.status(), 201);
    let body = json(res).await;
    (
        body["device_id"].as_i64().unwrap(),
        body["token"].as_str().unwrap().to_owned(),
    )
}

pub async fn text(response: Response<Body>) -> String {
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The next frame of a streaming body as text; `None` once the body has
/// ended. Panics when no frame arrives `within` the delay, so a test
/// waiting for the end cannot pass on a silent stream.
pub async fn next_chunk(body: &mut Body, within: Duration) -> Option<String> {
    let frame = tokio::time::timeout(within, http_body_util::BodyExt::frame(body))
        .await
        .unwrap_or_else(|_| panic!("no frame within {within:?}"))?
        .expect("body error");
    let data = frame.into_data().expect("a data frame");
    Some(String::from_utf8(data.to_vec()).unwrap())
}

pub fn at(milli: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap() + chrono::TimeDelta::milliseconds(milli)
}

/// A mailbox that holds one unread mail, `m1`, and the harness that
/// indexed it: its id, and the token of a paired device.
pub async fn one_mail() -> (Harness, Arc<FakeMailProvider>, MailId, String) {
    let provider = FakeMailProvider::new();
    let h = harness_with_mailbox(provider.clone());
    let (_, token) = pair(&h, "Phone").await;
    let audit = AuditEntry::new(
        at(0),
        &Actor::system(SystemTask::Sync),
        Resource::Account,
        AuditAction::Added,
    );
    let added = h
        .accounts
        .upsert_connected(
            ProviderKind::Gmail,
            &EmailAddress::parse("alice@example.test").unwrap(),
            &ProviderCredentials::new(Secret::new("invented".to_owned())),
            at(0),
            audit,
        )
        .await
        .unwrap();
    let Upserted::Added(account) = added else {
        panic!("not added");
    };
    let meta = MailMeta {
        account,
        provider_id: ProviderMailId::new("m1").unwrap(),
        thread: None,
        received_at: at(0),
        sender: None,
        sender_name: None,
        recipients: vec![],
        subject: "Invented subject".to_owned(),
        dmarc_passed: true,
        is_read: Some(false),
        locked: false,
        location: Location::Inbox,
    };
    provider.insert(FetchedMail {
        meta: meta.clone(),
        message_key: None,
        body: String::new(),
        tag: None,
        has_unsubscribe: false,
    });
    let new = NewMail {
        meta,
        message_key: None,
        body: String::new(),
        source: Location::Inbox,
        category: None,
        classification: None,
        classified_at: None,
        usage: None,
        ai_outcome: AiOutcome::NotAsked,
        ai_tried_at: None,
        action: None,
        action_status: None,
        action_origin: domain::ActionOrigin::ClaudeDecision,
    };
    let Inserted::Stored(id) = h.mails.insert(new, None).await.unwrap() else {
        panic!("not stored");
    };
    (h, provider, id, token)
}

/// A link that lies about its address, a script and a remote image.
const HTML: &str = "<p>Hello <a href='https://real.test/a' title='https://bank.test/'>you</a></p>\
                    <script>alert(1)</script><img src='https://host.test/x.png' alt='Sale'>";

/// A mailbox with one mail in HTML, and the token of a paired device.
pub struct HtmlMailbox {
    pub h: Harness,
    pub provider: Arc<FakeMailProvider>,
    pub id: MailId,
    pub token: String,
}

pub async fn html_mailbox() -> HtmlMailbox {
    let (h, provider, id, token) = one_mail().await;
    provider.set_html("m1", HTML);
    h.mail_queries.add_detail(MailDetail {
        mail: MailSummary {
            id,
            account: AccountId::new(1),
            received_at: at(0),
            sender: None,
            sender_name: None,
            recipients: vec![],
            subject: "Invented subject".into(),
            location: Location::Inbox,
            sent: false,
            category: None,
            is_phishing: false,
            is_read: None,
            locked: false,
            muted: false,
            gone: false,
            spam_confirmed: false,
            left_out: false,
            to_reply: false,
            waiting: false,
            summary: None,
            preview: String::new(),
        },
        authenticated: false,
        reason: None,
        gone_since: None,
        text: None,
        seen_in_junk: false,
        corrected: None,
        review: None,
    });
    HtmlMailbox {
        h,
        provider,
        id,
        token,
    }
}

impl HtmlMailbox {
    pub async fn open(&self) -> Response<Body> {
        let uri = format!("/api/v1/mails/{}/view", self.id.get());
        send_auth(&self.h.router, "POST", &uri, &self.token).await
    }

    /// The address of the document.
    pub async fn url(&self) -> String {
        let res = self.open().await;
        assert_eq!(res.status(), 200);
        json(res).await["document"]["url"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub async fn get(&self, url: &str) -> Response<Body> {
        send(&self.h.router, "GET", url).await
    }

    pub async fn code(&self, status: u16) -> serde_json::Value {
        let res = self.open().await;
        assert_eq!(res.status(), status);
        json(res).await["error"]["code"].clone()
    }
}

/// Every header of a response but its length, sorted by name.
pub fn headers(res: &Response<Body>) -> Vec<(&str, &str)> {
    let mut headers: Vec<(&str, &str)> = res
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
        .filter(|(name, _)| *name != "content-length")
        .collect();
    headers.sort_unstable();
    headers
}

/// An empty 404, the same whatever the reason.
pub async fn assert_refused(res: Response<Body>, case: &str) {
    assert_eq!(res.status(), 404, "{case}");
    let headers: Vec<_> = res.headers().keys().map(|name| name.as_str()).collect();
    assert_eq!(
        headers,
        ["cache-control", "x-content-type-options", "content-length"],
        "{case}"
    );
    assert_eq!(text(res).await, "", "{case}");
}
