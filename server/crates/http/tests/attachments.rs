mod common;

use axum::body::Body;
use axum::http::Response;
use chrono::TimeDelta;
use common::{
    HtmlMailbox, assert_refused, harness, headers, html_mailbox, json, pair, send, send_auth,
    send_with,
};
use domain::{AttachmentId, DeclaredSize};
use http_body_util::BodyExt;
use ports::{ListedAttachment, MailProviderError};
use serde_json::{Value, json};

const CONTENT: &[u8] = b"%PDF invented";

fn listed(id: &str, name: &str, mime: &str, size: Option<u64>) -> ListedAttachment {
    ListedAttachment {
        id: AttachmentId::new(id).unwrap(),
        name: Some(name.to_owned()),
        mime: mime.to_owned(),
        size: size.map(|bytes| DeclaredSize {
            bytes,
            reliable: true,
        }),
        in_html: false,
        cloud_link: false,
    }
}

fn holds(m: &HtmlMailbox, files: Vec<ListedAttachment>) {
    let files = files.into_iter().map(|file| (file, CONTENT.to_vec()));
    m.provider.set_attachments("m1", files.collect());
}

/// One mail with a PDF, a program, a cloud link and a file too large.
async fn with_files() -> HtmlMailbox {
    let m = html_mailbox().await;
    let mut cloud = listed("3", "shared.docx", "", None);
    cloud.cloud_link = true;
    let files = vec![
        listed("1", "facture.pdf", "application/pdf", Some(13)),
        listed("2", "tool.exe", "text/plain", None),
        cloud,
        listed("4", "video.mp4", "video/mp4", Some(60_000_000)),
    ];
    holds(&m, files);
    m
}

async fn list(m: &HtmlMailbox) -> Response<Body> {
    let uri = format!("/api/v1/mails/{}/attachments", m.id.get());
    send_auth(&m.h.router, "GET", &uri, &m.token).await
}

async fn ask(m: &HtmlMailbox, token: &str, mail: &str, body: &str) -> Response<Body> {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    let uri = format!("/api/v1/mails/{mail}/attachment-links");
    send_with(&m.h.router, "POST", &uri, &headers, body.to_owned()).await
}

async fn link(m: &HtmlMailbox, body: Value) -> Response<Body> {
    let mail = m.id.get().to_string();
    ask(m, &m.token, &mail, &body.to_string()).await
}

/// The address of the file `id`.
async fn url(m: &HtmlMailbox, id: &str) -> String {
    let res = link(m, json!({"attachment_id": id})).await;
    assert_eq!(res.status(), 200);
    json(res).await["url"].as_str().unwrap().to_owned()
}

async fn assert_error(res: Response<Body>, status: u16, code: &str) {
    assert_eq!(res.status(), status, "{code}");
    assert_eq!(json(res).await["error"]["code"], code);
}

#[tokio::test]
async fn the_files_of_a_mail_are_listed() {
    let m = with_files().await;
    let res = list(&m).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({"complete": true, "files": [
            {"id": "1", "name": "facture.pdf", "size": 13, "warning": null, "download": "yes", "in_text": false},
            {"id": "2", "name": "tool.exe", "size": null, "warning": "risky_type",
             "download": "yes", "in_text": false},
            {"id": "3", "name": "shared.docx", "size": null, "warning": null,
             "download": "cloud_link", "in_text": false},
            {"id": "4", "name": "video.mp4", "size": 60_000_000, "warning": null,
             "download": "too_large", "in_text": false},
        ]})
    );
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = true);
    assert_eq!(
        json(list(&m).await).await["files"][0]["warning"],
        "dangerous_mail"
    );
}

#[tokio::test]
async fn an_image_of_the_text_and_a_list_cut_are_told() {
    let m = html_mailbox().await;
    let mut image = listed("1", "photo.png", "image/png", Some(13));
    image.in_html = true;
    holds(&m, vec![image]);
    m.provider.attachments_cut();
    let body = json(list(&m).await).await;
    assert_eq!(body["files"][0]["in_text"], true);
    assert_eq!(body["complete"], false);
}

#[tokio::test]
async fn a_link_gives_the_address_of_the_file_and_its_end() {
    let m = with_files().await;
    let res = link(&m, json!({"attachment_id": "1"})).await;
    assert_eq!(res.status(), 200);
    let body = json(res).await;
    let url = body["url"].as_str().unwrap();
    let token = url.strip_prefix("/api/v1/attachments/download?t=").unwrap();
    assert_eq!(token.len(), 43);
    assert_eq!(
        body,
        json!({"url": url, "expires_at": "2026-01-01T00:05:00Z"})
    );
}

/// The whole list: a header added or changed is a decision to take here.
#[tokio::test]
async fn the_file_is_downloaded_as_bytes_to_be_saved() {
    let m = with_files().await;
    let url = url(&m, "1").await;
    // No bearer token: a link sends none. A browser may ask twice.
    for _ in 0..2 {
        let res = m.get(&url).await;
        assert_eq!(res.status(), 200);
        assert_eq!(
            headers(&res),
            [
                ("cache-control", "no-store"),
                (
                    "content-disposition",
                    "attachment; filename=\"facture.pdf\"; filename*=UTF-8''facture.pdf"
                ),
                ("content-security-policy", "default-src 'none'; sandbox"),
                ("content-type", "application/octet-stream"),
                ("cross-origin-resource-policy", "same-origin"),
                ("referrer-policy", "no-referrer"),
                ("x-content-type-options", "nosniff"),
            ]
        );
        assert_eq!(res.headers()["content-length"], "13");
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(bytes, CONTENT);
    }
}

#[tokio::test]
async fn a_name_is_given_in_ascii_and_in_utf_8() {
    let m = html_mailbox().await;
    let cases = [
        (
            "été \"1\".pdf",
            "attachment; filename=\"_t_ _1_.pdf\"; \
             filename*=UTF-8''%C3%A9t%C3%A9%20%221%22.pdf",
        ),
        // What RFC 5987 allows as it is, and what it does not.
        (
            "a!#$&+-.^_`|~'()*%;=,.txt",
            "attachment; filename=\"a!#$&+-.^_`|~'()*%;=,.txt\"; \
             filename*=UTF-8''a!#$&+-.^_`|~%27%28%29%2A%25%3B%3D%2C.txt",
        ),
    ];
    for (name, disposition) in cases {
        holds(&m, vec![listed("1", name, "text/plain", None)]);
        let res = m.get(&url(&m, "1").await).await;
        assert_eq!(res.headers()["content-disposition"], disposition);
    }
}

#[tokio::test]
async fn a_file_with_a_warning_needs_the_confirmation() {
    let m = with_files().await;
    for body in [
        json!({"attachment_id": "2"}),
        json!({"attachment_id": "2", "confirmed": false}),
    ] {
        assert_error(link(&m, body).await, 409, "confirmation_required").await;
    }
    let res = link(&m, json!({"attachment_id": "2", "confirmed": true})).await;
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn each_refusal_of_a_link_has_its_code() {
    let m = with_files().await;
    for (id, status, code) in [
        ("9", 404, "attachment_not_found"),
        // Not identifiers at all.
        ("", 404, "attachment_not_found"),
        ("1\n", 404, "attachment_not_found"),
        (&"1".repeat(1025), 404, "attachment_not_found"),
        ("3", 409, "attachment_not_downloadable"),
        ("4", 413, "attachment_too_large"),
    ] {
        let res = link(&m, json!({"attachment_id": id, "confirmed": true})).await;
        assert_error(res, status, code).await;
    }
    for body in [json!({}), json!({"attachment_id": 1})] {
        assert_error(link(&m, body).await, 422, "invalid_request").await;
    }
}

#[tokio::test]
async fn each_failure_of_the_mail_or_its_mailbox_has_its_code() {
    let m = with_files().await;
    let body = json!({"attachment_id": "1"});
    let unavailable = MailProviderError::Unavailable {
        detail: "invented".to_owned(),
        retry_at: None,
    };
    let refused = MailProviderError::Failed {
        detail: "invented".to_owned(),
    };
    for error in [unavailable, refused] {
        m.provider.fail_next(error.clone());
        assert_error(list(&m).await, 503, "provider_unavailable").await;
        m.provider.fail_next(error);
        let res = link(&m, body.clone()).await;
        assert_error(res, 503, "provider_unavailable").await;
    }
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.gone = true);
    assert_error(list(&m).await, 409, "mail_missing").await;
    assert_error(link(&m, body).await, 409, "mail_missing").await;

    for mail in ["999", "word"] {
        let uri = format!("/api/v1/mails/{mail}/attachments");
        let res = send_auth(&m.h.router, "GET", &uri, &m.token).await;
        assert_error(res, 404, "not_found").await;
        let res = ask(&m, &m.token, mail, r#"{"attachment_id": "1"}"#).await;
        assert_error(res, 404, "not_found").await;
    }
}

#[tokio::test]
async fn a_mail_too_large_to_be_read_is_told_on_both_routes() {
    let m = with_files().await;
    m.provider.fail_next(MailProviderError::TooLarge);
    assert_error(list(&m).await, 413, "attachment_too_large").await;
    m.provider.fail_next(MailProviderError::TooLarge);
    let res = link(&m, json!({"attachment_id": "1"})).await;
    assert_error(res, 413, "attachment_too_large").await;
}

/// How many entries the writes of every repository have added.
fn audited(m: &HtmlMailbox) -> [usize; 6] {
    [
        m.h.accounts.audit().len(),
        m.h.mails.audit().len(),
        m.h.resync.audit().len(),
        m.h.settings.audit_entries().len(),
        m.h.tags.audit_entries().len(),
        m.h.trusted.audit_entries().len(),
    ]
}

#[tokio::test]
async fn listing_linking_and_downloading_write_no_audit_entry() {
    let m = with_files().await;
    let before = audited(&m);
    assert_eq!(list(&m).await.status(), 200);
    let url = url(&m, "1").await;
    assert_eq!(m.get(&url).await.status(), 200);
    assert_eq!(audited(&m), before);
}

#[tokio::test]
async fn the_list_and_the_link_require_a_bearer_token() {
    let m = with_files().await;
    // The token of a link is not one.
    let url = url(&m, "1").await;
    let download = url.split_once("t=").unwrap().1;
    let h = harness();
    for (method, path) in [("GET", "attachments"), ("POST", "attachment-links")] {
        let uri = format!("/api/v1/mails/{}/{path}", m.id.get());
        let res = send(&h.router, method, &uri).await;
        assert_error(res, 401, "unauthorized").await;
        let res = send_auth(&m.h.router, method, &uri, download).await;
        assert_error(res, 401, "unauthorized").await;
        let res = send(&m.h.router, method, &format!("{uri}?t={download}")).await;
        assert_error(res, 401, "unauthorized").await;
    }
}

#[tokio::test]
async fn every_refusal_of_a_download_is_the_same() {
    let m = with_files().await;
    let url = url(&m, "1").await;
    let token = url.split_once("t=").unwrap().1;
    let path = "/api/v1/attachments/download";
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

    let flag = |on| {
        m.h.mail_queries
            .edit_detail(m.id, |detail| detail.mail.is_phishing = on);
    };
    flag(true);
    assert_refused(m.get(&url).await, "phishing").await;
    flag(false);
    assert_eq!(m.get(&url).await.status(), 200);

    m.h.mail_queries.fail_details();
    assert_refused(m.get(&url).await, "storage").await;

    m.h.clock.advance(TimeDelta::minutes(5));
    assert_refused(m.get(&url).await, "expired").await;
}

#[tokio::test]
async fn a_revoked_device_loses_its_links() {
    let m = with_files().await;
    let (laptop, token) = pair(&m.h, "Laptop").await;
    let mail = m.id.get().to_string();
    let res = ask(&m, &token, &mail, r#"{"attachment_id": "1"}"#).await;
    let url = json(res).await["url"].as_str().unwrap().to_owned();
    assert_eq!(m.get(&url).await.status(), 200);
    let uri = format!("/api/v1/devices/{laptop}");
    let res = send_auth(&m.h.router, "DELETE", &uri, &m.token).await;
    assert_eq!(res.status(), 204);
    assert_refused(m.get(&url).await, "revoked").await;
}
