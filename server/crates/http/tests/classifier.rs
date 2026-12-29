mod common;

use common::{harness, harness_with_budget, json, pair, send, send_auth};
use domain::{Budget, EmailAddress, Language};
use ports::{ClassifierError, ClassifyRequest, MailToClassify};
use serde_json::json;

const URI: &str = "/api/v1/classifier/status";

fn request() -> ClassifyRequest {
    ClassifyRequest {
        mail: MailToClassify {
            sender: Some(EmailAddress::parse("alice@example.com").unwrap()),
            sender_name: None,
            recipients: vec![],
            received_at: chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 1, 1, 0, 0, 0)
                .unwrap(),
            subject: "Invented subject".to_owned(),
            has_unsubscribe: false,
            body: "Invented body.".to_owned(),
        },
        tags: vec![],
        language: Language::En,
    }
}

#[tokio::test]
async fn status_needs_a_token() {
    let h = harness();
    assert_eq!(send(&h.router, "GET", URI).await.status(), 401);
}

#[tokio::test]
async fn status_of_an_unlimited_budget() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({
            "engine": "api",
            "model": "invented-model",
            "month": "2026-01",
            "spent_nanodollars": 0,
            "budget_nanodollars": null,
            "warned": false,
            "reached": false,
            "paused_until": null,
            "usage": null
        })
    );
}

#[tokio::test]
async fn status_shows_the_budget() {
    let h = harness_with_budget(Budget::from_dollars(5).unwrap());
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await["budget_nanodollars"], 5_000_000_000u64);
}

#[tokio::test]
async fn status_fails_when_the_spend_cannot_be_read() {
    let h = harness_with_budget(Budget::from_dollars(5).unwrap());
    let (_, token) = pair(&h, "Phone").await;
    h.spend.fail_reads();
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(res.status(), 500);
}

#[tokio::test]
async fn status_shows_the_pause() {
    let h = harness_with_budget(Budget::from_dollars(5).unwrap());
    let (_, token) = pair(&h, "Phone").await;
    h.classifier.push(Err(ClassifierError::Unavailable {
        detail: "overloaded".to_owned(),
        retry_at: None,
        permanent: false,
    }));
    let _ = h.gate.classify(&request()).await;
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await["paused_until"], "2026-01-01T00:01:00Z");
}

#[tokio::test]
async fn status_shows_the_spend_and_the_warning() {
    let h = harness_with_budget(Budget::from_dollars(1).unwrap());
    let (_, token) = pair(&h, "Phone").await;
    h.spend.set(
        domain::Month::of(
            chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 1, 1, 0, 0, 0).unwrap(),
        ),
        ports::MonthSpend {
            spent: domain::Cost::from_nanodollars(850_000_000),
            ..ports::MonthSpend::default()
        },
    );
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(res.status(), 200);
    let body = json(res).await;
    assert_eq!(body["spent_nanodollars"], 850_000_000u64);
    assert_eq!(body["warned"], true);
    assert_eq!(body["reached"], false);
}

#[tokio::test]
async fn status_shows_the_usage_of_the_subscription() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let at = |hour| chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 1, 1, hour, 0, 0);
    let window = |kind, utilization, hour| ports::UsageWindow {
        kind,
        utilization,
        resets_at: at(hour).unwrap(),
    };
    h.classifier.set_usage(ports::SubscriptionUsage {
        observed_at: at(0).unwrap(),
        windows: vec![
            window(ports::UsageWindowKind::FiveHour, 0.13, 4),
            window(ports::UsageWindowKind::SevenDay, 0.71, 9),
        ],
    });
    let res = send_auth(&h.router, "GET", URI, &token).await;
    assert_eq!(
        json(res).await["usage"],
        json!({
            "observed_at": "2026-01-01T00:00:00Z",
            "windows": [
                {"window": "five_hour", "utilization": 0.13, "resets_at": "2026-01-01T04:00:00Z"},
                {"window": "seven_day", "utilization": 0.71, "resets_at": "2026-01-01T09:00:00Z"},
            ]
        })
    );
}
