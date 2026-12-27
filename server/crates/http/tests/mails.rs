mod common;

use chrono::{DateTime, TimeZone, Utc};
use common::{harness, json, pair, send, send_auth};
use domain::{AccountId, Category, EmailAddress, FolderPath, Location, MailId, TagKey};
use ports::{MailFolder, MailListPage, MailListQuery, MailPosition, MailSummary, TagFilter};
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
