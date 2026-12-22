//! The reception date fallback is logged with its source and a code, never
//! the mail id or the header value. Alone in its file: a log capture shares
//! tracing's per-process callsite cache with every other test of the file.

mod common;

use std::sync::{Arc, Mutex};

use application::testing::RecordingSink;
use chrono::{TimeZone, Utc};
use common::*;
use domain::{AccountId, ProviderMailId};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const LABELS: &str = include_str!("fixtures/labels.json");
const PLAIN: &str = include_str!("fixtures/message_plain.json");

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;

    fn make_writer(&'a self) -> LogBuffer {
        self.clone()
    }
}

#[tokio::test]
async fn fallback_is_logged_without_mail_id() {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let env = env().await;
    mount_token(&env.server).await;
    let provider = ports::MailConnector::open(
        &env.connector,
        AccountId::new(1),
        credentials(),
        Arc::new(RecordingSink::new()),
    )
    .await
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/labels"))
        .respond_with(json_response(LABELS))
        .mount(&env.server)
        .await;
    let mut message: Value = serde_json::from_str(PLAIN).unwrap();
    message["internalDate"] = json!("0");
    message["payload"]["headers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "Date", "value": "Wed, 31 Dec 2025 10:00:00 +0100"}));
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/messages/m1"))
        .and(query_param("format", "full"))
        .respond_with(json_response(&message.to_string()))
        .mount(&env.server)
        .await;

    let mail = provider
        .fetch(&ProviderMailId::new("m1").unwrap())
        .await
        .unwrap();

    assert_eq!(
        mail.meta.received_at,
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    );
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("received_at_fallback"), "{logs}");
    assert!(logs.contains("first_seen"), "{logs}");
    assert!(!logs.contains("date_header"), "{logs}");
    assert!(!logs.contains("m1"), "no mail id in the log: {logs}");
    assert!(
        !logs.contains("31 Dec"),
        "no header value in the log: {logs}"
    );
}

fn json_response(body: &str) -> ResponseTemplate {
    json(200, body)
}
