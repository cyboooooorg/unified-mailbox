//! Shared helpers: a `wiremock` server standing for Microsoft, a connector
//! pointed at it and invented credentials. No test reaches the network.

#![allow(dead_code)] // Each test file uses its own subset.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use application::testing::{FixedClock, RecordingSink};
use chrono::{DateTime, TimeZone, Utc};
use outlook::{OutlookConfig, OutlookConnector, StoredCredentials};
use ports::{ProviderCredentials, Secret};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub const CLIENT_ID: &str = "client-id-test";
pub const CLIENT_SECRET: &str = "cs-test-not-real";
pub const REFRESH_TOKEN: &str = "rt-test-not-real";
pub const ACCESS_TOKEN: &str = "at-1";
pub const SCOPE: &str = "Mail.ReadWrite Mail.Send User.Read";
pub const REDIRECT_URI: &str = "https://mailbox.example.com/oauth/microsoft/callback";
pub const ME_PATH: &str = "/v1.0/me";
pub const TOKEN_PATH: &str = "/token";

pub const TOKEN: &str = include_str!("../fixtures/token.json");
pub const ME: &str = include_str!("../fixtures/me.json");

/// 2026-01-01T00:00:00Z, the instant every test starts at.
pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

/// Microsoft's URLs pointed at `server`; waits of 1 ms so tests do not
/// sleep.
pub fn config(server: &MockServer) -> OutlookConfig {
    let base: outlook::Url = format!("{}/", server.uri()).parse().unwrap();
    let mut config = OutlookConfig::new(
        CLIENT_ID.into(),
        Secret::new(CLIENT_SECRET.into()),
        REDIRECT_URI.into(),
    );
    config.api_base = base.join("v1.0/").unwrap();
    config.authorize_url = base.join("authorize").unwrap();
    config.token_url = base.join("token").unwrap();
    config.timeout = Duration::from_secs(5);
    config.retry_delay = Duration::from_millis(1);
    config
}

pub struct Env {
    pub server: MockServer,
    pub clock: Arc<FixedClock>,
    pub sink: Arc<RecordingSink>,
    pub connector: OutlookConnector,
}

pub async fn env() -> Env {
    let server = MockServer::start().await;
    let clock = Arc::new(FixedClock::new(now()));
    let connector = OutlookConnector::new(config(&server), clock.clone()).unwrap();
    Env {
        server,
        clock,
        sink: Arc::new(RecordingSink::new()),
        connector,
    }
}

pub fn credentials() -> ProviderCredentials {
    StoredCredentials {
        refresh_token: Secret::new(REFRESH_TOKEN.into()),
        scope: SCOPE.into(),
    }
    .to_provider()
}

pub fn json(status: u16, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body.to_owned(), "application/json")
}

/// The token endpoint answering `at-1` for one hour, any number of times.
pub async fn mount_token(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, TOKEN))
        .mount(server)
        .await;
}

/// How many requests reached `path`.
pub async fn calls(server: &MockServer, path: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == path)
        .count()
}

/// A server for what `wiremock` cannot do: an answer that does not end.
/// Every request gets a chunked body of one chunk for each size of `sent`,
/// each flushed, then nothing more. It runs until the test process exits.
pub fn endless_server(sent: &'static [usize]) -> outlook::Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1.0/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            std::thread::spawn(move || {
                let _ = stream.read(&mut [0; 8192]);
                // The client may close at any time: every write may fail.
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                );
                for &size in sent {
                    let _ = write!(stream, "{size:x}\r\n");
                    let _ = stream.write_all(&vec![b'a'; size]);
                    let _ = stream.write_all(b"\r\n");
                    let _ = stream.flush();
                }
                // Held open until the client leaves.
                while stream.read(&mut [0; 1024]).is_ok_and(|n| n > 0) {}
            });
        }
    });
    base.parse().unwrap()
}
