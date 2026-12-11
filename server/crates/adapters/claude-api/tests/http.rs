//! The classifier against a local `wiremock` server: no network, no real key.

use std::sync::Arc;
use std::time::Duration;

use application::testing::FixedClock;
use chrono::{DateTime, TimeZone, Utc};
use classifier_prompt::MaxBodyChars;
use claude_api::{ClaudeApiClassifier, ClaudeApiConfig, ClaudeModel, DEFAULT_TIMEOUT, Effort};
use domain::{EmailAddress, Language, NoAnswer, default_tags};
use ports::{
    Billing, Classifier, ClassifierError, ClassifierOutcome, ClassifyRequest, Cost, MailToClassify,
    Secret,
};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "test-key-not-real";
const SUBJECT: &str = "Quarterly zebra invoice";

const END_TURN: &str = include_str!("fixtures/end_turn.json");
const END_TURN_OPUS: &str = include_str!("fixtures/end_turn_opus.json");
const USAGE_OVERFLOW: &str = include_str!("fixtures/usage_overflow.json");
const CACHED: &str = include_str!("fixtures/cached_usage.json");
const REFUSAL: &str = include_str!("fixtures/refusal.json");
const MAX_TOKENS: &str = include_str!("fixtures/max_tokens.json");
const OUTSIDE_TAGS: &str = include_str!("fixtures/category_outside_tags.json");
const BAD_JSON: &str = include_str!("fixtures/bad_json.json");
const NO_TEXT: &str = include_str!("fixtures/no_text.json");
const UNKNOWN_STOP: &str = include_str!("fixtures/unknown_stop.json");
const ERROR_CREDIT: &str = include_str!("fixtures/error_credit.json");
const ERROR_INVALID: &str = include_str!("fixtures/error_invalid.json");
const ERROR_OVERLOADED: &str = include_str!("fixtures/error_overloaded.json");

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 1, 8, 0, 0).unwrap()
}

fn config(server: &MockServer, model: ClaudeModel) -> ClaudeApiConfig {
    ClaudeApiConfig {
        api_key: Some(Secret::new(KEY.to_string())),
        model,
        effort: Effort::DEFAULT,
        max_body_chars: MaxBodyChars::DEFAULT,
        base_url: server.uri().parse().unwrap(),
        timeout: DEFAULT_TIMEOUT,
    }
}

fn classifier(config: ClaudeApiConfig) -> ClaudeApiClassifier {
    ClaudeApiClassifier::new(config, Arc::new(FixedClock::new(now()))).unwrap()
}

fn request() -> ClassifyRequest {
    ClassifyRequest {
        mail: MailToClassify {
            sender: Some(EmailAddress::parse("news@example.com").unwrap()),
            sender_name: Some("Example News".into()),
            recipients: vec![EmailAddress::parse("bob@example.com").unwrap()],
            received_at: Utc.with_ymd_and_hms(2026, 3, 1, 7, 55, 0).unwrap(),
            subject: SUBJECT.into(),
            has_unsubscribe: true,
            body: "Invented weekly digest.".into(),
        },
        tags: default_tags(),
        language: Language::En,
    }
}

async fn mock(server: &MockServer, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(response)
        .mount(server)
        .await;
}

fn json(status: u16, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body.to_owned(), "application/json")
}

async fn run(status: u16, body: &str) -> Result<ClassifierOutcome, ClassifierError> {
    let server = MockServer::start().await;
    mock(&server, json(status, body)).await;
    classifier(config(&server, ClaudeModel::Haiku55))
        .classify(&request())
        .await
}

#[tokio::test]
async fn classified() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", KEY))
        .respond_with(json(200, END_TURN))
        .mount(&server)
        .await;
    let outcome = classifier(config(&server, ClaudeModel::Haiku55))
        .classify(&request())
        .await
        .unwrap();
    let ClassifierOutcome::Classified {
        classification,
        usage,
    } = outcome
    else {
        panic!("expected Classified");
    };
    assert_eq!(classification.category.as_str(), "newsletter");
    assert_eq!(classification.spam_confidence.get(), 100);
    assert_eq!(usage.input_tokens, 1_000);
    assert_eq!(usage.output_tokens, 50);
    assert_eq!(usage.served_model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(usage.billing, Billing::Api);
    assert_eq!(usage.cost, Some(Cost::from_nanodollars(125_000)));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn served_model_from_response() {
    let server = MockServer::start().await;
    mock(&server, json(200, END_TURN_OPUS)).await;
    let outcome = classifier(config(&server, ClaudeModel::Opus55))
        .classify(&request())
        .await
        .unwrap();
    let ClassifierOutcome::Classified { usage, .. } = outcome else {
        panic!("expected Classified");
    };
    assert_eq!(usage.served_model.as_deref(), Some("claude-opus-4-8"));
    // 1,000 x 4,000 + 50 x 20,000: the unknown model is priced as Opus.
    assert_eq!(usage.cost, Some(Cost::from_nanodollars(5_000_000)));
}

#[tokio::test]
async fn huge_usage_saturates_instead_of_panicking() {
    let Ok(ClassifierOutcome::Classified { usage, .. }) = run(200, USAGE_OVERFLOW).await else {
        panic!("expected Classified");
    };
    assert_eq!(usage.input_tokens, u64::MAX);
    assert_eq!(usage.cost, Some(Cost::from_nanodollars(u64::MAX)));
}

#[tokio::test]
async fn refusal() {
    let Ok(ClassifierOutcome::NoAnswer { kind, usage }) = run(200, REFUSAL).await else {
        panic!("expected NoAnswer");
    };
    assert_eq!(kind, NoAnswer::Refused);
    assert_eq!(usage.input_tokens, 900);
    assert_eq!(usage.output_tokens, 0);
}

#[tokio::test]
async fn truncated() {
    let Ok(ClassifierOutcome::NoAnswer { kind, usage }) = run(200, MAX_TOKENS).await else {
        panic!("expected NoAnswer");
    };
    assert_eq!(kind, NoAnswer::Truncated);
    assert_eq!(usage.output_tokens, 4_096);
}

async fn rejected_detail(body: &str) -> String {
    match run(200, body).await {
        Err(ClassifierError::Rejected {
            detail,
            usage: Some(usage),
        }) => {
            assert_eq!(usage.billing, Billing::Api);
            detail
        }
        other => panic!("expected Rejected with usage, got {other:?}"),
    }
}

#[tokio::test]
async fn category_outside_tags() {
    assert_eq!(
        rejected_detail(OUTSIDE_TAGS).await,
        "classifier_unknown_category"
    );
}

#[tokio::test]
async fn bad_json_in_text() {
    assert_eq!(
        rejected_detail(BAD_JSON).await,
        "classifier_answer_invalid_json"
    );
}

#[tokio::test]
async fn no_text_block() {
    assert_eq!(rejected_detail(NO_TEXT).await, "claude_no_text");
}

#[tokio::test]
async fn unknown_stop_reason() {
    assert_eq!(
        rejected_detail(UNKNOWN_STOP).await,
        "claude_stop_pause_turn"
    );
}

#[tokio::test]
async fn status_mapping() {
    #[derive(Debug, PartialEq)]
    enum Kind {
        Rejected,
        Unavailable,
        Failed,
    }
    let cases = [
        (400, ERROR_CREDIT, Kind::Unavailable),
        (400, ERROR_INVALID, Kind::Rejected),
        (413, ERROR_INVALID, Kind::Rejected),
        (422, ERROR_INVALID, Kind::Rejected),
        (401, ERROR_INVALID, Kind::Unavailable),
        (403, ERROR_INVALID, Kind::Unavailable),
        (429, ERROR_INVALID, Kind::Unavailable),
        (500, ERROR_INVALID, Kind::Failed),
        (503, ERROR_OVERLOADED, Kind::Unavailable),
        (529, ERROR_OVERLOADED, Kind::Unavailable),
    ];
    for (status, body, expected) in cases {
        let kind = match run(status, body).await {
            Err(ClassifierError::Rejected { usage: None, .. }) => Kind::Rejected,
            Err(ClassifierError::Unavailable { .. }) => Kind::Unavailable,
            Err(ClassifierError::Failed { .. }) => Kind::Failed,
            other => panic!("status {status}: unexpected {other:?}"),
        };
        assert_eq!(kind, expected, "status {status}");
    }
}

#[tokio::test]
async fn permanent_flag_by_status() {
    let cases = [
        (400, ERROR_CREDIT, true),
        (401, ERROR_INVALID, true),
        (403, ERROR_INVALID, true),
        (429, ERROR_INVALID, false),
        (503, ERROR_OVERLOADED, false),
        (529, ERROR_OVERLOADED, false),
    ];
    for (status, body, expected) in cases {
        let Err(ClassifierError::Unavailable { permanent, .. }) = run(status, body).await else {
            panic!("status {status}: expected Unavailable");
        };
        assert_eq!(permanent, expected, "status {status}");
    }
    // A 400 that is not about credit is a bad request: rejected, never
    // an unavailable classifier.
    assert!(
        matches!(
            run(400, ERROR_INVALID).await,
            Err(ClassifierError::Rejected { .. })
        ),
        "plain 400: expected Rejected"
    );
}

#[tokio::test]
async fn detail_names_status_and_error_type() {
    let Err(ClassifierError::Unavailable { detail, .. }) = run(529, ERROR_OVERLOADED).await else {
        panic!("expected Unavailable");
    };
    assert_eq!(detail, "http 529 overloaded_error");
    let Err(ClassifierError::Failed { detail }) = run(500, "<html>oops</html>").await else {
        panic!("expected Failed");
    };
    assert_eq!(detail, "http 500");
}

async fn retry_at_for(retry_after: &str) -> Option<DateTime<Utc>> {
    retry_at_for_status(429, ERROR_INVALID, retry_after).await
}

async fn retry_at_for_status(status: u16, body: &str, retry_after: &str) -> Option<DateTime<Utc>> {
    let server = MockServer::start().await;
    mock(
        &server,
        json(status, body).insert_header("retry-after", retry_after),
    )
    .await;
    match classifier(config(&server, ClaudeModel::Haiku55))
        .classify(&request())
        .await
    {
        Err(ClassifierError::Unavailable { retry_at, .. }) => retry_at,
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

#[tokio::test]
async fn retry_after_seconds() {
    assert_eq!(
        retry_at_for("120").await,
        Some(Utc.with_ymd_and_hms(2026, 3, 1, 8, 2, 0).unwrap())
    );
}

#[tokio::test]
async fn retry_after_http_date() {
    assert_eq!(
        retry_at_for("Sun, 01 Mar 2026 09:00:00 GMT").await,
        Some(Utc.with_ymd_and_hms(2026, 3, 1, 9, 0, 0).unwrap())
    );
}

#[tokio::test]
async fn retry_after_garbage() {
    assert_eq!(retry_at_for("soon").await, None);
}

#[tokio::test]
async fn timeout_is_unavailable() {
    let server = MockServer::start().await;
    mock(
        &server,
        json(200, END_TURN).set_delay(Duration::from_secs(1)),
    )
    .await;
    let mut cfg = config(&server, ClaudeModel::Haiku55);
    cfg.timeout = Duration::from_millis(100);
    let result = classifier(cfg).classify(&request()).await;
    assert!(matches!(
        result,
        Err(ClassifierError::Unavailable { retry_at: None, .. })
    ));
}

#[tokio::test]
async fn unreadable_200_is_failed() {
    let Err(ClassifierError::Failed { detail }) = run(200, "{}").await else {
        panic!("expected Failed");
    };
    assert_eq!(detail, "claude_response_unreadable");
}

#[tokio::test]
async fn missing_key_sends_nothing() {
    let server = MockServer::start().await;
    mock(&server, json(200, END_TURN)).await;
    let mut cfg = config(&server, ClaudeModel::Haiku55);
    cfg.api_key = None;
    let result = classifier(cfg).classify(&request()).await;
    assert_eq!(
        result,
        Err(ClassifierError::Unavailable {
            detail: "anthropic_api_key_missing".into(),
            retry_at: None,
            permanent: true,
        })
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn no_tags_is_failed() {
    let server = MockServer::start().await;
    mock(&server, json(200, END_TURN)).await;
    let mut req = request();
    req.tags.clear();
    let result = classifier(config(&server, ClaudeModel::Haiku55))
        .classify(&req)
        .await;
    assert_eq!(
        result,
        Err(ClassifierError::Failed {
            detail: "classifier_no_tags".into()
        })
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn client_build_error_message_is_fixed() {
    assert_eq!(
        claude_api::ClientBuildError.to_string(),
        "cannot build the HTTP client"
    );
}

#[tokio::test]
async fn classifier_debug_hides_key() {
    let server = MockServer::start().await;
    let shown = format!("{:?}", classifier(config(&server, ClaudeModel::Haiku55)));
    assert!(shown.contains("claude-haiku-5-5"));
    assert!(!shown.contains(KEY));
}

#[tokio::test]
async fn detail_never_holds_mail_or_key() {
    let body = format!(
        r#"{{"type":"error","error":{{"type":"invalid_request_error","message":"bad {SUBJECT} {KEY}"}}}}"#
    );
    let Err(ClassifierError::Rejected { detail, .. }) = run(400, &body).await else {
        panic!("expected Rejected");
    };
    assert!(!detail.contains(SUBJECT));
    assert!(!detail.contains(KEY));
}

#[tokio::test]
async fn haiku_wire_format() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", KEY))
        .and(header("anthropic-version", "2026-10-21"))
        .and(header("content-type", "application/json"))
        .and(body_partial_json(serde_json::json!({
            "model": "claude-haiku-5-5",
            "output_config": {"effort": "low"},
        })))
        .respond_with(json(200, END_TURN))
        .expect(1)
        .mount(&server)
        .await;
    classifier(config(&server, ClaudeModel::Haiku55))
        .classify(&request())
        .await
        .unwrap();
    let received = server.received_requests().await.unwrap();
    assert!(received[0].headers.get("anthropic-beta").is_none());
    let body: serde_json::Value = serde_json::from_slice(&received[0].body).unwrap();
    assert!(body.get("fallbacks").is_none());
}

#[tokio::test]
async fn opus_wire_format() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", KEY))
        .and(header("anthropic-version", "2026-10-21"))
        .and(header("content-type", "application/json"))
        .and(header("anthropic-beta", "server-side-fallback-2026-07-01"))
        .and(body_partial_json(serde_json::json!({
            "model": "claude-opus-5-5",
            "output_config": {"effort": "low"},
            "fallbacks": "default",
        })))
        .respond_with(json(200, END_TURN_OPUS))
        .expect(1)
        .mount(&server)
        .await;
    classifier(config(&server, ClaudeModel::Opus55))
        .classify(&request())
        .await
        .unwrap();
}

#[tokio::test]
async fn cached_usage_counts_every_input_token_and_prices_each_rate() {
    let Ok(ClassifierOutcome::Classified { usage, .. }) = run(200, CACHED).await else {
        panic!("expected Classified");
    };
    assert_eq!(usage.input_tokens, 1_900);
    assert_eq!(usage.output_tokens, 100);
    assert_eq!(usage.cost, Some(Cost::from_nanodollars(165_000)));
}

#[tokio::test]
async fn credit_message_is_matched_case_insensitively() {
    let body = ERROR_CREDIT.replace("credit balance", "Credit Balance");
    assert!(body.contains("Your Credit Balance is too low"));
    let Err(ClassifierError::Unavailable { retry_at, .. }) = run(400, &body).await else {
        panic!("expected Unavailable");
    };
    assert_eq!(retry_at, None);
}

#[tokio::test]
async fn connection_refused_is_unavailable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let server = MockServer::start().await;
    let mut cfg = config(&server, ClaudeModel::Haiku55);
    cfg.base_url = format!("http://127.0.0.1:{port}").parse().unwrap();
    let result = classifier(cfg).classify(&request()).await;
    assert_eq!(
        result,
        Err(ClassifierError::Unavailable {
            detail: "claude_api_unreachable".into(),
            retry_at: None,
            permanent: false,
        })
    );
}

#[tokio::test]
async fn null_stop_reason_is_rejected() {
    let body = END_TURN.replace("\"stop_reason\": \"end_turn\"", "\"stop_reason\": null");
    assert!(body.contains("\"stop_reason\": null"));
    assert_eq!(rejected_detail(&body).await, "claude_stop_none");
}

#[tokio::test]
async fn retry_after_zero_is_now() {
    assert_eq!(retry_at_for("0").await, Some(now()));
}

#[tokio::test]
async fn retry_after_past_date_is_not_clamped() {
    assert_eq!(
        retry_at_for("Sat, 28 Feb 2026 08:00:00 GMT").await,
        Some(Utc.with_ymd_and_hms(2026, 2, 28, 8, 0, 0).unwrap())
    );
}

#[tokio::test]
async fn retry_after_out_of_range_is_none() {
    assert_eq!(retry_at_for("99999999999999999999").await, None);
}

#[tokio::test]
async fn retry_after_honoured_on_503_and_529() {
    for status in [503, 529] {
        assert_eq!(
            retry_at_for_status(status, ERROR_OVERLOADED, "120").await,
            Some(Utc.with_ymd_and_hms(2026, 3, 1, 8, 2, 0).unwrap()),
            "status {status}"
        );
    }
}
