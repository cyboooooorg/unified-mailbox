mod common;

use common::{harness, json, pair, send, send_auth, send_with};
use ports::{AccountRepository, SyncStateRepository};
use serde_json::json;

const URI: &str = "/api/v1/sync";
const PAUSED: &str = "/api/v1/sync/paused";
const RESYNC: &str = "/api/v1/sync/resync";

async fn put(
    h: &common::Harness,
    token: &str,
    body: &str,
) -> axum::http::Response<axum::body::Body> {
    let bearer = format!("Bearer {token}");
    send_with(
        &h.router,
        "PUT",
        PAUSED,
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        body.to_owned(),
    )
    .await
}

#[tokio::test]
async fn routes_need_a_token() {
    let h = harness();
    for (method, uri) in [("GET", URI), ("POST", URI)] {
        let res = send(&h.router, method, uri).await;
        assert_eq!(res.status(), 401, "{method} {uri}");
        assert_eq!(json(res).await["error"]["code"], "unauthorized");
    }
    let res = send_with(
        &h.router,
        "PUT",
        PAUSED,
        &[("content-type", "application/json")],
        r#"{"paused":true}"#,
    )
    .await;
    assert_eq!(res.status(), 401);
}

#[tokio::test]
async fn get_returns_the_status() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({"paused": false, "running": false, "next_sync_at": null, "waiting": 0})
    );
}

#[tokio::test]
async fn the_status_counts_the_mails_waiting() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let account = domain::AccountId::new(1);
    h.sync_state
        .record_waiting(
            account,
            &ports::InboxPass {
                since: common::at(0),
                complete: true,
                whole: true,
                settled: vec![],
                left: vec![domain::ProviderMailId::new("m1").unwrap()],
            },
        )
        .await
        .unwrap();
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(json(res).await["waiting"], 1);
}

#[tokio::test]
async fn put_paused_returns_the_status_and_audits_the_device() {
    let h = harness();
    let (device_id, token) = pair(&h, "Phone").await;
    let res = put(&h, &token, r#"{"paused":true}"#).await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await["paused"], true);
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(json(res).await["paused"], true);
    let entries = h.settings.audit_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].actor.id, Some(device_id.to_string()));
    assert_eq!(entries[0].resource_id.as_deref(), Some("autosync_paused"));
}

#[tokio::test]
async fn put_paused_rejects_a_malformed_body() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = put(&h, &token, "{}").await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn post_starts_one_job_shared_by_the_next_requests() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "POST", URI, &token).await;
    assert_eq!(res.status(), 202);
    let first = json(res).await["job_id"].as_i64().unwrap();
    let res = send_auth(&h.router, "POST", URI, &token).await;
    assert_eq!(res.status(), 202);
    assert_eq!(json(res).await["job_id"].as_i64().unwrap(), first);
}

#[tokio::test]
async fn post_resync_returns_202_with_a_job_id() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "POST", RESYNC, &token).await;
    assert_eq!(res.status(), 202);
    let id = json(res).await["job_id"].as_i64().unwrap();
    let res = send_auth(&h.router, "GET", &format!("/api/v1/jobs/{id}"), &token).await;
    assert_eq!(res.status(), 200);
    let job = json(res).await;
    assert_eq!(job["kind"], "resync");
    assert_eq!(job["status"], "running");
    // Before any cycle, a second request shares the job.
    let res = send_auth(&h.router, "POST", RESYNC, &token).await;
    assert_eq!(json(res).await["job_id"].as_i64().unwrap(), id);
}

#[tokio::test]
async fn post_resync_needs_a_device_token() {
    let h = harness();
    let res = send(&h.router, "POST", RESYNC).await;
    assert_eq!(res.status(), 401);
    assert_eq!(json(res).await["error"]["code"], "unauthorized");
}

async fn post_resync_with(
    h: &common::Harness,
    token: &str,
    body: &str,
) -> axum::http::Response<axum::body::Body> {
    let bearer = format!("Bearer {token}");
    send_with(
        &h.router,
        "POST",
        RESYNC,
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        body.to_owned(),
    )
    .await
}

#[tokio::test]
async fn request_resync_without_body_still_202() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "POST", RESYNC, &token).await;
    assert_eq!(res.status(), 202);
    let res = post_resync_with(&h, &token, "{}").await;
    assert_eq!(res.status(), 202);
    let res = post_resync_with(&h, &token, r#"{"confirm_prune":"yes"}"#).await;
    assert_eq!(res.status(), 422);
    let res = post_resync_with(&h, &token, r#"{"sync_labels":"yes"}"#).await;
    assert_eq!(res.status(), 422);
}

async fn add_account(accounts: &application::testing::InMemoryAccounts) -> domain::AccountId {
    let at = chrono::Utc::now();
    let actor = domain::Actor::system(domain::SystemTask::Sync);
    let ports::Upserted::Added(id) = accounts
        .upsert_connected(
            domain::ProviderKind::Gmail,
            &domain::EmailAddress::parse("alice@example.test").unwrap(),
            &ports::ProviderCredentials::new(ports::Secret::new("token-a".to_owned())),
            at,
            domain::AuditEntry::new(
                at,
                &actor,
                domain::Resource::Account,
                domain::AuditAction::Added,
            ),
        )
        .await
        .unwrap()
    else {
        panic!("not added");
    };
    id
}

#[tokio::test]
async fn request_resync_stores_sync_labels_only_when_asked() {
    let (h, accounts, _) = common::harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = add_account(&accounts).await;
    send_auth(&h.router, "POST", RESYNC, &token).await;
    post_resync_with(&h, &token, "{}").await;
    post_resync_with(&h, &token, r#"{"sync_labels":false}"#).await;
    assert!(!h.resync.state(id).sync_labels);
    let res = post_resync_with(&h, &token, r#"{"sync_labels":true}"#).await;
    assert_eq!(res.status(), 202);
    let state = h.resync.state(id);
    assert!(state.sync_labels);
    assert_eq!(state.prune, None);
}

#[tokio::test]
async fn request_resync_with_both_options_applies_both() {
    let (h, accounts, _) = common::harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = add_account(&accounts).await;
    let at = chrono::Utc::now();
    h.resync.set(
        id,
        domain::ResyncState {
            prune: Some(domain::PruneState {
                status: domain::PruneStatus::Suspended,
                at,
                kept: 200,
                missing: 25,
                removed: 0,
                waiting: 0,
                accepted: None,
                total: 0,
            }),
            ..Default::default()
        },
    );
    let res = post_resync_with(&h, &token, r#"{"confirm_prune":true,"sync_labels":true}"#).await;
    assert_eq!(res.status(), 202);
    let state = h.resync.state(id);
    assert!(state.sync_labels);
    assert_eq!(state.prune.unwrap().accepted, Some(25));
}

#[tokio::test]
async fn request_resync_with_confirm_prune_accepts() {
    let (h, accounts, _) = common::harness_with_accounts();
    let (device_id, token) = pair(&h, "Phone").await;
    let at = chrono::Utc::now();
    let actor = domain::Actor::system(domain::SystemTask::Sync);
    let ports::Upserted::Added(id) = accounts
        .upsert_connected(
            domain::ProviderKind::Gmail,
            &domain::EmailAddress::parse("alice@example.test").unwrap(),
            &ports::ProviderCredentials::new(ports::Secret::new("token-a".to_owned())),
            at,
            domain::AuditEntry::new(
                at,
                &actor,
                domain::Resource::Account,
                domain::AuditAction::Added,
            ),
        )
        .await
        .unwrap()
    else {
        panic!("not added");
    };
    h.resync.set(
        id,
        domain::ResyncState {
            prune: Some(domain::PruneState {
                status: domain::PruneStatus::Suspended,
                at,
                kept: 200,
                missing: 25,
                removed: 0,
                waiting: 0,
                accepted: None,
                total: 0,
            }),
            ..Default::default()
        },
    );
    // `false` and no body accept nothing.
    post_resync_with(&h, &token, r#"{"confirm_prune":false}"#).await;
    send_auth(&h.router, "POST", RESYNC, &token).await;
    assert_eq!(h.resync.state(id).prune.unwrap().accepted, None);
    let res = post_resync_with(&h, &token, r#"{"confirm_prune":true}"#).await;
    assert_eq!(res.status(), 202);
    assert_eq!(h.resync.state(id).prune.unwrap().accepted, Some(25));
    let entries = h.resync.audit();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].actor.id, Some(device_id.to_string()));
}

#[tokio::test]
async fn a_watch_is_noted_and_makes_no_job() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let watch = "/api/v1/sync/watch";
    assert_eq!(send(&h.router, "POST", watch).await.status(), 401);
    assert_eq!(*h.sync.watched_until.lock().unwrap(), None);
    let res = send_auth(&h.router, "POST", watch, &token).await;
    assert_eq!(res.status(), 204);
    assert!(h.sync.watched_until.lock().unwrap().is_some());
    assert!(h.sync.take_waiting().is_none());
}
