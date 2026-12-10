mod common;

use common::{harness, json, pair, send, send_auth, send_with};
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
        json!({"paused": false, "running": false, "next_sync_at": null})
    );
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
