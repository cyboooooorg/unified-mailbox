mod common;

use axum::body::Body;
use axum::http::Response;
use chrono::TimeDelta;
use common::{harness, html_mailbox, json, pair, send, send_auth, text};
use ports::MailProviderError;
use serde_json::json;

#[tokio::test]
async fn a_view_gives_its_document_and_the_links() {
    let m = html_mailbox().await;
    let res = m.open().await;
    assert_eq!(res.status(), 200);
    let body = json(res).await;
    let url = body["document"]["url"].as_str().unwrap();
    let token = url.strip_prefix("/api/v1/mail-views/document?t=").unwrap();
    assert_eq!(token.len(), 43);
    assert_eq!(
        body,
        json!({
            "document": {"url": url, "expires_at": "2026-01-01T00:10:00Z"},
            "links": [{"text": "you", "url": "https://real.test/a"}],
            "truncated": false,
        })
    );
}

#[tokio::test]
async fn a_mail_without_html_has_no_document() {
    let m = html_mailbox().await;
    m.provider.clear_html("m1");
    let res = m.open().await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({"document": null, "links": [], "truncated": false})
    );
}

/// The whole list: a header added or changed is a decision to take here.
#[tokio::test]
async fn the_document_has_the_headers_of_the_design() {
    let m = html_mailbox().await;
    // No bearer token: an iframe sends none.
    let res = m.get(&m.url().await).await;
    assert_eq!(res.status(), 200);
    let mut headers: Vec<(&str, &str)> = res
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
        .filter(|(name, _)| *name != "content-length")
        .collect();
    headers.sort_unstable();
    assert_eq!(
        headers,
        [
            ("cache-control", "no-store"),
            (
                "content-security-policy",
                "default-src 'none'; img-src data:; style-src 'unsafe-inline'; \
                 base-uri 'none'; form-action 'none'; frame-ancestors 'self'; \
                 sandbox allow-same-origin"
            ),
            ("content-type", "text/html; charset=utf-8"),
            ("cross-origin-resource-policy", "same-origin"),
            ("referrer-policy", "no-referrer"),
            ("x-content-type-options", "nosniff"),
        ]
    );
}

/// `allow-same-origin` with `allow-scripts` would let the mail act as the
/// app, and a remote source would let it reach its sender.
#[tokio::test]
async fn the_policy_never_allows_a_script_nor_a_remote_source() {
    let m = html_mailbox().await;
    let res = m.get(&m.url().await).await;
    let policy = res.headers()["content-security-policy"].to_str().unwrap();
    for banned in ["allow-scripts", "script-src", "https:", "http:", "*"] {
        assert!(!policy.contains(banned), "{banned} in {policy}");
    }
}

#[tokio::test]
async fn the_document_holds_the_sanitized_mail_between_our_tags() {
    let m = html_mailbox().await;
    let html = text(m.get(&m.url().await).await).await;
    let (head, body) = html.split_once("<body>").unwrap();
    assert!(head.starts_with("<!doctype html><html><head><meta charset=\"utf-8\"><style>"));
    assert_eq!(
        body,
        "<p>Hello <a title=\"https://real.test/a\">you</a></p><img alt=\"Sale\"></body></html>"
    );
}

/// An empty 404, the same whatever the reason.
async fn assert_refused(res: Response<Body>, case: &str) {
    assert_eq!(res.status(), 404, "{case}");
    let headers: Vec<_> = res.headers().keys().map(|name| name.as_str()).collect();
    assert_eq!(
        headers,
        ["cache-control", "x-content-type-options", "content-length"],
        "{case}"
    );
    assert_eq!(text(res).await, "", "{case}");
}

#[tokio::test]
async fn every_refusal_of_a_document_is_the_same() {
    let m = html_mailbox().await;
    let url = m.url().await;
    let token = url.split_once("t=").unwrap().1;
    let path = "/api/v1/mail-views/document";
    for query in [
        String::new(),
        "?".to_owned(),
        "?t=".to_owned(),
        "?t=unknown".to_owned(),
        format!("?t={token}&t={token}"),
        format!("?T={token}"),
        format!("?t={token}x"),
    ] {
        assert_refused(m.get(&format!("{path}{query}")).await, &query).await;
    }

    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = true);
    assert_refused(m.get(&url).await, "phishing").await;
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = false);
    assert_eq!(m.get(&url).await.status(), 200);

    m.h.clock.advance(TimeDelta::minutes(10));
    assert_refused(m.get(&url).await, "expired").await;
}

#[tokio::test]
async fn a_revoked_device_loses_its_views() {
    let m = html_mailbox().await;
    let (laptop, token) = pair(&m.h, "Laptop").await;
    let uri = format!("/api/v1/mails/{}/view", m.id.get());
    let body = json(send_auth(&m.h.router, "POST", &uri, &token).await).await;
    let url = body["document"]["url"].as_str().unwrap();
    assert_eq!(m.get(url).await.status(), 200);
    let uri = format!("/api/v1/devices/{laptop}");
    let res = send_auth(&m.h.router, "DELETE", &uri, &m.token).await;
    assert_eq!(res.status(), 204);
    assert_refused(m.get(url).await, "revoked").await;
}

#[tokio::test]
async fn opening_a_view_requires_a_bearer_token() {
    let m = html_mailbox().await;
    let uri = format!("/api/v1/mails/{}/view", m.id.get());
    assert_eq!(send(&m.h.router, "POST", &uri).await.status(), 401);
    // The token of a view is not one.
    let url = m.url().await;
    let view = url.split_once("t=").unwrap().1;
    let res = send_auth(&m.h.router, "POST", &uri, view).await;
    assert_eq!(res.status(), 401);
    let res = send(&m.h.router, "POST", &format!("{uri}?t={view}")).await;
    assert_eq!(res.status(), 401);
}

#[tokio::test]
async fn each_failure_has_its_code() {
    let m = html_mailbox().await;
    m.provider.fail_next(MailProviderError::Unavailable {
        detail: "invented".to_owned(),
        retry_at: None,
    });
    assert_eq!(m.code(503).await, "provider_unavailable");
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.gone = true);
    assert_eq!(m.code(409).await, "mail_missing");
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = true);
    assert_eq!(m.code(403).await, "formatted_view_refused");

    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for id in ["999", "word"] {
        let uri = format!("/api/v1/mails/{id}/view");
        let res = send_auth(&h.router, "POST", &uri, &token).await;
        assert_eq!(res.status(), 404, "{id}");
        assert_eq!(json(res).await["error"]["code"], "not_found");
    }
}

#[tokio::test(start_paused = true)]
async fn a_mailbox_that_never_answers_is_unavailable_after_thirty_seconds() {
    let m = html_mailbox().await;
    m.provider.html_hangs();
    let started = tokio::time::Instant::now();
    assert_eq!(m.code(503).await, "provider_unavailable");
    let waited = started.elapsed().as_secs();
    assert!((30..32).contains(&waited), "{waited}");
}
