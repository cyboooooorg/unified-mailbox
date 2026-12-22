//! The reception date fallback is logged with its source and a code, never
//! the mail id or the header value. Alone in its file: a log capture shares
//! tracing's per-process callsite cache with every other test of the file.

mod common;

use std::sync::{Arc, Mutex};

use application::testing::RecordingSink;
use common::*;
use domain::{AccountId, ProviderMailId};
use serde_json::{Value, json as value};
use wiremock::Mock;
use wiremock::matchers::{method, path};

const MESSAGE: &str = include_str!("fixtures/message.json");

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
    for (route, body) in [
        ("inbox", value!({"id": "id-inbox"})),
        ("msgfolderroot/childFolders", value!({"value": []})),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/v1.0/me/mailFolders/{route}")))
            .respond_with(json(200, &body.to_string()))
            .mount(&env.server)
            .await;
    }
    let mut message: Value = serde_json::from_str(MESSAGE).unwrap();
    message["receivedDateTime"] = value!("1970-01-01T00:00:00Z");
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/m1"))
        .respond_with(json(200, &message.to_string()))
        .mount(&env.server)
        .await;

    let mail = provider
        .fetch(&ProviderMailId::new("m1").unwrap())
        .await
        .unwrap();

    assert_eq!(mail.meta.received_at, now());
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("received_at_fallback"), "{logs}");
    assert!(logs.contains("first_seen"), "{logs}");
    assert!(!logs.contains("m1"), "no mail id in the log: {logs}");
    assert!(!logs.contains("1970"), "no date in the log: {logs}");
}
