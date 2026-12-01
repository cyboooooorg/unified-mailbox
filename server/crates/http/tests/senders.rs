mod common;

use axum::body::Body;
use axum::http::Response;
use common::{Harness, harness, harness_trusting, json, pair, send_auth, send_with};
use serde_json::{Value, json};

const URI: &str = "/api/v1/trusted-senders";

async fn with_body(
    h: &Harness,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> Response<Body> {
    let bearer = format!("Bearer {token}");
    send_with(
        &h.router,
        method,
        uri,
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        body.to_owned(),
    )
    .await
}

async fn add(h: &Harness, token: &str, pattern: &str) -> Response<Body> {
    with_body(
        h,
        token,
        "POST",
        URI,
        &json!({ "pattern": pattern }).to_string(),
    )
    .await
}

async fn list(h: &Harness, token: &str) -> Vec<Value> {
    let res = send_auth(&h.router, "GET", URI, token).await;
    assert_eq!(res.status(), 200);
    json(res).await.as_array().unwrap().clone()
}

async fn error(res: Response<Body>, status: u16) -> Value {
    assert_eq!(res.status(), status);
    json(res).await["error"].clone()
}

#[tokio::test]
async fn list_shape() {
    let h = harness_trusting(&["example.org"]);
    let (_, token) = pair(&h, "Phone").await;
    assert_eq!(add(&h, &token, "friend@example.com").await.status(), 201);
    assert_eq!(
        list(&h, &token).await,
        [
            json!({"pattern":"example.org","kind":"domain","source":"config","created_at":null}),
            json!({"pattern":"friend@example.com","kind":"address","source":"user",
                "created_at":"2026-01-01T00:00:00Z"}),
        ]
    );
}

#[tokio::test]
async fn add_and_remove_record_the_calling_device() {
    let h = harness();
    let (device_id, token) = pair(&h, "Phone").await;
    assert_eq!(add(&h, &token, "example.com").await.status(), 201);
    let res = send_auth(&h.router, "DELETE", &format!("{URI}/example.com"), &token).await;
    assert_eq!(res.status(), 204);
    let entries = h.trusted.audit_entries();
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        assert_eq!(entry.actor.id, Some(device_id.to_string()));
        assert_eq!(entry.actor.label.as_deref(), Some("Phone"));
        assert_eq!(entry.resource_id.as_deref(), Some("example.com"));
    }
}

#[tokio::test]
async fn add_answers_201_with_the_item() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = add(&h, &token, "@Example.COM").await;
    assert_eq!(res.status(), 201);
    assert_eq!(
        json(res).await,
        json!({"pattern":"example.com","kind":"domain","source":"user",
            "created_at":"2026-01-01T00:00:00Z"})
    );
    assert_eq!(list(&h, &token).await.len(), 1);
}

#[tokio::test]
async fn add_duplicate_is_409() {
    let h = harness_trusting(&["example.org"]);
    let (_, token) = pair(&h, "Phone").await;
    assert_eq!(add(&h, &token, "example.com").await.status(), 201);
    for pattern in ["example.com", "example.org"] {
        let e = error(add(&h, &token, pattern).await, 409).await;
        assert_eq!(e["code"], "trusted_sender_exists");
    }
}

#[tokio::test]
async fn add_invalid_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let e = error(add(&h, &token, "com").await, 422).await;
    assert_eq!(e["code"], "invalid_request");
    assert_eq!(e["message"], "pattern_invalid_domain");
}

#[tokio::test]
async fn add_public_domain_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let e = error(add(&h, &token, "gmail.com").await, 422).await;
    assert_eq!(e["code"], "invalid_request");
    assert_eq!(e["message"], "public_domain");
    assert!(list(&h, &token).await.is_empty());
}

#[tokio::test]
async fn add_missing_field_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(&h, &token, "POST", URI, "{}").await;
    assert_eq!(error(res, 422).await["code"], "invalid_request");
}

#[tokio::test]
async fn delete_answers_204() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    add(&h, &token, "example.com").await;
    let res = send_auth(&h.router, "DELETE", &format!("{URI}/example.com"), &token).await;
    assert_eq!(res.status(), 204);
    assert!(list(&h, &token).await.is_empty());
}

#[tokio::test]
async fn delete_unknown_is_404() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "DELETE", &format!("{URI}/example.com"), &token).await;
    assert_eq!(error(res, 404).await["code"], "not_found");
}

#[tokio::test]
async fn delete_config_is_409() {
    let h = harness_trusting(&["example.org"]);
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "DELETE", &format!("{URI}/example.org"), &token).await;
    assert_eq!(error(res, 409).await["code"], "trusted_sender_from_config");
    assert_eq!(list(&h, &token).await.len(), 1);
}

#[tokio::test]
async fn delete_normalizes_the_path() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    add(&h, &token, "example.com").await;
    let res = send_auth(
        &h.router,
        "DELETE",
        &format!("{URI}/%40Example.COM"),
        &token,
    )
    .await;
    assert_eq!(res.status(), 204);
    assert!(list(&h, &token).await.is_empty());
}

#[tokio::test]
async fn delete_invalid_path_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "DELETE", &format!("{URI}/com"), &token).await;
    let e = error(res, 422).await;
    assert_eq!(e["code"], "invalid_request");
    assert_eq!(e["message"], "pattern_invalid_domain");
}

#[tokio::test]
async fn every_route_needs_a_token() {
    let h = harness();
    for (method, uri) in [
        ("GET", URI.to_owned()),
        ("POST", URI.to_owned()),
        ("DELETE", format!("{URI}/example.com")),
    ] {
        let res = send_with(&h.router, method, &uri, &[], Body::empty()).await;
        assert_eq!(res.status(), 401, "{method} {uri}");
    }
}
