mod common;

use std::sync::Arc;
use std::time::Duration;

use application::testing::{
    InMemoryDevices, InMemoryKnownSenders, InMemorySettings, InMemoryTags, InMemoryTrustedSenders,
    SeqSecrets,
};
use application::{AddTrustedSender, Deps, DeviceIsActive, UnsavedJobEnds};

use axum::body::Body;
use chrono::{TimeZone, Utc};
use common::{Harness, harness, harness_with_bus_capacity, next_chunk, pair, send_auth};
use domain::{BudgetAlert, DeviceId, Event, Job, JobId, JobKind, JobProgress, JobStatus};
use http_api::AppState;
use ports::EventBus;
use serde_json::{Value, json};

const WITHIN: Duration = Duration::from_secs(2);

fn job(id: i64) -> Job {
    Job {
        id: JobId::new(id),
        kind: JobKind::new("relabel").unwrap(),
        status: JobStatus::Running,
        progress: JobProgress {
            done: 3,
            failed: 0,
            total: Some(10),
            counters: Default::default(),
        },
        error: None,
        created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        finished_at: None,
    }
}

/// Opens the stream for `token` and reads its first frame, the `retry`
/// one: the subscription exists once it has arrived.
async fn open(router: &axum::Router, token: &str) -> Body {
    let res = send_auth(router, "GET", "/api/v1/events", token).await;
    assert_eq!(res.status(), 200);
    let mut body = res.into_body();
    let first = next_chunk(&mut body, WITHIN).await.expect("a first frame");
    assert_eq!(first, "retry: 3000\n\n");
    body
}

/// The JSON of a `data:` frame.
fn data(chunk: &str) -> Value {
    let line = chunk
        .strip_prefix("data: ")
        .and_then(|rest| rest.strip_suffix("\n\n"))
        .unwrap_or_else(|| panic!("not a data frame: {chunk:?}"));
    serde_json::from_str(line).unwrap()
}

#[tokio::test]
async fn stream_headers_and_retry_frame() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "GET", "/api/v1/events", &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    assert_eq!(res.headers()["x-accel-buffering"], "no");
    assert_eq!(res.headers()["cache-control"], "no-store");
    let mut body = res.into_body();
    let first = next_chunk(&mut body, WITHIN).await.expect("a first frame");
    assert_eq!(first, "retry: 3000\n\n");
}

#[tokio::test]
async fn published_job_arrives_as_json() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::Job(job(7)));
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(
        data(&chunk),
        json!({
            "type": "job",
            "job": {
                "id": 7,
                "kind": "relabel",
                "status": "running",
                "done": 3,
                "failed": 0,
                "total": 10,
                "error": null,
                "created_at": "2026-01-01T00:00:00Z",
                "finished_at": null,
            }
        })
    );
}

#[tokio::test]
async fn settings_changed_arrives_as_its_type() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::SettingsChanged);
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "settings_changed"}));
}

#[tokio::test]
async fn classifier_budget_arrives_with_its_level() {
    for (alert, level) in [
        (BudgetAlert::Warning, "warning"),
        (BudgetAlert::Reached, "reached"),
    ] {
        let h = harness();
        let (_, token) = pair(&h, "Phone").await;
        let mut body = open(&h.router, &token).await;
        h.bus.publish(Event::ClassifierBudget(alert));
        let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
        assert_eq!(
            data(&chunk),
            json!({"type": "classifier_budget", "level": level})
        );
    }
}

#[tokio::test]
async fn tags_changed_arrives_as_its_type() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::TagsChanged);
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "tags_changed"}));
}

#[tokio::test]
async fn sync_changed_arrives_as_its_type() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::SyncChanged);
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "sync_changed"}));
}

#[tokio::test]
async fn accounts_changed_arrives_as_its_type() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::AccountsChanged);
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "accounts_changed"}));
}

#[tokio::test]
async fn mails_changed_arrives_as_its_type() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::MailsChanged);
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "mails_changed"}));
}

#[tokio::test]
async fn codes_changed_arrives_as_its_type() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::CodesChanged);
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "codes_changed"}));
}

#[tokio::test]
async fn trusted_senders_changed_arrives_as_its_type() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    AddTrustedSender::new(deps_over(&h, Arc::new(InMemoryDevices::new())))
        .execute(
            &domain::Actor::device(
                domain::DeviceId::new(1),
                &domain::DeviceName::new("Phone").unwrap(),
            ),
            "example.com",
        )
        .await
        .unwrap();
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "trusted_senders_changed"}));
}

#[tokio::test]
async fn failed_job_carries_its_error_and_end() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    let failed = Job {
        status: JobStatus::Failed,
        error: Some("invented failure".to_owned()),
        finished_at: Some(Utc.with_ymd_and_hms(2026, 1, 1, 0, 5, 0).unwrap()),
        ..job(8)
    };
    h.bus.publish(Event::Job(failed));
    let event = data(&next_chunk(&mut body, WITHIN).await.unwrap());
    assert_eq!(event["job"]["status"], "failed");
    assert_eq!(event["job"]["error"], "invented failure");
    assert_eq!(event["job"]["finished_at"], "2026-01-01T00:05:00Z");
}

#[tokio::test]
async fn lag_sends_resync_then_ends_the_stream() {
    let h = harness_with_bus_capacity(1);
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.bus.publish(Event::Job(job(1)));
    h.bus.publish(Event::Job(job(2)));
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(data(&chunk), json!({"type": "resync"}));
    // A lost event may be the caller's own revocation: the client
    // reconnects, which authenticates it again.
    assert_eq!(next_chunk(&mut body, WITHIN).await, None);
}

/// A router whose check of the caller after subscribing reads `devices`,
/// while authentication still reads the harness's store.
fn router_checking_in(h: &Harness, devices: Arc<InMemoryDevices>) -> axum::Router {
    let elsewhere = deps_over(h, devices);
    http_api::router(AppState {
        device_is_active: Arc::new(DeviceIsActive::new(elsewhere)),
        ..h.state.clone()
    })
}

/// `Deps` over in-memory doubles that share the harness's clock, jobs and
/// bus.
fn deps_over(h: &Harness, devices: Arc<InMemoryDevices>) -> Deps {
    Deps {
        repo: devices,
        clock: h.clock.clone(),
        secrets: Arc::new(SeqSecrets::new()),
        jobs: h.jobs.clone(),
        events: h.bus.clone(),
        settings: Arc::new(InMemorySettings::new()),
        tags: Arc::new(InMemoryTags::new()),
        archive_tags: Default::default(),
        job_ends: Arc::new(UnsavedJobEnds::new()),
        trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
        known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
        trusted_config: Default::default(),
        audit: Arc::new(application::testing::InMemoryAudit::new()),
        audit_retention: domain::AuditRetention::DEFAULT,
        classifier: h.gate.clone(),
        classifier_spend: h.spend.clone(),
        mail: application::mail::MailConnectors::default(),
        accounts: application::testing::InMemoryAccounts::new(),
        pending: std::sync::Arc::new(application::PendingAuthorizations::new()),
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
        resync: application::testing::InMemoryResync::new(),
        sync_policy: application::testing::sync_policy(),
        sync: Default::default(),
        waker: std::sync::Arc::new(application::testing::RecordingWaker::new()),
        resync_waker: std::sync::Arc::new(application::testing::RecordingWaker::new()),
        history_waker: std::sync::Arc::new(application::testing::RecordingWaker::new()),
    }
}

#[tokio::test]
async fn stream_of_a_device_found_inactive_after_subscribing_ends() {
    // The revocation happens between authentication and subscription: the
    // router cannot order them, so the check answers from a store where
    // the device is unknown while authentication still finds it.
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let router = router_checking_in(&h, Arc::new(InMemoryDevices::new()));
    let mut body = open(&router, &token).await;
    h.bus.publish(Event::Job(job(1)));
    assert_eq!(next_chunk(&mut body, WITHIN).await, None);
}

#[tokio::test]
async fn failed_check_after_subscribing_is_a_500() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let devices = Arc::new(InMemoryDevices::new());
    devices.fail_reads(true);
    let router = router_checking_in(&h, devices);
    let res = send_auth(&router, "GET", "/api/v1/events", &token).await;
    assert_eq!(res.status(), 500);
}

#[tokio::test]
async fn ping_comment_arrives() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let router = http_api::router(
        h.state
            .clone()
            .with_ping_interval(Duration::from_millis(50)),
    );
    let mut body = open(&router, &token).await;
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(chunk, ": ping\n\n");
}

#[tokio::test]
async fn own_revocation_ends_stream() {
    let h = harness();
    let (id, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    let res = send_auth(
        &h.router,
        "DELETE",
        &format!("/api/v1/devices/{id}"),
        &token,
    )
    .await;
    assert_eq!(res.status(), 204);
    assert_eq!(next_chunk(&mut body, WITHIN).await, None);
    let res = send_auth(&h.router, "GET", "/api/v1/events", &token).await;
    assert_eq!(res.status(), 401);
}

#[tokio::test]
async fn other_device_revocation_is_forwarded() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let (other, _) = pair(&h, "Tablet").await;
    let mut body = open(&h.router, &token).await;
    h.state
        .revoke_device
        .execute(
            &domain::Actor::system(domain::SystemTask::Cli),
            DeviceId::new(other),
        )
        .await
        .unwrap();
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(
        data(&chunk),
        json!({"type": "device_revoked", "device_id": other})
    );
}

#[tokio::test]
async fn pairing_is_forwarded() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    let (other, _) = pair(&h, "Tablet").await;
    let chunk = next_chunk(&mut body, WITHIN).await.unwrap();
    assert_eq!(
        data(&chunk),
        json!({"type": "device_paired", "device_id": other})
    );
}

#[tokio::test]
async fn shutdown_ends_stream() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    h.shutdown.send(true).unwrap();
    assert_eq!(next_chunk(&mut body, WITHIN).await, None);
}

#[tokio::test]
async fn dropped_shutdown_sender_ends_stream() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut body = open(&h.router, &token).await;
    drop(h.shutdown);
    assert_eq!(next_chunk(&mut body, WITHIN).await, None);
}
