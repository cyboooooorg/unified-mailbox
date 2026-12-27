mod common;

use chrono::{DateTime, TimeZone, Utc};
use std::sync::Arc;

use application::testing::FakeMailProvider;
use common::{Harness, harness, harness_with_mailbox, json, pair, send, send_auth, send_with};
use domain::{
    AccountId, Actor, AiOutcome, AuditAction, AuditEntry, Category, EmailAddress, FolderPath,
    Location, MailId, MailMeta, ProviderKind, ProviderMailId, Resource, SystemTask, TagKey,
};
use ports::{
    AccountRepository, FetchedMail, Inserted, MailDetail, MailFolder, MailListPage, MailListQuery,
    MailPosition, MailProviderError, MailRepository, MailSummary, NewMail, ProviderCredentials,
    Secret, TagFilter, Upserted,
};
use serde_json::json;

const MAILS: &str = "/api/v1/mails";
const FOLDERS: &str = "/api/v1/folders";

fn at(milli: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap() + chrono::TimeDelta::milliseconds(milli)
}

fn summary() -> MailSummary {
    MailSummary {
        id: MailId::new(7),
        account: AccountId::new(2),
        received_at: at(0),
        sender: Some(EmailAddress::parse("sender@example.test").unwrap()),
        sender_name: Some("Sender".into()),
        recipients: vec![EmailAddress::parse("alice@example.test").unwrap()],
        subject: "Hello".into(),
        location: Location::Folder(FolderPath::parse("Clients/Acme").unwrap()),
        sent: false,
        category: Some(Category::Tag(TagKey::from_stored("work").unwrap())),
        is_phishing: false,
        is_read: Some(false),
        locked: true,
        gone: false,
        summary: Some("A summary".into()),
        preview: "Hello Alice".into(),
    }
}

/// The query the use case received for this query string.
async fn received(query: &str) -> MailListQuery {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "GET", &format!("{MAILS}{query}"), &token).await;
    assert_eq!(res.status(), 200, "{query}");
    h.mail_queries.queries().remove(0)
}

#[tokio::test]
async fn both_routes_require_a_token() {
    let h = harness();
    for uri in [MAILS, FOLDERS] {
        assert_eq!(send(&h.router, "GET", uri).await.status(), 401, "{uri}");
    }
    assert!(h.mail_queries.queries().is_empty());
}

#[tokio::test]
async fn without_parameters_filters_nothing_and_takes_fifty() {
    let query = received("").await;
    assert_eq!(query, MailListQuery::default());
    assert_eq!(query.limit, 50);
}

#[tokio::test]
async fn every_parameter_reaches_the_query() {
    let query = received(
        "?location=inbox&location=trash&folder=2:Clients/Acme&folder=3:%C3%89t%C3%A9%3A%20100%25\
         &account_id=2&account_id=3&tag=work&tag=important&untagged=true&unread=true&locked=true\
         &gone=true&hide_spam=true&since=2026-12-08T09:00:00Z&until=2026-12-08T10:00:00%2B01:00\
         &limit=200",
    )
    .await;
    let folder = |account, path| (AccountId::new(account), FolderPath::parse(path).unwrap());
    let tag = |key| TagFilter::Key(TagKey::from_stored(key).unwrap());
    assert_eq!(
        query,
        MailListQuery {
            locations: vec![Location::Inbox, Location::Trash],
            folders: vec![folder(2, "Clients/Acme"), folder(3, "Été: 100%")],
            accounts: vec![AccountId::new(2), AccountId::new(3)],
            tags: vec![tag("work"), tag("important"), TagFilter::Untagged],
            unread: true,
            locked: true,
            gone: true,
            hide_spam: true,
            since: Some(at(0)),
            until: Some(at(0)),
            before: None,
            limit: 200,
        }
    );
}

#[tokio::test]
async fn each_flag_sets_its_own_filter() {
    let none = MailListQuery::default;
    for (query, expected) in [
        (
            "?unread=true",
            MailListQuery {
                unread: true,
                ..none()
            },
        ),
        (
            "?locked=true",
            MailListQuery {
                locked: true,
                ..none()
            },
        ),
        (
            "?gone=true",
            MailListQuery {
                gone: true,
                ..none()
            },
        ),
        (
            "?hide_spam=true",
            MailListQuery {
                hide_spam: true,
                ..none()
            },
        ),
        ("?unread=false&untagged=false", none()),
    ] {
        assert_eq!(received(query).await, expected, "{query}");
    }
}

#[tokio::test]
async fn every_location_is_known() {
    for (code, location) in [
        ("inbox", Location::Inbox),
        ("archive", Location::Archive),
        ("junk", Location::Junk),
        ("sent", Location::Sent),
        ("trash", Location::Trash),
    ] {
        let query = received(&format!("?location={code}")).await;
        assert_eq!(query.locations, [location]);
    }
}

#[tokio::test]
async fn the_smallest_page_is_one_mail() {
    assert_eq!(received("?limit=1").await.limit, 1);
}

#[tokio::test]
async fn a_mail_says_where_it_sits() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let places = [
        (Location::Inbox, "inbox"),
        (Location::Archive, "archive"),
        (Location::Junk, "junk"),
        (Location::Sent, "sent"),
        (Location::Trash, "trash"),
    ];
    let items = places.iter().map(|(location, _)| MailSummary {
        location: location.clone(),
        ..summary()
    });
    h.mail_queries.set_page(MailListPage {
        items: items.collect(),
        total: 5,
        next: None,
    });
    let body = json(send_auth(&h.router, "GET", MAILS, &token).await).await;
    for (i, (_, code)) in places.iter().enumerate() {
        assert_eq!(body["items"][i]["location"], *code);
        assert_eq!(body["items"][i]["folder_path"], json!(null), "{code}");
    }
}

#[tokio::test]
async fn next_before_gives_the_next_page() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let position = MailPosition {
        received_at: at(123),
        id: MailId::new(7),
    };
    h.mail_queries.set_page(MailListPage {
        items: vec![],
        total: 1,
        next: Some(position),
    });
    let first = json(send_auth(&h.router, "GET", MAILS, &token).await).await;
    let before = first["next_before"].as_str().unwrap();
    // Usable as it is in a URL.
    assert!(
        before
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    );
    let uri = format!("{MAILS}?before={before}");
    assert_eq!(
        send_auth(&h.router, "GET", &uri, &token).await.status(),
        200
    );
    assert_eq!(h.mail_queries.queries()[1].before, Some(position));
}

#[tokio::test]
async fn invalid_parameters_answer_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for query in [
        "location=folder",
        "location=somewhere",
        "folder=Clients",
        "folder=two:Clients",
        "folder=2:",
        "folder=2:Clients//Acme",
        "account_id=two",
        "tag=Not%20a%20key",
        // What is stored for a mail no tag fits: ask with `untagged`.
        "tag=unknown",
        "unread=maybe",
        "since=yesterday",
        "until=2026-13-01",
        "before=7",
        "before=x_7",
        "before=9223372036854775807_7",
        "limit=0",
        "limit=201",
        "limit=-1",
        "since=",
        "until=",
        "before=",
        "limit=",
        "unread",
        "location=inbox&tag=",
    ] {
        let res = send_auth(&h.router, "GET", &format!("{MAILS}?{query}"), &token).await;
        assert_eq!(res.status(), 422, "{query}");
        let code = &json(res).await["error"]["code"];
        assert_eq!(code, "invalid_request", "{query}");
    }
    assert!(h.mail_queries.queries().is_empty());
}

#[tokio::test]
async fn a_mail_carries_every_field() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    h.mail_queries.set_page(MailListPage {
        items: vec![summary()],
        total: 12,
        next: None,
    });
    let res = send_auth(&h.router, "GET", MAILS, &token).await;
    assert_eq!(
        json(res).await,
        json!({
            "items": [{
                "id": 7,
                "account_id": 2,
                "received_at": "2026-12-08T09:00:00Z",
                "sender": "sender@example.test",
                "sender_name": "Sender",
                "recipients": ["alice@example.test"],
                "subject": "Hello",
                "location": "folder",
                "folder_path": "Clients/Acme",
                "sent": false,
                "tag": "work",
                "sorted": true,
                "is_phishing": false,
                "is_read": false,
                "locked": true,
                "gone": false,
                "summary": "A summary",
                "preview": "Hello Alice"
            }],
            "total": 12,
            "next_before": null
        })
    );
}

fn mail_detail() -> MailDetail {
    MailDetail {
        mail: summary(),
        authenticated: true,
        reason: Some("A reason".into()),
        gone_since: Some(at(0)),
        text: Some("Hello Alice".into()),
        seen_in_junk: false,
        review: None,
    }
}

#[tokio::test]
async fn one_mail_is_read_with_its_facts_and_its_text() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    h.mail_queries.add_detail(mail_detail());
    let res = send_auth(&h.router, "GET", &format!("{MAILS}/7"), &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({
            "id": 7,
            "account_id": 2,
            "received_at": "2026-12-08T09:00:00Z",
            "sender": "sender@example.test",
            "sender_name": "Sender",
            "recipients": ["alice@example.test"],
            "subject": "Hello",
            "location": "folder",
            "folder_path": "Clients/Acme",
            "sent": false,
            "tag": "work",
            "sorted": true,
            "is_phishing": false,
            "is_read": false,
            "locked": true,
            "gone": false,
            "summary": "A summary",
            "authenticated": true,
            "reason": "A reason",
            "gone_since": "2026-12-08T09:00:00Z",
            "text": "Hello Alice",
            "text_truncated": false,
            "formatted": true
        })
    );
}

#[tokio::test]
async fn a_mail_says_it_is_unauthenticated_text_only_and_truncated() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    h.mail_queries.add_detail(MailDetail {
        authenticated: false,
        seen_in_junk: true,
        text: Some("a".repeat(50_000)),
        ..mail_detail()
    });
    let body = json(send_auth(&h.router, "GET", &format!("{MAILS}/7"), &token).await).await;
    for (field, value) in [
        ("authenticated", false),
        ("formatted", false),
        ("text_truncated", true),
    ] {
        assert_eq!(body[field], json!(value), "{field}");
    }
}

#[tokio::test]
async fn a_mail_without_a_reason_nor_a_text_says_null() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    h.mail_queries.add_detail(MailDetail {
        reason: None,
        gone_since: None,
        text: None,
        ..mail_detail()
    });
    let body = json(send_auth(&h.router, "GET", &format!("{MAILS}/7"), &token).await).await;
    for field in ["reason", "gone_since", "text"] {
        assert_eq!(body.get(field), Some(&json!(null)), "{field}");
    }
}

#[tokio::test]
async fn reading_a_mail_refuses_no_token_an_unknown_id_and_a_word() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    h.mail_queries.add_detail(mail_detail());
    let res = send(&h.router, "GET", &format!("{MAILS}/7")).await;
    assert_eq!(res.status(), 401);
    for id in ["8", "seven"] {
        let res = send_auth(&h.router, "GET", &format!("{MAILS}/{id}"), &token).await;
        assert_eq!(res.status(), 404, "{id}");
        assert_eq!(json(res).await["error"]["code"], "not_found", "{id}");
    }
}

#[tokio::test]
async fn a_mail_sorted_without_a_tag_differs_from_one_not_sorted() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let with = |category| MailSummary {
        category,
        ..summary()
    };
    h.mail_queries.set_page(MailListPage {
        items: vec![with(Some(Category::Unknown)), with(None)],
        total: 2,
        next: None,
    });
    let body = json(send_auth(&h.router, "GET", MAILS, &token).await).await;
    let seen = |i: usize| {
        (
            body["items"][i]["tag"].clone(),
            body["items"][i]["sorted"].clone(),
        )
    };
    assert_eq!(seen(0), (json!(null), json!(true)));
    assert_eq!(seen(1), (json!(null), json!(false)));
}

#[tokio::test]
async fn folders_carry_their_account_and_path() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    h.mail_queries.set_folders(vec![MailFolder {
        account: AccountId::new(2),
        path: FolderPath::parse("Clients/Acme").unwrap(),
    }]);
    let res = send_auth(&h.router, "GET", FOLDERS, &token).await;
    assert_eq!(
        json(res).await,
        json!({"folders": [{"account_id": 2, "path": "Clients/Acme"}]})
    );
}

/// A mailbox that holds one unread mail, `m1`, and the harness that
/// indexed it: its id, and the token of a paired device.
async fn one_mail() -> (Harness, Arc<FakeMailProvider>, MailId, String) {
    let provider = FakeMailProvider::new();
    let h = harness_with_mailbox(provider.clone());
    let (_, token) = pair(&h, "Phone").await;
    let audit = AuditEntry::new(
        at(0),
        &Actor::system(SystemTask::Sync),
        Resource::Account,
        AuditAction::Added,
    );
    let added = h
        .accounts
        .upsert_connected(
            ProviderKind::Gmail,
            &EmailAddress::parse("alice@example.test").unwrap(),
            &ProviderCredentials::new(Secret::new("invented".to_owned())),
            at(0),
            audit,
        )
        .await
        .unwrap();
    let Upserted::Added(account) = added else {
        panic!("not added");
    };
    let meta = MailMeta {
        account,
        provider_id: ProviderMailId::new("m1").unwrap(),
        thread: None,
        received_at: at(0),
        sender: None,
        sender_name: None,
        recipients: vec![],
        subject: "Invented subject".to_owned(),
        dmarc_passed: true,
        is_read: Some(false),
        locked: false,
        location: Location::Inbox,
    };
    provider.insert(FetchedMail {
        meta: meta.clone(),
        message_key: None,
        body: String::new(),
        tag: None,
        has_unsubscribe: false,
    });
    let new = NewMail {
        meta,
        message_key: None,
        body: String::new(),
        source: Location::Inbox,
        category: None,
        classification: None,
        classified_at: None,
        usage: None,
        ai_outcome: AiOutcome::NotAsked,
        ai_tried_at: None,
        action: None,
        action_status: None,
    };
    let Inserted::Stored(id) = h.mails.insert(new, None).await.unwrap() else {
        panic!("not stored");
    };
    (h, provider, id, token)
}

async fn send_body(
    h: &Harness,
    method: &str,
    uri: &str,
    token: &str,
    body: serde_json::Value,
) -> axum::response::Response {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    send_with(&h.router, method, uri, &headers, body.to_string()).await
}

#[tokio::test]
async fn marking_a_mail_reaches_the_mailbox_and_names_the_device() {
    let (h, provider, id, token) = one_mail().await;
    let uri = format!("{MAILS}/{}/read", id.get());
    let res = send_body(&h, "PUT", &uri, &token, json!({"read": true})).await;
    assert_eq!(res.status(), 204);
    assert_eq!(provider.calls(), ["set_read m1 true"]);
    assert_eq!(h.mails.now(id).unwrap().is_read, Some(true));
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));
    let res = send_body(&h, "PUT", &uri, &token, json!({"read": false})).await;
    assert_eq!(res.status(), 204);
    assert_eq!(provider.calls()[1], "set_read m1 false");
}

#[tokio::test]
async fn marking_a_mail_tells_an_unknown_one_from_a_mailbox_out_of_reach() {
    let (h, provider, id, token) = one_mail().await;
    let body = || json!({"read": true});
    let uri = format!("{MAILS}/999/read");
    let res = send_body(&h, "PUT", &uri, &token, body()).await;
    assert_eq!(res.status(), 404);
    assert_eq!(json(res).await["error"]["code"], "not_found");
    let uri = format!("{MAILS}/{}/read", id.get());
    for error in [
        MailProviderError::Unavailable {
            detail: "invented".to_owned(),
            retry_at: None,
        },
        MailProviderError::Rejected {
            detail: "invented".to_owned(),
        },
    ] {
        provider.fail_next(error);
        let res = send_body(&h, "PUT", &uri, &token, body()).await;
        assert_eq!(res.status(), 503);
        assert_eq!(json(res).await["error"]["code"], "provider_unavailable");
    }
    assert_eq!(h.mails.now(id).unwrap().is_read, Some(false));
}

#[tokio::test]
async fn marking_several_mails_answers_with_a_job_that_runs() {
    let (h, provider, id, token) = one_mail().await;
    h.mails.edit(id, |_, now| now.is_read = Some(true));
    let body = json!({"ids": [id.get(), 999], "read": false});
    let res = send_body(&h, "POST", &format!("{MAILS}/read"), &token, body).await;
    assert_eq!(res.status(), 202);
    let job = json(res).await["job_id"].as_i64().unwrap();
    let mut answer = json!(null);
    for _ in 0..100 {
        tokio::task::yield_now().await;
        let res = send_auth(&h.router, "GET", &format!("/api/v1/jobs/{job}"), &token).await;
        answer = json(res).await;
        if answer["status"] != "running" {
            break;
        }
    }
    assert_eq!(answer["kind"], "mails_read");
    assert_eq!([&answer["done"], &answer["failed"]], [2, 1]);
    assert_eq!(provider.calls(), ["set_read m1 false"]);
    assert_eq!(h.mails.now(id).unwrap().is_read, Some(false));
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));
}

#[tokio::test]
async fn marking_several_mails_takes_one_to_a_thousand() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let uri = format!("{MAILS}/read");
    for (count, status) in [(0, 422), (1, 202), (1000, 202), (1001, 422)] {
        let ids: Vec<i64> = (1..=count).collect();
        let body = json!({"ids": ids, "read": false});
        let res = send_body(&h, "POST", &uri, &token, body).await;
        assert_eq!(res.status(), status, "{count}");
    }
}

#[tokio::test]
async fn marking_requires_a_token() {
    let h = harness();
    for (method, uri) in [("PUT", "/7/read"), ("POST", "/read")] {
        let res = send(&h.router, method, &format!("{MAILS}{uri}")).await;
        assert_eq!(res.status(), 401, "{uri}");
    }
}
