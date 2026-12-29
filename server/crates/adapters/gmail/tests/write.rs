//! Writing to a Gmail mailbox against a local `wiremock` server: moves,
//! tags, lock and read state. Every id and name is invented.

mod common;

use std::sync::Arc;

use application::testing::RecordingSink;
use common::*;
use domain::{AccountId, FolderPath, Location, Move, ProviderMailId, TagKey};
use ports::{MailConnector, MailProvider, MailProviderError};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

const LABELS: &str = include_str!("fixtures/labels.json");
const LABELS_PATH: &str = "/gmail/v1/users/me/labels";
const MESSAGES: &str = "/gmail/v1/users/me/messages";

async fn open(env: &Env) -> Arc<dyn MailProvider> {
    mount_token(&env.server).await;
    env.connector
        .open(
            AccountId::new(1),
            credentials(),
            Arc::new(RecordingSink::new()),
        )
        .await
        .unwrap()
}

fn mail() -> ProviderMailId {
    ProviderMailId::new("m1").unwrap()
}

fn tag(key: &str) -> TagKey {
    TagKey::from_stored(key).unwrap()
}

async fn mount_labels(server: &MockServer, body: &str) {
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, body))
        .mount(server)
        .await;
}

/// `modify` of `m1` expecting exactly `body`, once.
async fn expect_modify(server: &MockServer, body: Value) {
    Mock::given(method("POST"))
        .and(path(format!("{MESSAGES}/m1/modify")))
        .and(body_json(body))
        .respond_with(json(200, r#"{"id":"m1"}"#))
        .expect(1)
        .mount(server)
        .await;
}

async fn expect_no_modify(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path_regex(".*/modify$"))
        .respond_with(json(200, "{}"))
        .expect(0)
        .mount(server)
        .await;
}

async fn post_paths(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() != "/token")
        .map(|r| r.url.path().to_owned())
        .collect()
}

#[tokio::test]
async fn move_inbox_rescues() {
    let env = env().await;
    let provider = open(&env).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["INBOX"], "removeLabelIds": ["SPAM"]}),
    )
    .await;

    let id = provider
        .move_to(&mail(), &Location::Junk, &Move::Inbox)
        .await
        .unwrap();

    assert_eq!(id, mail());
}

#[tokio::test]
async fn move_archive_removes_inbox_and_spam() {
    let env = env().await;
    let provider = open(&env).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": [], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    provider
        .move_to(&mail(), &Location::Inbox, &Move::Archive)
        .await
        .unwrap();
}

#[tokio::test]
async fn move_junk_adds_spam() {
    let env = env().await;
    let provider = open(&env).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["SPAM"], "removeLabelIds": ["INBOX"]}),
    )
    .await;

    provider
        .move_to(&mail(), &Location::Inbox, &Move::Junk)
        .await
        .unwrap();
}

#[tokio::test]
async fn move_trash_calls_trash() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("POST"))
        .and(path(format!("{MESSAGES}/m1/trash")))
        .respond_with(json(200, r#"{"id":"m1"}"#))
        .expect(1)
        .mount(&env.server)
        .await;
    expect_no_modify(&env.server).await;

    let id = provider
        .move_to(&mail(), &Location::Junk, &Move::Trash)
        .await
        .unwrap();

    assert_eq!(id, mail());
}

#[tokio::test]
async fn move_trash_from_trash_sends_nothing() {
    let env = env().await;
    let provider = open(&env).await;

    let id = provider
        .move_to(&mail(), &Location::Trash, &Move::Trash)
        .await
        .unwrap();

    assert_eq!(id, mail());
    assert!(post_paths(&env.server).await.is_empty());
    let all = env.server.received_requests().await.unwrap();
    assert!(all.iter().all(|r| r.url.path() == "/token"));
}

#[tokio::test]
async fn move_out_of_trash_untrashes_first() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("POST"))
        .and(path(format!("{MESSAGES}/m1/untrash")))
        .respond_with(json(200, r#"{"id":"m1"}"#))
        .expect(1)
        .mount(&env.server)
        .await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": [], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    provider
        .move_to(&mail(), &Location::Trash, &Move::Archive)
        .await
        .unwrap();

    assert_eq!(
        post_paths(&env.server).await,
        [
            format!("{MESSAGES}/m1/untrash"),
            format!("{MESSAGES}/m1/modify")
        ]
    );
}

#[tokio::test]
async fn a_mail_goes_back_from_the_trash_to_its_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(
        &env.server,
        r#"{"labels":[{"id":"Label_15","name":"Clients","type":"user"}]}"#,
    )
    .await;
    Mock::given(method("POST"))
        .and(path(format!("{MESSAGES}/m1/untrash")))
        .respond_with(json(200, r#"{"id":"m1"}"#))
        .mount(&env.server)
        .await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_15"], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    let to = Move::Folder(FolderPath::parse("Clients").unwrap());
    provider
        .move_to(&mail(), &Location::Trash, &to)
        .await
        .unwrap();

    assert_eq!(
        post_paths(&env.server).await,
        [
            format!("{MESSAGES}/m1/untrash"),
            format!("{MESSAGES}/m1/modify")
        ]
    );
}

#[tokio::test]
async fn move_to_folder_creates_missing_levels() {
    let env = env().await;
    let provider = open(&env).await;
    // `Clients` exists, `Clients/Acme/2026` does not, nor `Clients/Acme`.
    mount_labels(
        &env.server,
        r#"{"labels":[{"id":"Label_15","name":"Clients","type":"user"}]}"#,
    )
    .await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .and(body_json(json!({
            "name": "Clients/Acme",
            "labelListVisibility": "labelShow",
            "messageListVisibility": "show",
        })))
        .respond_with(json(
            200,
            r#"{"id":"Label_20","name":"Clients/Acme","type":"user"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .and(body_json(json!({
            "name": "Clients/Acme/2026",
            "labelListVisibility": "labelShow",
            "messageListVisibility": "show",
        })))
        .respond_with(json(
            200,
            r#"{"id":"Label_21","name":"Clients/Acme/2026","type":"user"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_21"], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    provider
        .move_to(
            &mail(),
            &Location::Inbox,
            &Move::Folder(FolderPath::parse("Clients/Acme/2026").unwrap()),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn move_to_existing_folder_creates_nothing() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, "{}"))
        .expect(0)
        .mount(&env.server)
        .await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_7"], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    provider
        .move_to(
            &mail(),
            &Location::Inbox,
            &Move::Folder(FolderPath::parse("clients/acme").unwrap()),
        )
        .await
        .unwrap();
}

fn folder(path: &str) -> Location {
    Location::Folder(FolderPath::parse(path).unwrap())
}

#[tokio::test]
async fn move_folder_to_folder_removes_the_source_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_15"], "removeLabelIds": ["INBOX", "SPAM", "Label_7"]}),
    )
    .await;

    provider
        .move_to(
            &mail(),
            &folder("Clients/Acme"),
            &Move::Folder(FolderPath::parse("Clients").unwrap()),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn move_folder_to_archive_removes_the_source_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": [], "removeLabelIds": ["INBOX", "SPAM", "Label_7"]}),
    )
    .await;

    provider
        .move_to(&mail(), &folder("clients/acme"), &Move::Archive)
        .await
        .unwrap();
}

#[tokio::test]
async fn move_folder_to_inbox_and_junk_remove_the_source_label() {
    for (to, body) in [
        (
            Move::Inbox,
            json!({"addLabelIds": ["INBOX"], "removeLabelIds": ["SPAM", "Label_7"]}),
        ),
        (
            Move::Junk,
            json!({"addLabelIds": ["SPAM"], "removeLabelIds": ["INBOX", "Label_7"]}),
        ),
    ] {
        let env = env().await;
        let provider = open(&env).await;
        mount_labels(&env.server, LABELS).await;
        expect_modify(&env.server, body).await;

        provider
            .move_to(&mail(), &folder("Clients/Acme"), &to)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn move_to_the_same_folder_keeps_its_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_7"], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    provider
        .move_to(
            &mail(),
            &folder("Clients/Acme"),
            &Move::Folder(FolderPath::parse("Clients/Acme").unwrap()),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn move_from_a_folder_without_label_removes_nothing_more() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": [], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    provider
        .move_to(&mail(), &folder("Gone/Away"), &Move::Archive)
        .await
        .unwrap();
}

/// The label list answers `first` once, then `then`.
async fn mount_label_sequence(server: &MockServer, first: &str, then: &str) {
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, first))
        .up_to_n_times(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, then))
        .mount(server)
        .await;
}

#[tokio::test]
async fn label_create_is_not_retried() {
    let env = env().await;
    let provider = open(&env).await;
    mount_label_sequence(
        &env.server,
        r#"{"labels":[]}"#,
        r#"{"labels":[{"id":"Label_30","name":"Projects","type":"user"}]}"#,
    )
    .await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .respond_with(json(503, "{}"))
        .expect(1)
        .mount(&env.server)
        .await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_30"], "removeLabelIds": ["INBOX", "SPAM"]}),
    )
    .await;

    provider
        .move_to(
            &mail(),
            &Location::Inbox,
            &Move::Folder(FolderPath::parse("Projects").unwrap()),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn label_create_failure_is_returned() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, r#"{"labels":[]}"#).await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .respond_with(json(503, "{}"))
        .expect(1)
        .mount(&env.server)
        .await;
    expect_no_modify(&env.server).await;

    let err = provider
        .move_to(
            &mail(),
            &Location::Inbox,
            &Move::Folder(FolderPath::parse("Projects").unwrap()),
        )
        .await
        .unwrap_err();

    assert!(
        matches!(&err, MailProviderError::Unavailable { detail, .. } if detail == "gmail_http_503"),
        "{err:?}"
    );
}

#[tokio::test]
async fn set_tag_replaces_other_tags_and_keeps_lock() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .and(body_json(json!({
            "name": "Mailbot/personal",
            "labelListVisibility": "labelShow",
            "messageListVisibility": "show",
        })))
        .respond_with(json(
            200,
            r#"{"id":"Label_40","name":"Mailbot/personal","type":"user"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;
    // `Mailbot/news` and `Mailbot/work` (and the lower-case `mailbot/x`)
    // go; the lock `Label_11` is never removed.
    expect_modify(
        &env.server,
        json!({
            "addLabelIds": ["Label_40"],
            "removeLabelIds": ["Label_9", "Label_10", "Label_13"],
        }),
    )
    .await;

    provider
        .set_tag(&mail(), Some(&tag("personal")))
        .await
        .unwrap();
}

#[tokio::test]
async fn set_tag_none_removes_all_tags() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({
            "addLabelIds": [],
            "removeLabelIds": ["Label_9", "Label_10", "Label_13"],
        }),
    )
    .await;

    provider.set_tag(&mail(), None).await.unwrap();
}

#[tokio::test]
async fn set_tag_none_without_tag_labels_sends_nothing() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, r#"{"labels":[]}"#).await;
    expect_no_modify(&env.server).await;

    provider.set_tag(&mail(), None).await.unwrap();
}

#[tokio::test]
async fn set_tag_to_the_existing_label_does_not_remove_it() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({
            "addLabelIds": ["Label_9"],
            "removeLabelIds": ["Label_10", "Label_13"],
        }),
    )
    .await;

    provider.set_tag(&mail(), Some(&tag("news"))).await.unwrap();
}

#[tokio::test]
async fn set_locked_adds_lock_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_11"], "removeLabelIds": []}),
    )
    .await;

    assert_eq!(
        provider.set_locked(&mail(), true).await,
        Ok(ports::LockWritten::Yes)
    );
}

#[tokio::test]
async fn set_locked_creates_the_lock_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, r#"{"labels":[]}"#).await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .and(body_json(json!({
            "name": "Mailbot/Verrouillé",
            "labelListVisibility": "labelShow",
            "messageListVisibility": "show",
        })))
        .respond_with(json(
            200,
            r#"{"id":"Label_50","name":"Mailbot/Verrouillé","type":"user"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["Label_50"], "removeLabelIds": []}),
    )
    .await;

    assert_eq!(
        provider.set_locked(&mail(), true).await,
        Ok(ports::LockWritten::Yes)
    );
}

#[tokio::test]
async fn set_unlocked_removes_lock_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": [], "removeLabelIds": ["Label_11"]}),
    )
    .await;

    assert_eq!(
        provider.set_locked(&mail(), false).await,
        Ok(ports::LockWritten::Yes)
    );
}

#[tokio::test]
async fn set_unlocked_without_lock_label_sends_nothing() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, r#"{"labels":[]}"#).await;
    expect_no_modify(&env.server).await;

    assert_eq!(
        provider.set_locked(&mail(), false).await,
        Ok(ports::LockWritten::Yes)
    );
}

#[tokio::test]
async fn set_read_removes_unread() {
    let env = env().await;
    let provider = open(&env).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": [], "removeLabelIds": ["UNREAD"]}),
    )
    .await;

    provider.set_read(&mail(), true).await.unwrap();
}

#[tokio::test]
async fn set_unread_adds_unread() {
    let env = env().await;
    let provider = open(&env).await;
    expect_modify(
        &env.server,
        json!({"addLabelIds": ["UNREAD"], "removeLabelIds": []}),
    )
    .await;

    provider.set_read(&mail(), false).await.unwrap();
}

#[tokio::test]
async fn an_id_with_path_characters_is_not_found_without_a_call() {
    let env = env().await;
    let provider = open(&env).await;
    let bad = ProviderMailId::new("../x").unwrap();

    let err = provider.set_read(&bad, true).await.unwrap_err();

    assert_eq!(err, MailProviderError::NotFound);
    assert!(post_paths(&env.server).await.is_empty());
}

#[tokio::test]
async fn a_rejected_modify_is_returned() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("POST"))
        .and(path(format!("{MESSAGES}/m1/modify")))
        .respond_with(json(404, r#"{"error":{"code":404,"message":"gone"}}"#))
        .mount(&env.server)
        .await;

    let err = provider.set_read(&mail(), true).await.unwrap_err();

    assert_eq!(err, MailProviderError::NotFound);
}

#[tokio::test]
async fn no_delete_is_ever_called() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&env.server)
        .await;
    Mock::given(path_regex(".*/(batchDelete|delete)$"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&env.server)
        .await;
    for verb in ["modify", "trash", "untrash"] {
        Mock::given(method("POST"))
            .and(path(format!("{MESSAGES}/m1/{verb}")))
            .respond_with(json(200, "{}"))
            .mount(&env.server)
            .await;
    }
    let folder = Move::Folder(FolderPath::parse("Clients/Acme").unwrap());

    for to in [Move::Inbox, Move::Archive, Move::Junk, Move::Trash, folder] {
        provider
            .move_to(&mail(), &Location::Trash, &to)
            .await
            .unwrap();
    }
    provider.set_tag(&mail(), Some(&tag("news"))).await.unwrap();
    provider.set_tag(&mail(), None).await.unwrap();
    assert_eq!(
        provider.set_locked(&mail(), true).await,
        Ok(ports::LockWritten::Yes)
    );
    assert_eq!(
        provider.set_locked(&mail(), false).await,
        Ok(ports::LockWritten::Yes)
    );
    provider.set_read(&mail(), true).await.unwrap();
    provider.set_read(&mail(), false).await.unwrap();
}

const BATCH_PATH: &str = "/gmail/v1/users/me/messages/batchModify";

fn ids(count: usize) -> Vec<ProviderMailId> {
    (0..count)
        .map(|n| ProviderMailId::new(format!("m{n}")).unwrap())
        .collect()
}

/// `batchModify` expecting exactly `body`, once, answering 204.
async fn expect_batch_modify(server: &MockServer, body: Value) {
    Mock::given(method("POST"))
        .and(path(BATCH_PATH))
        .and(body_json(body))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(server)
        .await;
}

async fn batch_bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == BATCH_PATH)
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn set_tag_many_sends_one_batch_modify() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    expect_no_modify(&env.server).await;
    expect_batch_modify(
        &env.server,
        json!({
            "ids": ["m0", "m1"],
            "addLabelIds": ["Label_9"],
            "removeLabelIds": ["Label_10", "Label_13"],
        }),
    )
    .await;

    provider.set_tag_many(&ids(2), &tag("news")).await.unwrap();
}

#[tokio::test]
async fn set_tag_many_creates_a_missing_tag_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(LABELS_PATH))
        .respond_with(json(
            200,
            r#"{"id":"Label_40","name":"Mailbot/personal","type":"user"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;
    expect_batch_modify(
        &env.server,
        json!({
            "ids": ["m0", "m1"],
            "addLabelIds": ["Label_40"],
            "removeLabelIds": ["Label_9", "Label_10", "Label_13"],
        }),
    )
    .await;

    provider
        .set_tag_many(&ids(2), &tag("personal"))
        .await
        .unwrap();
}

#[tokio::test]
async fn set_tag_many_without_ids_sends_nothing() {
    let env = env().await;
    let provider = open(&env).await;

    provider.set_tag_many(&[], &tag("news")).await.unwrap();

    let requests = env.server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.url.path() == "/token"));
    assert!(post_paths(&env.server).await.is_empty());
}

#[tokio::test]
async fn set_tag_many_splits_past_a_thousand() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(BATCH_PATH))
        .respond_with(ResponseTemplate::new(204))
        .mount(&env.server)
        .await;

    provider
        .set_tag_many(&ids(1_001), &tag("news"))
        .await
        .unwrap();

    let bodies = batch_bodies(&env.server).await;
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["ids"].as_array().unwrap().len(), 1_000);
    assert_eq!(bodies[0]["ids"][0], "m0");
    assert_eq!(bodies[0]["ids"][999], "m999");
    assert_eq!(bodies[1]["ids"], json!(["m1000"]));
}

#[tokio::test]
async fn set_tag_many_sends_exactly_a_thousand_in_one_call() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(BATCH_PATH))
        .respond_with(ResponseTemplate::new(204))
        .mount(&env.server)
        .await;

    provider
        .set_tag_many(&ids(1_000), &tag("news"))
        .await
        .unwrap();

    let bodies = batch_bodies(&env.server).await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["ids"].as_array().unwrap().len(), 1_000);
}

#[tokio::test]
async fn set_tag_many_bad_id_is_not_found_without_a_request() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    let bad = vec![mail(), ProviderMailId::new("a/b").unwrap()];

    let result = provider.set_tag_many(&bad, &tag("news")).await;

    assert!(matches!(result, Err(MailProviderError::NotFound)));
    assert!(post_paths(&env.server).await.is_empty());
}

#[tokio::test]
async fn set_tag_many_retries_a_rate_limit() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(BATCH_PATH))
        .respond_with(json(429, "{}"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(BATCH_PATH))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&env.server)
        .await;

    provider.set_tag_many(&ids(2), &tag("news")).await.unwrap();

    assert_eq!(batch_bodies(&env.server).await.len(), 2);
}

#[tokio::test]
async fn set_tag_many_stops_at_the_first_failed_chunk() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(BATCH_PATH))
        .respond_with(json(400, "{}"))
        .mount(&env.server)
        .await;

    let result = provider.set_tag_many(&ids(1_001), &tag("news")).await;

    assert!(matches!(result, Err(MailProviderError::Rejected { .. })));
    assert_eq!(batch_bodies(&env.server).await.len(), 1);
}

#[tokio::test]
async fn set_tag_many_unauthorized_twice_is_reconnect() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server, LABELS).await;
    Mock::given(method("POST"))
        .and(path(BATCH_PATH))
        .respond_with(ResponseTemplate::new(401))
        .mount(&env.server)
        .await;

    let result = provider.set_tag_many(&ids(2), &tag("news")).await;

    assert_eq!(
        result,
        Err(MailProviderError::Reconnect {
            detail: "gmail_unauthorized".into(),
            refused: Some(credentials()),
        })
    );
    // Once, then once more after the token refresh.
    assert_eq!(batch_bodies(&env.server).await.len(), 2);
}
