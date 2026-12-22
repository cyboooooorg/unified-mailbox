//! Reading one mail: `fetch` and `locate`.

mod common;

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use common::*;
use domain::{AccountId, Located, Location, MessageKey, ProviderMailId};
use ports::{FetchedMail, MailConnector, MailProvider, MailProviderError};
use serde_json::{Value, json as value};
use wiremock::matchers::{headers, method, path, query_param};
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
