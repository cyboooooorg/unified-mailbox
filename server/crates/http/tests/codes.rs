mod common;

use chrono::TimeDelta;
use common::{Harness, at, html_mailbox, json, send, send_auth};
use domain::{
    AccountId, Actor, AuditAction, AuditEntry, Category, EmailAddress, Location, MailId,
    ProviderMailId, Resource, SystemTask, TagKey,
};
use ports::{AccountRepository, FetchedMail};
use serde_json::json;

const URI: &str = "/api/v1/codes";

/// A mail with a code, read at `at(0)`.
async fn with_a_code() -> (Harness, AccountId, MailId, String) {
    let common::HtmlMailbox { h, id, token, .. } = html_mailbox().await;
    h.clock.set(at(0));
    let account = h.accounts.list().await.unwrap()[0].id;
    let mail = FetchedMail {
        meta: domain::MailMeta {
            account,
            provider_id: ProviderMailId::new("m1").unwrap(),
            thread: None,
            received_at: at(0),
            sender: Some(EmailAddress::parse("login@example.test").unwrap()),
            sender_name: Some("Example".to_owned()),
            recipients: vec![],
            subject: "Your code is 481516".to_owned(),
            dmarc_passed: true,
            is_read: None,
            locked: false,
            location: Location::Inbox,
        },
        message_key: None,
        body: String::new(),
        tag: None,
        has_unsubscribe: false,
    };
    assert!(h.codes.offer(&mail, at(0)));
    (h, account, id, token)
}

async fn items(h: &Harness, token: &str) -> serde_json::Value {
    let res = send_auth(&h.router, "GET", URI, token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["cache-control"], "no-store");
    json(res).await["items"].take()
}

#[tokio::test]
async fn the_codes_need_a_token() {
    let (h, ..) = with_a_code().await;
    assert_eq!(send(&h.router, "GET", URI).await.status(), 401);
}

#[tokio::test]
async fn a_code_shows_before_its_mail_is_stored_and_until_it_expires() {
    let (h, account, _, token) = with_a_code().await;
    assert_eq!(
        items(&h, &token).await,
        json!([{
            "code": "481516",
            "account_id": account.get(),
            "sender": "login@example.test",
            "sender_name": "Example",
            "received_at": "2026-12-08T09:00:00Z",
            "expires_at": "2026-12-08T09:15:00Z",
            "mail_id": null,
        }])
    );
    h.clock.set(at(0) + TimeDelta::minutes(15));
    assert_eq!(items(&h, &token).await, json!([]));
}

#[tokio::test]
async fn a_stored_mail_decides_whether_its_code_shows() {
    let (h, account, id, token) = with_a_code().await;
    let m1 = ProviderMailId::new("m1").unwrap();
    h.codes.stored(account, &m1, id);
    assert_eq!(items(&h, &token).await[0]["mail_id"], id.get());
    h.mail_queries
        .edit_detail(id, |detail| detail.mail.location = Location::Archive);
    assert_eq!(items(&h, &token).await[0]["code"], "481516");
    for location in [Location::Junk, Location::Trash] {
        h.mail_queries
            .edit_detail(id, |detail| detail.mail.location = location);
        assert_eq!(items(&h, &token).await, json!([]));
    }
    h.mail_queries.edit_detail(id, |detail| {
        detail.mail.location = Location::Inbox;
        detail.mail.category = Some(Category::Tag(TagKey::from_stored("spam").unwrap()));
    });
    assert_eq!(items(&h, &token).await, json!([]));
    h.mail_queries.edit_detail(id, |detail| {
        detail.mail.category = None;
        detail.mail.is_phishing = true;
    });
    assert_eq!(items(&h, &token).await, json!([]));
}

#[tokio::test]
async fn an_account_being_removed_shows_no_code() {
    let (h, account, _, token) = with_a_code().await;
    let audit = AuditEntry::new(
        at(0),
        &Actor::system(SystemTask::Sync),
        Resource::Account,
        AuditAction::Removed,
    );
    h.accounts
        .begin_removal(account, at(0), audit)
        .await
        .unwrap();
    assert_eq!(items(&h, &token).await, json!([]));
}

#[tokio::test]
async fn a_mail_that_left_the_index_shows_no_code() {
    let (h, account, id, token) = with_a_code().await;
    let m1 = ProviderMailId::new("m1").unwrap();
    h.codes.stored(account, &m1, id);
    h.mail_queries.clear_details();
    assert_eq!(items(&h, &token).await, json!([]));
}
