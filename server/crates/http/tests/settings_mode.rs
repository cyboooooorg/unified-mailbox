mod common;

use std::time::Duration;

use common::{harness, json, next_chunk, pair, send_auth, send_with};
use serde_json::{Value, json};

const URI: &str = "/api/v1/settings/mode";

async fn put(
    h: &common::Harness,
    token: &str,
    body: &str,
) -> axum::http::Response<axum::body::Body> {
    let bearer = format!("Bearer {token}");
    send_with(
        &h.router,
        "PUT",
        URI,
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        body.to_owned(),
    )
    .await
}

async fn get_mode(h: &common::Harness, token: &str) -> Value {
    let res = send_auth(&h.router, "GET", URI, token).await;
    assert_eq!(res.status(), 200);
    json(res).await
}

#[tokio::test]
async fn get_is_the_default_until_set() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    assert_eq!(get_mode(&h, &token).await, json!({"mode": "dry_run"}));
}

#[tokio::test]
async fn put_active_without_confirm_is_a_conflict() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = put(&h, &token, r#"{"mode":"active"}"#).await;
    assert_eq!(res.status(), 409);
    assert_eq!(json(res).await["error"]["code"], "confirmation_required");
    assert_eq!(get_mode(&h, &token).await, json!({"mode": "dry_run"}));
}

#[tokio::test]
async fn put_active_with_confirm_false_is_a_conflict() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = put(&h, &token, r#"{"mode":"active","confirm":false}"#).await;
    assert_eq!(res.status(), 409);
    assert_eq!(json(res).await["error"]["code"], "confirmation_required");
    assert_eq!(get_mode(&h, &token).await, json!({"mode": "dry_run"}));
}

#[tokio::test]
async fn put_active_with_confirm_switches_and_publishes() {
    let h = harness();
    let (_, writer) = pair(&h, "Phone").await;
    let (_, reader) = pair(&h, "Laptop").await;
    let res = send_auth(&h.router, "GET", "/api/v1/events", &reader).await;
    let mut body = res.into_body();
    let within = Duration::from_secs(2);
    assert_eq!(
        next_chunk(&mut body, within).await.unwrap(),
        "retry: 3000\n\n"
    );
    let res = put(&h, &writer, r#"{"mode":"active","confirm":true}"#).await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await, json!({"mode": "active"}));
    let chunk = next_chunk(&mut body, within).await.unwrap();
    assert_eq!(chunk, "data: {\"type\":\"settings_changed\"}\n\n");
    assert_eq!(get_mode(&h, &writer).await, json!({"mode": "active"}));
}

#[tokio::test]
async fn put_dry_run_needs_no_confirm() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = put(&h, &token, r#"{"mode":"active","confirm":true}"#).await;
    assert_eq!(res.status(), 200);
    let res = put(&h, &token, r#"{"mode":"dry_run"}"#).await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await, json!({"mode": "dry_run"}));
    assert_eq!(get_mode(&h, &token).await, json!({"mode": "dry_run"}));
}

#[tokio::test]
async fn put_same_mode_publishes_nothing() {
    let h = harness();
    let (_, writer) = pair(&h, "Phone").await;
    let (_, reader) = pair(&h, "Laptop").await;
    let res = send_auth(&h.router, "GET", "/api/v1/events", &reader).await;
    let mut body = res.into_body();
    let within = Duration::from_secs(2);
    assert_eq!(
        next_chunk(&mut body, within).await.unwrap(),
        "retry: 3000\n\n"
    );
    let res = put(&h, &writer, r#"{"mode":"dry_run"}"#).await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await, json!({"mode": "dry_run"}));
    // The ping interval is 15 s: a quiet stream means nothing was published.
    let next = tokio::time::timeout(
        Duration::from_millis(300),
        http_body_util::BodyExt::frame(&mut body),
    )
    .await;
    assert!(next.is_err(), "unexpected event: {next:?}");
    assert!(h.settings.audit_entries().is_empty());
}

#[tokio::test]
async fn put_unknown_mode_is_invalid_request() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for body in [
        r#"{"mode":"passive"}"#,
        r#"{"mode":"ACTIVE"}"#,
        r#"{"mode":""}"#,
        "{}",
    ] {
        let res = put(&h, &token, body).await;
        assert_eq!(res.status(), 422, "{body}");
        let body: Value = json(res).await;
        assert_eq!(body["error"]["code"], "invalid_request");
    }
    assert_eq!(get_mode(&h, &token).await, json!({"mode": "dry_run"}));
}

#[tokio::test]
async fn routes_need_a_token() {
    let h = harness();
    let res = common::send(&h.router, "GET", URI).await;
    assert_eq!(res.status(), 401);
    assert_eq!(json(res).await["error"]["code"], "unauthorized");
    let res = send_with(
        &h.router,
        "PUT",
        URI,
        &[("content-type", "application/json")],
        r#"{"mode":"dry_run"}"#,
    )
    .await;
    assert_eq!(res.status(), 401);
    assert_eq!(json(res).await["error"]["code"], "unauthorized");
}

#[tokio::test]
async fn put_records_the_calling_device() {
    let h = harness();
    let (device_id, token) = pair(&h, "Phone").await;
    let res = put(&h, &token, r#"{"mode":"active","confirm":true}"#).await;
    assert_eq!(res.status(), 200);
    let entries = h.settings.audit_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].actor.id, Some(device_id.to_string()));
    assert_eq!(entries[0].actor.label.as_deref(), Some("Phone"));
}
