mod common;

use application::testing::FakeMailProvider;
use common::{Harness, at, harness, json, one_mail, pair, send, send_auth, send_with};
use domain::{AccountId, Category, EmailAddress, FolderPath, Location, MailId, SearchText, TagKey};
use ports::{
    Conversation, ConversationListPage, ConversationSummary, MailCounts, MailDetail, MailFolder,
    MailListPage, MailListQuery, MailPosition, MailProviderError, MailSummary, SenderCount,
    TagCount, TagFilter,
};
use serde_json::json;
use std::sync::Arc;

const MAILS: &str = "/api/v1/mails";
const CONVERSATIONS: &str = "/api/v1/conversations";
const COUNTS: &str = "/api/v1/mails/counts";
const SENDERS: &str = "/api/v1/mails/senders";
const FOLDERS: &str = "/api/v1/folders";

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
        muted: true,
        gone: false,
        spam_confirmed: false,
        left_out: false,
        to_reply: false,
        waiting: true,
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
async fn the_routes_require_a_token() {
    let h = harness();
    for uri in [MAILS, COUNTS, SENDERS, FOLDERS] {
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
         &account_id=2&account_id=3&tag=work&tag=important&untagged=true&unread=true&locked=true&muted=true\
         &gone=true&hide_spam=true&phishing=true&tagged=true&sort_failed=true&to_reply=true&waiting=true&left_out=true&sender=News%2BA@Example.test\
         &from=agency&from=Jean%20Dupont&text=facture%20EDF&text=d%27ao%C3%BBt&since=2026-12-08T09:00:00Z&until=2026-12-08T10:00:00%2B01:00\
         &limit=200",
    )
    .await;
    let folder = |account, path| (AccountId::new(account), FolderPath::parse(path).unwrap());
    let tag = |key| TagFilter::Key(TagKey::from_stored(key).unwrap());
    let search = |raw| SearchText::parse(raw).unwrap();
    assert_eq!(
        query,
        MailListQuery {
            locations: vec![Location::Inbox, Location::Trash],
            folders: vec![folder(2, "Clients/Acme"), folder(3, "Été: 100%")],
            accounts: vec![AccountId::new(2), AccountId::new(3)],
            tags: vec![tag("work"), tag("important"), TagFilter::Untagged],
            unread: true,
            locked: true,
            muted: true,
            gone: true,
            hide_spam: true,
            phishing: true,
            tagged: true,
            sort_failed: true,
            to_reply: true,
            waiting: true,
            left_out: Some(true),
            sender: Some(EmailAddress::parse("news+a@example.test").unwrap()),
            from: vec![search("agency"), search("Jean Dupont")],
            text: vec![search("facture EDF"), search("d'août")],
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
        (
            "?phishing=true",
            MailListQuery {
                phishing: true,
                ..none()
            },
        ),
        (
            "?muted=true",
            MailListQuery {
                muted: true,
                ..none()
            },
        ),
        (
            "?tagged=true",
            MailListQuery {
                tagged: true,
                ..none()
            },
        ),
        (
            "?sort_failed=true",
            MailListQuery {
                sort_failed: true,
                ..none()
            },
        ),
        (
            "?left_out=false",
            MailListQuery {
                left_out: Some(false),
                ..none()
            },
        ),
        ("?unread=false&untagged=false", none()),
    ] {
        assert_eq!(received(query).await, expected, "{query}");
    }
}

#[tokio::test]
async fn counts_take_the_filters_of_the_list() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let filters = "location=inbox&unread=true&tag=work&tagged=true&left_out=true&from=agency&text=facture&since=2026-12-08T09:00:00Z";
    for uri in [MAILS, COUNTS, SENDERS] {
        let res = send_auth(&h.router, "GET", &format!("{uri}?{filters}"), &token).await;
        assert_eq!(res.status(), 200, "{uri}");
    }
    let queries = h.mail_queries.queries();
    assert!(queries[0].tagged);
    assert_eq!(queries[0].left_out, Some(true));
    assert_eq!(queries[0].from.len(), 1);
    assert_eq!(queries[0].text.len(), 1);
    assert_eq!(queries[0], queries[1]);
    assert_eq!(queries[0], queries[2]);
}

#[tokio::test]
async fn counts_name_each_tag_and_null_for_none() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "GET", COUNTS, &token).await;
    assert_eq!(json(res).await, json!({"total": 0, "tags": []}));
    h.mail_queries.set_counts(MailCounts {
        total: 5,
        tags: vec![
            TagCount {
                tag: Some(TagKey::from_stored("work").unwrap()),
                count: 3,
            },
            TagCount {
                tag: None,
                count: 2,
            },
        ],
    });
    let res = send_auth(&h.router, "GET", COUNTS, &token).await;
    assert_eq!(
        json(res).await,
        json!({"total": 5, "tags": [{"tag": "work", "count": 3}, {"tag": null, "count": 2}]})
    );
}

#[tokio::test]
async fn senders_carry_their_address_name_and_count() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let sender = |address, name: Option<&str>, count| SenderCount {
        address: EmailAddress::parse(address).unwrap(),
        name: name.map(str::to_owned),
        count,
    };
    h.mail_queries.set_senders(vec![
        sender("news@example.test", Some("Example News"), 41),
        sender("shop@example.test", None, 2),
    ]);
    let res = send_auth(&h.router, "GET", &format!("{SENDERS}?limit=10"), &token).await;
    assert_eq!(
        json(res).await,
        json!({"senders": [
            {"address": "news@example.test", "name": "Example News", "count": 41},
            {"address": "shop@example.test", "name": null, "count": 2},
        ]})
    );
    assert_eq!(h.mail_queries.queries()[0].limit, 10);
}

#[tokio::test]
async fn counts_refuse_what_the_list_refuses() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for uri in [COUNTS, SENDERS] {
        let res = send_auth(&h.router, "GET", &format!("{uri}?tag=unknown"), &token).await;
        assert_eq!(res.status(), 422, "{uri}");
    }
    assert!(h.mail_queries.queries().is_empty());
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
async fn a_search_is_bounded() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let status = async |query: String| {
        let uri = format!("{MAILS}?{query}");
        send_auth(&h.router, "GET", &uri, &token).await.status()
    };
    for name in ["text", "from"] {
        let long = |length| format!("{name}={}", "a".repeat(length));
        assert_eq!(status(long(200)).await, 200, "{name}");
        assert_eq!(status(long(201)).await, 422, "{name}");
        let many = |count| vec![format!("{name}=a"); count].join("&");
        assert_eq!(status(many(10)).await, 200, "{name}");
        assert_eq!(status(many(11)).await, 422, "{name}");
    }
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
        "sender=",
        "sender=nobody",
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
        "text=",
        "from=",
        // Neither a letter nor a digit.
        "text=%26",
        "from=%20",
        "text=facture&text=-",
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
        items: vec![MailSummary {
            spam_confirmed: true,
            left_out: true,
            ..summary()
        }],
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
                "muted": true,
                "gone": false,
                "spam_confirmed": true,
                "left_out": true,
                "to_reply": false,
                "waiting": true,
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
        corrected: None,
        review: None,
    }
}

#[tokio::test]
async fn one_mail_is_read_with_its_facts_and_its_text() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let mut detail = mail_detail();
    detail.mail.left_out = true;
    detail.mail.to_reply = true;
    detail.mail.waiting = false;
    h.mail_queries.add_detail(detail);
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
            "muted": true,
            "gone": false,
            "spam_confirmed": false,
            "left_out": true,
            "to_reply": true,
            "waiting": false,
            "summary": "A summary",
            "authenticated": true,
            "reason": "A reason",
            "gone_since": "2026-12-08T09:00:00Z",
            "text": "Hello Alice",
            "text_truncated": false,
            "formatted": true,
            "corrected": null
        })
    );
}

#[tokio::test]
async fn a_conversation_gives_its_mails_as_the_list_does_and_how_many_there_are() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let page = MailListPage {
        items: vec![summary()],
        total: 1,
        next: None,
    };
    h.mail_queries.set_page(page);
    let conversation = Conversation {
        mails: vec![summary()],
        total: 240,
    };
    h.mail_queries
        .add_conversation(MailId::new(7), conversation);
    let listed = json(send_auth(&h.router, "GET", MAILS, &token).await).await;
    let uri = format!("{MAILS}/7/conversation");
    let res = send_auth(&h.router, "GET", &uri, &token).await;
    assert_eq!(res.status(), 200);
    let expected = json!({"mails": listed["items"], "total": 240});
    assert_eq!(json(res).await, expected);
    assert_eq!(send(&h.router, "GET", &uri).await.status(), 401);
    for id in ["8", "seven"] {
        let uri = format!("{MAILS}/{id}/conversation");
        let res = send_auth(&h.router, "GET", &uri, &token).await;
        assert_eq!(res.status(), 404, "{id}");
        assert_eq!(json(res).await["error"]["code"], "not_found", "{id}");
    }
}

#[tokio::test]
async fn the_grouped_list_takes_the_filters_of_the_list_and_gives_its_mails() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let position = MailPosition {
        received_at: "2026-12-08T09:00:00Z".parse().unwrap(),
        id: MailId::new(7),
    };
    h.mail_queries.set_page(MailListPage {
        items: vec![summary()],
        total: 1,
        next: Some(position),
    });
    h.mail_queries.set_grouped(ConversationListPage {
        items: vec![ConversationSummary {
            id: MailId::new(3),
            mails: vec![summary()],
            count: 4,
            participants: vec!["Ann".into(), "bob@example.test".into()],
            user_wrote: true,
        }],
        total: 12,
        next: Some(position),
    });
    let filters = "location=inbox&unread=true&limit=2&before=1796720400000_7";
    let listed = send_auth(&h.router, "GET", &format!("{MAILS}?{filters}"), &token).await;
    let listed = json(listed).await;
    let uri = format!("{CONVERSATIONS}?{filters}");
    let res = send_auth(&h.router, "GET", &uri, &token).await;
    assert_eq!(res.status(), 200);
    let expected = json!({
        "items": [{
            "id": 3,
            "mails": listed["items"],
            "count": 4,
            "participants": ["Ann", "bob@example.test"],
            "user_wrote": true
        }],
        "total": 12,
        "next_before": listed["next_before"]
    });
    assert_eq!(json(res).await, expected);
    let queries = h.mail_queries.queries();
    assert_eq!(queries[0], queries[1]);
    assert!(queries[1].unread && queries[1].before.is_some());

    assert_eq!(send(&h.router, "GET", &uri).await.status(), 401);
    for wrong in ["limit=0", "limit=201", "before=x", "text=%20"] {
        let uri = format!("{CONVERSATIONS}?{wrong}");
        let res = send_auth(&h.router, "GET", &uri, &token).await;
        assert_eq!(res.status(), 422, "{wrong}");
    }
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

/// The job, once it is not running any more.
async fn ended(h: &Harness, token: &str, job: i64) -> serde_json::Value {
    let mut answer = json!(null);
    for _ in 0..100 {
        tokio::task::yield_now().await;
        let res = send_auth(&h.router, "GET", &format!("/api/v1/jobs/{job}"), token).await;
        answer = json(res).await;
        if answer["status"] != "running" {
            break;
        }
    }
    answer
}

#[tokio::test]
async fn marking_several_mails_answers_with_a_job_that_runs() {
    let (h, provider, id, token) = one_mail().await;
    h.mails.edit(id, |_, now| now.is_read = Some(true));
    let body = json!({"ids": [id.get(), 999], "read": false});
    let res = send_body(&h, "POST", &format!("{MAILS}/read"), &token, body).await;
    assert_eq!(res.status(), 202);
    let job = json(res).await["job_id"].as_i64().unwrap();
    let answer = ended(&h, &token, job).await;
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

#[tokio::test]
async fn locking_a_mail_says_where_its_mailbox_stands() {
    let (h, provider, id, token) = one_mail().await;
    let uri = format!("{MAILS}/{}/lock", id.get());
    let lock = async |locked: bool| {
        let res = send_body(&h, "PUT", &uri, &token, json!({"locked": locked})).await;
        assert_eq!(res.status(), 200);
        json(res).await
    };
    assert_eq!(lock(true).await, json!({"mailbox": "written"}));
    assert_eq!(provider.calls(), ["set_locked m1 true"]);
    assert_eq!(h.mails.lock(id), (true, true));
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));

    // Out of reach: the server holds it all the same.
    provider.fail_next(MailProviderError::Unavailable {
        detail: "invented".to_owned(),
        retry_at: None,
    });
    assert_eq!(lock(false).await, json!({"mailbox": "waiting"}));
    assert_eq!(h.mails.lock(id), (false, true));
    assert_eq!(lock(false).await, json!({"mailbox": "written"}));

    provider.refuse_locks("m1", true);
    assert_eq!(lock(true).await, json!({"mailbox": "unsupported"}));
    assert_eq!(h.mails.lock(id), (true, false));
}

#[tokio::test]
async fn locking_an_unknown_mail_or_one_missing_from_its_mailbox_is_not_found() {
    let (h, provider, id, token) = one_mail().await;
    h.mails.edit(id, |_, now| now.gone_since = Some(at(9)));
    for unknown in [999, id.get()] {
        let uri = format!("{MAILS}/{unknown}/lock");
        let res = send_body(&h, "PUT", &uri, &token, json!({"locked": true})).await;
        assert_eq!(res.status(), 404, "{unknown}");
        assert_eq!(json(res).await["error"]["code"], "not_found");
    }
    assert_eq!(h.mails.lock(id), (false, false));
    assert!(provider.calls().is_empty());
}

#[tokio::test]
async fn locking_several_mails_answers_with_a_job_that_runs() {
    let (h, provider, id, token) = one_mail().await;
    let body = |locked| json!({"ids": [id.get(), 999], "locked": locked});
    let uri = format!("{MAILS}/lock");
    let job = job_of(send_body(&h, "POST", &uri, &token, body(true)).await).await;
    let answer = ended(&h, &token, job).await;
    assert_eq!(answer["kind"], "mails_lock");
    assert_eq!([&answer["done"], &answer["failed"]], [2, 1]);
    assert_eq!(answer["counters"], json!(null));
    assert_eq!(provider.calls(), ["set_locked m1 true"]);
    assert_eq!(h.mails.lock(id), (true, true));
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));

    provider.refuse_locks("m1", true);
    let job = job_of(send_body(&h, "POST", &uri, &token, body(false)).await).await;
    let answer = ended(&h, &token, job).await;
    assert_eq!(answer["counters"], json!({"unsupported": 1}));
    assert_eq!(h.mails.lock(id), (false, true));
}

#[tokio::test]
async fn locking_several_mails_takes_one_to_a_thousand() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for (count, status) in [(0, 422), (1, 202), (1000, 202), (1001, 422)] {
        let ids: Vec<i64> = (1..=count).collect();
        let body = json!({"ids": ids, "locked": true});
        let res = send_body(&h, "POST", &format!("{MAILS}/lock"), &token, body).await;
        assert_eq!(res.status(), status, "{count}");
    }
}

#[tokio::test]
async fn locking_requires_a_token() {
    let h = harness();
    for (method, uri) in [("PUT", "/7/lock"), ("POST", "/lock")] {
        let res = send(&h.router, method, &format!("{MAILS}{uri}")).await;
        assert_eq!(res.status(), 401, "{uri}");
    }
}

/// `m1` in the conversation `t1`.
async fn one_mail_of_a_conversation() -> (Harness, Arc<FakeMailProvider>, MailId, String) {
    let (h, provider, id, token) = one_mail().await;
    h.mails.edit(id, |mail, _| {
        mail.meta.thread = Some(domain::ThreadId::new("t1").unwrap());
    });
    (h, provider, id, token)
}

#[tokio::test]
async fn muting_a_conversation_names_what_it_archives_and_the_job_to_undo() {
    let (h, provider, id, token) = one_mail_of_a_conversation().await;
    let uri = format!("{MAILS}/{}/mute", id.get());
    let mute = async |muted: bool| {
        let res = send_body(&h, "PUT", &uri, &token, json!({"muted": muted})).await;
        assert_eq!(res.status(), 200);
        json(res).await
    };
    let answer = mute(true).await;
    assert_eq!(answer["archiving"], json!([id.get()]));
    let job = answer["job_id"].as_i64().unwrap();
    let ended_job = ended(&h, &token, job).await;
    assert_eq!(ended_job["kind"], "mails_move");
    assert_eq!(ended_job["counters"], json!({"moved": 1}));
    assert_eq!(
        provider.mail("m1").unwrap().meta.location,
        Location::Archive
    );
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));

    // Nothing is left to archive.
    let nothing = json!({"job_id": null, "archiving": []});
    assert_eq!(mute(true).await, nothing);
    assert_eq!(mute(false).await, nothing);

    let undo = format!("{MAILS}/moves/{job}/undo");
    let undo = job_of(send_body(&h, "POST", &undo, &token, json!({})).await).await;
    ended(&h, &token, undo).await;
    assert_eq!(provider.mail("m1").unwrap().meta.location, Location::Inbox);
}

#[tokio::test]
async fn muting_needs_a_mail_with_a_conversation() {
    let (h, _, id, token) = one_mail().await;
    for (id, status, code) in [(id.get(), 409, "no_conversation"), (999, 404, "not_found")] {
        let uri = format!("{MAILS}/{id}/mute");
        let res = send_body(&h, "PUT", &uri, &token, json!({"muted": true})).await;
        assert_eq!(res.status(), status);
        assert_eq!(json(res).await["error"]["code"], code);
    }
    let res = send(&h.router, "PUT", &format!("{MAILS}/1/mute")).await;
    assert_eq!(res.status(), 401);
}

#[tokio::test]
async fn a_corrected_and_confirmed_mail_says_so() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let spam = TagKey::from_stored("spam").unwrap();
    for (id, from, by_claude, expected) in [
        (
            7,
            Some(spam),
            true,
            json!({"from": "spam", "by_claude": true}),
        ),
        (8, None, false, json!({"from": null, "by_claude": false})),
    ] {
        h.mail_queries.add_detail(MailDetail {
            mail: MailSummary {
                id: MailId::new(id),
                spam_confirmed: true,
                ..summary()
            },
            corrected: Some(ports::Corrected { from, by_claude }),
            ..mail_detail()
        });
        let uri = format!("{MAILS}/{id}");
        let body = json(send_auth(&h.router, "GET", &uri, &token).await).await;
        assert_eq!(body["corrected"], expected);
        assert_eq!(body["spam_confirmed"], true);
    }
}

#[tokio::test]
async fn correcting_a_tag_answers_with_what_undoes_it() {
    let (h, provider, id, token) = one_mail().await;
    let flag = format!("{MAILS}/{}/phishing", id.get());
    let res = send_body(&h, "PUT", &flag, &token, json!({"phishing": true})).await;
    assert_eq!(res.status(), 204);
    let uri = format!("{MAILS}/{}/tag", id.get());
    let first = h.mails.sorting(id);
    let tag = application::tag_of(&first).map(|key| key.as_str().to_owned());
    let before = json!({"tag": tag, "is_phishing": true});
    let res = send_body(&h, "PUT", &uri, &token, json!({"tag": "work"})).await;
    assert_eq!(res.status(), 200);
    let answer = json(res).await;
    assert_eq!(answer, json!({"before": before}));
    assert_eq!(provider.tags("m1"), ["work"]);
    assert!(!h.mails.sorting(id).is_phishing);
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));

    let undo = answer["before"].clone();
    let res = send_body(&h, "PUT", &uri, &token, undo).await;
    assert_eq!(res.status(), 200);
    assert_eq!(h.mails.sorting(id), first);
}

#[tokio::test]
async fn a_correction_goes_on_once_the_client_has_left() {
    let (h, provider, id, token) = one_mail().await;
    let held = h.sync.mail(id).await;
    let uri = format!("{MAILS}/{}/tag", id.get());
    {
        let asked = send_body(&h, "PUT", &uri, &token, json!({"tag": "work"}));
        let left = tokio::time::timeout(std::time::Duration::from_millis(50), asked).await;
        assert!(left.is_err());
    }
    assert!(provider.tags("m1").is_empty());
    drop(held);
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(provider.tags("m1"), ["work"]);
    assert!(h.mails.sorting(id).correction.is_some());
}

#[tokio::test]
async fn a_refused_correction_says_why() {
    let (h, provider, id, token) = one_mail().await;
    let tag = async |id: i64, body: serde_json::Value| {
        let uri = format!("{MAILS}/{id}/tag");
        let res = send_body(&h, "PUT", &uri, &token, body).await;
        (
            res.status().as_u16(),
            json(res).await["error"]["code"].clone(),
        )
    };
    let id = id.get();
    // Without `tag`, nothing says that no tag is asked for.
    for body in [json!({}), json!({"is_phishing": true}), json!({"tag": 1})] {
        assert_eq!(tag(id, body).await, (422, json!("invalid_request")));
    }
    for name in ["unknown", "", "deleted"] {
        let refused = tag(id, json!({"tag": name})).await;
        assert_eq!(refused, (422, json!("unknown_tag")), "{name}");
    }
    assert_eq!(
        tag(999, json!({"tag": "spam"})).await,
        (404, json!("not_found"))
    );
    for error in [
        ports::MailProviderError::Rejected {
            detail: "invented".to_owned(),
        },
        ports::MailProviderError::Unavailable {
            detail: "invented".to_owned(),
            retry_at: None,
        },
    ] {
        provider.fail_on("set_tag", error);
        let refused = tag(id, json!({"tag": "spam"})).await;
        assert_eq!(refused, (503, json!("provider_unavailable")));
    }
    let mail = MailId::new(id);
    h.mails.edit(mail, |mail, _| mail.source = Location::Sent);
    assert_eq!(
        tag(id, json!({"tag": "spam"})).await,
        (409, json!("mail_sent"))
    );
    assert!(h.mails.audit().is_empty());
}

#[tokio::test]
async fn phishing_is_flagged_then_cleared() {
    let (h, provider, id, token) = one_mail().await;
    let flag = async |id: i64, phishing: bool| {
        let uri = format!("{MAILS}/{id}/phishing");
        let body = json!({"phishing": phishing});
        send_body(&h, "PUT", &uri, &token, body).await.status()
    };
    for phishing in [true, false] {
        assert_eq!(flag(id.get(), phishing).await, 204);
        assert_eq!(h.mails.sorting(id).is_phishing, phishing);
    }
    assert_eq!(flag(999, true).await, 404);
    assert!(provider.calls().is_empty());
}

#[tokio::test]
async fn confirming_spam_names_the_mails_that_changed() {
    let (h, _, id, token) = one_mail().await;
    let uri = format!("{MAILS}/confirm-spam");
    let confirm = async |ids: serde_json::Value, confirmed: bool| {
        let body = json!({"ids": ids, "confirmed": confirmed});
        send_body(&h, "POST", &uri, &token, body).await
    };
    let id = id.get();
    // In the inbox: left alone.
    let none = json!({"changed": []});
    assert_eq!(json(confirm(json!([id]), true).await).await, none);
    h.mails
        .edit(MailId::new(id), |_, now| now.location = Location::Junk);
    for confirmed in [true, false] {
        let res = confirm(json!([id, 999]), confirmed).await;
        assert_eq!(res.status(), 200);
        assert_eq!(json(res).await, json!({"changed": [id]}));
    }
    let many: Vec<i64> = (1..=1_001).collect();
    assert_eq!(confirm(json!(many[..1_000]), true).await.status(), 200);
    for ids in [json!([]), json!(many)] {
        assert_eq!(confirm(ids, true).await.status(), 422);
    }
}

#[tokio::test]
async fn leaving_out_names_the_mails_that_changed() {
    let (h, provider, id, token) = one_mail().await;
    let uri = format!("{MAILS}/leave-out");
    let leave_out = async |ids: serde_json::Value, left_out: bool| {
        let body = json!({"ids": ids, "left_out": left_out});
        send_body(&h, "POST", &uri, &token, body).await
    };
    let id = id.get();
    for left_out in [true, false] {
        for changed in [json!([id]), json!([])] {
            let res = leave_out(json!([id, 999]), left_out).await;
            assert_eq!(res.status(), 200);
            assert_eq!(json(res).await, json!({"changed": changed}));
        }
    }
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));
    assert!(provider.calls().is_empty());
    let many: Vec<i64> = (1..=1_001).collect();
    assert_eq!(leave_out(json!(many[..1_000]), true).await.status(), 200);
    for ids in [json!([]), json!(many)] {
        assert_eq!(leave_out(ids, true).await.status(), 422);
    }
}

#[tokio::test]
async fn to_reply_and_waiting_are_two_filters() {
    let query = received("?to_reply=true").await;
    assert_eq!((query.to_reply, query.waiting), (true, false));
    let query = received("?waiting=true").await;
    assert_eq!((query.to_reply, query.waiting), (false, true));
}

#[tokio::test]
async fn settling_names_the_mails_that_changed() {
    let (h, provider, id, token) = one_mail().await;
    let uri = format!("{MAILS}/settle");
    let settle = async |ids: serde_json::Value, settled: bool| {
        let body = json!({"ids": ids, "settled": settled});
        send_body(&h, "POST", &uri, &token, body).await
    };
    let id = id.get();
    for settled in [true, false] {
        for changed in [json!([id]), json!([])] {
            let res = settle(json!([id, 999]), settled).await;
            assert_eq!(res.status(), 200);
            assert_eq!(json(res).await, json!({"changed": changed}));
        }
    }
    let audit = h.mails.audit();
    assert_eq!(audit[0].actor.label.as_deref(), Some("Phone"));
    use domain::AuditAction::{Settled, Unsettled};
    assert_eq!([audit[0].action, audit[1].action], [Settled, Unsettled]);
    assert!(provider.calls().is_empty());
    let many: Vec<i64> = (1..=1_001).collect();
    assert_eq!(settle(json!(many[..1_000]), true).await.status(), 200);
    for ids in [json!([]), json!(many)] {
        assert_eq!(settle(ids, true).await.status(), 422);
    }
}

#[tokio::test]
async fn each_read_gets_the_window_of_the_moment() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    h.mail_queries.add_detail(mail_detail());
    let alone = Conversation {
        mails: vec![],
        total: 0,
    };
    h.mail_queries.add_conversation(MailId::new(7), alone);
    let conversation = "/api/v1/mails/7/conversation";
    for uri in [
        MAILS,
        CONVERSATIONS,
        COUNTS,
        SENDERS,
        "/api/v1/mails/7",
        conversation,
    ] {
        h.mail_queries.forget_window();
        assert_eq!(send_auth(&h.router, "GET", uri, &token).await.status(), 200);
        let expected = common::FOLLOW_UP.window(ports::Clock::now(&*h.clock));
        assert_eq!(h.mail_queries.window(), Some(expected), "{uri}");
    }
}

#[tokio::test]
async fn corrections_need_a_token() {
    let h = harness();
    for (method, path) in [
        ("PUT", "1/tag"),
        ("PUT", "1/phishing"),
        ("POST", "confirm-spam"),
        ("POST", "leave-out"),
        ("POST", "settle"),
    ] {
        let res = send(&h.router, method, &format!("{MAILS}/{path}")).await;
        assert_eq!(res.status(), 401, "{path}");
    }
}

async fn job_of(res: axum::response::Response) -> i64 {
    assert_eq!(res.status(), 202);
    json(res).await["job_id"].as_i64().unwrap()
}

#[tokio::test]
async fn moving_mails_answers_with_a_job_that_is_undone_once() {
    let (h, provider, id, token) = one_mail().await;
    let body = json!({"ids": [id.get(), 999], "to": "trash"});
    let moved = job_of(send_body(&h, "POST", &format!("{MAILS}/move"), &token, body).await).await;
    let answer = ended(&h, &token, moved).await;
    assert_eq!(answer["kind"], "mails_move");
    assert_eq!([&answer["done"], &answer["failed"]], [2, 1]);
    assert_eq!(answer["counters"], json!({"moved": 1}));
    assert_eq!(h.mails.now(id).unwrap().location, Location::Trash);
    assert_eq!(h.mails.audit()[0].actor.label.as_deref(), Some("Phone"));

    let undo = format!("{MAILS}/moves/{moved}/undo");
    let job = job_of(send_auth(&h.router, "POST", &undo, &token).await).await;
    let answer = ended(&h, &token, job).await;
    assert_eq!(answer["kind"], "mails_move_undo");
    assert_eq!(answer["counters"], json!({"moved": 1}));
    assert_eq!(h.mails.now(id).unwrap().location, Location::Inbox);
    assert_eq!(
        provider.calls(),
        [
            "locate m1",
            "move_to m1 Inbox Trash",
            "locate m1",
            "move_to m1 Trash Inbox"
        ]
    );

    let again = send_auth(&h.router, "POST", &undo, &token).await;
    assert_eq!(again.status(), 409);
    assert_eq!(json(again).await["error"]["code"], "move_already_undone");
    // An undo is not a move to undo.
    for job in [job, 999] {
        let undo = format!("{MAILS}/moves/{job}/undo");
        let res = send_auth(&h.router, "POST", &undo, &token).await;
        assert_eq!(res.status(), 404);
        assert_eq!(json(res).await["error"]["code"], "not_found");
    }
}

#[tokio::test]
async fn each_target_has_its_name_and_no_other() {
    for (to, location, status) in [
        ("archive", Location::Archive, 202),
        ("junk", Location::Junk, 202),
        ("trash", Location::Trash, 202),
        // Already there.
        ("inbox", Location::Inbox, 202),
        ("sent", Location::Inbox, 422),
        ("folder", Location::Inbox, 422),
        ("delete", Location::Inbox, 422),
    ] {
        let (h, _, id, token) = one_mail().await;
        let body = json!({"ids": [id.get()], "to": to});
        let res = send_body(&h, "POST", &format!("{MAILS}/move"), &token, body).await;
        assert_eq!(res.status(), status, "{to}");
        if status == 202 {
            let job = job_of(res).await;
            ended(&h, &token, job).await;
        }
        assert_eq!(h.mails.now(id).unwrap().location, location, "{to}");
    }
}

#[tokio::test]
async fn moving_takes_one_to_a_thousand_mails() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for (count, status) in [(0, 422), (1, 202), (1000, 202), (1001, 422)] {
        let ids: Vec<i64> = (1..=count).collect();
        let body = json!({"ids": ids, "to": "archive"});
        let res = send_body(&h, "POST", &format!("{MAILS}/move"), &token, body).await;
        assert_eq!(res.status(), status, "{count}");
    }
}

#[tokio::test]
async fn archiving_a_sender_says_how_many_then_does_it() {
    let (h, _, id, token) = one_mail().await;
    let sender = EmailAddress::parse("news@example.test").unwrap();
    h.mails
        .edit(id, |mail, _| mail.meta.sender = Some(sender.clone()));
    let uri = format!("{MAILS}/archive-sender");
    let count = async || {
        let uri = format!("{uri}?sender={}", sender.as_str());
        json(send_auth(&h.router, "GET", &uri, &token).await).await
    };
    assert_eq!(count().await, json!({"count": 1}));
    let body = json!({"sender": sender.as_str()});
    let job = job_of(send_body(&h, "POST", &uri, &token, body).await).await;
    let answer = ended(&h, &token, job).await;
    assert_eq!(answer["kind"], "mails_move");
    assert_eq!(answer["counters"], json!({"moved": 1}));
    assert_eq!(h.mails.now(id).unwrap().location, Location::Archive);
    assert_eq!(count().await, json!({"count": 0}));

    for bad in ["", "nobody"] {
        let res = send_auth(&h.router, "GET", &format!("{uri}?sender={bad}"), &token).await;
        assert_eq!(res.status(), 422, "{bad}");
        let res = send_body(&h, "POST", &uri, &token, json!({"sender": bad})).await;
        assert_eq!(res.status(), 422, "{bad}");
    }
}

#[tokio::test]
async fn trusting_a_sender_says_what_it_does_then_does_it() {
    let (h, provider, id, token) = one_mail().await;
    let junk = Location::Junk;
    h.mails.edit(id, |mail, now| {
        mail.meta.sender = Some(EmailAddress::parse("news@shop.test").unwrap());
        mail.meta.dmarc_passed = true;
        now.location = junk.clone();
    });
    provider.set_box_location("m1", junk.clone());
    // Another one of that sender.
    let second = domain::ProviderMailId::new("m2").unwrap();
    let mut fetched = provider.mail("m1").unwrap();
    fetched.meta.provider_id = second.clone();
    provider.insert(fetched);
    let (_, mut other, _) = h.mails.rows().remove(0);
    other.meta.provider_id = second;
    other.meta.location = junk.clone();
    ports::MailRepository::insert(&*h.mails, other, None)
        .await
        .unwrap();
    let uri = format!("{MAILS}/{}/trust-sender", id.get());
    let preview = async || json(send_auth(&h.router, "GET", &uri, &token).await).await;
    let mut expected = json!({
        "pattern": "shop.test",
        "kind": "domain",
        "trusted": false,
        "rescues_mail": true,
        "others": 1,
    });
    assert_eq!(preview().await, expected);

    let job = job_of(send_auth(&h.router, "POST", &uri, &token).await).await;
    let answer = ended(&h, &token, job).await;
    assert_eq!(answer["kind"], "mails_move");
    assert_eq!(answer["counters"], json!({"moved": 2}));
    assert_eq!(h.mails.now(id).unwrap().location, Location::Inbox);
    expected["trusted"] = json!(true);
    expected["rescues_mail"] = json!(false);
    expected["others"] = json!(0);
    assert_eq!(preview().await, expected);

    let undo = format!("{MAILS}/moves/{job}/undo");
    let job = job_of(send_auth(&h.router, "POST", &undo, &token).await).await;
    ended(&h, &token, job).await;
    assert_eq!(h.mails.now(id).unwrap().location, junk);
    assert_eq!(preview().await["trusted"], false);
}

#[tokio::test]
async fn a_sender_that_cannot_be_trusted_has_its_code() {
    let (h, _, id, token) = one_mail().await;
    let refused = async |id: i64, status: u16, code: &str| {
        for method in ["GET", "POST"] {
            let uri = format!("{MAILS}/{id}/trust-sender");
            let res = send_auth(&h.router, method, &uri, &token).await;
            assert_eq!(res.status(), status, "{method} {code}");
            assert_eq!(json(res).await["error"]["code"], code);
        }
    };
    h.mails.edit(id, |mail, _| mail.meta.dmarc_passed = false);
    refused(id.get(), 409, "sender_not_verified").await;
    h.mails.edit(id, |mail, _| mail.source = Location::Sent);
    refused(id.get(), 409, "mail_sent").await;
    refused(999, 404, "not_found").await;
}

#[tokio::test]
async fn moving_requires_a_token() {
    let h = harness();
    for (method, uri) in [
        ("POST", "/move"),
        ("POST", "/moves/1/undo"),
        ("GET", "/archive-sender?sender=a@example.test"),
        ("POST", "/archive-sender"),
        ("GET", "/1/trust-sender"),
        ("POST", "/1/trust-sender"),
    ] {
        let res = send(&h.router, method, &format!("{MAILS}{uri}")).await;
        assert_eq!(res.status(), 401, "{uri}");
    }
}
