//! Shared helpers: a `wiremock` server standing for Google, a connector
//! pointed at it and invented credentials. No test reaches the network.

#![allow(dead_code)] // Each test file uses its own subset.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use application::testing::FixedClock;
use chrono::{DateTime, TimeZone, Utc};
use gmail::{GmailConfig, GmailConnector, StoredCredentials};
use ports::{ProviderCredentials, Secret};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub const CLIENT_ID: &str = "client-id-test.apps.example.com";
pub const CLIENT_SECRET: &str = "cs-test-not-real";
pub const REFRESH_TOKEN: &str = "rt-test-not-real";
pub const ACCESS_TOKEN: &str = "at-1";
pub const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";
pub const PROFILE_PATH: &str = "/gmail/v1/users/me/profile";
pub const TOKEN_PATH: &str = "/token";

pub const TOKEN: &str = include_str!("../fixtures/token.json");
pub const PROFILE: &str = include_str!("../fixtures/profile.json");

/// 2026-01-01T00:00:00Z, the instant every test starts at.
pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

/// Google's URLs pointed at `server`; waits of 1 ms so tests do not sleep.
pub fn config(server: &MockServer) -> GmailConfig {
    let base: gmail::Url = format!("{}/", server.uri()).parse().unwrap();
    let mut config = GmailConfig::new(
        CLIENT_ID.into(),
        Secret::new(CLIENT_SECRET.into()),
        "https://mailbox.example.com/oauth/google/callback".into(),
    );
    config.api_base = base.clone();
    config.auth_url = base.join("auth").unwrap();
    config.token_url = base.join("token").unwrap();
    config.revoke_url = base.join("revoke").unwrap();
    config.timeout = Duration::from_secs(5);
    config.retry_delay = Duration::from_millis(1);
    config
}

pub struct Env {
    pub server: MockServer,
    pub clock: Arc<FixedClock>,
    pub connector: GmailConnector,
}

pub async fn env() -> Env {
    let server = MockServer::start().await;
    let clock = Arc::new(FixedClock::new(now()));
    let connector = GmailConnector::new(config(&server), clock.clone()).unwrap();
    Env {
        server,
        clock,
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

/// `GET users/me/profile` answering `response` at most `times` times;
/// mocks mounted earlier answer first.
pub async fn mount_profile(server: &MockServer, response: ResponseTemplate, times: u64) {
    Mock::given(method("GET"))
        .and(path(PROFILE_PATH))
        .respond_with(response)
        .up_to_n_times(times)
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

/// A server for what `wiremock` cannot do: an answer that does not end. A
/// request whose path holds `endless` gets a chunked body of one chunk for
/// each size of `sent`, each flushed, then nothing more; any other gets `other`. It runs until the test
/// process exits.
pub fn endless_server(endless: &'static str, sent: &'static [usize], other: String) -> gmail::Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let other = other.clone();
            std::thread::spawn(move || {
                let mut request = [0; 8192];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let line = request.lines().next().unwrap_or("");
                // The client may close at any time: every write may fail.
                if line.contains(endless) {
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
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{other}",
                        other.len()
                    );
                }
            });
        }
    });
    base.parse().unwrap()
}
