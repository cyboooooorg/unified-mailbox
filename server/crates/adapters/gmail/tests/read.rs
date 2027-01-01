//! Reading a Gmail mailbox against a local `wiremock` server: listings,
//! mails, labels and folders. Every address and body is invented.

mod common;

use std::sync::Arc;
use std::time::Duration;

use application::testing::RecordingSink;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{TimeZone, Utc};
use common::*;
use domain::{
    AccountId, AttachmentId, DeclaredSize, FolderPath, ImageKind, Located, Location, MessageKey,
    ProviderMailId,
};
use gmail::GmailConnector;
use ports::{
    AttachmentContent, InlineImage, ListScope, ListedAttachment, MailConnector, MailHtml,
    MailProvider, MailProviderError,
};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const LABELS: &str = include_str!("fixtures/labels.json");
const PLAIN: &str = include_str!("fixtures/message_plain.json");
const MULTIPART: &str = include_str!("fixtures/message_multipart.json");
const HTML_ONLY: &str = include_str!("fixtures/message_html_only.json");
const NO_SENDER: &str = include_str!("fixtures/message_no_sender.json");
const LATIN1: &str = include_str!("fixtures/message_latin1.json");

const LIST_PATH: &str = "/gmail/v1/users/me/messages";
const LABELS_PATH: &str = "/gmail/v1/users/me/labels";
/// `now()` as epoch seconds.
const SINCE: &str = "1767225600";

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

fn since() -> chrono::DateTime<Utc> {
    now()
}

async fn mount_labels(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, LABELS))
        .mount(server)
        .await;
}

async fn mount_message(server: &MockServer, id: &str, body: &Value) {
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/{id}")))
        .and(query_param("format", "full"))
        .respond_with(json(200, &body.to_string()))
        .mount(server)
        .await;
}

fn ids(list: &[&str]) -> String {
    let messages: Vec<Value> = list
        .iter()
        .map(|id| json!({"id": id, "threadId": format!("t-{id}")}))
        .collect();
    json!({ "messages": messages }).to_string()
}

fn ids_with_token(list: &[&str], token: &str) -> String {
    let mut v: Value = serde_json::from_str(&ids(list)).unwrap();
    v["nextPageToken"] = json!(token);
    v.to_string()
}

async fn mount_list(server: &MockServer, q: Option<&str>, body: String) {
    let mut mock = Mock::given(method("GET")).and(path(LIST_PATH));
    mock = match q {
        Some(q) => mock.and(query_param("q", q)),
        None => mock.and(query_param_is_missing("q")),
    };
    mock.respond_with(json(200, &body)).mount(server).await;
}

/// Fetches `fixture` after `edit`, with the label list mounted.
async fn fetch_edited(fixture: &str, edit: impl FnOnce(&mut Value)) -> (Env, ports::FetchedMail) {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    let mut message: Value = serde_json::from_str(fixture).unwrap();
    edit(&mut message);
    mount_message(&env.server, "m1", &message).await;
    let mail = provider
        .fetch(&ProviderMailId::new("m1").unwrap())
        .await
        .unwrap();
    (env, mail)
}

async fn fetch_labels(label_ids: &[&str]) -> ports::FetchedMail {
    fetch_edited(PLAIN, |m| m["labelIds"] = json!(label_ids))
        .await
        .1
}

fn item_ids(listing: &ports::Listing) -> Vec<&str> {
    listing.items.iter().map(|i| i.id.as_str()).collect()
}

// --- listings -----------------------------------------------------------

#[tokio::test]
async fn list_builds_query_per_scope() {
    for (scope, q, spam) in [
        (ListScope::Inbox, "in:inbox", false),
        (ListScope::Junk, "in:spam", true),
        (ListScope::Sent, "in:sent", false),
    ] {
        let env = env().await;
        let provider = open(&env).await;
        let q_all = format!("{q} after:{SINCE}");
        let mut all = Mock::given(method("GET"))
            .and(path(LIST_PATH))
            .and(query_param("q", q_all.as_str()))
            .and(query_param("maxResults", "500"));
        let mut unread = Mock::given(method("GET"))
            .and(path(LIST_PATH))
            .and(query_param("q", format!("{q_all} is:unread")))
            .and(query_param("maxResults", "500"));
        if spam {
            all = all.and(query_param("includeSpamTrash", "true"));
            unread = unread.and(query_param("includeSpamTrash", "true"));
        } else {
            all = all.and(query_param_is_missing("includeSpamTrash"));
            unread = unread.and(query_param_is_missing("includeSpamTrash"));
        }
        all.respond_with(json(200, &ids(&["a", "b"])))
            .expect(1)
            .mount(&env.server)
            .await;
        unread
            .respond_with(json(200, &ids(&["b"])))
            .expect(1)
            .mount(&env.server)
            .await;

        let listing = provider.list(scope, since(), 1000).await.unwrap();

        assert_eq!(item_ids(&listing), ["a", "b"], "{scope:?}");
    }
}

#[tokio::test]
async fn list_paginates_to_limit() {
    let env = env().await;
    let provider = open(&env).await;
    let q = format!("in:inbox after:{SINCE}");
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", q.as_str()))
        .and(query_param("maxResults", "3"))
        .respond_with(json(200, &ids_with_token(&["a", "b"], "p2")))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", q.as_str()))
        .and(query_param("maxResults", "1"))
        .and(query_param("pageToken", "p2"))
        .respond_with(json(200, &ids_with_token(&["c"], "p3")))
        .expect(1)
        .mount(&env.server)
        .await;
    mount_list(&env.server, Some(&format!("{q} is:unread")), "{}".into()).await;

    let listing = provider.list(ListScope::Inbox, since(), 3).await.unwrap();

    assert_eq!(item_ids(&listing), ["a", "b", "c"]);
    assert!(!listing.complete);
}

#[tokio::test]
async fn unread_listing_has_the_same_limit() {
    // Limit 2: the unread listing asks for 2 and stops there even when
    // Gmail has more unread pages.
    let env = env().await;
    let provider = open(&env).await;
    let q = format!("in:inbox after:{SINCE}");
    let unread_q = format!("{q} is:unread");
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", q.as_str()))
        .and(query_param("maxResults", "2"))
        .respond_with(json(200, &ids_with_token(&["a", "b"], "p2")))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", unread_q.as_str()))
        .and(query_param("maxResults", "2"))
        .and(query_param_is_missing("pageToken"))
        .respond_with(json(200, &ids_with_token(&["a", "z"], "u2")))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("pageToken", "u2"))
        .respond_with(json(200, &ids(&["b"])))
        .expect(0)
        .mount(&env.server)
        .await;

    let listing = provider.list(ListScope::Inbox, since(), 2).await.unwrap();

    let read: Vec<(&str, Option<bool>)> = listing
        .items
        .iter()
        .map(|i| (i.id.as_str(), i.is_read))
        .collect();
    // `b` is absent from an unread listing cut at `u2`: unknown.
    assert_eq!(read, [("a", Some(false)), ("b", None)]);
    assert!(!listing.complete);
}

#[tokio::test]
async fn cut_all_ids_with_complete_unread_listing_knows_read() {
    // The all-ids listing is cut, the unread listing is read to its end:
    // a listed id absent from it is read.
    let env = env().await;
    let provider = open(&env).await;
    let q = format!("in:inbox after:{SINCE}");
    let unread_q = format!("{q} is:unread");
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", q.as_str()))
        .and(query_param("maxResults", "2"))
        .respond_with(json(200, &ids_with_token(&["a", "b"], "p2")))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", unread_q.as_str()))
        .and(query_param("maxResults", "2"))
        .respond_with(json(200, &ids(&["a"])))
        .expect(1)
        .mount(&env.server)
        .await;

    let listing = provider.list(ListScope::Inbox, since(), 2).await.unwrap();

    let read: Vec<(&str, Option<bool>)> = listing
        .items
        .iter()
        .map(|i| (i.id.as_str(), i.is_read))
        .collect();
    assert_eq!(read, [("a", Some(false)), ("b", Some(true))]);
    assert!(!listing.complete);
}

#[tokio::test]
async fn list_with_limit_zero_sends_nothing() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .respond_with(json(200, &ids(&["a"])))
        .expect(0)
        .mount(&env.server)
        .await;

    let listing = provider.list(ListScope::Inbox, since(), 0).await.unwrap();

    assert!(listing.items.is_empty());
    assert!(!listing.complete);
}

#[tokio::test]
async fn a_page_larger_than_the_limit_is_cut() {
    let env = env().await;
    let provider = open(&env).await;
    let q = format!("in:inbox after:{SINCE}");
    mount_list(&env.server, Some(&q), ids(&["a", "b", "c"])).await;
    mount_list(&env.server, Some(&format!("{q} is:unread")), "{}".into()).await;

    let listing = provider.list(ListScope::Inbox, since(), 2).await.unwrap();

    assert_eq!(item_ids(&listing), ["a", "b"]);
    assert!(!listing.complete);
}

#[tokio::test]
async fn an_empty_next_page_token_ends_the_listing() {
    let env = env().await;
    let provider = open(&env).await;
    let q = format!("in:inbox after:{SINCE}");
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", q.as_str()))
        .respond_with(json(200, &ids_with_token(&["a"], "")))
        .expect(1)
        .mount(&env.server)
        .await;
    mount_list(&env.server, Some(&format!("{q} is:unread")), "{}".into()).await;

    let listing = provider.list(ListScope::Inbox, since(), 10).await.unwrap();

    assert_eq!(item_ids(&listing), ["a"]);
    assert!(listing.complete);
}

#[tokio::test]
async fn list_complete_when_all_fit() {
    let env = env().await;
    let provider = open(&env).await;
    let q = format!("in:inbox after:{SINCE}");
    mount_list(&env.server, Some(&q), ids(&["a", "b", "c"])).await;
    mount_list(&env.server, Some(&format!("{q} is:unread")), "{}".into()).await;

    let listing = provider.list(ListScope::Inbox, since(), 3).await.unwrap();

    assert_eq!(item_ids(&listing), ["a", "b", "c"]);
    assert!(listing.complete, "exactly `limit` mails and no next page");
}

#[tokio::test]
async fn list_empty_has_no_messages_key() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .respond_with(json(200, "{}"))
        .mount(&env.server)
        .await;

    let listing = provider.list(ListScope::Sent, since(), 10).await.unwrap();

    assert!(listing.items.is_empty());
    assert!(listing.complete);
}

#[tokio::test]
async fn list_marks_unread_from_second_listing() {
    let env = env().await;
    let provider = open(&env).await;
    let q = format!("in:inbox after:{SINCE}");
    mount_list(&env.server, Some(&q), ids(&["a", "b", "c"])).await;
    mount_list(&env.server, Some(&format!("{q} is:unread")), ids(&["b"])).await;

    let listing = provider.list(ListScope::Inbox, since(), 10).await.unwrap();

    let read: Vec<(&str, Option<bool>)> = listing
        .items
        .iter()
        .map(|i| (i.id.as_str(), i.is_read))
        .collect();
    assert_eq!(
        read,
        [("a", Some(true)), ("b", Some(false)), ("c", Some(true))]
    );
    assert!(listing.items.iter().all(|i| i.key.is_none()));
}

/// Mounts what `labelIds=<label>` lists, the page token when `cut`. A
/// listing mounted for an id answers first; the catch-all below answers
/// an empty listing for every other label.
async fn mount_label_listing(server: &MockServer, label: &str, mails: &[&str], cut: bool) {
    let body = if cut {
        ids_with_token(mails, "more")
    } else {
        ids(mails)
    };
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", label))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, &body))
        .mount(server)
        .await;
}

async fn mount_empty_label_listings(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, "{}"))
        .mount(server)
        .await;
}

/// The inventory's variants of the two mounts above: every listing of an
/// inventory carries the drafts and chats exclusion, and only matches
/// with it.
async fn mount_inventory_label_listing(
    server: &MockServer,
    label: &str,
    mails: &[&str],
    cut: bool,
) {
    let body = if cut {
        ids_with_token(mails, "more")
    } else {
        ids(mails)
    };
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", label))
        .and(query_param("q", "-in:drafts -in:chats"))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, &body))
        .mount(server)
        .await;
}

async fn mount_empty_inventory_listings(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("q", "-in:drafts -in:chats"))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, "{}"))
        .mount(server)
        .await;
}

async fn mount_all_ids(server: &MockServer, mails: &[&str], cut: bool) {
    let body = if cut {
        ids_with_token(mails, "more")
    } else {
        ids(mails)
    };
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param_is_missing("labelIds"))
        .and(query_param("q", "-in:drafts -in:chats"))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, &body))
        .mount(server)
        .await;
}

#[tokio::test]
async fn inventory_leaves_out_drafts_and_chats() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    // The all-mail listing matches only with the exclusion query: a
    // draft or chat must not reach the inventory as an archived mail.
    // Mounted before the label listings: wiremock serves the first match.
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param_is_missing("labelIds"))
        .and(query_param("q", "-in:drafts -in:chats"))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, &ids(&["m6"])))
        .expect(1)
        .mount(&env.server)
        .await;
    mount_empty_inventory_listings(&env.server).await;

    let inventory = provider.inventory(100).await.unwrap();

    assert_eq!(inventory.mails.len(), 1);
    assert_eq!(inventory.mails[0].provider_id.as_str(), "m6");
    assert!(inventory.complete.present);
}

#[tokio::test]
async fn inventory_maps_locations_from_label_listings() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_inventory_label_listing(&env.server, "INBOX", &["m1"], false).await;
    mount_inventory_label_listing(&env.server, "Label_15", &["m1"], false).await;
    mount_inventory_label_listing(&env.server, "Label_7", &["m2"], false).await;
    mount_inventory_label_listing(&env.server, "TRASH", &["m3"], false).await;
    mount_inventory_label_listing(&env.server, "SPAM", &["m4"], false).await;
    mount_inventory_label_listing(&env.server, "SENT", &["m5"], false).await;
    // The tool's own labels are never listed as folders.
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", "Label_9"))
        .respond_with(json(200, &ids(&["m7"])))
        .expect(0)
        .mount(&env.server)
        .await;
    mount_all_ids(
        &env.server,
        &["m1", "m2", "m3", "m4", "m5", "m6", "m7"],
        false,
    )
    .await;
    mount_empty_inventory_listings(&env.server).await;

    let inventory = provider.inventory(100).await.unwrap();

    let mut found: Vec<(&str, Option<Location>)> = inventory
        .mails
        .iter()
        .map(|m| (m.provider_id.as_str(), m.location.clone()))
        .collect();
    found.sort_by_key(|(id, _)| *id);
    assert_eq!(
        found,
        [
            ("m1", Some(Location::Inbox)),
            (
                "m2",
                Some(Location::Folder(FolderPath::parse("Clients/Acme").unwrap()))
            ),
            ("m3", Some(Location::Trash)),
            ("m4", Some(Location::Junk)),
            ("m5", Some(Location::Sent)),
            ("m6", Some(Location::Archive)),
            ("m7", Some(Location::Archive)),
        ]
    );
    assert!(inventory.mails.iter().all(|m| m.key.is_none()));
    assert!(inventory.complete.present);
    assert!(inventory.complete.locations);
    assert!(inventory.complete.read);
}

#[tokio::test]
async fn inventory_keeps_an_id_missing_from_the_all_ids_listing() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_inventory_label_listing(&env.server, "INBOX", &["m1", "late"], false).await;
    mount_all_ids(&env.server, &["m1"], false).await;
    mount_empty_inventory_listings(&env.server).await;

    let inventory = provider.inventory(100).await.unwrap();

    let found: Vec<&str> = inventory
        .mails
        .iter()
        .map(|m| m.provider_id.as_str())
        .collect();
    assert_eq!(found, ["m1", "late"]);
}

#[tokio::test]
async fn inventory_reads_unread_from_the_unread_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_inventory_label_listing(&env.server, "UNREAD", &["m2"], false).await;
    mount_all_ids(&env.server, &["m1", "m2"], false).await;
    mount_empty_inventory_listings(&env.server).await;

    let inventory = provider.inventory(100).await.unwrap();

    let mut read: Vec<(&str, Option<bool>)> = inventory
        .mails
        .iter()
        .map(|m| (m.provider_id.as_str(), m.is_read))
        .collect();
    read.sort_by_key(|(id, _)| *id);
    assert_eq!(read, [("m1", Some(true)), ("m2", Some(false))]);
}

#[tokio::test]
async fn inventory_cut_flags() {
    // (label cut, expected present, locations, read)
    for (cut, present, locations, read) in [
        (Some("INBOX"), true, false, true),
        (Some("Label_7"), true, false, true),
        (Some("UNREAD"), true, true, false),
        (None, false, true, true),
    ] {
        let env = env().await;
        let provider = open(&env).await;
        mount_labels(&env.server).await;
        if let Some(label) = cut {
            mount_inventory_label_listing(&env.server, label, &["m1", "m2"], true).await;
        }
        mount_all_ids(&env.server, &["m1", "m2"], cut.is_none()).await;
        mount_empty_inventory_listings(&env.server).await;

        let inventory = provider.inventory(2).await.unwrap();

        let complete = inventory.complete;
        assert_eq!(
            (complete.present, complete.locations, complete.read),
            (present, locations, read),
            "cut: {cut:?}"
        );
    }
}

#[tokio::test]
async fn inventory_sends_label_ids_and_include_spam_trash() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    for label in [
        "INBOX", "SPAM", "TRASH", "SENT", "UNREAD", "Label_7", "Label_8", "Label_14", "Label_15",
    ] {
        Mock::given(method("GET"))
            .and(path(LIST_PATH))
            .and(query_param("labelIds", label))
            .and(query_param("includeSpamTrash", "true"))
            .and(query_param("q", "-in:drafts -in:chats"))
            .respond_with(json(200, "{}"))
            .expect(1)
            .mount(&env.server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param_is_missing("labelIds"))
        .and(query_param("q", "-in:drafts -in:chats"))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, "{}"))
        .expect(1)
        .mount(&env.server)
        .await;

    provider.inventory(10).await.unwrap();
}

#[tokio::test]
async fn inventory_lists_a_label_created_after_the_cache_loaded() {
    let env = env().await;
    let provider = open(&env).await;
    // The first inventory loads the label cache.
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, LABELS))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    mount_all_ids(&env.server, &[], false).await;
    mount_empty_inventory_listings(&env.server).await;
    provider.inventory(100).await.unwrap();

    // A label made since: the next inventory lists it.
    let mut with_new: Value = serde_json::from_str(LABELS).unwrap();
    with_new["labels"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "Label_20", "name": "Fresh", "type": "user"}));
    let with_new = with_new.to_string();
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, &with_new))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", "Label_20"))
        .and(query_param("q", "-in:drafts -in:chats"))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, &ids(&["m9"])))
        .with_priority(1)
        .expect(1)
        .mount(&env.server)
        .await;
    mount_all_ids(&env.server, &["m9"], false).await;

    let inventory = provider.inventory(100).await.unwrap();

    assert_eq!(
        inventory.mails[0].location,
        Some(Location::Folder(FolderPath::parse("Fresh").unwrap()))
    );
}

// --- fetch --------------------------------------------------------------

#[tokio::test]
async fn fetch_reads_headers_and_plain_body() {
    let (_env, mail) = fetch_edited(PLAIN, |_| {}).await;

    let meta = &mail.meta;
    assert_eq!(meta.account, AccountId::new(1));
    assert_eq!(meta.provider_id.as_str(), "m1");
    assert_eq!(meta.sender.as_ref().unwrap().as_str(), "alice@example.com");
    assert_eq!(meta.sender_name.as_deref(), Some("Alice Example"));
    let to: Vec<&str> = meta.recipients.iter().map(|a| a.as_str()).collect();
    assert_eq!(to, ["bob@example.org", "carol@example.org"]);
    assert_eq!(meta.subject, "Lunch on Friday");
    assert_eq!(
        meta.received_at,
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    );
    assert_eq!(meta.thread.as_ref().unwrap().as_str(), "t-m1");
    assert_eq!(meta.is_read, Some(false));
    assert!(!meta.locked);
    assert!(meta.dmarc_passed);
    assert_eq!(meta.location, Location::Inbox);
    assert_eq!(
        mail.message_key.as_ref().unwrap().as_str(),
        "<msg-1@example.com>"
    );
    assert_eq!(mail.body, "Hello Bob,\n\nLunch on Friday?");
    assert_eq!(mail.tag, None);
    assert!(!mail.has_unsubscribe);
}

#[tokio::test]
async fn fetch_reports_the_unsubscribe_header_in_any_case() {
    for name in ["List-Unsubscribe", "list-unsubscribe", "LIST-UNSUBSCRIBE"] {
        let (_env, mail) = fetch_edited(PLAIN, |m| {
            m["payload"]["headers"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name": name, "value": "<mailto:unsubscribe@example.test>"}));
        })
        .await;

        assert!(mail.has_unsubscribe, "{name}");
    }
}

#[tokio::test]
async fn fetch_without_subject_or_message_id() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        let headers = m["payload"]["headers"].as_array_mut().unwrap();
        headers.retain(|h| h["name"] != "Subject" && h["name"] != "Message-ID");
    })
    .await;

    assert_eq!(mail.meta.subject, "");
    assert_eq!(mail.message_key, None);
}

#[tokio::test]
async fn fetch_prefers_plain_over_html() {
    let (_env, mail) = fetch_edited(MULTIPART, |_| {}).await;
    assert_eq!(mail.body, "Plain version here");
}

#[tokio::test]
async fn fetch_falls_back_to_html_text() {
    let (_env, mail) = fetch_edited(HTML_ONLY, |_| {}).await;
    // Mailbot's html_to_text: script and style dropped, tags to spaces,
    // four entities decoded, blank runs collapsed.
    assert_eq!(mail.body, "Hello Bob \n\n 5 > 3 & 2 < 4");
}

#[tokio::test]
async fn fetch_falls_back_to_snippet() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        m["payload"]["body"] = json!({"size": 0});
    })
    .await;
    assert_eq!(mail.body, "Lunch snippet");
}

#[tokio::test]
async fn fetch_decodes_latin1_body() {
    let (_env, mail) = fetch_edited(LATIN1, |_| {}).await;
    assert_eq!(mail.body, "café");
}

#[tokio::test]
async fn fetch_invalid_utf8_or_unknown_charset_is_replaced() {
    // "ok" then a lone 0xFF byte, in the declared charset UTF-8; the same
    // bytes with a charset nobody knows read as UTF-8.
    for content_type in [
        "text/plain; charset=utf-8",
        "text/plain; charset=nonsense-9",
    ] {
        let (_env, mail) = fetch_edited(PLAIN, |m| {
            m["payload"]["body"]["data"] = json!("b2v_");
            let headers = m["payload"]["headers"].as_array_mut().unwrap();
            headers.retain(|h| h["name"] != "Content-Type");
            headers.push(json!({"name": "Content-Type", "value": content_type}));
        })
        .await;
        assert_eq!(mail.body, "ok\u{FFFD}", "{content_type}");
    }
}

#[tokio::test]
async fn fetch_tolerates_padded_base64() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        m["payload"]["body"]["data"] = json!("SGk=");
    })
    .await;
    assert_eq!(mail.body, "Hi");
}

#[tokio::test]
async fn fetch_without_sender_address() {
    let (_env, mail) = fetch_edited(NO_SENDER, |_| {}).await;

    assert_eq!(mail.meta.sender, None);
    assert_eq!(mail.meta.sender_name.as_deref(), Some("Totally Legit Bank"));
    // `dmarc=pass` without `header.from`: Mailbot compares with "".
    assert!(mail.meta.dmarc_passed);

    let (_env, mail) = fetch_edited(NO_SENDER, |m| {
        for h in m["payload"]["headers"].as_array_mut().unwrap() {
            if h["name"] == "Authentication-Results" {
                h["value"] = json!("mx.example.net; dmarc=pass header.from=example.com");
            }
        }
    })
    .await;
    assert_eq!(mail.meta.sender, None);
    assert!(!mail.meta.dmarc_passed);
}

#[tokio::test]
async fn fetch_dmarc_uses_first_header_only() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        let headers = m["payload"]["headers"].as_array_mut().unwrap();
        headers.retain(|h| h["name"] != "Authentication-Results");
        headers.push(json!({"name": "Authentication-Results",
            "value": "mx.example.net; dmarc=fail header.from=example.com"}));
        headers.push(json!({"name": "Authentication-Results",
            "value": "forged.example; dmarc=pass header.from=example.com"}));
    })
    .await;
    assert!(!mail.meta.dmarc_passed);
}

#[tokio::test]
async fn fetch_without_authentication_results_fails_dmarc() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        let headers = m["payload"]["headers"].as_array_mut().unwrap();
        headers.retain(|h| h["name"] != "Authentication-Results");
    })
    .await;
    assert!(!mail.meta.dmarc_passed);
}

#[tokio::test]
async fn fetch_parses_address_forms() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        for h in m["payload"]["headers"].as_array_mut().unwrap() {
            match h["name"].as_str().unwrap() {
                "From" => h["value"] = json!("\"Example, Alice\" <Alice@Example.com>"),
                "To" => {
                    h["value"] =
                        json!("bare@example.org, Broken Name <nope>, <bracket@example.org>")
                }
                _ => {}
            }
        }
    })
    .await;

    assert_eq!(mail.meta.sender.unwrap().as_str(), "alice@example.com");
    assert_eq!(mail.meta.sender_name.as_deref(), Some("Example, Alice"));
    let to: Vec<&str> = mail.meta.recipients.iter().map(|a| a.as_str()).collect();
    assert_eq!(to, ["bare@example.org", "bracket@example.org"]);
}

#[tokio::test]
async fn fetch_group_recipients_yield_none() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        for h in m["payload"]["headers"].as_array_mut().unwrap() {
            if h["name"] == "To" {
                h["value"] = json!("undisclosed-recipients:;");
            }
        }
    })
    .await;
    assert!(mail.meta.recipients.is_empty());
}

#[tokio::test]
async fn fetch_location_precedence() {
    let folder = |s: &str| Location::Folder(FolderPath::parse(s).unwrap());
    let table: [(&[&str], Location); 7] = [
        (&["TRASH", "INBOX"], Location::Trash),
        (&["SPAM"], Location::Junk),
        (&["INBOX", "Label_7"], Location::Inbox),
        (&["Label_7", "Label_8"], folder("Archive old")),
        (&["Label_7", "SENT"], folder("Clients/Acme")),
        (&["SENT"], Location::Sent),
        (&[], Location::Archive),
    ];
    for (labels, expected) in table {
        assert_eq!(
            fetch_labels(labels).await.meta.location,
            expected,
            "{labels:?}"
        );
    }
}

#[tokio::test]
async fn fetch_own_labels_are_not_folders() {
    let mail = fetch_labels(&["Label_9", "Label_11", "Label_12", "Label_13"]).await;
    assert_eq!(mail.meta.location, Location::Archive);
}

#[tokio::test]
async fn fetch_reads_tag_and_lock() {
    let mail = fetch_labels(&["INBOX", "Label_9", "Label_11"]).await;
    assert_eq!(mail.tag.as_deref(), Some("news"));
    assert!(mail.meta.locked);
    assert_eq!(mail.meta.is_read, Some(true));

    let mail = fetch_labels(&["INBOX", "Label_11"]).await;
    assert_eq!(mail.tag, None, "the lock is not a tag");
    assert!(mail.meta.locked);
}

#[tokio::test]
async fn fetch_two_tags_picks_first_by_name() {
    let mail = fetch_labels(&["Label_10", "Label_9"]).await;
    assert_eq!(mail.tag.as_deref(), Some("news"));
}

#[tokio::test]
async fn fetch_unknown_label_reloads_cache_once() {
    let env = env().await;
    let provider = open(&env).await;
    // First load, then one reload for the two unknown ids together.
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, LABELS))
        .expect(2)
        .mount(&env.server)
        .await;
    let mut known: Value = serde_json::from_str(PLAIN).unwrap();
    known["labelIds"] = json!(["INBOX", "Label_9"]);
    mount_message(&env.server, "m1", &known).await;
    let mut unknown: Value = serde_json::from_str(PLAIN).unwrap();
    unknown["labelIds"] = json!(["INBOX", "Label_404", "Label_405", "Label_10"]);
    mount_message(&env.server, "m2", &unknown).await;

    let first = provider
        .fetch(&ProviderMailId::new("m1").unwrap())
        .await
        .unwrap();
    let second = provider
        .fetch(&ProviderMailId::new("m2").unwrap())
        .await
        .unwrap();

    assert_eq!(first.tag.as_deref(), Some("news"));
    assert_eq!(second.tag.as_deref(), Some("work"));
}

#[tokio::test]
async fn fetch_missing_is_not_found() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/gone")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&env.server)
        .await;

    let err = provider
        .fetch(&ProviderMailId::new("gone").unwrap())
        .await
        .unwrap_err();

    assert_eq!(err, MailProviderError::NotFound);
}

#[tokio::test]
async fn fetch_id_with_path_characters_is_not_found() {
    let env = env().await;
    let provider = open(&env).await;

    let err = provider
        .fetch(&ProviderMailId::new("../labels").unwrap())
        .await
        .unwrap_err();

    assert_eq!(err, MailProviderError::NotFound);
    assert_eq!(calls(&env.server, LABELS_PATH).await, 0);
    assert_eq!(env.server.received_requests().await.unwrap().len(), 0);
}

// --- locate -----------------------------------------------------------------

/// Mounts `format=minimal` for `m1` with `label_ids` and the label list
/// (plus a user label `Work`), then locates the mail.
async fn locate_with(label_ids: &[&str]) -> (Env, Result<Located, MailProviderError>) {
    let env = env().await;
    let provider = open(&env).await;
    let mut labels: Value = serde_json::from_str(LABELS).unwrap();
    labels["labels"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "Label_20", "name": "Work", "type": "user"}));
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(200, &labels.to_string()))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/m1")))
        .and(query_param("format", "minimal"))
        .respond_with(json(
            200,
            &json!({"id": "m1", "threadId": "t-m1", "labelIds": label_ids}).to_string(),
        ))
        .mount(&env.server)
        .await;
    let key = MessageKey::new("<a@example.test>").unwrap();
    let result = provider
        .locate(&ProviderMailId::new("m1").unwrap(), Some(&key))
        .await;
    (env, result)
}

#[tokio::test]
async fn locate_reads_minimal_labels() {
    let (_env, result) = locate_with(&["INBOX"]).await;
    let found = result.unwrap();
    assert_eq!(found.location, Location::Inbox);
    assert_eq!(found.id, ProviderMailId::new("m1").unwrap());
}

#[tokio::test]
async fn locate_user_label_is_a_folder() {
    let (_env, result) = locate_with(&["Label_20"]).await;
    assert_eq!(
        result.unwrap().location,
        Location::Folder(FolderPath::parse("Work").unwrap())
    );
}

#[tokio::test]
async fn locate_trash() {
    let (_env, result) = locate_with(&["TRASH", "INBOX"]).await;
    assert_eq!(result.unwrap().location, Location::Trash);
}

#[tokio::test]
async fn locate_without_labels_is_archive() {
    let (_env, result) = locate_with(&[]).await;
    assert_eq!(result.unwrap().location, Location::Archive);
}

#[tokio::test]
async fn locate_404_is_not_found() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/gone")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&env.server)
        .await;
    let err = provider
        .locate(&ProviderMailId::new("gone").unwrap(), None)
        .await
        .unwrap_err();
    assert_eq!(err, MailProviderError::NotFound);
}

// --- tagged, locked, folders ---------------------------------------------

#[tokio::test]
async fn tagged_lists_each_mailbot_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    // Only the tag labels are listed (`mailbot/x`, Label_13, has no
    // mail): not the lock (Label_11), not `Mailbot` (Label_12), not
    // `Clients/Mailbot` (Label_14).
    for (label, page, token) in [
        ("Label_9", ids_with_token(&["a", "b"], "p2"), None),
        ("Label_9", ids(&["c"]), Some("p2")),
        ("Label_10", ids(&["b", "d"]), None),
        ("Label_13", "{}".to_owned(), None),
    ] {
        let mut mock = Mock::given(method("GET"))
            .and(path(LIST_PATH))
            .and(query_param("labelIds", label))
            .and(query_param("includeSpamTrash", "true"))
            .and(query_param_is_missing("q"));
        mock = match token {
            Some(t) => mock.and(query_param("pageToken", t)),
            None => mock.and(query_param_is_missing("pageToken")),
        };
        mock.respond_with(json(200, &page)).mount(&env.server).await;
    }

    let tagged = provider.tagged(&[]).await.unwrap();

    assert!(tagged.complete);
    assert_eq!(
        keys_per_mail(&tagged),
        [
            ("a", vec!["news"]),
            ("b", vec!["news", "work"]),
            ("c", vec!["news"]),
            ("d", vec!["work"]),
        ]
    );
}

/// `(id, sorted keys)` of every listed mail, sorted by id.
fn keys_per_mail(tagged: &ports::Tagged) -> Vec<(&str, Vec<&str>)> {
    let mut per_mail: std::collections::BTreeMap<&str, Vec<&str>> = Default::default();
    for (key, ids) in &tagged.keys {
        for id in ids {
            per_mail.entry(id.as_str()).or_default().push(key);
        }
    }
    per_mail
        .into_iter()
        .map(|(id, mut keys)| {
            keys.sort_unstable();
            (id, keys)
        })
        .collect()
}

/// How many distinct mails the listing holds.
fn listed(tagged: &ports::Tagged) -> usize {
    tagged
        .keys
        .iter()
        .flat_map(|(_, ids)| ids)
        .collect::<std::collections::HashSet<_>>()
        .len()
}

/// The set of `key`, which the listing must hold once.
fn set_of<'a>(
    tagged: &'a ports::Tagged,
    key: &str,
) -> &'a std::collections::HashSet<ProviderMailId> {
    let mut sets = tagged.keys.iter().filter(|(k, _)| k == key);
    let (_, set) = sets.next().expect("no set for the key");
    assert!(sets.next().is_none(), "two sets for {key}");
    set
}

#[tokio::test]
async fn tagged_reports_every_tag_of_a_mail() {
    // The same sets whichever label sorts first carries the second mail.
    for (first, second, first_ids, second_ids) in [
        ("archive-old", "news", &["m1", "m2"][..], &["m1"][..]),
        ("a-news", "zz-old", &["m1"][..], &["m1", "m2"][..]),
    ] {
        let env = env().await;
        let provider = open(&env).await;
        let labels = json!({"labels": [
            {"id": "Label_20", "name": format!("Mailbot/{first}"), "type": "user"},
            {"id": "Label_21", "name": format!("Mailbot/{second}"), "type": "user"},
        ]})
        .to_string();
        Mock::given(method("GET"))
            .and(path(LABELS_PATH))
            .respond_with(json(200, &labels))
            .mount(&env.server)
            .await;
        mount_label_listing(&env.server, "Label_20", first_ids, false).await;
        mount_label_listing(&env.server, "Label_21", second_ids, false).await;

        let tagged = provider.tagged(&[]).await.unwrap();

        let mut both = vec![first, second];
        both.sort_unstable();
        let owner = if first_ids.contains(&"m2") {
            first
        } else {
            second
        };
        assert_eq!(keys_per_mail(&tagged), [("m1", both), ("m2", vec![owner])]);
    }
}

/// 500 distinct invented ids, the page every long listing repeats.
fn long_page(prefix: &str) -> String {
    let page: Vec<String> = (0..500).map(|i| format!("{prefix}{i:03x}")).collect();
    let page: Vec<&str> = page.iter().map(String::as_str).collect();
    ids_with_token(&page, "next")
}

/// Lists `label` as `pages` pages of the same 500 ids chained by
/// tokens, the last one without a token; `pages: None` never ends.
async fn mount_long_label(server: &MockServer, label: &str, prefix: &str, pages: Option<u64>) {
    let with_token = long_page(prefix);
    let mut last: Value = serde_json::from_str(&with_token).unwrap();
    last.as_object_mut().unwrap().remove("nextPageToken");
    let first = Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", label))
        .and(query_param_is_missing("pageToken"))
        .respond_with(json(200, &with_token));
    first.mount(server).await;
    let mut more = Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", label))
        .and(query_param("pageToken", "next"))
        .respond_with(json(200, &with_token))
        .with_priority(1);
    if let Some(pages) = pages {
        more = more.up_to_n_times(pages - 2);
        Mock::given(method("GET"))
            .and(path(LIST_PATH))
            .and(query_param("labelIds", label))
            .and(query_param("pageToken", "next"))
            .respond_with(json(200, &last.to_string()))
            .with_priority(2)
            .mount(server)
            .await;
    }
    more.mount(server).await;
}

fn capture_logs() -> (LogBuffer, tracing::subscriber::DefaultGuard) {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_max_level(tracing::Level::WARN)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    (logs, guard)
}

fn logged(logs: &LogBuffer) -> String {
    String::from_utf8(logs.0.lock().unwrap().clone()).unwrap()
}

async fn requests_for(env: &Env, label: &str) -> usize {
    env.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url
                .query()
                .is_some_and(|q| q.contains(&format!("labelIds={label}")))
        })
        .count()
}

#[tokio::test]
async fn tagged_reads_a_label_past_100_000() {
    let (logs, _guard) = capture_logs();
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    // 203 pages: 101,500 ids read, past the former 100,000 cut.
    mount_long_label(&env.server, "Label_9", "tg", Some(203)).await;
    mount_empty_label_listings(&env.server).await;

    let tagged = provider.tagged(&[]).await.unwrap();

    assert!(tagged.complete);
    assert_eq!(listed(&tagged), 500);
    assert_eq!(requests_for(&env, "Label_9").await, 203);
    assert!(logged(&logs).is_empty());
}

#[tokio::test]
async fn tagged_stops_at_the_listing_guard() {
    let (logs, _guard) = capture_logs();
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_long_label(&env.server, "Label_9", "tg", None).await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", "Label_10"))
        .respond_with(json(200, "{}"))
        .expect(0)
        .mount(&env.server)
        .await;
    mount_empty_label_listings(&env.server).await;

    let tagged = provider.tagged(&[]).await.unwrap();

    // The mock repeats its page: `tagged` keeps each id once, and the
    // set being read at the cut keeps what was read (Label_9 is `news`).
    assert_eq!(set_of(&tagged, "news").len(), 500);
    assert!(!tagged.complete);
    let logs = logged(&logs);
    assert_eq!(logs.matches("gmail_label_listing_cut").count(), 1, "{logs}");
    assert!(!logs.contains("tg0"), "no mail id in the log: {logs}");
}

#[tokio::test]
async fn tagged_spent_guard_with_labels_left_is_cut() {
    let (logs, _guard) = capture_logs();
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    // Exactly 1,000,000 ids read, the last page without a token.
    mount_long_label(&env.server, "Label_9", "tg", Some(2_000)).await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", "Label_10"))
        .respond_with(json(200, "{}"))
        .expect(0)
        .mount(&env.server)
        .await;
    mount_empty_label_listings(&env.server).await;

    let tagged = provider.tagged(&[]).await.unwrap();

    assert!(!tagged.complete);
    // `work` is cut with no budget left, an empty set; the labels after
    // it are not listed at all.
    let keys: Vec<&str> = tagged.keys.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["news", "work"]);
    assert!(set_of(&tagged, "work").is_empty());
    let logs = logged(&logs);
    assert_eq!(logs.matches("gmail_label_listing_cut").count(), 1, "{logs}");
}

#[tokio::test]
async fn tagged_shares_the_guard_across_labels() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    // 1,200 pages = 600,000 ids on the first label, which ends; the
    // second has 400,000 ids of budget left, so 800 pages, then a cut.
    mount_long_label(&env.server, "Label_9", "ta", Some(1_200)).await;
    mount_long_label(&env.server, "Label_10", "tb", Some(1_200)).await;
    mount_empty_label_listings(&env.server).await;

    let tagged = provider.tagged(&[]).await.unwrap();

    assert!(!tagged.complete);
    assert_eq!(requests_for(&env, "Label_9").await, 1_200);
    assert_eq!(requests_for(&env, "Label_10").await, 800);
}

#[tokio::test]
async fn tagged_guard_reached_on_the_last_label_is_complete() {
    let (logs, _guard) = capture_logs();
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    // `Label_13` sorts last among the tag labels.
    mount_long_label(&env.server, "Label_13", "tg", Some(2_000)).await;
    mount_empty_label_listings(&env.server).await;

    let tagged = provider.tagged(&[]).await.unwrap();

    assert!(tagged.complete);
    assert_eq!(listed(&tagged), 500);
    assert!(logged(&logs).is_empty());
}

#[tokio::test]
async fn tagged_skips_an_empty_id() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_label_listing(&env.server, "Label_9", &["t1", ""], false).await;
    mount_empty_label_listings(&env.server).await;

    let tagged = provider.tagged(&[]).await.unwrap();

    assert_eq!(keys_per_mail(&tagged), [("t1", vec!["news"])]);
    assert!(tagged.complete);
}

#[tokio::test]
async fn tagged_under_the_cap_is_complete() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_label_listing(&env.server, "Label_9", &["t1", "t2"], false).await;
    mount_empty_label_listings(&env.server).await;

    let tagged = provider.tagged(&[]).await.unwrap();

    assert_eq!(listed(&tagged), 2);
    assert!(tagged.complete);
}

#[tokio::test]
async fn locked_ids_lists_the_lock_label() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", "Label_11"))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(json(200, &ids(&["x", "y"])))
        .mount(&env.server)
        .await;

    let locked = provider.locked_ids().await.unwrap();

    let ids: Vec<&str> = locked.ids.iter().map(|i| i.as_str()).collect();
    assert_eq!(ids, ["x", "y"]);
}

#[tokio::test]
async fn locked_ids_skips_an_empty_id() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_label_listing(&env.server, "Label_11", &["x", ""], false).await;

    let locked = provider.locked_ids().await.unwrap();

    let ids: Vec<&str> = locked.ids.iter().map(|i| i.as_str()).collect();
    assert_eq!(ids, ["x"]);
    assert!(locked.complete);
}

#[tokio::test]
async fn locked_ids_without_lock_label_is_empty() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(
            200,
            r#"{"labels":[{"id":"INBOX","name":"INBOX","type":"system"}]}"#,
        ))
        .mount(&env.server)
        .await;

    let locked = provider.locked_ids().await.unwrap();
    assert!(locked.ids.is_empty());
    assert!(locked.complete);
    assert_eq!(calls(&env.server, LIST_PATH).await, 0);
}

#[tokio::test]
async fn folders_excludes_own_labels() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;

    let folders = provider.folders().await.unwrap();

    let folders: Vec<String> = folders.iter().map(|f| f.to_path_string()).collect();
    assert_eq!(
        folders,
        ["Archive old", "Clients", "Clients/Acme", "Clients/Mailbot"]
    );
}

#[tokio::test]
async fn folders_skips_names_that_do_not_parse() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(LABELS_PATH))
        .respond_with(json(
            200,
            r#"{"labels":[{"id":"Label_1","name":"a//b","type":"user"},
                {"id":"Label_2","name":"Fine","type":"user"}]}"#,
        ))
        .mount(&env.server)
        .await;

    let folders = provider.folders().await.unwrap();

    let folders: Vec<String> = folders.iter().map(|f| f.to_path_string()).collect();
    assert_eq!(folders, ["Fine"]);
}

#[tokio::test]
async fn labels_are_loaded_once_per_provider() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;

    provider.folders().await.unwrap();
    provider.folders().await.unwrap();

    assert_eq!(calls(&env.server, LABELS_PATH).await, 1);
}

#[tokio::test]
async fn open_does_not_touch_the_network() {
    let env = env().await;
    let _ = env
        .connector
        .open(
            AccountId::new(1),
            credentials(),
            Arc::new(RecordingSink::new()),
        )
        .await
        .unwrap();
    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn open_rejects_unreadable_credentials() {
    let env = env().await;
    let bad = ports::ProviderCredentials::new(ports::Secret::new("not json".into()));
    let err = env
        .connector
        .open(
            AccountId::new(1),
            bad.clone(),
            Arc::new(RecordingSink::new()),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        MailProviderError::Reconnect {
            detail: "gmail_credentials_unreadable".into(),
            refused: Some(bad),
        }
    );
}

// --- label listings cap -------------------------------------------------

/// Collects what the `tracing` subscriber writes.
#[derive(Clone, Default)]
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;

    fn make_writer(&'a self) -> LogBuffer {
        self.clone()
    }
}

#[tokio::test]
async fn locked_ids_reads_past_100_000() {
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_long_label(&env.server, "Label_11", "lk", Some(203)).await;

    let locked = provider.locked_ids().await.unwrap();

    assert_eq!(locked.ids.len(), 101_500);
    assert!(locked.complete);
}

#[tokio::test]
async fn locked_ids_stops_at_the_listing_guard() {
    let (logs, _guard) = capture_logs();
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    mount_long_label(&env.server, "Label_11", "lk", None).await;

    let locked = provider.locked_ids().await.unwrap();

    assert_eq!(locked.ids.len(), 1_000_000);
    assert!(!locked.complete);
    let logs = logged(&logs);
    assert_eq!(logs.matches("gmail_label_listing_cut").count(), 1, "{logs}");
    assert!(!logs.contains("lk0"), "no mail id in the log: {logs}");
}

#[tokio::test]
async fn locked_ids_complete_logs_nothing() {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_max_level(tracing::Level::WARN)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let env = env().await;
    let provider = open(&env).await;
    mount_labels(&env.server).await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(query_param("labelIds", "Label_11"))
        .respond_with(json(200, &ids(&["lk1", "lk2"])))
        .mount(&env.server)
        .await;

    let locked = provider.locked_ids().await.unwrap();
    assert_eq!(locked.ids.len(), 2);
    assert!(locked.complete);
    assert!(logs.0.lock().unwrap().is_empty());
}

// --- reception date -----------------------------------------------------

/// Fetches `PLAIN` with `internalDate` set to `internal` (`None` removes
/// the key) and a `Date` header when `date` is given.
async fn received(internal: Option<&str>, date: Option<&str>) -> chrono::DateTime<Utc> {
    received_raw(internal.map(|v| json!(v)), date).await
}

/// Same, with `internalDate` of any JSON type.
async fn received_raw(
    internal: Option<serde_json::Value>,
    date: Option<&str>,
) -> chrono::DateTime<Utc> {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        match internal {
            Some(v) => m["internalDate"] = v,
            None => {
                m.as_object_mut().unwrap().remove("internalDate");
            }
        }
        if let Some(date) = date {
            let headers = m["payload"]["headers"].as_array_mut().unwrap();
            headers.push(json!({"name": "Date", "value": date}));
        }
    })
    .await;
    mail.meta.received_at
}

fn at(y: i32, mo: u32, d: u32, h: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap()
}

#[tokio::test]
async fn internal_date_zero_without_date_header_is_now() {
    assert_eq!(received(Some("0"), None).await, now());
}

#[tokio::test]
async fn internal_date_zero_ignores_a_plausible_date_header() {
    let got = received(Some("0"), Some("Thu, 1 Jan 2015 10:00:00 +0000")).await;
    assert_eq!(got, now());
}

#[tokio::test]
async fn missing_internal_date_ignores_the_date_header() {
    let got = received(None, Some("Wed, 31 Dec 2025 10:00:00 +0100")).await;
    assert_eq!(got, now());
}

#[tokio::test]
async fn non_numeric_internal_date_is_missing() {
    let header = Some("Wed, 31 Dec 2025 10:00:00 +0100");
    assert_eq!(received(Some("abc"), header).await, now());
    assert_eq!(received(Some("abc"), None).await, now());
}

#[tokio::test]
async fn numeric_internal_date_is_missing() {
    let header = Some("Wed, 31 Dec 2025 10:00:00 +0100");
    for value in [json!(0), json!(1_767_268_800_000_i64)] {
        assert_eq!(received_raw(Some(value.clone()), header).await, now());
        assert_eq!(received_raw(Some(value), None).await, now());
    }
}

#[tokio::test]
async fn negative_internal_date_is_missing() {
    assert_eq!(received(Some("-1"), None).await, now());
}

#[tokio::test]
async fn valid_internal_date_wins_over_date_header() {
    let (_env, mail) = fetch_edited(PLAIN, |m| {
        let headers = m["payload"]["headers"].as_array_mut().unwrap();
        headers.push(json!({"name": "Date", "value": "Wed, 31 Dec 2025 10:00:00 +0000"}));
    })
    .await;
    assert_eq!(mail.meta.received_at, at(2026, 1, 1, 12));
}

// --- the HTML of a mail ---------------------------------------------------

/// PNG bytes, told by their signature.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

fn base64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A part of `mime` holding `bytes` in the message itself.
fn part(mime: &str, bytes: &[u8]) -> Value {
    json!({"mimeType": mime, "filename": "",
        "headers": [{"name": "Content-Type", "value": format!("{mime}; charset=utf-8")}],
        "body": {"size": bytes.len(), "data": base64(bytes)}})
}

/// A part whose `size` bytes Gmail gives apart, under `attachment`.
fn apart(mime: &str, attachment: &str, size: usize) -> Value {
    json!({"mimeType": mime, "filename": "",
        "headers": [{"name": "Content-Type", "value": mime}],
        "body": {"size": size, "attachmentId": attachment}})
}

fn with_header(mut part: Value, name: &str, value: &str) -> Value {
    part["headers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": name, "value": value}));
    part
}

fn with_cid(part: Value, cid: &str) -> Value {
    with_header(part, "Content-ID", &format!("<{cid}>"))
}

fn named(mut part: Value, filename: &str) -> Value {
    part["filename"] = json!(filename);
    part
}

fn multipart(mime: &str, parts: Vec<Value>) -> Value {
    json!({"mimeType": mime, "filename": "", "headers": [], "body": {"size": 0}, "parts": parts})
}

async fn mount_attachment(server: &MockServer, id: &str, response: ResponseTemplate, times: u64) {
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/m1/attachments/{id}")))
        .respond_with(response)
        .expect(times)
        .mount(server)
        .await;
}

fn attachment(bytes: &[u8]) -> ResponseTemplate {
    json(
        200,
        &json!({"size": bytes.len(), "data": base64(bytes)}).to_string(),
    )
}

/// The provider of `env` when an answer about an attachment does not end:
/// chunks of `sent` bytes, then nothing. Its mail `m1` is only the file.
async fn endless_attachment(env: &Env, sent: &'static [usize]) -> Arc<dyn MailProvider> {
    let payload = named(at_part(apart("application/pdf", "a1", 4), ""), "a.pdf");
    let message = json!({"id": "m1", "payload": payload}).to_string();
    mount_token(&env.server).await;
    let mut to_endless = config(&env.server);
    to_endless.api_base = endless_server("/attachments/", sent, message);
    GmailConnector::new(to_endless, env.clock.clone())
        .unwrap()
        .open(
            AccountId::new(1),
            credentials(),
            Arc::new(RecordingSink::new()),
        )
        .await
        .unwrap()
}

/// A mailbox whose mail `m1` has `payload`.
async fn html_mailbox(payload: Value) -> (Env, Arc<dyn MailProvider>) {
    let env = env().await;
    let provider = open(&env).await;
    let message = json!({"id": "m1", "labelIds": ["INBOX", "UNREAD"], "payload": payload});
    mount_message(&env.server, "m1", &message).await;
    (env, provider)
}

async fn html_of(provider: &Arc<dyn MailProvider>) -> Result<Option<MailHtml>, MailProviderError> {
    provider
        .fetch_html(&ProviderMailId::new("m1").unwrap())
        .await
}

async fn fetched_html(payload: Value) -> Option<MailHtml> {
    let (_env, provider) = html_mailbox(payload).await;
    html_of(&provider).await.unwrap()
}

fn image(cid: &str, bytes: &[u8]) -> InlineImage {
    InlineImage {
        content_id: cid.into(),
        // Of a part without a `partId`.
        file: AttachmentId::new("root").ok(),
        kind: ImageKind::Png,
        bytes: bytes.to_vec(),
    }
}

#[tokio::test]
async fn fetch_html_gives_the_html_and_not_the_text() {
    let mail = fetched_html(multipart(
        "multipart/alternative",
        vec![
            part("text/plain", b"Plain"),
            part("text/html", b"<p>Rich</p>"),
        ],
    ))
    .await
    .unwrap();

    assert_eq!(mail.html, "<p>Rich</p>");
    assert!(mail.images.is_empty());
    assert!(mail.complete);
}

#[tokio::test]
async fn fetch_html_joins_the_html_parts_in_order() {
    let mail = fetched_html(multipart(
        "multipart/mixed",
        vec![
            part("text/html", b"<p>one</p>"),
            multipart("multipart/related", vec![part("TEXT/HTML", b"<p>two</p>")]),
        ],
    ))
    .await
    .unwrap();

    assert_eq!(mail.html, "<p>one</p>\n<p>two</p>");
}

#[tokio::test]
async fn fetch_html_reads_the_charset_of_the_part() {
    let mut latin1 = part("text/html", b"<p>caf\xe9</p>");
    latin1["headers"] =
        json!([{"name": "Content-Type", "value": "text/html; charset=\"ISO-8859-1\""}]);

    let mail = fetched_html(latin1).await.unwrap();

    assert_eq!(mail.html, "<p>café</p>");
}

#[tokio::test]
async fn fetch_html_reads_the_html_gmail_gives_apart() {
    let (env, provider) = html_mailbox(apart("text/html", "big", 11)).await;
    mount_attachment(&env.server, "big", attachment(b"<p>Big</p>"), 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.html, "<p>Big</p>");
}

#[tokio::test]
async fn fetch_html_of_a_text_mail_is_none() {
    assert_eq!(fetched_html(part("text/plain", b"Hi")).await, None);
}

#[tokio::test]
async fn fetch_html_leaves_the_attachments_out() {
    let file = || part("text/html", b"<p>file</p>");
    let attached = [
        with_header(file(), "Content-Disposition", " Attachment"),
        with_header(
            file(),
            "content-disposition",
            "attachment; filename=x.html; size=11",
        ),
        multipart("message/rfc822", vec![file()]),
        multipart("message/RFC822", vec![file()]),
    ];
    for attachment in attached {
        let payload = |first: Value| multipart("multipart/mixed", vec![first, attachment.clone()]);
        let mail = fetched_html(payload(part("text/html", b"<p>mine</p>")))
            .await
            .unwrap();
        assert_eq!(mail.html, "<p>mine</p>", "{attachment}");
        let mail = fetched_html(payload(part("text/plain", b"mine"))).await;
        assert_eq!(mail, None, "{attachment}");
    }
}

#[tokio::test]
async fn fetch_html_takes_a_named_part_only_without_an_unnamed_one() {
    let file = named(part("text/html", b"<p>file</p>"), "page.html");
    let payload = |first: Value| multipart("multipart/mixed", vec![first, file.clone()]);

    let mail = fetched_html(payload(part("text/html", b"<p>mine</p>"))).await;
    assert_eq!(mail.unwrap().html, "<p>mine</p>");

    let mail = fetched_html(payload(part("text/plain", b"mine"))).await;
    assert_eq!(mail.unwrap().html, "<p>file</p>");
}

#[tokio::test]
async fn fetch_html_reads_the_images_the_html_refers_to() {
    let html = br#"<img src="cid:here@x"><img src="CID:apart%40x"><img src="cid:svg@x">"#;
    let (env, provider) = html_mailbox(multipart(
        "multipart/related",
        vec![
            part("text/html", html),
            with_cid(part("image/png", PNG), "here@x"),
            // Named and declared anything: the bytes tell.
            named(
                with_cid(
                    apart("application/octet-stream", "a1", PNG.len()),
                    "apart@x",
                ),
                "logo.png",
            ),
            with_cid(part("image/png", b"<svg/>"), "svg@x"),
            with_cid(apart("image/png", "a2", PNG.len()), "unused@x"),
        ],
    ))
    .await;
    mount_attachment(&env.server, "a1", attachment(PNG), 1).await;
    mount_attachment(&env.server, "a2", attachment(PNG), 0).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.images, [image("here@x", PNG), image("apart@x", PNG)]);
}

/// The list names them the same, so the one not shown can be told.
#[tokio::test]
async fn fetch_html_names_the_file_of_an_image_when_two_have_its_id() {
    let image = |part: Value, id: &str| named(with_cid(at_part(part, id), "a@x"), "i.png");
    let (env, provider) = html_mailbox(multipart(
        "multipart/related",
        vec![
            part("text/html", b"<img src=cid:a@x><img src=cid:b@x>"),
            image(part("image/png", b"<svg/>"), "0.1"),
            image(part("image/png", PNG), "0.2"),
            image(part("image/png", PNG), "0.3"),
            with_cid(at_part(apart("image/png", "a1", 8), "0.4"), "b@x"),
        ],
    ))
    .await;
    mount_attachment(&env.server, "a1", attachment(PNG), 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    let shown = mail.images.iter().map(|image| image.file.as_ref().unwrap());
    let shown: Vec<&str> = shown.map(AttachmentId::as_str).collect();
    assert_eq!(shown, ["0.2", "0.4"]);
    let listed = files_of(&provider).await.unwrap();
    let listed: Vec<_> = listed.iter().map(|f| (f.id.as_str(), f.in_html)).collect();
    let all = ["0.1", "0.2", "0.3", "0.4"].map(|id| (id, true));
    assert_eq!(listed, all);
}

#[tokio::test]
async fn fetch_html_does_not_request_an_image_it_will_not_keep() {
    let (env, provider) = html_mailbox(multipart(
        "multipart/related",
        vec![
            part("text/html", b"<img src=cid:big@x><img src=cid:path@x>"),
            with_cid(apart("image/png", "big", 3_000_001), "big@x"),
            with_cid(apart("image/png", "../../labels", 8), "path@x"),
        ],
    ))
    .await;
    mount_attachment(&env.server, "big", attachment(PNG), 0).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert!(mail.images.is_empty());
    // The token and the mail only.
    assert_eq!(env.server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn fetch_html_leaves_out_an_image_that_cannot_be_read() {
    let (env, provider) = html_mailbox(multipart(
        "multipart/related",
        vec![
            part("text/html", b"<img src=cid:gone@x><img src=cid:here@x>"),
            with_cid(apart("image/png", "gone", 8), "gone@x"),
            with_cid(part("image/png", PNG), "here@x"),
        ],
    ))
    .await;
    mount_attachment(&env.server, "gone", ResponseTemplate::new(404), 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.html, "<img src=cid:gone@x><img src=cid:here@x>");
    assert_eq!(mail.images, [image("here@x", PNG)]);
}

#[tokio::test]
async fn fetch_html_fails_when_an_image_needs_a_reconnection() {
    let (env, provider) = html_mailbox(multipart(
        "multipart/related",
        vec![
            part("text/html", b"<img src=cid:a@x>"),
            with_cid(apart("image/png", "a1", 8), "a@x"),
        ],
    ))
    .await;
    mount_attachment(&env.server, "a1", ResponseTemplate::new(401), 2).await;

    let err = html_of(&provider).await.unwrap_err();

    assert!(
        matches!(err, MailProviderError::Reconnect { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn fetch_html_cuts_a_huge_body() {
    let html = vec![b'a'; ports::HTML_MAX_BYTES + 1];

    let mail = fetched_html(part("text/html", &html)).await.unwrap();

    assert_eq!(mail.html.len(), ports::HTML_MAX_BYTES);
    assert!(!mail.complete);
}

#[tokio::test]
async fn fetch_html_of_a_missing_mail_is_not_found() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/m1")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&env.server)
        .await;

    assert_eq!(html_of(&provider).await, Err(MailProviderError::NotFound));
    let other = ProviderMailId::new("../labels").unwrap();
    assert_eq!(
        provider.fetch_html(&other).await,
        Err(MailProviderError::NotFound)
    );
    assert_eq!(calls(&env.server, LABELS_PATH).await, 0);
}

// --- the requests one mail may cause ---------------------------------------

/// A mail of 60 images Gmail gives apart, all referred to, then one in the
/// message itself.
fn many_images() -> Value {
    let html: String = (0..60).map(|i| format!("<img src=cid:{i}@x>")).collect();
    let html = format!("{html}<img src=cid:here@x>");
    let mut parts = vec![part("text/html", html.as_bytes())];
    parts.extend((0..60).map(|i| {
        let id = format!("a{i}");
        with_cid(apart("image/png", &id, 8), &format!("{i}@x"))
    }));
    parts.push(with_cid(part("image/png", PNG), "here@x"));
    multipart("multipart/related", parts)
}

async fn mount_any_attachment(server: &MockServer, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path_regex("/attachments/"))
        .respond_with(response)
        .mount(server)
        .await;
}

async fn attachment_requests(server: &MockServer) -> usize {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|r| r.url.path().contains("/attachments/"))
        .count()
}

#[tokio::test]
async fn fetch_html_requests_at_most_fifty_images() {
    // Gone, then not images.
    for response in [ResponseTemplate::new(404), attachment(b"<svg/>")] {
        let (env, provider) = html_mailbox(many_images()).await;
        mount_any_attachment(&env.server, response).await;

        let mail = html_of(&provider).await.unwrap().unwrap();

        assert_eq!(attachment_requests(&env.server).await, 50);
        assert_eq!(mail.images, [image("here@x", PNG)]);
    }
}

#[tokio::test]
async fn fetch_html_stops_asking_for_images_on_a_rate_limit_or_an_outage() {
    for status in [429, 503] {
        let (env, provider) = html_mailbox(many_images()).await;
        mount_attachment(&env.server, "a0", attachment(PNG), 1).await;
        mount_any_attachment(&env.server, ResponseTemplate::new(status)).await;

        let mail = html_of(&provider).await.unwrap().unwrap();

        // The first image, then one attempt for the second.
        assert_eq!(attachment_requests(&env.server).await, 2, "{status}");
        assert_eq!(mail.images, [image("here@x", PNG), image("0@x", PNG)]);
        assert!(mail.complete);
    }
}

#[tokio::test]
async fn fetch_html_requests_at_most_fifty_html_parts() {
    for (count, complete) in [(50, true), (60, false)] {
        let parts = (0..count)
            .map(|i| apart("text/html", &format!("h{i}"), 4))
            .chain([part("text/html", b"end")])
            .collect();
        let (env, provider) = html_mailbox(multipart("multipart/mixed", parts)).await;
        mount_any_attachment(&env.server, attachment(b"<br>")).await;

        let mail = html_of(&provider).await.unwrap().unwrap();

        assert_eq!(attachment_requests(&env.server).await, 50, "{count}");
        assert_eq!(mail.html, format!("{}end", "<br>\n".repeat(50)));
        assert_eq!(mail.complete, complete, "{count}");
    }
}

#[tokio::test]
async fn fetch_html_does_not_wait_to_ask_for_an_image_again() {
    let (env, provider) = html_mailbox(many_images()).await;
    let limited = ResponseTemplate::new(429).insert_header("Retry-After", "20");
    mount_any_attachment(&env.server, limited).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(attachment_requests(&env.server).await, 1);
    assert_eq!(mail.images, [image("here@x", PNG)]);
}

#[tokio::test]
async fn fetch_html_returns_what_it_has_when_the_images_take_too_long() {
    let mut env = env().await;
    let mut short = config(&env.server);
    short.images_timeout = Duration::from_millis(500);
    env.connector = GmailConnector::new(short, env.clock.clone()).unwrap();
    let provider = open(&env).await;
    let payload = multipart(
        "multipart/related",
        vec![
            part(
                "text/html",
                b"<img src=cid:a@x><img src=cid:slow@x><img src=cid:here@x>",
            ),
            with_cid(apart("image/png", "a1", PNG.len()), "a@x"),
            with_cid(apart("image/png", "a2", PNG.len()), "slow@x"),
            // In the message itself: it takes no time.
            with_cid(part("image/png", PNG), "here@x"),
        ],
    );
    let message = json!({"id": "m1", "labelIds": ["INBOX"], "payload": payload});
    mount_message(&env.server, "m1", &message).await;
    mount_attachment(&env.server, "a1", attachment(PNG), 1).await;
    let slow = attachment(PNG).set_delay(Duration::from_secs(4));
    mount_attachment(&env.server, "a2", slow, 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.images, [image("here@x", PNG), image("a@x", PNG)]);
}

#[tokio::test]
async fn fetch_html_reads_apart_a_part_whose_data_is_empty() {
    let mut empty = apart("text/html", "big", 10);
    empty["body"]["data"] = json!("");
    let (env, provider) = html_mailbox(empty).await;
    mount_attachment(&env.server, "big", attachment(b"<p>Big</p>"), 1).await;

    let mail = html_of(&provider).await.unwrap().unwrap();

    assert_eq!(mail.html, "<p>Big</p>");
}

#[tokio::test]
async fn fetch_html_skips_an_html_part_gmail_cannot_give() {
    let answers = [
        ResponseTemplate::new(404),
        json(200, "{}"),
        json(200, "not json"),
        json(200, r#"{"data": "not base64 !"}"#),
    ];
    for response in answers {
        let (env, provider) = html_mailbox(multipart(
            "multipart/mixed",
            vec![
                apart("text/html", "gone", 8),
                part("text/html", b"<p>here</p>"),
            ],
        ))
        .await;
        mount_any_attachment(&env.server, response).await;

        let mail = html_of(&provider).await.unwrap().unwrap();

        assert_eq!(mail.html, "<p>here</p>");
        assert!(!mail.complete);
    }
    // The only one: the mail is there, without HTML.
    let (env, provider) = html_mailbox(apart("text/html", "gone", 8)).await;
    mount_any_attachment(&env.server, ResponseTemplate::new(404)).await;
    assert_eq!(html_of(&provider).await, Ok(None));
}

#[tokio::test]
async fn fetch_html_fails_when_an_html_part_meets_an_outage_or_a_refusal() {
    for status in [503, 401] {
        let (env, provider) = html_mailbox(multipart(
            "multipart/mixed",
            vec![
                apart("text/html", "a1", 8),
                part("text/html", b"<p>here</p>"),
            ],
        ))
        .await;
        mount_any_attachment(&env.server, ResponseTemplate::new(status)).await;

        let err = html_of(&provider).await.unwrap_err();

        let expected = match status {
            401 => matches!(err, MailProviderError::Reconnect { .. }),
            _ => matches!(err, MailProviderError::Unavailable { .. }),
        };
        assert!(expected, "{status}: {err:?}");
    }
}

// --- the files of a mail ----------------------------------------------------

/// `part` as the part `id` of its mail.
fn at_part(mut part: Value, id: &str) -> Value {
    part["partId"] = json!(id);
    part
}

fn file(id: &str, name: Option<&str>, mime: &str, size: u64, in_html: bool) -> ListedAttachment {
    ListedAttachment {
        id: AttachmentId::new(id).unwrap(),
        name: name.map(str::to_owned),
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
    let mail = ProviderMailId::new("m1").unwrap();
    let listed = provider.attachments(&mail).await?;
    assert!(listed.complete);
    Ok(listed.files)
}

async fn content_of(
    provider: &Arc<dyn MailProvider>,
    part: &str,
    max: usize,
) -> Result<AttachmentContent, MailProviderError> {
    let mail = ProviderMailId::new("m1").unwrap();
    let id = AttachmentId::new(part).unwrap();
    provider.attachment(&mail, &id, max).await
}

/// A mail `m1` that is only the file `part`.
async fn file_mailbox(part: Value) -> (Env, Arc<dyn MailProvider>) {
    html_mailbox(named(at_part(part, ""), "a.bin")).await
}

#[tokio::test]
async fn attachments_lists_the_files_and_not_the_text() {
    // As Gmail gives it: an attached mail has its own parts under it.
    let attached = at_part(
        json!({"mimeType": "message/rfc822", "filename": "devis.eml", "headers": [],
            "body": {"size": 512, "attachmentId": "att-mail"},
            "parts": [at_part(named(apart("application/pdf", "in", 7), "inside.pdf"), "2.0")]}),
        "2",
    );
    let (env, provider) = html_mailbox(multipart(
        "multipart/mixed",
        vec![
            at_part(
                multipart(
                    "multipart/alternative",
                    vec![
                        at_part(part("text/plain", b"Hi"), "0.0"),
                        at_part(part("text/html", b"<p>Hi</p>"), "0.1"),
                    ],
                ),
                "0",
            ),
            at_part(
                named(apart("application/pdf", "att-pdf", 184), "facture.pdf"),
                "1",
            ),
            attached,
            at_part(part("text/calendar", b"BEGIN:VCALENDAR"), "3"),
            at_part(
                with_header(
                    part("text/plain", b"notes"),
                    "Content-Disposition",
                    "attachment",
                ),
                "4",
            ),
        ],
    ))
    .await;

    let files = files_of(&provider).await.unwrap();

    assert_eq!(
        files,
        [
            file("1", Some("facture.pdf"), "application/pdf", 184, false),
            file("2", Some("devis.eml"), "message/rfc822", 512, false),
            file("3", None, "text/calendar", 15, false),
            file("4", None, "text/plain", 5, false),
        ]
    );
    // The token and the mail: nothing else is asked for.
    assert_eq!(env.server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn attachments_names_a_mail_that_is_only_a_file_root() {
    let (_env, provider) = file_mailbox(apart("application/zip", "att-zip", 9)).await;

    let files = files_of(&provider).await.unwrap();

    assert_eq!(
        files,
        [file("root", Some("a.bin"), "application/zip", 9, false)]
    );
}

/// A mail of two images with a `Content-ID`, the first referred to by the
/// HTML part `html`.
fn two_images(html: Value) -> Value {
    multipart(
        "multipart/related",
        vec![
            at_part(html, "0"),
            at_part(with_cid(apart("image/png", "a1", 8), "in@x"), "1"),
            at_part(with_cid(apart("image/png", "a2", 8), "out@x"), "2"),
        ],
    )
}

fn images(referred: bool) -> [ListedAttachment; 2] {
    [
        file("1", None, "image/png", 8, referred),
        file("2", None, "image/png", 8, false),
    ]
}

#[tokio::test]
async fn attachments_tells_the_images_the_html_refers_to() {
    let html = b"<img src=cid:in@x>";
    for apart_html in [false, true] {
        let html_part = if apart_html {
            apart("text/html", "big", html.len())
        } else {
            part("text/html", html)
        };
        let (env, provider) = html_mailbox(two_images(html_part)).await;
        mount_attachment(&env.server, "big", attachment(html), u64::from(apart_html)).await;

        let files = files_of(&provider).await.unwrap();

        assert_eq!(files, images(true), "apart: {apart_html}");
    }
}

#[tokio::test]
async fn attachments_refers_to_no_image_when_the_html_cannot_be_read() {
    for status in [404, 503] {
        let (env, provider) = html_mailbox(two_images(apart("text/html", "big", 18))).await;
        mount_any_attachment(&env.server, ResponseTemplate::new(status)).await;

        let files = files_of(&provider).await.unwrap();

        assert_eq!(files, images(false), "{status}");
    }
}

#[tokio::test]
async fn attachments_fails_when_the_html_needs_a_reconnection() {
    let (env, provider) = html_mailbox(two_images(apart("text/html", "big", 18))).await;
    mount_any_attachment(&env.server, ResponseTemplate::new(401)).await;

    let err = files_of(&provider).await.unwrap_err();

    assert!(
        matches!(err, MailProviderError::Reconnect { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_part_given_in_the_message_is_listed_and_read() {
    let (env, provider) = file_mailbox(part("application/pdf", b"%PDF")).await;

    let files = files_of(&provider).await.unwrap();
    let content = content_of(&provider, "root", 4).await.unwrap();

    assert_eq!(
        files,
        [file("root", Some("a.bin"), "application/pdf", 4, false)]
    );
    assert_eq!(content, AttachmentContent::Bytes(b"%PDF".to_vec()));
    assert_eq!(attachment_requests(&env.server).await, 0);
}

#[tokio::test]
async fn attachment_reads_with_the_id_of_a_fresh_read_of_the_mail() {
    let env = env().await;
    let provider = open(&env).await;
    // Gmail gives a new attachment id at each read.
    for id in ["first", "second"] {
        let payload = named(at_part(apart("application/pdf", id, 4), "1"), "a.pdf");
        let message = json!({"id": "m1", "payload": multipart("multipart/mixed", vec![payload])});
        Mock::given(method("GET"))
            .and(path(format!("{LIST_PATH}/m1")))
            .and(query_param("format", "full"))
            .respond_with(json(200, &message.to_string()))
            .up_to_n_times(1)
            .mount(&env.server)
            .await;
    }
    mount_attachment(&env.server, "first", attachment(b"%PDF"), 0).await;
    mount_attachment(&env.server, "second", attachment(b"%PDF"), 1).await;

    files_of(&provider).await.unwrap();
    let content = content_of(&provider, "1", 100).await.unwrap();

    assert_eq!(content, AttachmentContent::Bytes(b"%PDF".to_vec()));
}

#[tokio::test]
async fn attachment_of_a_part_that_is_no_file_of_the_mail_is_gone() {
    let (env, provider) = html_mailbox(at_part(
        multipart(
            "multipart/mixed",
            vec![
                at_part(part("text/plain", b"Hi"), "0"),
                at_part(named(apart("application/pdf", "a1", 4), "a.pdf"), "1"),
            ],
        ),
        "",
    ))
    .await;

    // Unknown, the text of the mail, its container.
    for id in ["2", "0", "root"] {
        let content = content_of(&provider, id, 100).await.unwrap();
        assert_eq!(content, AttachmentContent::Gone, "{id}");
    }
    assert_eq!(attachment_requests(&env.server).await, 0);
}

#[tokio::test]
async fn attachment_past_the_most_bytes_is_too_large() {
    let apart_part = apart("application/pdf", "a1", 1);
    for part in [part("application/pdf", b"%PDF-1"), apart_part] {
        let (env, provider) = file_mailbox(part).await;
        mount_any_attachment(&env.server, attachment(b"%PDF-1")).await;

        let exact = content_of(&provider, "root", 6).await.unwrap();
        let over = content_of(&provider, "root", 5).await.unwrap();

        assert_eq!(exact, AttachmentContent::Bytes(b"%PDF-1".to_vec()));
        assert_eq!(over, AttachmentContent::TooLarge);
    }
}

#[tokio::test]
async fn attachment_stops_reading_past_the_cut() {
    // Past four thirds of `max` as base64 and 64 KiB around it, `max`
    // being 3,000: in one chunk, or in two that are each under the cut.
    const ONE: &[usize] = &[4_000 + 65 * 1024];
    const TWO: &[usize] = &[40_000, 40_000];
    for sent in [ONE, TWO] {
        let env = env().await;
        let provider = endless_attachment(&env, sent).await;

        let read = content_of(&provider, "root", 3_000);
        let content = tokio::time::timeout(Duration::from_secs(5), read).await;

        assert_eq!(
            content.unwrap(),
            Ok(AttachmentContent::TooLarge),
            "{sent:?}"
        );
    }
}

#[tokio::test]
async fn a_large_file_given_apart_at_exactly_the_most_bytes_is_whole() {
    // Its base64 is 800,000 characters: far past `max` and 64 KiB.
    let max = 600_000;
    let bytes = vec![b'a'; max];
    let (env, provider) = file_mailbox(apart("application/pdf", "a1", max)).await;
    mount_any_attachment(&env.server, attachment(&bytes)).await;

    let content = content_of(&provider, "root", max).await.unwrap();

    assert_eq!(content, AttachmentContent::Bytes(bytes));
}

#[tokio::test]
async fn a_part_without_data_nor_attachment_id_is_an_empty_file_or_unreadable() {
    let bare = |size: usize| {
        json!({"mimeType": "application/pdf", "filename": "", "headers": [],
            "body": {"size": size}})
    };
    let (env, provider) = file_mailbox(bare(0)).await;
    let content = content_of(&provider, "root", 100).await;
    assert_eq!(content, Ok(AttachmentContent::Bytes(Vec::new())));
    assert_eq!(attachment_requests(&env.server).await, 0);

    let (_env, provider) = file_mailbox(bare(4)).await;
    let err = content_of(&provider, "root", 100).await.unwrap_err();
    assert!(matches!(err, MailProviderError::Failed { .. }), "{err:?}");
}

#[tokio::test]
async fn attachment_may_take_longer_than_another_call() {
    let env = env().await;
    mount_token(&env.server).await;
    let mut short = config(&env.server);
    short.timeout = Duration::from_secs(2);
    let connector = GmailConnector::new(short, env.clock.clone()).unwrap();
    let provider = connector
        .open(
            AccountId::new(1),
            credentials(),
            Arc::new(RecordingSink::new()),
        )
        .await
        .unwrap();
    let payload = named(at_part(apart("application/pdf", "a1", 4), ""), "a.pdf");
    mount_message(&env.server, "m1", &json!({"id": "m1", "payload": payload})).await;
    let slow = attachment(b"%PDF").set_delay(Duration::from_secs(3));
    mount_attachment(&env.server, "a1", slow, 1).await;

    let content = content_of(&provider, "root", 100).await;

    assert_eq!(content, Ok(AttachmentContent::Bytes(b"%PDF".to_vec())));
}

#[tokio::test]
async fn the_files_of_a_missing_mail_are_not_found() {
    let env = env().await;
    let provider = open(&env).await;
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/m1")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&env.server)
        .await;

    assert_eq!(files_of(&provider).await, Err(MailProviderError::NotFound));
    let content = content_of(&provider, "1", 100).await;
    assert_eq!(content, Err(MailProviderError::NotFound));
    // No call for an id that is none of Gmail's.
    let other = ProviderMailId::new("../labels").unwrap();
    let files = provider.attachments(&other).await;
    assert_eq!(files, Err(MailProviderError::NotFound));
    assert_eq!(calls(&env.server, LABELS_PATH).await, 0);
}

#[tokio::test]
async fn attachment_is_asked_for_again_after_a_rate_limit() {
    let (env, provider) = file_mailbox(apart("application/pdf", "a1", 4)).await;
    Mock::given(method("GET"))
        .and(path(format!("{LIST_PATH}/m1/attachments/a1")))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .expect(1)
        .mount(&env.server)
        .await;
    mount_attachment(&env.server, "a1", attachment(b"%PDF"), 1).await;

    let content = content_of(&provider, "root", 100).await;

    assert_eq!(content, Ok(AttachmentContent::Bytes(b"%PDF".to_vec())));
}

#[tokio::test]
async fn attachment_gmail_no_longer_has_is_gone() {
    let (env, provider) = file_mailbox(apart("application/pdf", "a1", 4)).await;
    mount_attachment(&env.server, "a1", ResponseTemplate::new(404), 1).await;

    let content = content_of(&provider, "root", 100).await;

    assert_eq!(content, Ok(AttachmentContent::Gone));
}
