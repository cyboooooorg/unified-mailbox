//! The writes on one mail: its tag, its lock, its read state and its
//! folder.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use domain::{AccountId, FolderPath, Location, Move, ProviderMailId, TagKey};
use ports::{MailConnector, MailProvider, MailProviderError};
use serde_json::{Value, json as value};
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const LOCK: &str = "Mailbot: Verrouillé";

fn unreadable() -> MailProviderError {
    MailProviderError::Failed {
        detail: "outlook_response_unreadable".into(),
    }
}

/// A mailbox that must never receive a `DELETE`.
async fn mailbox() -> (Env, Arc<dyn MailProvider>) {
    let env = env().await;
    mount_token(&env.server).await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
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

fn tag(name: &str) -> TagKey {
    TagKey::derive(name, &|_| false)
}

fn mail_path(mail: &str) -> String {
    format!("/v1.0/me/messages/{mail}")
}

/// `mail` answers `body` to the read of its categories.
async fn mount_read(env: &Env, mail: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(mail_path(mail)))
        .and(query_param("$select", "categories"))
        .respond_with(json(200, &body.to_string()))
        .mount(&env.server)
        .await;
}

async fn mount_patch(env: &Env, mail: &str) {
    Mock::given(method("PATCH"))
        .and(path(mail_path(mail)))
        .respond_with(json(200, "{}"))
        .mount(&env.server)
        .await;
}

/// The mail `m1` carrying `categories`, ready to be written.
async fn mail_with(categories: &[&str]) -> (Env, Arc<dyn MailProvider>) {
    let (env, provider) = mailbox().await;
    mount_read(&env, "m1", value!({"id": "m1", "categories": categories})).await;
    mount_patch(&env, "m1").await;
    (env, provider)
}

/// The bodies of the PATCH requests, in order.
async fn patches(env: &Env) -> Vec<Value> {
    env.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "PATCH")
        .map(|r| r.body_json().unwrap())
        .collect()
}

fn categories(names: &[&str]) -> Value {
    value!({ "categories": names })
}

#[tokio::test]
async fn set_tag_replaces_only_the_tool_tag() {
    let (env, provider) = mail_with(&["Red", LOCK, "Mailbot: old"]).await;

    provider
        .set_tag(&id("m1"), Some(&tag("personal")))
        .await
        .unwrap();

    assert_eq!(
        patches(&env).await,
        [categories(&["Red", LOCK, "Mailbot: personal"])]
    );
}

#[tokio::test]
async fn set_tag_rewrites_another_case_or_a_double() {
    for held in [
        &["mailbot: Personal", "Red", "Blue"][..],
        &["Mailbot: personal", "Red", "Mailbot: personal", "Blue"],
        &["Mailbot: old", "Red", "MAILBOT: older", "Blue"],
    ] {
        let (env, provider) = mail_with(held).await;

        provider
            .set_tag(&id("m1"), Some(&tag("personal")))
            .await
            .unwrap();

        let written = patches(&env).await;
        assert_eq!(written.len(), 1, "{held:?}");
        let names = written[0]["categories"].as_array().unwrap();
        let own: Vec<&Value> = names
            .iter()
            .filter(|n| **n != "Red" && **n != "Blue")
            .collect();
        assert_eq!(own, ["Mailbot: personal"], "{held:?}");
        let users: Vec<&Value> = names
            .iter()
            .filter(|n| **n == "Red" || **n == "Blue")
            .collect();
        assert_eq!(users, ["Red", "Blue"], "{held:?}");
    }
}

#[tokio::test]
async fn set_tag_none_removes_the_tag() {
    let (env, provider) = mail_with(&["Red", "mailbot: old", LOCK, "Mailbot: "]).await;

    provider.set_tag(&id("m1"), None).await.unwrap();

    assert_eq!(
        patches(&env).await,
        [categories(&["Red", LOCK, "Mailbot: "])]
    );
}

#[tokio::test]
async fn set_tag_already_there_sends_no_patch() {
    for (held, wanted) in [
        (&["Red", "Mailbot: personal"][..], Some(tag("personal"))),
        (&["Mailbot: personal", LOCK, "Red"], Some(tag("personal"))),
        (&["Red", LOCK], None),
        (&[], None),
    ] {
        let (env, provider) = mail_with(held).await;

        provider.set_tag(&id("m1"), wanted.as_ref()).await.unwrap();

        assert!(patches(&env).await.is_empty(), "{held:?}");
        assert_eq!(calls(&env.server, &mail_path("m1")).await, 1);
    }
}

#[tokio::test]
async fn set_locked_adds_and_removes_the_lock() {
    for (held, locked, written) in [
        (
            &["Red", "Mailbot: news"][..],
            true,
            &["Red", "Mailbot: news", LOCK][..],
        ),
        (
            &[LOCK, "Red", "Mailbot: news"],
            false,
            &["Red", "Mailbot: news"],
        ),
        (&["mailbot: VERROUILLÉ", "Red"], true, &["Red", LOCK]),
        (&[LOCK, "Red", LOCK], true, &[LOCK, "Red"]),
        (&["mailbot: verrouillé", "Red"], false, &["Red"]),
    ] {
        let (env, provider) = mail_with(held).await;

        assert_eq!(
            provider.set_locked(&id("m1"), locked).await,
            Ok(ports::LockWritten::Yes)
        );

        assert_eq!(patches(&env).await, [categories(written)], "{held:?}");
    }
}

#[tokio::test]
async fn set_locked_already_there_sends_no_patch() {
    for (held, locked) in [(&[LOCK, "Red"][..], true), (&["Red"], false)] {
        let (env, provider) = mail_with(held).await;

        assert_eq!(
            provider.set_locked(&id("m1"), locked).await,
            Ok(ports::LockWritten::Yes)
        );

        assert!(patches(&env).await.is_empty(), "{held:?}");
    }
}

#[tokio::test]
async fn set_read_patches_is_read() {
    let (env, provider) = mailbox().await;
    mount_patch(&env, "m1").await;

    provider.set_read(&id("m1"), true).await.unwrap();
    provider.set_read(&id("m1"), false).await.unwrap();

    assert_eq!(
        patches(&env).await,
        [value!({"isRead": true}), value!({"isRead": false})]
    );
    assert_eq!(calls(&env.server, &mail_path("m1")).await, 2);
}

#[tokio::test]
async fn set_tag_many_writes_each_mail() {
    let (env, provider) = mailbox().await;
    for mail in ["m1", "m2"] {
        mount_read(&env, mail, value!({"id": mail, "categories": []})).await;
        mount_patch(&env, mail).await;
    }

    provider
        .set_tag_many(&[id("m1"), id("m2")], &tag("news"))
        .await
        .unwrap();

    for mail in ["m1", "m2"] {
        assert_eq!(calls(&env.server, &mail_path(mail)).await, 2, "{mail}");
    }
    assert_eq!(
        patches(&env).await,
        [
            categories(&["Mailbot: news"]),
            categories(&["Mailbot: news"])
        ]
    );
}

#[tokio::test]
async fn set_tag_many_without_ids_sends_nothing() {
    let (env, provider) = mailbox().await;

    provider.set_tag_many(&[], &tag("news")).await.unwrap();

    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_write_on_a_missing_mail_is_not_found() {
    let (env, provider) = mailbox().await;
    for verb in ["GET", "PATCH"] {
        Mock::given(method(verb))
            .and(path(mail_path("gone")))
            .respond_with(json(404, r#"{"error": {"code": "ErrorItemNotFound"}}"#))
            .mount(&env.server)
            .await;
    }
    let gone = id("gone");

    let tagged = provider.set_tag(&gone, Some(&tag("news"))).await;
    let locked = provider.set_locked(&gone, true).await;
    let read = provider.set_read(&gone, true).await;

    for outcome in [tagged, locked.map(|_| ()), read] {
        assert_eq!(outcome.err(), Some(MailProviderError::NotFound));
    }
}

/// Without the list of what the mail holds, a PATCH would erase the
/// user's categories.
#[tokio::test]
async fn unreadable_categories_send_no_patch() {
    for body in [
        value!({"id": "m1"}),
        value!({"id": "m1", "categories": null}),
        value!({"id": "m1", "categories": ["Red", 3]}),
    ] {
        let (env, provider) = mailbox().await;
        mount_read(&env, "m1", body.clone()).await;
        mount_patch(&env, "m1").await;

        let outcome = provider.set_locked(&id("m1"), true).await;

        assert_eq!(
            outcome.err(),
            Some(MailProviderError::Failed {
                detail: "outlook_response_unreadable".into()
            }),
            "{body}"
        );
        assert!(patches(&env).await.is_empty(), "{body}");
    }
}

#[tokio::test]
async fn a_patch_is_sent_again_after_a_503() {
    let (env, provider) = mailbox().await;
    Mock::given(method("PATCH"))
        .and(path(mail_path("m1")))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    mount_patch(&env, "m1").await;

    provider.set_read(&id("m1"), true).await.unwrap();

    assert_eq!(calls(&env.server, &mail_path("m1")).await, 2);
}

const ROOT: &str = "msgfolderroot";

fn move_path(mail: &str) -> String {
    format!("/v1.0/me/messages/{mail}/move")
}

fn children_path(parent: &str) -> String {
    format!("/v1.0/me/mailFolders/{parent}/childFolders")
}

fn folder(id: &str, name: &str, children: u32) -> Value {
    value!({"id": id, "displayName": name, "childFolderCount": children})
}

fn to_folder(path: &str) -> Move {
    Move::Folder(FolderPath::parse(path).unwrap())
}

fn path_of(path: &str) -> FolderPath {
    FolderPath::parse(path).unwrap()
}

fn in_folder(path: &str) -> Location {
    Location::Folder(path_of(path))
}

async fn mount_children(env: &Env, parent: &str, folders: &[Value]) {
    Mock::given(method("GET"))
        .and(path(children_path(parent)))
        .respond_with(json(200, &value!({ "value": folders }).to_string()))
        .mount(&env.server)
        .await;
}

/// The well-known folder `name` has the id `id-<name>`.
async fn mount_well_known(env: &Env, name: &str) {
    let body = value!({ "id": format!("id-{name}") }).to_string();
    Mock::given(method("GET"))
        .and(path(format!("/v1.0/me/mailFolders/{name}")))
        .respond_with(json(200, &body))
        .mount(&env.server)
        .await;
}

/// The move of `mail` answers the id `moved`.
async fn mount_move(env: &Env, mail: &str) {
    Mock::given(method("POST"))
        .and(path(move_path(mail)))
        .respond_with(json(201, r#"{"id": "moved"}"#))
        .mount(&env.server)
        .await;
}

/// The folder `name` created under `parent` gets the id `id`.
async fn mount_create(env: &Env, parent: &str, name: &str, id: &str) {
    Mock::given(method("POST"))
        .and(path(children_path(parent)))
        .and(body_json(value!({ "displayName": name })))
        .respond_with(json(201, &value!({ "id": id }).to_string()))
        .mount(&env.server)
        .await;
}

/// The path and body of each POST to Graph, in order.
async fn posts(env: &Env) -> Vec<(String, Value)> {
    env.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() != TOKEN_PATH)
        .map(|r| (r.url.path().to_owned(), r.body_json().unwrap()))
        .collect()
}

fn moved_to(mail: &str, destination: &str) -> (String, Value) {
    (move_path(mail), value!({ "destinationId": destination }))
}

fn created(parent: &str, name: &str) -> (String, Value) {
    (children_path(parent), value!({ "displayName": name }))
}

fn rejected(detail: &str) -> Option<MailProviderError> {
    Some(MailProviderError::Rejected {
        detail: detail.into(),
    })
}

#[tokio::test]
async fn moves_use_the_well_known_names() {
    for (to, name) in [
        (Move::Inbox, "inbox"),
        (Move::Archive, "archive"),
        (Move::Junk, "junkemail"),
        (Move::Trash, "deleteditems"),
    ] {
        let (env, provider) = mailbox().await;
        mount_move(&env, "m1").await;

        let new = provider.move_to(&id("m1"), &Location::Sent, &to).await;

        assert_eq!(new, Ok(id("moved")), "{name}");
        assert_eq!(posts(&env).await, [moved_to("m1", name)]);
        // Nothing is read first: the token and the move.
        assert_eq!(env.server.received_requests().await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn a_move_to_the_same_place_sends_nothing() {
    for (from, to) in [
        (Location::Inbox, Move::Inbox),
        (Location::Archive, Move::Archive),
        (Location::Junk, Move::Junk),
        (Location::Trash, Move::Trash),
        (in_folder("A/B"), to_folder("A/B")),
        (in_folder("Été/B"), to_folder("été/b")),
    ] {
        let (env, provider) = mailbox().await;

        let new = provider.move_to(&id("m1"), &from, &to).await;

        assert_eq!(new, Ok(id("m1")), "{from:?}");
        assert!(env.server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_move_to_a_folder_uses_its_id() {
    for (to, folder_id) in [
        ("Projets", "f1"),
        ("PROJETS/été", "f2"),
        ("projets/2025\u{2215}2026", "f3"),
    ] {
        let (env, provider) = mailbox().await;
        mount_children(&env, ROOT, &[folder("f1", " Projets ", 2)]).await;
        let below = [folder("f2", "Été", 0), folder("f3", "2025/2026", 0)];
        mount_children(&env, "f1", &below).await;
        mount_move(&env, "m1").await;

        let new = provider
            .move_to(&id("m1"), &Location::Inbox, &to_folder(to))
            .await;

        assert_eq!(new, Ok(id("moved")), "{to}");
        assert_eq!(posts(&env).await, [moved_to("m1", folder_id)], "{to}");
    }
}

#[tokio::test]
async fn folders_sharing_a_path_give_the_first_listed() {
    let (env, provider) = mailbox().await;
    let root = [folder("a1", "A", 1), folder("a2", "a", 1)];
    mount_children(&env, ROOT, &root).await;
    mount_children(&env, "a1", &[folder("b1", "B", 0)]).await;
    mount_children(&env, "a2", &[folder("b2", "b", 0)]).await;
    mount_move(&env, "m1").await;

    for to in ["a", "A/B"] {
        provider
            .move_to(&id("m1"), &Location::Inbox, &to_folder(to))
            .await
            .unwrap();
    }

    assert_eq!(
        posts(&env).await,
        [moved_to("m1", "a1"), moved_to("m1", "b1")]
    );
}

#[tokio::test]
async fn missing_levels_are_created() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[folder("a", "A", 0)]).await;
    mount_create(&env, "a", "B", "b").await;
    mount_create(&env, "b", "C", "c").await;
    mount_move(&env, "m1").await;
    mount_move(&env, "m2").await;

    for mail in ["m1", "m2"] {
        provider
            .move_to(&id(mail), &Location::Inbox, &to_folder("a/B/C"))
            .await
            .unwrap();
    }

    assert_eq!(
        posts(&env).await,
        [
            created("a", "B"),
            created("b", "C"),
            moved_to("m1", "c"),
            moved_to("m2", "c"),
        ]
    );
}

#[tokio::test]
async fn a_missing_folder_is_created_under_the_root() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[]).await;
    mount_create(&env, ROOT, "2025\u{2215}2026", "f1").await;
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("2025\u{2215}2026"))
        .await
        .unwrap();

    assert_eq!(
        posts(&env).await,
        [created(ROOT, "2025\u{2215}2026"), moved_to("m1", "f1")]
    );
}

#[tokio::test]
async fn a_level_under_the_inbox_is_created_in_it() {
    let (env, provider) = mailbox().await;
    mount_well_known(&env, "inbox").await;
    mount_children(&env, ROOT, &[folder("id-inbox", "Inbox", 0)]).await;
    mount_create(&env, "id-inbox", "New", "n").await;
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &Location::Archive, &to_folder("inbox/New"))
        .await
        .unwrap();

    assert_eq!(
        posts(&env).await,
        [created("id-inbox", "New"), moved_to("m1", "n")]
    );
}

#[tokio::test]
async fn two_moves_at_once_create_a_folder_once() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[]).await;
    Mock::given(method("POST"))
        .and(path(children_path(ROOT)))
        .respond_with(json(201, r#"{"id": "a"}"#).set_delay(Duration::from_millis(100)))
        .expect(1)
        .mount(&env.server)
        .await;
    mount_move(&env, "m1").await;
    mount_move(&env, "m2").await;
    let (m1, m2, to) = (id("m1"), id("m2"), to_folder("A"));

    let (first, second) = tokio::join!(
        provider.move_to(&m1, &Location::Inbox, &to),
        provider.move_to(&m2, &Location::Inbox, &to),
    );

    assert_eq!((first, second), (Ok(id("moved")), Ok(id("moved"))));
}

#[tokio::test]
async fn a_folder_created_meanwhile_is_found() {
    let (env, provider) = mailbox().await;
    Mock::given(method("GET"))
        .and(path(children_path(ROOT)))
        .respond_with(json(200, r#"{"value": []}"#))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    mount_children(&env, ROOT, &[folder("f1", "A", 0)]).await;
    Mock::given(method("POST"))
        .and(path(children_path(ROOT)))
        .respond_with(json(409, r#"{"error": {"code": "ErrorFolderExists"}}"#))
        .mount(&env.server)
        .await;
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
        .await
        .unwrap();

    assert_eq!(
        posts(&env).await,
        [created(ROOT, "A"), moved_to("m1", "f1")]
    );
}

#[tokio::test]
async fn a_conflict_without_the_folder_is_refused() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[]).await;
    Mock::given(method("POST"))
        .and(path(children_path(ROOT)))
        .respond_with(json(409, r#"{"error": {"code": "ErrorFolderExists"}}"#))
        .mount(&env.server)
        .await;

    let moved = provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
        .await;

    assert_eq!(moved.err(), rejected("outlook_http_409_ErrorFolderExists"));
    assert_eq!(posts(&env).await, [created(ROOT, "A")]);
}

/// A mail there would leave the mailbox, and be taken for gone.
#[tokio::test]
async fn an_excluded_folder_is_no_destination() {
    for to in ["Drafts", "drafts/Old", "Drafts/New"] {
        let (env, provider) = mailbox().await;
        mount_well_known(&env, "drafts").await;
        mount_children(&env, ROOT, &[folder("id-drafts", "Drafts", 1)]).await;
        mount_children(&env, "id-drafts", &[folder("old", "Old", 0)]).await;

        let moved = provider
            .move_to(&id("m1"), &Location::Inbox, &to_folder(to))
            .await;

        assert_eq!(moved.err(), rejected("outlook_folder_reserved"), "{to}");
        assert!(posts(&env).await.is_empty(), "{to}");
    }
}

/// `fetch` would report such a place as something else than the folder.
#[tokio::test]
async fn a_path_naming_a_well_known_folder_is_refused() {
    for name in ["inbox", "archive", "junkemail", "deleteditems", "sentitems"] {
        let (env, provider) = mailbox().await;
        mount_well_known(&env, name).await;
        let own = format!("id-{name}");
        mount_children(&env, ROOT, &[folder(&own, "Special", 0)]).await;
        mount_move(&env, "m1").await;

        let moved = provider
            .move_to(&id("m1"), &in_folder("A"), &to_folder("Special"))
            .await;

        assert_eq!(moved.err(), rejected("outlook_folder_reserved"), "{name}");
        assert!(posts(&env).await.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn junk_trash_and_sent_hold_no_destination() {
    for name in ["junkemail", "deleteditems", "sentitems"] {
        let (env, provider) = mailbox().await;
        mount_well_known(&env, name).await;
        let own = format!("id-{name}");
        mount_children(&env, ROOT, &[folder(&own, "Special", 1)]).await;
        mount_children(&env, &own, &[folder("old", "Old", 0)]).await;
        mount_move(&env, "m1").await;

        for to in ["Special/Old", "Special/New", "Special/Old/New"] {
            let moved = provider
                .move_to(&id("m1"), &Location::Inbox, &to_folder(to))
                .await;

            assert_eq!(
                moved.err(),
                rejected("outlook_folder_reserved"),
                "{name} {to}"
            );
        }
        assert!(posts(&env).await.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn a_subfolder_of_the_inbox_or_archive_is_a_destination() {
    for name in ["inbox", "archive"] {
        let (env, provider) = mailbox().await;
        mount_well_known(&env, name).await;
        let own = format!("id-{name}");
        mount_children(&env, ROOT, &[folder(&own, "Special", 1)]).await;
        mount_children(&env, &own, &[folder("old", "Old", 0)]).await;
        mount_move(&env, "m1").await;

        provider
            .move_to(&id("m1"), &Location::Inbox, &to_folder("Special/Old"))
            .await
            .unwrap();

        assert_eq!(posts(&env).await, [moved_to("m1", "old")], "{name}");
    }
}

#[tokio::test]
async fn a_move_between_two_folders_is_sent() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[folder("a", "A", 0), folder("b", "B", 0)]).await;
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &in_folder("A"), &to_folder("B"))
        .await
        .unwrap();

    assert_eq!(posts(&env).await, [moved_to("m1", "b")]);
}

#[tokio::test]
async fn a_path_of_ten_levels_is_accepted() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[]).await;
    let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
    let mut parent = ROOT.to_owned();
    for name in names {
        let created = format!("id-{name}");
        mount_create(&env, &parent, name, &created).await;
        parent = created;
    }
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder(&names.join("/")))
        .await
        .unwrap();

    assert_eq!(posts(&env).await.last(), Some(&moved_to("m1", "id-j")));
}

/// The root answers empty once, then `later`; a creation there answers
/// `status` with `code`.
async fn root_appears_after(env: &Env, later: &[Value], status: u16, code: &str) {
    Mock::given(method("GET"))
        .and(path(children_path(ROOT)))
        .respond_with(json(200, r#"{"value": []}"#))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    mount_children(env, ROOT, later).await;
    let body = value!({"error": {"code": code}}).to_string();
    Mock::given(method("POST"))
        .and(path(children_path(ROOT)))
        .respond_with(json(status, &body))
        .mount(&env.server)
        .await;
}

#[tokio::test]
async fn only_a_conflict_reloads_after_a_refused_creation() {
    let (env, provider) = mailbox().await;
    let later = [folder("a", "A", 0)];
    root_appears_after(&env, &later, 400, "ErrorInvalidRequest").await;
    mount_move(&env, "m1").await;

    let moved = provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
        .await;

    assert_eq!(
        moved.err(),
        rejected("outlook_http_400_ErrorInvalidRequest")
    );
    assert_eq!(posts(&env).await, [created(ROOT, "A")]);
}

#[tokio::test]
async fn the_levels_below_a_conflict_use_the_reloaded_map() {
    let (env, provider) = mailbox().await;
    let later = [folder("a", "A", 1)];
    root_appears_after(&env, &later, 409, "ErrorFolderExists").await;
    mount_children(&env, "a", &[folder("b", "B", 0)]).await;
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A/B"))
        .await
        .unwrap();

    assert_eq!(posts(&env).await, [created(ROOT, "A"), moved_to("m1", "b")]);
}

#[tokio::test]
async fn an_empty_created_folder_id_is_unreadable() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[]).await;
    mount_create(&env, ROOT, "A", "").await;
    mount_move(&env, "m1").await;

    let moved = provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
        .await;

    assert_eq!(moved.err(), Some(unreadable()));
    assert_eq!(posts(&env).await, [created(ROOT, "A")]);
}

/// What Graph answers when the destination is no folder any more.
const MISSING_DESTINATION: [(u16, &str); 3] = [
    (404, "ErrorFolderNotFound"),
    (404, "ErrorToFolderNotFound"),
    (400, "ErrorInvalidIdMalformed"),
];

/// Refuses every move of `m1`, or the first `times`.
async fn refuse_moves(env: &Env, status: u16, code: &str, times: u64) {
    let body = value!({"error": {"code": code}}).to_string();
    Mock::given(method("POST"))
        .and(path(move_path("m1")))
        .respond_with(json(status, &body))
        .up_to_n_times(times)
        .mount(&env.server)
        .await;
}

/// The root lists `first` once, then `later`.
async fn root_changes(env: &Env, first: &[Value], later: &[Value]) {
    Mock::given(method("GET"))
        .and(path(children_path(ROOT)))
        .respond_with(json(200, &value!({ "value": first }).to_string()))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    mount_children(env, ROOT, later).await;
}

#[tokio::test]
async fn a_folder_gone_is_looked_up_again_and_the_move_retried() {
    for (status, code) in MISSING_DESTINATION {
        let (env, provider) = mailbox().await;
        root_changes(&env, &[folder("old", "A", 0)], &[folder("new", "A", 0)]).await;
        refuse_moves(&env, status, code, 1).await;
        mount_move(&env, "m1").await;

        let new = provider
            .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
            .await;

        assert_eq!(new, Ok(id("moved")), "{code}");
        assert_eq!(
            posts(&env).await,
            [moved_to("m1", "old"), moved_to("m1", "new")],
            "{code}"
        );
    }
}

#[tokio::test]
async fn a_mail_goes_back_from_the_trash_to_its_folder() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[folder("a", "A", 0)]).await;
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &Location::Trash, &to_folder("A"))
        .await
        .unwrap();

    assert_eq!(posts(&env).await, [moved_to("m1", "a")]);
}

#[tokio::test]
async fn a_folder_deleted_is_created_again() {
    let (env, provider) = mailbox().await;
    root_changes(&env, &[folder("old", "A", 0)], &[]).await;
    refuse_moves(&env, 404, "ErrorToFolderNotFound", 1).await;
    mount_create(&env, ROOT, "A", "new").await;
    mount_move(&env, "m1").await;

    provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
        .await
        .unwrap();

    assert_eq!(
        posts(&env).await,
        [
            moved_to("m1", "old"),
            created(ROOT, "A"),
            moved_to("m1", "new")
        ]
    );
}

#[tokio::test]
async fn a_move_to_a_folder_is_retried_once() {
    for (status, code) in MISSING_DESTINATION {
        let (env, provider) = mailbox().await;
        mount_children(&env, ROOT, &[folder("a", "A", 0)]).await;
        refuse_moves(&env, status, code, u64::MAX).await;

        let moved = provider
            .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
            .await;

        let expected = format!("outlook_http_{status}_{code}");
        assert_eq!(moved.err(), rejected(&expected));
        assert_eq!(calls(&env.server, &move_path("m1")).await, 2, "{code}");
        assert_eq!(calls(&env.server, &children_path(ROOT)).await, 2, "{code}");
    }
}

#[tokio::test]
async fn other_move_failures_are_not_retried() {
    for (status, code, expected) in [
        (404, "ErrorItemNotFound", Some(MailProviderError::NotFound)),
        (
            400,
            "ErrorInvalidRequest",
            rejected("outlook_http_400_ErrorInvalidRequest"),
        ),
    ] {
        let (env, provider) = mailbox().await;
        mount_children(&env, ROOT, &[folder("a", "A", 0)]).await;
        refuse_moves(&env, status, code, u64::MAX).await;

        let moved = provider
            .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
            .await;

        assert_eq!(moved.err(), expected);
        assert_eq!(calls(&env.server, &move_path("m1")).await, 1, "{code}");
    }
}

/// The category PATCH of `m1` answers `status`, the first `times`.
async fn refuse_patches(env: &Env, status: u16, times: u64) {
    Mock::given(method("PATCH"))
        .and(path(mail_path("m1")))
        .respond_with(ResponseTemplate::new(status))
        .up_to_n_times(times)
        .mount(&env.server)
        .await;
}

#[tokio::test]
async fn a_category_patch_is_written_from_a_new_reading() {
    for status in [429, 503] {
        let (env, provider) = mailbox().await;
        Mock::given(method("GET"))
            .and(path(mail_path("m1")))
            .respond_with(json(200, r#"{"categories": ["Red"]}"#))
            .up_to_n_times(1)
            .mount(&env.server)
            .await;
        mount_read(&env, "m1", value!({"categories": ["Red", "Blue"]})).await;
        refuse_patches(&env, status, 1).await;
        mount_patch(&env, "m1").await;

        assert_eq!(
            provider.set_locked(&id("m1"), true).await,
            Ok(ports::LockWritten::Yes)
        );

        assert_eq!(
            patches(&env).await,
            [
                categories(&["Red", LOCK]),
                categories(&["Red", "Blue", LOCK])
            ],
            "{status}"
        );
    }
}

/// Three readings and three writes at most, not three of each per try.
#[tokio::test]
async fn a_category_write_makes_three_attempts_in_all() {
    for (failing, requests) in [("PATCH", 6), ("GET", 3)] {
        let (env, provider) = mailbox().await;
        if failing == "PATCH" {
            mount_read(&env, "m1", value!({"categories": []})).await;
            refuse_patches(&env, 503, u64::MAX).await;
        } else {
            Mock::given(method("GET"))
                .and(path(mail_path("m1")))
                .respond_with(ResponseTemplate::new(503))
                .mount(&env.server)
                .await;
        }

        let outcome = provider.set_locked(&id("m1"), true).await;

        assert_eq!(
            outcome.err(),
            Some(MailProviderError::Unavailable {
                detail: "outlook_http_503".into(),
                retry_at: None,
            })
        );
        assert_eq!(calls(&env.server, &mail_path("m1")).await, requests);
    }
}

#[tokio::test]
async fn a_path_below_the_depth_read_is_refused() {
    let (env, provider) = mailbox().await;

    let moved = provider
        .move_to(
            &id("m1"),
            &Location::Inbox,
            &to_folder("a/b/c/d/e/f/g/h/i/j/k"),
        )
        .await;

    assert_eq!(moved.err(), rejected("outlook_folder_too_deep"));
    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_vanished_parent_is_not_a_missing_mail() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[folder("a", "A", 0)]).await;
    Mock::given(method("POST"))
        .and(path(children_path("a")))
        .respond_with(json(404, r#"{"error": {"code": "ErrorItemNotFound"}}"#))
        .mount(&env.server)
        .await;

    let moved = provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A/B"))
        .await;

    assert_eq!(moved.err(), rejected("outlook_folder_unknown"));
}

#[tokio::test]
async fn a_created_folder_without_an_id_is_unreadable() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[]).await;
    Mock::given(method("POST"))
        .and(path(children_path(ROOT)))
        .respond_with(json(201, "{}"))
        .mount(&env.server)
        .await;

    let moved = provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
        .await;

    assert_eq!(moved.err(), Some(unreadable()));
}

#[tokio::test]
async fn a_folder_creation_is_not_replayed_on_503() {
    let (env, provider) = mailbox().await;
    mount_children(&env, ROOT, &[]).await;
    Mock::given(method("POST"))
        .and(path(children_path(ROOT)))
        .respond_with(ResponseTemplate::new(503))
        .mount(&env.server)
        .await;

    let moved = provider
        .move_to(&id("m1"), &Location::Inbox, &to_folder("A"))
        .await;

    assert_eq!(
        moved.err(),
        Some(MailProviderError::Unavailable {
            detail: "outlook_http_503".into(),
            retry_at: None,
        })
    );
    assert_eq!(calls(&env.server, &children_path(ROOT)).await, 2);
    assert_eq!(posts(&env).await.len(), 1);
}

#[tokio::test]
async fn a_move_is_not_replayed_on_503() {
    let (env, provider) = mailbox().await;
    Mock::given(method("POST"))
        .and(path(move_path("m1")))
        .respond_with(ResponseTemplate::new(503))
        .mount(&env.server)
        .await;

    let moved = provider
        .move_to(&id("m1"), &Location::Inbox, &Move::Archive)
        .await;

    assert_eq!(
        moved.err(),
        Some(MailProviderError::Unavailable {
            detail: "outlook_http_503".into(),
            retry_at: None,
        })
    );
    assert_eq!(calls(&env.server, &move_path("m1")).await, 1);
}

#[tokio::test]
async fn a_missing_destination_is_not_a_missing_mail() {
    for (code, expected) in [
        (
            "ErrorFolderNotFound",
            rejected("outlook_http_404_ErrorFolderNotFound"),
        ),
        ("ErrorItemNotFound", Some(MailProviderError::NotFound)),
    ] {
        let (env, provider) = mailbox().await;
        let body = value!({"error": {"code": code}}).to_string();
        Mock::given(method("POST"))
            .and(path(move_path("m1")))
            .respond_with(json(404, &body))
            .mount(&env.server)
            .await;

        let moved = provider
            .move_to(&id("m1"), &Location::Inbox, &Move::Archive)
            .await;

        assert_eq!(moved.err(), expected, "{code}");
    }
}

#[tokio::test]
async fn a_move_answer_without_an_id_is_unreadable() {
    for body in ["", "{}", r#"{"id": ""}"#, r#"{"id": 3}"#] {
        let (env, provider) = mailbox().await;
        Mock::given(method("POST"))
            .and(path(move_path("m1")))
            .respond_with(json(201, body))
            .mount(&env.server)
            .await;

        let moved = provider
            .move_to(&id("m1"), &Location::Inbox, &Move::Archive)
            .await;

        assert_eq!(moved.err(), Some(unreadable()), "{body}");
    }
}

#[tokio::test]
async fn nothing_is_ever_deleted() {
    let (env, provider) = mail_with(&["Red"]).await;
    mount_children(&env, ROOT, &[]).await;
    mount_create(&env, ROOT, "A", "a").await;
    mount_move(&env, "m1").await;

    provider
        .set_tag(&id("m1"), Some(&tag("news")))
        .await
        .unwrap();
    provider.set_tag(&id("m1"), None).await.unwrap();
    assert_eq!(
        provider.set_locked(&id("m1"), true).await,
        Ok(ports::LockWritten::Yes)
    );
    provider.set_read(&id("m1"), true).await.unwrap();
    provider
        .set_tag_many(&[id("m1")], &tag("news"))
        .await
        .unwrap();
    for to in [
        Move::Inbox,
        Move::Archive,
        Move::Junk,
        Move::Trash,
        to_folder("A"),
    ] {
        provider
            .move_to(&id("m1"), &Location::Sent, &to)
            .await
            .unwrap();
    }

    let requests = env.server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.method.as_str() != "DELETE"));
}
