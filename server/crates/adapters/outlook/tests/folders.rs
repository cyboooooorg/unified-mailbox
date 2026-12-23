//! Opening a mailbox and listing its folders.

mod common;

use std::sync::Arc;

use common::*;
use domain::{AccountId, FolderPath};
use ports::{MailConnector, MailProvider, MailProviderError, ProviderCredentials, Secret};
use serde_json::{Value, json as value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

async fn open(env: &Env) -> Arc<dyn MailProvider> {
    env.connector
        .open(AccountId::new(1), credentials(), env.sink.clone())
        .await
        .unwrap()
}

async fn mount(server: &MockServer, route: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/v1.0/me/mailFolders/{route}")))
        .respond_with(json(200, &body.to_string()))
        .mount(server)
        .await;
}

fn folder(id: &str, name: &str, children: u32) -> Value {
    value!({"id": id, "displayName": name, "childFolderCount": children})
}

#[tokio::test]
async fn folders_lists_user_folders_sorted() {
    let env = env().await;
    mount_token(&env.server).await;
    let well_known = [
        ("inbox", "Inbox"),
        ("archive", "Archive"),
        ("junkemail", "Junk Email"),
        ("deleteditems", "Deleted Items"),
        ("sentitems", "Sent Items"),
    ];
    let mut root = vec![
        folder("f1", "zeta", 0),
        folder("f2", "Alpha", 0),
        folder("f3", "beta", 0),
    ];
    for (name, display) in well_known {
        let id = format!("id-{name}");
        mount(&env.server, name, value!({"id": id})).await;
        root.push(folder(&id, display, 1));
        mount(
            &env.server,
            &format!("{id}/childFolders"),
            value!({"value": [folder(&format!("sub-{name}"), "Child", 0)]}),
        )
        .await;
    }
    mount(
        &env.server,
        "msgfolderroot/childFolders",
        value!({"value": root}),
    )
    .await;

    let folders = open(&env).await.folders().await.unwrap();

    let paths: Vec<String> = folders.iter().map(FolderPath::to_path_string).collect();
    assert_eq!(
        paths,
        ["Alpha", "Archive/Child", "beta", "Inbox/Child", "zeta"]
    );
}

#[tokio::test]
async fn open_sends_no_request() {
    let env = env().await;

    open(&env).await;

    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn open_refuses_unreadable_credentials() {
    let env = env().await;
    let unreadable = ProviderCredentials::new(Secret::new("not json".into()));

    let result = env
        .connector
        .open(AccountId::new(1), unreadable.clone(), env.sink.clone())
        .await;

    assert_eq!(
        result.err(),
        Some(MailProviderError::Reconnect {
            detail: "outlook_credentials_unreadable".into(),
            refused: Some(unreadable),
        })
    );
}
