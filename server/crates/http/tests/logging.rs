mod common;

use std::io;
use std::sync::{Arc, Mutex};

use common::{
    harness, harness_with_accounts, harness_with_imap, html_mailbox, json, pair, send, send_auth,
    send_with,
};
use tracing_subscriber::fmt::MakeWriter;

/// Captures the INFO logs of the current thread until the guard drops.
fn capture() -> (Buffer, tracing::subscriber::DefaultGuard) {
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_max_level(tracing::Level::INFO)
        .finish();
    (buffer.clone(), tracing::subscriber::set_default(subscriber))
}

impl Buffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Buffer {
    type Writer = Buffer;

    fn make_writer(&'a self) -> Buffer {
        self.clone()
    }
}

/// Neither the token nor the query string reaches the logs: only the path.
#[tokio::test]
async fn logs_the_path_without_query_or_token() {
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(
        &h.router,
        "GET",
        "/api/v1/devices?ticket=secret-value",
        &token,
    )
    .await;
    assert_eq!(res.status(), 200);

    let logs = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("/api/v1/devices"), "{logs}");
    assert!(!logs.contains("secret-value"), "{logs}");
    assert!(!logs.contains("ticket"), "{logs}");
    assert!(!logs.contains(&token), "{logs}");
}

/// The callback's query (code, state, error_description) never reaches the
/// logs; the outcome does.
#[tokio::test]
async fn callback_query_is_not_logged() {
    let (buffer, _guard) = capture();
    let (h, _, _) = harness_with_accounts();
    for path in ["/oauth/google/callback", "/oauth/microsoft/callback"] {
        let res = send(
            &h.router,
            "GET",
            &format!(
                "{path}?code=SECRETCODE&state=SECRETSTATE&error=access_denied&error_description=SECRETDESC"
            ),
        )
        .await;
        assert_eq!(res.status(), 303, "{path}");

        let logs = buffer.text();
        assert!(logs.contains(path), "{logs}");
        assert!(logs.contains("expired"), "{logs}");
        for secret in ["SECRETCODE", "SECRETSTATE", "SECRETDESC"] {
            assert!(!logs.contains(secret), "{secret} in {logs}");
        }
    }
}

/// The exchange path (a rejected grant, then a good one) logs outcomes and
/// codes, never the code, the state or the verifier.
#[tokio::test]
async fn callback_exchange_does_not_log_the_code_state_or_verifier() {
    let (buffer, _guard) = capture();
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let bearer = format!("Bearer {token}");
    let mut states = Vec::new();
    for _ in 0..2 {
        let res = send_with(
            &h.router,
            "POST",
            "/api/v1/accounts/connect",
            &[
                ("authorization", &bearer),
                ("content-type", "application/json"),
            ],
            r#"{"provider":"gmail"}"#.to_owned(),
        )
        .await;
        assert_eq!(res.status(), 200);
        let url = json(res).await["authorize_url"]
            .as_str()
            .unwrap()
            .to_owned();
        let state = url.split("state=").nth(1).unwrap();
        states.push(state.split('&').next().unwrap().to_owned());
    }
    oauth.push_exchange(Err(ports::MailProviderError::Rejected {
        detail: ports::SCOPE_MISSING.to_owned(),
    }));
    oauth.push_exchange(Ok(ports::ConnectedAccount {
        email: domain::EmailAddress::parse("alice@example.com").unwrap(),
        credentials: ports::ProviderCredentials::new(ports::Secret::new("TOKENSECRET".to_owned())),
    }));
    for (state, outcome) in states.iter().zip(["scope_missing", "connected"]) {
        let res = send(
            &h.router,
            "GET",
            &format!("/oauth/google/callback?code=SECRETCODE&state={state}"),
        )
        .await;
        assert_eq!(res.status(), 303);
        let location = res.headers()["location"].to_str().unwrap().to_owned();
        assert!(location.ends_with(outcome), "{location}");
    }

    let logs = buffer.text();
    assert!(logs.contains("scope_missing"), "{logs}");
    let mut secrets = vec!["SECRETCODE".to_owned(), "TOKENSECRET".to_owned()];
    secrets.extend(states);
    secrets.extend(oauth.exchanges().into_iter().map(|(_, verifier)| verifier));
    assert_eq!(secrets.len(), 6);
    for secret in secrets {
        assert!(!logs.contains(&secret), "{secret} in {logs}");
    }
}

/// Starting a connection logs neither the authorize URL nor its state.
#[tokio::test]
async fn connect_does_not_log_the_authorize_url() {
    let (buffer, _guard) = capture();
    let (h, _, _) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let bearer = format!("Bearer {token}");
    let res = send_with(
        &h.router,
        "POST",
        "/api/v1/accounts/connect",
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        r#"{"provider":"gmail"}"#.to_owned(),
    )
    .await;
    assert_eq!(res.status(), 200);
    let url = json(res).await["authorize_url"]
        .as_str()
        .unwrap()
        .to_owned();
    let state = url
        .split("state=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();

    let logs = buffer.text();
    assert!(logs.contains("/api/v1/accounts/connect"), "{logs}");
    assert!(!logs.contains("auth.example.com"), "{logs}");
    assert!(!logs.contains(state), "{logs}");
}

/// An IMAP connection logs its outcome, never the login.
#[tokio::test]
async fn an_imap_login_is_not_logged() {
    let (buffer, _guard) = capture();
    let (h, password) = harness_with_imap();
    let (_, token) = pair(&h, "Phone").await;
    let bearer = format!("Bearer {token}");
    password.push(Ok(ports::ProviderCredentials::new(ports::Secret::new(
        "STOREDSECRET".to_owned(),
    ))));
    let good = r#"{"email":"USERSECRET@example.com","host":"HOSTSECRET","port":993,"tls":"tls","username":"USERSECRET","password":"PASSSECRET"}"#;
    // The second is refused: its address is connected. The third by the
    // server. The last is malformed.
    let bodies = [
        (good.to_owned(), 200),
        (good.to_owned(), 409),
        (good.replace("@example.com", "@example.org"), 422),
        (good.replace("993", "\"PASSSECRET\""), 422),
    ];
    for (body, status) in bodies {
        let res = send_with(
            &h.router,
            "POST",
            "/api/v1/accounts/imap",
            &[
                ("authorization", &bearer),
                ("content-type", "application/json"),
            ],
            body,
        )
        .await;
        assert_eq!(res.status(), status);
    }
    let logs = buffer.text();
    assert!(logs.contains("connection finished"), "{logs}");
    assert!(logs.contains("login refused"), "{logs}");
    for secret in ["PASSSECRET", "USERSECRET", "HOSTSECRET", "STOREDSECRET"] {
        assert!(!logs.contains(secret), "{secret} in {logs}");
    }
}

/// An IMAP account has no grant to revoke: its removal warns of nothing.
#[tokio::test]
async fn removing_an_imap_account_warns_of_no_grant() {
    let (buffer, _guard) = capture();
    let (h, password) = harness_with_imap();
    let (_, token) = pair(&h, "Phone").await;
    let bearer = format!("Bearer {token}");
    password.push(Ok(ports::ProviderCredentials::new(ports::Secret::new(
        "stored".to_owned(),
    ))));
    let res = send_with(
        &h.router,
        "POST",
        "/api/v1/accounts/imap",
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        r#"{"email":"ann@example.com","host":"h","port":993,"tls":"tls","username":"u","password":"p"}"#
            .to_owned(),
    )
    .await;
    let id = json(res).await["account_id"].as_i64().unwrap();
    let res = send_auth(
        &h.router,
        "DELETE",
        &format!("/api/v1/accounts/{id}"),
        &token,
    )
    .await;
    assert_eq!(res.status(), 202);
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    let logs = buffer.text();
    assert!(logs.contains("account removed"), "{logs}");
    assert!(!logs.contains("grant not revoked"), "{logs}");
}

/// Showing a mail logs neither the token of its view, nor its content, nor
/// an address, at any level.
#[tokio::test]
async fn a_mail_view_is_not_logged() {
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let m = html_mailbox().await;
    let url = m.url().await;
    assert_eq!(m.get(&url).await.status(), 200);
    let image = format!("{}&n=0", url.replace("/document?", "/image?"));
    assert_eq!(m.get(&image).await.status(), 404);
    assert_eq!(m.h.remote.asked().len(), 1);
    m.h.clock.advance(chrono::TimeDelta::minutes(10));
    assert_eq!(m.get(&url).await.status(), 404);
    m.provider.fail_next(ports::MailProviderError::Failed {
        detail: "invented".to_owned(),
    });
    m.code(503).await;

    let logs = buffer.text();
    for path in ["/api/v1/mail-views/document", "/api/v1/mail-views/image"] {
        assert!(logs.contains(path), "{path} not in {logs}");
    }
    // Why the remote image failed.
    assert!(logs.contains("unreachable"), "{logs}");
    let token = url.split_once("t=").unwrap().1;
    for secret in [token, "Hello", "real.test", "bank.test", "host.test"] {
        assert!(!logs.contains(secret), "{secret} in {logs}");
    }
}

/// Downloading a file logs neither the token of its link, nor its name, nor
/// its content, at any level.
#[tokio::test]
async fn a_download_is_not_logged() {
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let m = html_mailbox().await;
    let file = ports::ListedAttachment {
        id: domain::AttachmentId::new("2").unwrap(),
        name: Some("secret-name.pdf".to_owned()),
        mime: "application/pdf".to_owned(),
        size: None,
        in_html: false,
        cloud_link: false,
    };
    let files = vec![(file, b"secret-content".to_vec())];
    m.provider.set_attachments("m1", files);
    let bearer = format!("Bearer {}", m.token);
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    let uri = format!("/api/v1/mails/{}/attachment-links", m.id.get());
    let body = r#"{"attachment_id": "2"}"#;
    let res = send_with(&m.h.router, "POST", &uri, &headers, body).await;
    let url = json(res).await["url"].as_str().unwrap().to_owned();
    assert_eq!(m.get(&url).await.status(), 200);
    m.h.clock.advance(chrono::TimeDelta::minutes(5));
    assert_eq!(m.get(&url).await.status(), 404);

    let logs = buffer.text();
    assert!(logs.contains("/api/v1/attachments/download"), "{logs}");
    let token = url.split_once("t=").unwrap().1;
    for secret in [token, "secret-name", "secret-content"] {
        assert!(!logs.contains(secret), "{secret} in {logs}");
    }
}
