//! Reading one mail: `fetch` and `locate`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use common::*;
use domain::{
    AccountId, AttachmentId, DeclaredSize, ImageKind, Located, Location, MessageKey, ProviderMailId,
};
use outlook::OutlookConnector;
use ports::{
    AttachmentContent, FetchedMail, InlineImage, ListedAttachment, MailConnector, MailHtml,
    MailProvider, MailProviderError,
};
use serde_json::{Value, json as value};
use wiremock::matchers::{headers, method, path, path_regex, query_param};
use wiremock::{Mock, ResponseTemplate};

const MESSAGE: &str = include_str!("fixtures/message.json");
const MESSAGES_PATH: &str = "/v1.0/me/messages";
const ROOT_PATH: &str = "/v1.0/me/mailFolders/msgfolderroot/childFolders";

const SELECT: &str = "subject,from,toRecipients,receivedDateTime,body,\
internetMessageHeaders,isRead,internetMessageId,categories,conversationId,\
parentFolderId";

/// A mailbox with the well-known folders the tests use and no other one:
/// the folder `name` has the id `id-<name>`.
async fn mailbox() -> (Env, Arc<dyn MailProvider>) {
    let env = env().await;
    mount_token(&env.server).await;
    for name in ["inbox", "junkemail", "sentitems", "drafts", "outbox"] {
        Mock::given(method("GET"))
            .and(path(format!("/v1.0/me/mailFolders/{name}")))
            .respond_with(json(200, &value!({"id": format!("id-{name}")}).to_string()))
            .mount(&env.server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(ROOT_PATH))
        .respond_with(json(200, r#"{"value": []}"#))
        .mount(&env.server)
        .await;
    let provider = env
        .connector
        .open(AccountId::new(1), credentials(), env.sink.clone())
        .await
        .unwrap();
    (env, provider)
}

fn id(raw: &str) -> ProviderMailId {
    ProviderMailId::new(raw).unwrap()
}

fn key(raw: &str) -> MessageKey {
    MessageKey::new(raw).unwrap()
}

fn message(edit: impl FnOnce(&mut Value)) -> Value {
    let mut message: Value = serde_json::from_str(MESSAGE).unwrap();
    edit(&mut message);
    message
}

async fn mount_message(env: &Env, mail: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/{mail}")))
        .respond_with(response)
        .mount(&env.server)
        .await;
}

async fn fetch_edited(edit: impl FnOnce(&mut Value)) -> Result<FetchedMail, MailProviderError> {
    let (env, provider) = mailbox().await;
    mount_message(&env, "m1", json(200, &message(edit).to_string())).await;
    provider.fetch(&id("m1")).await
}

async fn fetched(edit: impl FnOnce(&mut Value)) -> FetchedMail {
    fetch_edited(edit).await.unwrap()
}

fn drop_field(message: &mut Value, field: &str) {
    message.as_object_mut().unwrap().remove(field);
}

/// The answer of `GET me/messages/{id}?$select=id,parentFolderId`.
async fn mount_place(env: &Env, mail: &str, folder: &str) {
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/{mail}")))
        .and(query_param("$select", "id,parentFolderId"))
        .respond_with(json(
            200,
            &value!({"id": mail, "parentFolderId": folder}).to_string(),
        ))
        .mount(&env.server)
        .await;
}

fn candidate(mail: &str, folder: &str) -> Value {
    value!({"id": mail, "parentFolderId": folder, "isDraft": false})
}

async fn mount_search(env: &Env, key: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(MESSAGES_PATH))
        .and(query_param(
            "$filter",
            format!("internetMessageId eq '{key}'"),
        ))
        .and(query_param("$select", "id,parentFolderId,isDraft"))
        .respond_with(response)
        .mount(&env.server)
        .await;
}

/// Locates `old`, an id Graph no longer has, by the key `<k@example.com>`
/// that the candidates answer.
async fn locate_among(candidates: Vec<Value>) -> Result<Located, MailProviderError> {
    let (env, provider) = mailbox().await;
    mount_message(&env, "old", ResponseTemplate::new(404)).await;
    let body = value!({ "value": candidates }).to_string();
    mount_search(&env, "<k@example.com>", json(200, &body)).await;
    provider
        .locate(&id("old"), Some(&key("<k@example.com>")))
        .await
}

fn at(mail: &str, location: Location) -> Located {
    Located {
        id: id(mail),
        location,
    }
}

fn folder_unknown() -> MailProviderError {
    MailProviderError::Rejected {
        detail: "outlook_folder_unknown".into(),
    }
}

#[tokio::test]
async fn fetch_maps_every_field() {
    let mail = fetched(|_| {}).await;

    let meta = mail.meta;
    assert_eq!(meta.account, AccountId::new(1));
    assert_eq!(meta.provider_id, id("m1"));
    assert_eq!(meta.thread.unwrap().as_str(), "conv-1");
    assert_eq!(
        meta.received_at,
        Utc.with_ymd_and_hms(2025, 12, 30, 8, 15, 0).unwrap()
    );
    assert_eq!(meta.sender.unwrap().as_str(), "billing@example.com");
    assert_eq!(meta.sender_name.as_deref(), Some("Billing Team"));
    let recipients: Vec<&str> = meta.recipients.iter().map(|r| r.as_str()).collect();
    assert_eq!(recipients, ["me@example.com", "team@example.com"]);
    assert_eq!(meta.subject, "Invoice 42");
    assert!(meta.dmarc_passed);
    assert_eq!(meta.is_read, Some(false));
    assert!(!meta.locked);
    assert_eq!(meta.location, Location::Inbox);
    assert_eq!(mail.message_key, Some(key("<invoice-42@example.com>")));
    assert_eq!(mail.body, "Hello,\r\nHere is invoice 42.\r\n");
    assert_eq!(mail.tag.as_deref(), Some("invoices"));
    assert!(mail.has_unsubscribe);
}

#[tokio::test]
async fn fetch_asks_for_a_text_body() {
    let (env, provider) = mailbox().await;
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/m1")))
        .and(query_param("$select", SELECT))
        // wiremock splits a header value on commas.
        .and(headers(
            "Prefer",
            vec![
                r#"IdType="ImmutableId""#,
                r#"outlook.body-content-type="text""#,
            ],
        ))
        .respond_with(json(200, MESSAGE))
        .expect(1)
        .mount(&env.server)
        .await;

    provider.fetch(&id("m1")).await.unwrap();
}

#[tokio::test]
async fn fetch_uses_the_first_authentication_results_only() {
    let mail = fetched(|m| {
        m["internetMessageHeaders"] = value!([
            {"name": "authentication-results",
             "value": "mx.example.net; dmarc=fail header.from=example.com"},
            {"name": "Authentication-Results",
             "value": "forged; dmarc=pass header.from=example.com"},
        ]);
    })
    .await;

    assert!(!mail.meta.dmarc_passed);
    assert!(!mail.has_unsubscribe);
}

#[tokio::test]
async fn fetch_without_headers_does_not_pass_dmarc() {
    let mail = fetched(|m| drop_field(m, "internetMessageHeaders")).await;

    assert!(!mail.meta.dmarc_passed);
    assert!(!mail.has_unsubscribe);
}

#[tokio::test]
async fn fetch_without_a_date_uses_first_seen() {
    let missing = fetched(|m| drop_field(m, "receivedDateTime")).await;
    let strange = fetched(|m| m["receivedDateTime"] = value!("yesterday")).await;

    assert_eq!(missing.meta.received_at, now());
    assert_eq!(strange.meta.received_at, now());
}

#[tokio::test]
async fn fetch_places_a_mail_by_its_folder() {
    let mail = fetched(|m| m["parentFolderId"] = value!("id-junkemail")).await;

    assert_eq!(mail.meta.location, Location::Junk);
}

#[tokio::test]
async fn fetch_without_a_from_has_no_sender() {
    let mail = fetched(|m| drop_field(m, "from")).await;

    assert_eq!(mail.meta.sender, None);
    assert_eq!(mail.meta.sender_name, None);
}

#[tokio::test]
async fn fetch_tolerates_missing_and_strange_fields() {
    let mail = fetched(|m| {
        *m = value!({
            "parentFolderId": "id-inbox",
            "receivedDateTime": "2025-12-30T08:15:00Z",
            "conversationId": "",
            "internetMessageId": "",
            "subject": null,
            "isRead": "no",
            "toRecipients": {},
            "categories": [7, null],
            "from": {"emailAddress": {"name": " ", "address": 3}},
        });
    })
    .await;

    assert_eq!(mail.meta.thread, None);
    assert_eq!(mail.meta.sender, None);
    assert_eq!(mail.meta.sender_name, None);
    assert!(mail.meta.recipients.is_empty());
    assert_eq!(mail.meta.subject, "");
    assert_eq!(mail.meta.is_read, None);
    assert_eq!(mail.message_key, None);
    assert_eq!(mail.body, "");
    assert_eq!(mail.tag, None);
}

#[tokio::test]
async fn fetch_without_a_folder_is_unreadable() {
    let result = fetch_edited(|m| drop_field(m, "parentFolderId")).await;

    assert_eq!(
        result.err(),
        Some(MailProviderError::Failed {
            detail: "outlook_response_unreadable".into()
        })
    );
}

#[tokio::test]
async fn fetch_reads_the_tag_and_the_lock_and_ignores_user_categories() {
    let mail = fetched(|m| {
        m["categories"] = value!([
            "Red",
            "Mailbot: Verrouillé",
            "Mailbot: news",
            "Mailbot: invoices"
        ]);
    })
    .await;
    let plain = fetched(|m| m["categories"] = value!(["Red"])).await;

    assert!(mail.meta.locked);
    assert_eq!(mail.tag.as_deref(), Some("news"));
    assert!(!plain.meta.locked);
    assert_eq!(plain.tag, None);
}

#[tokio::test]
async fn fetch_in_an_excluded_folder_is_not_found() {
    let result = fetch_edited(|m| m["parentFolderId"] = value!("id-drafts")).await;

    assert_eq!(result.err(), Some(MailProviderError::NotFound));
}

#[tokio::test]
async fn fetch_in_an_unknown_folder_is_rejected() {
    let (env, provider) = mailbox().await;
    mount_message(&env, "m1", json(200, MESSAGE)).await;
    let elsewhere = message(|m| m["parentFolderId"] = value!("id-nowhere"));
    mount_message(&env, "m2", json(200, &elsewhere.to_string())).await;
    provider.fetch(&id("m1")).await.unwrap();

    let result = provider.fetch(&id("m2")).await;

    assert_eq!(result.err(), Some(folder_unknown()));
    assert_eq!(calls(&env.server, ROOT_PATH).await, 2);
}

#[tokio::test]
async fn locate_finds_by_id() {
    let (env, provider) = mailbox().await;
    mount_place(&env, "m1", "id-junkemail").await;

    let found = provider
        .locate(&id("m1"), Some(&key("<k@example.com>")))
        .await;

    assert_eq!(found, Ok(at("m1", Location::Junk)));
    assert_eq!(calls(&env.server, MESSAGES_PATH).await, 0);
}

#[tokio::test]
async fn locate_by_id_in_an_excluded_folder_is_not_found() {
    let (env, provider) = mailbox().await;
    mount_place(&env, "m1", "id-drafts").await;

    let found = provider
        .locate(&id("m1"), Some(&key("<k@example.com>")))
        .await;

    assert_eq!(found, Err(MailProviderError::NotFound));
    assert_eq!(calls(&env.server, MESSAGES_PATH).await, 0);
}

#[tokio::test]
async fn locate_falls_back_to_the_key() {
    let (env, provider) = mailbox().await;
    mount_message(&env, "old", ResponseTemplate::new(404)).await;
    let body = value!({"value": [candidate("new", "id-inbox")]}).to_string();
    mount_search(&env, "<o''brien@example.com>", json(200, &body)).await;

    let found = provider
        .locate(&id("old"), Some(&key("<o'brien@example.com>")))
        .await;

    assert_eq!(found, Ok(at("new", Location::Inbox)));
}

#[tokio::test]
async fn locate_reads_every_page_of_candidates() {
    let (env, provider) = mailbox().await;
    mount_message(&env, "old", ResponseTemplate::new(404)).await;
    let next = format!("{}{MESSAGES_PATH}?page=2", env.server.uri());
    let first = value!({
        "value": [candidate("sent", "id-sentitems")],
        "@odata.nextLink": next,
    });
    mount_search(&env, "<k@example.com>", json(200, &first.to_string())).await;
    // The inbox copy is listed twice: Graph pages by offset.
    let second = value!({"value": [
        candidate("kept", "id-inbox"),
        candidate("kept", "id-inbox"),
    ]});
    Mock::given(method("GET"))
        .and(path(MESSAGES_PATH))
        .and(query_param("page", "2"))
        .respond_with(json(200, &second.to_string()))
        .mount(&env.server)
        .await;

    let found = provider
        .locate(&id("old"), Some(&key("<k@example.com>")))
        .await;

    assert_eq!(found, Ok(at("kept", Location::Inbox)));
}

#[tokio::test]
async fn locate_prefers_the_copy_outside_sent() {
    let found = locate_among(vec![
        candidate("sent", "id-sentitems"),
        candidate("kept", "id-inbox"),
    ])
    .await;

    assert_eq!(found, Ok(at("kept", Location::Inbox)));
}

#[tokio::test]
async fn locate_accepts_a_lone_sent_copy() {
    let found = locate_among(vec![candidate("sent", "id-sentitems")]).await;

    assert_eq!(found, Ok(at("sent", Location::Sent)));
}

#[tokio::test]
async fn locate_with_two_copies_is_ambiguous() {
    let ambiguous = Err(MailProviderError::Failed {
        detail: "outlook_key_ambiguous".into(),
    });

    let outside = locate_among(vec![
        candidate("a", "id-inbox"),
        candidate("b", "id-junkemail"),
    ])
    .await;
    let sent = locate_among(vec![
        candidate("a", "id-sentitems"),
        candidate("b", "id-sentitems"),
    ])
    .await;

    assert_eq!(outside, ambiguous);
    assert_eq!(sent, ambiguous);
}

#[tokio::test]
async fn locate_ignores_drafts_and_excluded_folders() {
    let mut draft = candidate("draft", "id-inbox");
    draft["isDraft"] = value!(true);

    let found = locate_among(vec![draft, candidate("queued", "id-outbox")]).await;

    assert_eq!(found, Err(MailProviderError::NotFound));
}

#[tokio::test]
async fn locate_in_an_unknown_folder_is_rejected() {
    let (env, provider) = mailbox().await;
    mount_place(&env, "m1", "id-nowhere").await;

    let by_id = provider.locate(&id("m1"), None).await;
    let lone = locate_among(vec![candidate("new", "id-nowhere")]).await;
    let beside_a_known_one = locate_among(vec![
        candidate("kept", "id-inbox"),
        candidate("new", "id-nowhere"),
    ])
    .await;

    assert_eq!(by_id, Err(folder_unknown()));
    assert_eq!(lone, Err(folder_unknown()));
    assert_eq!(beside_a_known_one, Err(folder_unknown()));
}

#[tokio::test]
async fn locate_without_a_key_is_not_found() {
    let (env, provider) = mailbox().await;
    mount_message(&env, "old", ResponseTemplate::new(404)).await;

    let found = provider.locate(&id("old"), None).await;

    assert_eq!(found, Err(MailProviderError::NotFound));
    assert_eq!(calls(&env.server, MESSAGES_PATH).await, 0);
}

#[tokio::test]
async fn locate_looks_up_the_key_only_after_a_404() {
    let (env, provider) = mailbox().await;
    mount_message(&env, "m1", ResponseTemplate::new(400)).await;

    let found = provider
        .locate(&id("m1"), Some(&key("<k@example.com>")))
        .await;

    assert_eq!(
        found,
        Err(MailProviderError::Rejected {
            detail: "outlook_http_400".into()
        })
    );
    assert_eq!(calls(&env.server, MESSAGES_PATH).await, 0);
}

#[tokio::test]
async fn a_refused_key_filter_is_not_an_absence() {
    let search = |response| async {
        let (env, provider) = mailbox().await;
        mount_message(&env, "old", ResponseTemplate::new(404)).await;
        mount_search(&env, "<k@example.com>", response).await;
        provider
            .locate(&id("old"), Some(&key("<k@example.com>")))
            .await
    };
    let failed = |detail: &str| {
        Err(MailProviderError::Failed {
            detail: detail.into(),
        })
    };

    let refused = search(json(400, r#"{"error": {"code": "ErrorInvalidRequest"}}"#)).await;
    let lost = search(ResponseTemplate::new(404)).await;

    assert_eq!(refused, failed("outlook_key_filter_refused"));
    assert_eq!(lost, failed("outlook_response_unreadable"));
}

// --- the HTML of a mail ---------------------------------------------------

/// PNG bytes, told by their signature.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";
const PNG_BASE64: &str = "iVBORw0KGgppbWFnZQ==";

/// A mailbox whose mail `m1` has a body of `kind` holding `content`.
async fn html_mailbox(kind: &str, content: &str) -> (Env, Arc<dyn MailProvider>) {
    let (env, provider) = mailbox().await;
    let body = value!({"id": "m1", "body": {"contentType": kind, "content": content}});
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/m1")))
        .and(query_param("$select", "body"))
        .respond_with(json(200, &body.to_string()))
        .mount(&env.server)
        .await;
    (env, provider)
}

async fn mount_attachments(env: &Env, response: ResponseTemplate, times: u64) {
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/m1/attachments")))
        .and(query_param(
            "$select",
            "id,size,microsoft.graph.fileAttachment/contentId",
        ))
        .respond_with(response)
        .expect(times)
        .mount(&env.server)
        .await;
}

fn listed(attachments: &[(&str, &str, usize)]) -> ResponseTemplate {
    let value: Vec<Value> = attachments
        .iter()
        .map(|(id, cid, size)| value!({"id": id, "contentId": cid, "size": size}))
        .collect();
    json(200, &value!({ "value": value }).to_string())
}

async fn mount_attachment(env: &Env, id: &str, response: ResponseTemplate, times: u64) {
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/m1/attachments/{id}")))
        .respond_with(response)
        .expect(times)
        .mount(&env.server)
        .await;
}

fn content() -> ResponseTemplate {
    // Declared as anything: the bytes tell.
    let body = value!({"contentType": "application/octet-stream", "contentBytes": PNG_BASE64});
    json(200, &body.to_string())
}

fn image(id: &str, cid: &str) -> InlineImage {
    InlineImage {
        content_id: cid.into(),
        file: AttachmentId::new(id).ok(),
        kind: ImageKind::Png,
        bytes: PNG.to_vec(),
    }
}

async fn html_of(provider: &Arc<dyn MailProvider>) -> Result<Option<MailHtml>, MailProviderError> {
    provider.fetch_html(&id("m1")).await
}

#[tokio::test]
async fn fetch_html_gives_the_html_body_and_requests_no_attachment() {
    let (env, provider) = html_mailbox("HTML", "<p>café</p>").await;
    mount_attachments(&env, listed(&[]), 0).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.html, "<p>café</p>");
    assert!(mail.images.is_empty());
    assert!(mail.complete);
    let requests = env.server.received_requests().await.unwrap();
    let read = requests
        .iter()
        .find(|r| r.url.path().ends_with("/messages/m1"))
        .unwrap();
    assert_eq!(read.headers["Prefer"], r#"IdType="ImmutableId""#);
}

#[tokio::test]
async fn fetch_html_of_a_text_mail_is_none() {
    for (kind, text) in [("text", "cid:a@x"), ("html", "")] {
        let (env, provider) = html_mailbox(kind, text).await;
        mount_attachments(&env, listed(&[]), 0).await;

        assert_eq!(html_of(&provider).await, Ok(None), "{kind}");
    }
}

#[tokio::test]
async fn fetch_html_reads_the_images_the_html_refers_to() {
    let html = r#"<img src="cid:one@x"><img src="CID:two%40x"><img src="cid:big@x">"#;
    let (env, provider) = html_mailbox("html", html).await;
    // Two pages.
    let next = format!("{}/v1.0/next-attachments", env.server.uri());
    let first = value!({
        "value": [
            {"id": "a1", "contentId": "<one@x>", "size": 13},
            {"id": "a9", "contentId": "unused@x", "size": 13},
            // Not a file: no content id.
            {"id": "item", "size": 13},
        ],
        "@odata.nextLink": next,
    });
    mount_attachments(&env, json(200, &first.to_string()), 1).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/next-attachments"))
        .respond_with(listed(&[("a2", "two@x", 13), ("a3", "big@x", 3_000_001)]))
        .mount(&env.server)
        .await;
    mount_attachment(&env, "a1", content(), 1).await;
    mount_attachment(&env, "a2", content(), 1).await;
    mount_attachment(&env, "a3", content(), 0).await;
    mount_attachment(&env, "a9", content(), 0).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.images, [image("a1", "one@x"), image("a2", "two@x")]);
}

#[tokio::test]
async fn fetch_html_leaves_out_an_image_that_cannot_be_read() {
    let (env, provider) = html_mailbox("html", "<img src=cid:gone@x><img src=cid:here@x>").await;
    mount_attachments(
        &env,
        listed(&[("a1", "gone@x", 13), ("a2", "here@x", 13)]),
        1,
    )
    .await;
    mount_attachment(&env, "a1", ResponseTemplate::new(404), 1).await;
    mount_attachment(&env, "a2", content(), 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.images, [image("a2", "here@x")]);
}

#[tokio::test]
async fn fetch_html_keeps_the_html_when_the_attachments_cannot_be_listed() {
    let (env, provider) = html_mailbox("html", "<img src=cid:a@x>").await;
    mount_attachments(&env, ResponseTemplate::new(400), 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.html, "<img src=cid:a@x>");
    assert!(mail.images.is_empty());
}

#[tokio::test]
async fn fetch_html_fails_on_a_mail_gone_or_refused_credentials() {
    // The mail went between its body and its attachments.
    let (env, provider) = html_mailbox("html", "<img src=cid:a@x>").await;
    mount_attachments(&env, ResponseTemplate::new(404), 1).await;
    assert_eq!(html_of(&provider).await, Err(MailProviderError::NotFound));

    for listing_refused in [true, false] {
        let (env, provider) = html_mailbox("html", "<img src=cid:a@x>").await;
        if listing_refused {
            mount_attachments(&env, ResponseTemplate::new(401), 2).await;
        } else {
            mount_attachments(&env, listed(&[("a1", "a@x", 13)]), 1).await;
            mount_attachment(&env, "a1", ResponseTemplate::new(401), 2).await;
        }
        let err = html_of(&provider).await.unwrap_err();
        assert!(
            matches!(err, MailProviderError::Reconnect { .. }),
            "{err:?}"
        );
    }

    let (env, provider) = mailbox().await;
    mount_message(&env, "m1", ResponseTemplate::new(404)).await;
    assert_eq!(html_of(&provider).await, Err(MailProviderError::NotFound));
}

#[tokio::test]
async fn fetch_html_cuts_a_huge_body() {
    let html = "a".repeat(ports::HTML_MAX_BYTES + 1);
    let (_env, provider) = html_mailbox("html", &html).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.html.len(), ports::HTML_MAX_BYTES);
    assert!(!mail.complete);
}

// --- the requests one mail may cause ---------------------------------------

/// A mail `m1` of 60 images, `a0` to `a59`, all referred to.
async fn many_images() -> (Env, Arc<dyn MailProvider>) {
    let html: String = (0..60).map(|i| format!("<img src=cid:{i}@x>")).collect();
    let (env, provider) = html_mailbox("html", &html).await;
    let value: Vec<Value> = (0..60)
        .map(|i| value!({"id": format!("a{i}"), "contentId": format!("{i}@x"), "size": 13}))
        .collect();
    mount_attachments(&env, json(200, &value!({ "value": value }).to_string()), 1).await;
    (env, provider)
}

async fn mount_any_attachment(env: &Env, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path_regex("/attachments/"))
        .respond_with(response)
        .mount(&env.server)
        .await;
}

async fn attachment_requests(env: &Env) -> usize {
    let requests = env.server.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|r| r.url.path().contains("/attachments/"))
        .count()
}

#[tokio::test]
async fn fetch_html_requests_at_most_fifty_images() {
    let svg = value!({"contentBytes": "PHN2Zy8+"}).to_string();
    // Gone, then not images.
    for response in [ResponseTemplate::new(404), json(200, &svg)] {
        let (env, provider) = many_images().await;
        mount_any_attachment(&env, response).await;

        let mail = html_of(&provider).await.unwrap().unwrap();

        assert_eq!(attachment_requests(&env).await, 50);
        assert!(mail.images.is_empty());
    }
}

#[tokio::test]
async fn fetch_html_stops_asking_for_images_on_a_rate_limit_or_an_outage() {
    for status in [429, 503] {
        let (env, provider) = many_images().await;
        mount_attachment(&env, "a0", content(), 1).await;
        mount_any_attachment(&env, ResponseTemplate::new(status)).await;

        let mail = html_of(&provider).await.unwrap().unwrap();

        // The first image, then one attempt for the second.
        assert_eq!(attachment_requests(&env).await, 2, "{status}");
        assert_eq!(mail.images, [image("a0", "0@x")]);
    }
}

#[tokio::test]
async fn fetch_html_looks_at_a_thousand_attachments() {
    let (env, provider) = html_mailbox("html", "<img src=cid:in@x><img src=cid:out@x>").await;
    let mut value: Vec<Value> = (0..999)
        .map(|i| value!({"id": format!("item{i}"), "size": 13}))
        .collect();
    value.push(value!({"id": "a1", "contentId": "in@x", "size": 13}));
    value.push(value!({"id": "a2", "contentId": "out@x", "size": 13}));
    mount_attachments(&env, json(200, &value!({ "value": value }).to_string()), 1).await;
    mount_attachment(&env, "a1", content(), 1).await;
    mount_attachment(&env, "a2", content(), 0).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.images, [image("a1", "in@x")]);
}

fn limited() -> ResponseTemplate {
    ResponseTemplate::new(429).insert_header("Retry-After", "20")
}

#[tokio::test]
async fn fetch_html_does_not_wait_to_ask_for_an_image_again() {
    let (env, provider) = many_images().await;
    mount_any_attachment(&env, limited()).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(attachment_requests(&env).await, 1);
    assert!(mail.images.is_empty());
}

#[tokio::test]
async fn fetch_html_does_not_wait_to_list_the_attachments_again() {
    let (env, provider) = html_mailbox("html", "<img src=cid:a@x>").await;
    mount_attachments(&env, limited(), 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert!(mail.images.is_empty());
}

#[tokio::test]
async fn fetch_html_asks_for_no_image_when_the_listing_ends_on_an_outage() {
    for status in [429, 503] {
        let (env, provider) = html_mailbox("html", "<img src=cid:a@x>").await;
        let next = format!("{}/v1.0/next-attachments", env.server.uri());
        let first = value!({
            "value": [{"id": "a1", "contentId": "a@x", "size": 13}],
            "@odata.nextLink": next,
        });
        mount_attachments(&env, json(200, &first.to_string()), 1).await;
        Mock::given(method("GET"))
            .and(path("/v1.0/next-attachments"))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&env.server)
            .await;
        mount_attachment(&env, "a1", content(), 0).await;

        let mail = html_of(&provider).await.unwrap().unwrap();

        assert!(mail.images.is_empty(), "{status}");
    }
}

/// [`html_mailbox`] with a short time for the images.
async fn impatient_mailbox(html: &str) -> (Env, Arc<dyn MailProvider>) {
    let mut env = env().await;
    let mut short = config(&env.server);
    short.images_timeout = Duration::from_millis(500);
    env.connector = OutlookConnector::new(short, env.clock.clone()).unwrap();
    mount_token(&env.server).await;
    let body = value!({"id": "m1", "body": {"contentType": "html", "content": html}});
    mount_message(&env, "m1", json(200, &body.to_string())).await;
    let provider = env
        .connector
        .open(AccountId::new(1), credentials(), env.sink.clone())
        .await
        .unwrap();
    (env, provider)
}

#[tokio::test]
async fn fetch_html_returns_what_it_has_when_the_images_take_too_long() {
    let html = "<img src=cid:a@x><img src=cid:slow@x>";
    let slow = Duration::from_secs(4);
    let listing = || listed(&[("a1", "a@x", 13), ("a2", "slow@x", 13)]);

    let (env, provider) = impatient_mailbox(html).await;
    mount_attachments(&env, listing(), 1).await;
    mount_attachment(&env, "a1", content(), 1).await;
    mount_attachment(&env, "a2", content().set_delay(slow), 1).await;
    let mail = html_of(&provider).await.unwrap().unwrap();
    assert_eq!(mail.images, [image("a1", "a@x")]);

    let (env, provider) = impatient_mailbox(html).await;
    mount_attachments(&env, listing().set_delay(slow), 1).await;
    let mail = html_of(&provider).await.unwrap().unwrap();
    assert_eq!(mail.html, html);
    assert!(mail.images.is_empty());
}

// --- the files of a mail ----------------------------------------------------

const FILES_SELECT: &str = "id,name,size,contentType,isInline,\
microsoft.graph.fileAttachment/contentId";

async fn mount_files(env: &Env, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/m1/attachments")))
        .and(query_param("$select", FILES_SELECT))
        .respond_with(response)
        .mount(&env.server)
        .await;
}

/// An attachment as Graph lists it.
fn entry(kind: &str, id: &str, name: &str, mime: Option<&str>, size: u64) -> Value {
    value!({"@odata.type": format!("#microsoft.graph.{kind}"), "id": id, "name": name,
        "contentType": mime, "size": size, "isInline": false})
}

fn page(entries: &[Value]) -> ResponseTemplate {
    json(200, &value!({ "value": entries }).to_string())
}

fn file(id: &str, name: &str, mime: &str, size: u64, in_html: bool) -> ListedAttachment {
    ListedAttachment {
        id: AttachmentId::new(id).unwrap(),
        name: Some(name.to_owned()),
        mime: mime.into(),
        size: Some(DeclaredSize {
            bytes: size,
            reliable: true,
        }),
        in_html,
        cloud_link: false,
    }
}

async fn files_of(
    provider: &Arc<dyn MailProvider>,
) -> Result<Vec<ListedAttachment>, MailProviderError> {
    let listed = provider.attachments(&id("m1")).await?;
    assert!(listed.complete);
    Ok(listed.files)
}

async fn content_of(
    provider: &Arc<dyn MailProvider>,
    attachment: &str,
    max: usize,
) -> Result<AttachmentContent, MailProviderError> {
    let attachment = AttachmentId::new(attachment).unwrap();
    provider.attachment(&id("m1"), &attachment, max).await
}

/// `GET .../attachments/{raw}/$value`, `raw` as it stands in the path.
async fn mount_value(env: &Env, raw: &str, response: ResponseTemplate, times: u64) {
    Mock::given(method("GET"))
        .and(path(format!("{MESSAGES_PATH}/m1/attachments/{raw}/$value")))
        .respond_with(response)
        .up_to_n_times(times)
        .expect(times)
        .mount(&env.server)
        .await;
}

fn bytes(content: &[u8]) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(content.to_vec(), "application/pdf")
}

fn read(content: &[u8]) -> Result<AttachmentContent, MailProviderError> {
    Ok(AttachmentContent::Bytes(content.to_vec()))
}

async fn body_requests(env: &Env) -> usize {
    calls(&env.server, &format!("{MESSAGES_PATH}/m1")).await
}

#[tokio::test]
async fn attachments_lists_the_three_types() {
    let (env, provider) = mailbox().await;
    let mut unnamed = entry("fileAttachment", "a4", "", None, 3);
    unnamed["name"] = Value::Null;
    mount_files(
        &env,
        page(&[
            entry(
                "fileAttachment",
                "a1",
                "facture.pdf",
                Some("application/pdf"),
                184,
            ),
            entry("itemAttachment", "a2", "Devis", None, 512),
            entry("referenceAttachment", "a3", "plan.docx", None, 90),
            unnamed,
        ]),
    )
    .await;

    let files = files_of(&provider).await.unwrap();

    let mut link = file("a3", "plan.docx", "application/octet-stream", 90, false);
    link.cloud_link = true;
    let mut last = file("a4", "", "application/octet-stream", 3, false);
    last.name = None;
    assert_eq!(
        files,
        [
            file("a1", "facture.pdf", "application/pdf", 184, false),
            file("a2", "Devis", "message/rfc822", 512, false),
            link,
            last,
        ]
    );
    // Without a content id, the body is not read.
    assert_eq!(body_requests(&env).await, 0);
}

#[tokio::test]
async fn attachments_reads_every_page() {
    let (env, provider) = mailbox().await;
    let next = format!("{}/v1.0/next-attachments", env.server.uri());
    let first = value!({
        "value": [entry("fileAttachment", "a1", "a.txt", Some("text/plain"), 1)],
        "@odata.nextLink": next,
    });
    mount_files(&env, json(200, &first.to_string())).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/next-attachments"))
        .respond_with(page(&[entry(
            "fileAttachment",
            "a2",
            "b.txt",
            Some("text/plain"),
            2,
        )]))
        .mount(&env.server)
        .await;

    let files = files_of(&provider).await.unwrap();

    assert_eq!(
        files,
        [
            file("a1", "a.txt", "text/plain", 1, false),
            file("a2", "b.txt", "text/plain", 2, false),
        ]
    );
}

#[tokio::test]
async fn attachments_past_a_thousand_are_left_out_and_it_says_so() {
    for (count, complete) in [(1_000, true), (1_001, false)] {
        let (env, provider) = mailbox().await;
        let file = |i| entry("fileAttachment", &format!("a{i}"), "a.txt", None, 1);
        mount_files(&env, page(&(0..count).map(file).collect::<Vec<_>>())).await;

        let listed = provider.attachments(&id("m1")).await.unwrap();

        assert_eq!((listed.files.len(), listed.complete), (1_000, complete));
    }
}

/// The list names them the same, so the one not shown can be told.
#[tokio::test]
async fn fetch_html_names_the_file_of_an_image_when_two_have_its_id() {
    let (env, provider) = html_mailbox("html", "<img src=cid:a@x>").await;
    mount_attachments(&env, listed(&[("a1", "a@x", 13), ("a2", "a@x", 13)]), 1).await;
    mount_attachment(&env, "a1", content(), 1).await;
    mount_attachment(&env, "a2", content(), 0).await;
    let both = ["a1", "a2"].map(|id| {
        let mut entry = entry("fileAttachment", id, "i.png", Some("image/png"), 8);
        entry["contentId"] = value!("a@x");
        entry
    });
    mount_files(&env, page(&both)).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.images, [image("a1", "a@x")]);
    let files = files_of(&provider).await.unwrap();
    assert!(files.len() == 2 && files.iter().all(|file| file.in_html));
}

/// Two inline images, the first referred to by the body of the mail.
fn two_images() -> ResponseTemplate {
    let image = |id: &str, cid: &str| {
        let mut entry = entry("fileAttachment", id, "i.png", Some("image/png"), 8);
        entry["isInline"] = value!(true);
        entry["contentId"] = value!(cid);
        entry
    };
    page(&[image("a1", "<in@x>"), image("a2", "out@x")])
}

fn images(referred: bool) -> [ListedAttachment; 2] {
    [
        file("a1", "i.png", "image/png", 8, referred),
        file("a2", "i.png", "image/png", 8, false),
    ]
}

#[tokio::test]
async fn attachments_tells_the_images_the_html_refers_to() {
    let (env, provider) = html_mailbox("html", "<img src=cid:in@x>").await;
    mount_files(&env, two_images()).await;

    let files = files_of(&provider).await.unwrap();

    assert_eq!(files, images(true));
}

#[tokio::test]
async fn attachments_refers_to_no_image_without_html() {
    let (env, provider) = html_mailbox("text", "cid:in@x").await;
    mount_files(&env, two_images()).await;
    assert_eq!(files_of(&provider).await.unwrap(), images(false));

    let (env, provider) = mailbox().await;
    mount_message(&env, "m1", ResponseTemplate::new(503)).await;
    mount_files(&env, two_images()).await;
    assert_eq!(files_of(&provider).await.unwrap(), images(false));
}

#[tokio::test]
async fn attachments_fails_on_a_mail_gone_or_refused_credentials() {
    let (env, provider) = mailbox().await;
    mount_files(&env, ResponseTemplate::new(404)).await;
    assert_eq!(files_of(&provider).await, Err(MailProviderError::NotFound));

    // The body is refused.
    let (env, provider) = mailbox().await;
    mount_message(&env, "m1", ResponseTemplate::new(401)).await;
    mount_files(&env, two_images()).await;
    let err = files_of(&provider).await.unwrap_err();
    assert!(
        matches!(err, MailProviderError::Reconnect { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn attachments_of_a_mail_whose_body_is_gone_are_not_found() {
    let (env, provider) = mailbox().await;
    mount_files(&env, two_images()).await;
    mount_message(&env, "m1", ResponseTemplate::new(404)).await;

    assert_eq!(files_of(&provider).await, Err(MailProviderError::NotFound));
    assert_eq!(body_requests(&env).await, 1);
}

#[tokio::test]
async fn attachments_takes_an_empty_name_or_type_as_none() {
    let (env, provider) = mailbox().await;
    mount_files(
        &env,
        page(&[entry("fileAttachment", "a1", "", Some(""), 3)]),
    )
    .await;

    let files = files_of(&provider).await.unwrap();

    let mut expected = file("a1", "", "application/octet-stream", 3, false);
    expected.name = None;
    assert_eq!(files, [expected]);
}

#[tokio::test]
async fn attachment_gives_the_bytes_as_they_are() {
    let (env, provider) = mailbox().await;
    mount_value(&env, "a1", bytes(b"%PDF-1"), 1).await;

    let content = content_of(&provider, "a1", 6).await;

    assert_eq!(content, read(b"%PDF-1"));
}

#[tokio::test]
async fn attachment_escapes_its_id_in_the_path() {
    let (env, provider) = mailbox().await;
    mount_value(&env, "a%2Fb+c=", bytes(b"%PDF"), 1).await;

    let content = content_of(&provider, "a/b+c=", 100).await;

    assert_eq!(content, read(b"%PDF"));
}

#[tokio::test]
async fn attachment_past_the_most_bytes_is_too_large() {
    let (env, provider) = mailbox().await;
    mount_value(&env, "a1", bytes(b"%PDF-1"), 1).await;

    let content = content_of(&provider, "a1", 5).await;

    assert_eq!(content, Ok(AttachmentContent::TooLarge));
}

/// The mailbox of `env` with a connector `edit` configured.
async fn configured(
    env: &Env,
    edit: impl FnOnce(&mut outlook::OutlookConfig),
) -> Arc<dyn MailProvider> {
    mount_token(&env.server).await;
    let mut changed = config(&env.server);
    edit(&mut changed);
    OutlookConnector::new(changed, env.clock.clone())
        .unwrap()
        .open(AccountId::new(1), credentials(), env.sink.clone())
        .await
        .unwrap()
}

#[tokio::test]
async fn attachment_stops_reading_past_the_cut() {
    // One byte past `max`, or two chunks that are each under it.
    const ONE: &[usize] = &[3_001];
    const TWO: &[usize] = &[2_000, 2_000];
    for sent in [ONE, TWO] {
        let env = env().await;
        let base = endless_server(sent);
        let provider = configured(&env, |config| config.api_base = base).await;

        let read = content_of(&provider, "a1", 3_000);
        let content = tokio::time::timeout(Duration::from_secs(5), read).await;

        assert_eq!(
            content.unwrap(),
            Ok(AttachmentContent::TooLarge),
            "{sent:?}"
        );
    }
}

#[tokio::test]
async fn attachment_may_take_longer_than_another_call() {
    let env = env().await;
    let provider = configured(&env, |config| {
        config.timeout = Duration::from_secs(2);
    })
    .await;
    let slow = bytes(b"%PDF").set_delay(Duration::from_secs(3));
    mount_value(&env, "a1", slow, 1).await;

    let content = content_of(&provider, "a1", 100).await;

    assert_eq!(content, read(b"%PDF"));
}

#[tokio::test]
async fn attachment_refreshes_a_refused_token_once() {
    let (env, provider) = mailbox().await;
    mount_value(&env, "a1", ResponseTemplate::new(401), 1).await;
    mount_value(&env, "a1", bytes(b"%PDF"), 1).await;

    let content = content_of(&provider, "a1", 100).await;

    assert_eq!(content, read(b"%PDF"));
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 2);

    let (env, provider) = mailbox().await;
    mount_value(&env, "a1", ResponseTemplate::new(401), 2).await;
    let err = content_of(&provider, "a1", 100).await.unwrap_err();
    assert!(
        matches!(
            err,
            MailProviderError::Reconnect {
                refused: Some(_),
                ..
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn attachment_is_asked_for_again_after_an_outage() {
    let (env, provider) = mailbox().await;
    mount_value(&env, "a1", ResponseTemplate::new(503), 1).await;
    mount_value(&env, "a1", bytes(b"%PDF"), 1).await;

    let content = content_of(&provider, "a1", 100).await;

    assert_eq!(content, read(b"%PDF"));
}

#[tokio::test]
async fn attachment_not_found_is_gone_only_when_the_mail_is_there() {
    for (mail, expected) in [
        (json(200, r#"{"id": "m1"}"#), Ok(AttachmentContent::Gone)),
        (ResponseTemplate::new(404), Err(MailProviderError::NotFound)),
    ] {
        let (env, provider) = mailbox().await;
        mount_value(&env, "a1", ResponseTemplate::new(404), 1).await;
        mount_message(&env, "m1", mail).await;

        assert_eq!(content_of(&provider, "a1", 100).await, expected);
    }
}
