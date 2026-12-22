//! The writes on one mail: its tag, its lock and its read state.

mod common;

use std::sync::Arc;

use common::*;
use domain::{AccountId, ProviderMailId, TagKey};
use ports::{MailConnector, MailProvider, MailProviderError};
use serde_json::{Value, json as value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const LOCK: &str = "Mailbot: Verrouillé";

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

        provider.set_locked(&id("m1"), locked).await.unwrap();

        assert_eq!(patches(&env).await, [categories(written)], "{held:?}");
    }
}

#[tokio::test]
async fn set_locked_already_there_sends_no_patch() {
    for (held, locked) in [(&[LOCK, "Red"][..], true), (&["Red"], false)] {
        let (env, provider) = mail_with(held).await;

        provider.set_locked(&id("m1"), locked).await.unwrap();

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

    for outcome in [tagged, locked, read] {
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
