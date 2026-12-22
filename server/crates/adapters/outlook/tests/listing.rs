//! The listings: `list`, `inventory`, `tagged`, `locked_ids`, and the
//! writes, not there yet.

mod common;

use std::collections::HashSet;
use std::sync::Arc;

use common::*;
use domain::{
    AccountId, Inventoried, InventoryComplete, Location, MessageKey, Move, ProviderMailId, TagKey,
};
use ports::{ListScope, Listed, Listing, MailConnector, MailProvider, MailProviderError};
use serde_json::{Value, json as value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockBuilder};

const MESSAGES_PATH: &str = "/v1.0/me/messages";
const ROOT_PATH: &str = "/v1.0/me/mailFolders/msgfolderroot/childFolders";
const LIST_SELECT: &str = "id,isRead,internetMessageId";
const INVENTORY_SELECT: &str = "id,isRead,internetMessageId,parentFolderId,isDraft";

/// A mailbox with the well-known folders the tests use and one user
/// folder, `Projects` (`id-projects`): the folder `name` has the id
/// `id-<name>`.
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
    let root = value!({"value": [
        {"id": "id-projects", "displayName": "Projects", "childFolderCount": 0},
    ]});
    Mock::given(method("GET"))
        .and(path(ROOT_PATH))
        .respond_with(json(200, &root.to_string()))
        .mount(&env.server)
        .await;
    let provider = env
        .connector
        .open(AccountId::new(1), credentials(), env.sink.clone())
        .await
        .unwrap();
    (env, provider)
}

fn folder_path(folder: &str) -> String {
    format!("/v1.0/me/mailFolders/{folder}/messages")
}

fn id(raw: &str) -> ProviderMailId {
    ProviderMailId::new(raw).unwrap()
}

fn ids(raw: &[&str]) -> HashSet<ProviderMailId> {
    raw.iter().map(|r| id(r)).collect()
}

fn key(raw: &str) -> MessageKey {
    MessageKey::new(raw).unwrap()
}

fn tag(name: &str) -> TagKey {
    TagKey::derive(name, &|_| false)
}

fn since() -> chrono::DateTime<chrono::Utc> {
    now()
}

fn page(items: &[Value]) -> Value {
    value!({ "value": items })
}

fn mail(id: &str) -> Value {
    value!({"id": id, "isRead": true, "internetMessageId": format!("<{id}@example.com>")})
}

fn entry(id: &str, folder: &str) -> Value {
    let mut entry = mail(id);
    entry["parentFolderId"] = value!(folder);
    entry["isDraft"] = value!(false);
    entry
}

async fn mount(env: &Env, mock: MockBuilder, body: Value) {
    mock.respond_with(json(200, &body.to_string()))
        .mount(&env.server)
        .await;
}

async fn mount_listing(env: &Env, at: &str, items: &[Value]) {
    mount(env, Mock::given(method("GET")).and(path(at)), page(items)).await;
}

/// A first page whose next link leads to `second`.
async fn mount_two_pages(env: &Env, at: &str, first: &[Value], second: &[Value]) {
    mount(
        env,
        Mock::given(method("GET")).and(query_param("page", "2")),
        page(second),
    )
    .await;
    let mut body = page(first);
    body["@odata.nextLink"] = value!(format!("{}{at}?page=2", env.server.uri()));
    // Mounted after: wiremock takes the first mock that matches.
    mount(env, Mock::given(method("GET")).and(path(at)), body).await;
}

/// The query pairs of each request sent to `at`.
async fn queries(env: &Env, at: &str) -> Vec<Vec<(String, String)>> {
    let requests = env.server.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|r| r.url.path() == at)
        .map(|r| r.url.query_pairs().into_owned().collect())
        .collect()
}

fn listed_ids(listing: &Listing) -> Vec<&str> {
    listing.items.iter().map(|i| i.id.as_str()).collect()
}

async fn list_inbox(provider: &Arc<dyn MailProvider>, limit: usize) -> Listing {
    provider
        .list(ListScope::Inbox, since(), limit)
        .await
        .unwrap()
}

const ALL: InventoryComplete = InventoryComplete {
    present: true,
    locations: true,
    read: true,
};

fn inventoried(mail: &str, location: Option<Location>, is_read: Option<bool>) -> Inventoried {
    Inventoried {
        provider_id: id(mail),
        key: Some(key(&format!("<{mail}@example.com>"))),
        location,
        is_read,
    }
}

#[tokio::test]
async fn list_reads_each_scope() {
    for (scope, folder) in [
        (ListScope::Inbox, "inbox"),
        (ListScope::Junk, "junkemail"),
        (ListScope::Sent, "sentitems"),
    ] {
        for (limit, top) in [(20, "20"), (5000, "1000")] {
            let (env, provider) = mailbox().await;
            Mock::given(method("GET"))
                .and(path(folder_path(folder)))
                .and(query_param(
                    "$filter",
                    "receivedDateTime ge 2026-01-01T00:00:00Z",
                ))
                .and(query_param("$orderby", "receivedDateTime desc"))
                .and(query_param("$select", LIST_SELECT))
                .and(query_param("$top", top))
                .respond_with(json(200, &page(&[mail("m1")]).to_string()))
                .expect(1)
                .mount(&env.server)
                .await;

            let listing = provider.list(scope, since(), limit).await.unwrap();

            assert_eq!(listed_ids(&listing), ["m1"], "{scope:?}");
        }
    }
}

#[tokio::test]
async fn list_follows_the_next_link() {
    let (env, provider) = mailbox().await;
    mount_two_pages(&env, &folder_path("inbox"), &[mail("a")], &[mail("b")]).await;

    let listing = list_inbox(&provider, 10).await;

    assert_eq!(listed_ids(&listing), ["a", "b"]);
    assert!(listing.complete);
}

#[tokio::test]
async fn list_stops_at_the_limit() {
    let (env, provider) = mailbox().await;
    mount_listing(&env, &folder_path("inbox"), &[mail("a"), mail("b")]).await;

    let listing = list_inbox(&provider, 1).await;

    assert_eq!(listed_ids(&listing), ["a"]);
    assert!(!listing.complete);
}

#[tokio::test]
async fn list_with_exactly_limit_items_and_no_next_link_is_complete() {
    let (env, provider) = mailbox().await;
    mount_listing(&env, &folder_path("inbox"), &[mail("a"), mail("b")]).await;

    let listing = list_inbox(&provider, 2).await;

    assert_eq!(listed_ids(&listing), ["a", "b"]);
    assert!(listing.complete);
}

#[tokio::test]
async fn list_with_limit_zero_sends_nothing() {
    let (env, provider) = mailbox().await;

    let listing = list_inbox(&provider, 0).await;

    assert!(listing.items.is_empty());
    assert!(!listing.complete);
    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn list_drops_an_id_seen_twice() {
    let (env, provider) = mailbox().await;
    mount_two_pages(
        &env,
        &folder_path("inbox"),
        &[mail("a"), mail("b")],
        &[mail("b"), mail("c")],
    )
    .await;

    let listing = list_inbox(&provider, 10).await;

    assert_eq!(listed_ids(&listing), ["a", "b", "c"]);
}

#[tokio::test]
async fn list_fills_the_key_and_the_read_state() {
    let (env, provider) = mailbox().await;
    mount_listing(
        &env,
        &folder_path("inbox"),
        &[
            value!({"id": "a", "isRead": false, "internetMessageId": " <a@example.com> "}),
            value!({"id": "b", "internetMessageId": "  "}),
        ],
    )
    .await;

    let listing = list_inbox(&provider, 10).await;

    assert_eq!(
        listing.items,
        [
            Listed {
                id: id("a"),
                key: MessageKey::new(" <a@example.com> ").ok(),
                is_read: Some(false),
            },
            Listed {
                id: id("b"),
                key: None,
                is_read: None,
            },
        ]
    );
}

#[tokio::test]
async fn a_listing_item_without_an_id_is_unreadable() {
    let unreadable = MailProviderError::Failed {
        detail: "outlook_response_unreadable".into(),
    };
    let (env, provider) = mailbox().await;
    mount_listing(&env, &folder_path("inbox"), &[value!({"isRead": true})]).await;
    mount_listing(
        &env,
        MESSAGES_PATH,
        &[value!({"parentFolderId": "id-inbox"})],
    )
    .await;

    let listed = provider.list(ListScope::Inbox, since(), 10).await;
    let inventory = provider.inventory(10).await;
    let locked = provider.locked_ids().await;

    assert_eq!(listed.err(), Some(unreadable.clone()));
    assert_eq!(inventory.err(), Some(unreadable.clone()));
    assert_eq!(locked.err(), Some(unreadable));
}

#[tokio::test]
async fn inventory_reports_every_folder() {
    let (env, provider) = mailbox().await;
    let mut unread = entry("p", "id-projects");
    unread["isRead"] = value!(false);
    let mut unstated = entry("s", "id-sentitems");
    unstated.as_object_mut().unwrap().remove("isRead");
    mount_two_pages(
        &env,
        MESSAGES_PATH,
        &[entry("i", "id-inbox"), entry("j", "id-junkemail")],
        &[entry("j", "id-junkemail"), unstated, unread],
    )
    .await;

    let inventory = provider.inventory(100).await.unwrap();

    assert_eq!(
        inventory.mails,
        [
            inventoried("i", Some(Location::Inbox), Some(true)),
            inventoried("j", Some(Location::Junk), Some(true)),
            inventoried("s", Some(Location::Sent), None),
            inventoried(
                "p",
                Some(Location::Folder(
                    domain::FolderPath::parse("Projects").unwrap()
                )),
                Some(false)
            ),
        ]
    );
    assert_eq!(inventory.complete, ALL);
    assert_eq!(
        queries(&env, MESSAGES_PATH).await[0],
        [
            ("$select".to_owned(), INVENTORY_SELECT.to_owned()),
            ("$top".to_owned(), "1000".to_owned()),
        ]
    );
    assert_eq!(calls(&env.server, ROOT_PATH).await, 1);
}

#[tokio::test]
async fn inventory_leaves_out_drafts_and_excluded_folders() {
    let (env, provider) = mailbox().await;
    let mut draft = entry("draft", "id-inbox");
    draft["isDraft"] = value!(true);
    mount_listing(
        &env,
        MESSAGES_PATH,
        &[
            draft,
            entry("queued", "id-outbox"),
            entry("kept", "id-inbox"),
        ],
    )
    .await;

    let inventory = provider.inventory(100).await.unwrap();

    assert_eq!(
        inventory.mails,
        [inventoried("kept", Some(Location::Inbox), Some(true))]
    );
    assert_eq!(inventory.complete, ALL);
}

#[tokio::test]
async fn a_cut_inventory_concludes_nothing() {
    let (env, provider) = mailbox().await;
    let mut draft = entry("draft", "id-inbox");
    draft["isDraft"] = value!(true);
    mount_listing(
        &env,
        MESSAGES_PATH,
        &[draft, entry("a", "id-inbox"), entry("b", "id-inbox")],
    )
    .await;

    let inventory = provider.inventory(2).await.unwrap();

    assert_eq!(
        inventory.mails,
        [inventoried("a", Some(Location::Inbox), Some(true))]
    );
    assert_eq!(
        inventory.complete,
        InventoryComplete {
            present: false,
            locations: false,
            read: false,
        }
    );
}

#[tokio::test]
async fn inventory_with_an_unknown_folder_keeps_the_mail() {
    let (env, provider) = mailbox().await;
    mount_listing(
        &env,
        MESSAGES_PATH,
        &[
            entry("a", "id-nowhere"),
            entry("b", "id-elsewhere"),
            entry("c", "id-inbox"),
        ],
    )
    .await;

    let inventory = provider.inventory(100).await.unwrap();

    assert_eq!(
        inventory.mails,
        [
            inventoried("a", None, Some(true)),
            inventoried("b", None, Some(true)),
            inventoried("c", Some(Location::Inbox), Some(true)),
        ]
    );
    // The other locations stay reliable.
    assert_eq!(inventory.complete, ALL);
    assert_eq!(calls(&env.server, ROOT_PATH).await, 2);
}

#[tokio::test]
async fn both_copies_of_a_mail_sent_to_oneself_are_inventoried() {
    let (env, provider) = mailbox().await;
    let mut copies = [entry("m1", "id-inbox"), entry("s1", "id-sentitems")];
    for copy in &mut copies {
        copy["internetMessageId"] = value!("<self@example.com>");
    }
    mount_listing(&env, MESSAGES_PATH, &copies).await;

    let inventory = provider.inventory(100).await.unwrap();

    let copy = |id, location| Inventoried {
        key: Some(key("<self@example.com>")),
        ..inventoried(id, Some(location), Some(true))
    };
    assert_eq!(
        inventory.mails,
        [copy("m1", Location::Inbox), copy("s1", Location::Sent)]
    );
}

#[tokio::test]
async fn inventory_places_a_folder_made_during_the_listing() {
    let (env, provider) = mailbox().await;
    // The first reading of the tree has neither folder; the next has both.
    let later = value!({"value": [
        {"id": "id-new", "displayName": "New", "childFolderCount": 0},
        {"id": "id-outbox", "displayName": "Outbox", "childFolderCount": 1},
    ]});
    let child = value!({"value": [
        {"id": "id-queue", "displayName": "Queue", "childFolderCount": 0},
    ]});
    env.server.reset().await;
    mount_token(&env.server).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/mailFolders/outbox"))
        .respond_with(json(200, r#"{"id": "id-outbox"}"#))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(ROOT_PATH))
        .respond_with(json(200, r#"{"value": []}"#))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    mount_listing(&env, ROOT_PATH, later["value"].as_array().unwrap()).await;
    mount_listing(
        &env,
        &folder_path("id-outbox").replace("/messages", "/childFolders"),
        child["value"].as_array().unwrap(),
    )
    .await;
    mount_listing(
        &env,
        MESSAGES_PATH,
        &[entry("n", "id-new"), entry("q", "id-queue")],
    )
    .await;

    let inventory = provider.inventory(100).await.unwrap();

    assert_eq!(
        inventory.mails,
        [inventoried(
            "n",
            Some(Location::Folder(domain::FolderPath::parse("New").unwrap())),
            Some(true)
        )]
    );
    assert_eq!(inventory.complete, ALL);
}

#[tokio::test]
async fn inventory_reads_a_folder_map_of_its_own() {
    let (env, provider) = mailbox().await;
    mount_listing(&env, MESSAGES_PATH, &[entry("a", "id-inbox")]).await;

    provider.inventory(10).await.unwrap();
    provider.inventory(10).await.unwrap();

    assert_eq!(calls(&env.server, ROOT_PATH).await, 2);
}

async fn mount_category(env: &Env, category: &str, items: &[Value]) {
    Mock::given(method("GET"))
        .and(path(MESSAGES_PATH))
        .and(query_param(
            "$filter",
            format!("categories/any(c:c eq '{category}')"),
        ))
        .and(query_param("$select", "id"))
        .and(query_param("$top", "1000"))
        .respond_with(json(200, &page(items).to_string()))
        .expect(1)
        .mount(&env.server)
        .await;
}

#[tokio::test]
async fn tagged_lists_one_category_per_key() {
    let (env, provider) = mailbox().await;
    mount_category(
        &env,
        "Mailbot: invoices",
        &[value!({"id": "a"}), value!({"id": "both"})],
    )
    .await;
    mount_category(&env, "Mailbot: news", &[value!({"id": "both"})]).await;

    let tagged = provider
        .tagged(&[tag("invoices"), tag("news")])
        .await
        .unwrap();

    assert_eq!(
        tagged.keys,
        [
            ("invoices".to_owned(), ids(&["a", "both"])),
            ("news".to_owned(), ids(&["both"])),
        ]
    );
    assert!(tagged.complete);
}

#[tokio::test]
async fn tagged_without_keys_sends_nothing() {
    let (env, provider) = mailbox().await;

    let tagged = provider.tagged(&[]).await.unwrap();

    assert!(tagged.keys.is_empty());
    assert!(tagged.complete);
    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn locked_ids_lists_the_lock_category() {
    let (env, provider) = mailbox().await;
    mount_category(
        &env,
        "Mailbot: Verrouillé",
        &[
            value!({"id": "a"}),
            value!({"id": "b"}),
            value!({"id": "a"}),
        ],
    )
    .await;

    let locked = provider.locked_ids().await.unwrap();

    assert_eq!(locked.ids, [id("a"), id("b")]);
    assert!(locked.complete);
}

#[tokio::test]
async fn writes_are_refused() {
    let (env, provider) = mailbox().await;
    let refused = MailProviderError::Rejected {
        detail: "outlook_write_unsupported".into(),
    };
    let m = id("m1");

    let moved = provider.move_to(&m, &Location::Inbox, &Move::Archive).await;
    let tagged = provider.set_tag(&m, None).await;
    let many = provider
        .set_tag_many(std::slice::from_ref(&m), &tag("news"))
        .await;
    let locked = provider.set_locked(&m, true).await;
    let read = provider.set_read(&m, true).await;

    assert_eq!(moved.err(), Some(refused.clone()));
    assert_eq!(tagged.err(), Some(refused.clone()));
    assert_eq!(many.err(), Some(refused.clone()));
    assert_eq!(locked.err(), Some(refused.clone()));
    assert_eq!(read.err(), Some(refused));
    assert!(env.server.received_requests().await.unwrap().is_empty());
}
