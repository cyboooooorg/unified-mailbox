mod common;

use chrono::{TimeZone, Utc};
use common::{harness_with_audit, json, pair, send, send_auth};
use domain::{
    AUDIT_QUERY_MAX_CHARS, Actor, ActorKind, AuditAction, AuditEntry, AuditRecord, Changes,
    ClassifierEngine, ClassifierIdentity, DeviceId, DeviceName, Resource,
};
use ports::AuditPage;

const URI: &str = "/api/v1/audit";

#[tokio::test]
async fn requires_a_token() {
    let (h, _) = harness_with_audit();
    assert_eq!(send(&h.router, "GET", URI).await.status(), 401);
}

#[tokio::test]
async fn invalid_parameters_answer_422() {
    let (h, audit) = harness_with_audit();
    let (_, token) = pair(&h, "Phone").await;
    for query in [
        "actor=user",
        "resource=message",
        "action=obliterated",
        "since=yesterday",
        "until=2026-13-01",
        "limit=0",
        "limit=501",
        "limit=70000",
        "before=abc",
    ] {
        let res = send_auth(&h.router, "GET", &format!("{URI}?{query}"), &token).await;
        assert_eq!(res.status(), 422, "{query}");
        assert_eq!(
            json(res).await["error"]["code"],
            "invalid_request",
            "{query}"
        );
    }
    assert_eq!(audit.last_query(), None);
}

#[tokio::test]
async fn q_is_capped_at_200_characters_after_trimming() {
    let (h, audit) = harness_with_audit();
    let (_, token) = pair(&h, "Phone").await;

    let longest = "é".repeat(AUDIT_QUERY_MAX_CHARS);
    let padded = format!("%20%20{longest}%20");
    let uri = format!("{URI}?q={padded}");
    assert_eq!(
        send_auth(&h.router, "GET", &uri, &token).await.status(),
        200
    );
    assert_eq!(
        audit.last_query().unwrap().q.as_deref(),
        Some(longest.as_str())
    );

    let too_long = "é".repeat(AUDIT_QUERY_MAX_CHARS + 1);
    let res = send_auth(&h.router, "GET", &format!("{URI}?q={too_long}"), &token).await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn the_query_reaches_the_use_case() {
    let (h, audit) = harness_with_audit();
    let (_, token) = pair(&h, "Phone").await;
    let uri = format!(
        "{URI}?actor=device&actor_id=7&resource=tag&resource_id=work&action=updated\
         &account_id=3&since=2026-01-01T00:00:00Z&until=2026-02-01T00:00:00Z\
         &q=a%25b&before=40&limit=500"
    );
    assert_eq!(
        send_auth(&h.router, "GET", &uri, &token).await.status(),
        200
    );
    let q = audit.last_query().unwrap();
    assert_eq!(q.actor, Some(ActorKind::Device));
    assert_eq!(q.actor_id.as_deref(), Some("7"));
    assert_eq!(q.resource, Some(Resource::Tag));
    assert_eq!(q.resource_id.as_deref(), Some("work"));
    assert_eq!(q.action, Some(AuditAction::Updated));
    assert_eq!(q.account_id.map(|a| a.get()), Some(3));
    assert_eq!(
        q.since,
        Some(Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap())
    );
    assert_eq!(
        q.until,
        Some(Utc.with_ymd_and_hms(2026, 2, 1, 0, 0, 0).unwrap())
    );
    assert_eq!(q.q.as_deref(), Some("a%b"));
    assert_eq!(q.before, Some(40));
    assert_eq!(q.limit, 500);
}

#[tokio::test]
async fn limit_defaults_to_50() {
    let (h, audit) = harness_with_audit();
    let (_, token) = pair(&h, "Phone").await;
    assert_eq!(send_auth(&h.router, "GET", URI, &token).await.status(), 200);
    let q = audit.last_query().unwrap();
    assert_eq!(q.limit, 50);
    assert_eq!(q.before, None);
    assert_eq!(q.actor, None);
}

#[tokio::test]
async fn the_page_has_the_dto_shape() {
    let (h, audit) = harness_with_audit();
    let (_, token) = pair(&h, "Phone").await;
    let at = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let actor = Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap());
    let entry = AuditEntry::new(at, &actor, Resource::Tag, AuditAction::Updated)
        .resource_id("work")
        .resource_label("Work")
        .changes(Changes::diff([("name", "A".into(), "B".into())]));
    audit.set_page(AuditPage {
        items: vec![AuditRecord { id: 12, entry }],
        next_before: Some(12),
    });
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(res.status(), 200);
    let body = json(res).await;
    assert_eq!(body["next_before"], 12);
    let item = &body["items"][0];
    assert_eq!(item["id"], 12);
    assert_eq!(item["at"], "2026-01-01T12:00:00Z");
    assert_eq!(item["actor"]["kind"], "device");
    assert_eq!(item["actor"]["id"], "7");
    assert_eq!(item["actor"]["label"], "Test phone");
    assert_eq!(item["resource"]["kind"], "tag");
    assert_eq!(item["resource"]["id"], "work");
    assert_eq!(item["resource"]["label"], "Work");
    assert_eq!(item["account_id"], serde_json::Value::Null);
    assert_eq!(item["action"], "updated");
    assert_eq!(item["changes"]["name"], serde_json::json!(["A", "B"]));
    assert_eq!(item["details"], serde_json::Value::Null);
    assert_eq!(item["actor"]["detail"], serde_json::Value::Null);
}

#[tokio::test]
async fn a_claude_mail_entry_carries_the_actor_detail() {
    let (h, audit) = harness_with_audit();
    let (_, token) = pair(&h, "Phone").await;
    let at = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let identity = ClassifierIdentity {
        engine: ClassifierEngine::Api,
        model: "model-a".to_owned(),
        effort: None,
    };
    let actor = Actor::claude(&identity, Some("model-b"));
    let entry = AuditEntry::new(at, &actor, Resource::Mail, AuditAction::Classified);
    audit.set_page(AuditPage {
        items: vec![AuditRecord { id: 3, entry }],
        next_before: None,
    });
    let res = send_auth(&h.router, "GET", &format!("{URI}?resource=mail"), &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(audit.last_query().unwrap().resource, Some(Resource::Mail));
    let item = &json(res).await["items"][0];
    assert_eq!(item["resource"]["kind"], "mail");
    assert_eq!(item["action"], "classified");
    assert_eq!(item["actor"]["kind"], "claude");
    assert_eq!(
        item["actor"]["detail"],
        serde_json::json!({"engine": "api", "model": "model-a", "effort": null, "served_model": "model-b"})
    );
}

#[tokio::test]
async fn the_last_page_has_a_null_cursor() {
    let (h, audit) = harness_with_audit();
    let (_, token) = pair(&h, "Phone").await;
    audit.set_page(AuditPage::default());
    let body = json(send_auth(&h.router, "GET", URI, &token).await).await;
    assert_eq!(body, serde_json::json!({"items": [], "next_before": null}));
}
