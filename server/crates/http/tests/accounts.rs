mod common;

use std::time::Duration;

use application::testing::FakeOAuthConnector;
use axum::body::Body;
use axum::http::Response;
use chrono::TimeZone;
use common::{
    Harness, harness, harness_with_accounts, harness_with_both_providers, harness_with_imap, json,
    pair, send, send_auth, send_with,
};
use ports::{
    ConnectFailure, ConnectedAccount, MailProviderError, ProviderCredentials, RepositoryError,
    Secret, ServerTls,
};
use serde_json::{Value, json};

const CALLBACK: &str = "/oauth/google/callback";
const MICROSOFT_CALLBACK: &str = "/oauth/microsoft/callback";

async fn with_body(
    h: &Harness,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> Response<Body> {
    let bearer = format!("Bearer {token}");
    send_with(
        &h.router,
        method,
        uri,
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        body.to_owned(),
    )
    .await
}

fn grant(address: &str) -> Result<ConnectedAccount, MailProviderError> {
    Ok(ConnectedAccount {
        email: domain::EmailAddress::parse(address).unwrap(),
        credentials: ProviderCredentials::new(Secret::new("token-a".to_owned())),
    })
}

/// The `state` the fake connector echoes in its authorize URL.
fn state_of(authorize_url: &str) -> String {
    let query = authorize_url.split_once('?').unwrap().1;
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("state="))
        .unwrap()
        .to_owned()
}

/// `POST /accounts/connect` for Gmail; returns the pending `state`.
async fn start(h: &Harness, token: &str) -> String {
    start_for(h, token, "gmail").await
}

/// `POST /accounts/connect`; returns the pending `state`.
async fn start_for(h: &Harness, token: &str, provider: &str) -> String {
    let body = json!({ "provider": provider }).to_string();
    let res = with_body(h, token, "POST", "/api/v1/accounts/connect", &body).await;
    assert_eq!(res.status(), 200);
    state_of(json(res).await["authorize_url"].as_str().unwrap())
}

fn location(res: &Response<Body>) -> &str {
    res.headers()["location"].to_str().unwrap()
}

/// Asserts a callback answer: 303 to the client's page with `outcome`.
fn assert_redirect(res: &Response<Body>, outcome: &str) {
    assert_eq!(res.status(), 303);
    assert_eq!(location(res), format!("/accounts/oauth?result={outcome}"));
    assert_eq!(res.headers()["referrer-policy"], "no-referrer");
    assert_eq!(res.headers()["cache-control"], "no-store");
}

/// Connects `address` through the API and the callback; returns its id.
async fn connect(h: &Harness, oauth: &FakeOAuthConnector, token: &str, address: &str) -> i64 {
    let state = start(h, token).await;
    oauth.push_exchange(grant(address));
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?code=auth-code&state={state}"),
    )
    .await;
    assert_redirect(&res, "connected");
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", token).await;
    let body = json(res).await;
    body["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["email"] == address)
        .unwrap()["id"]
        .as_i64()
        .unwrap()
}

#[tokio::test]
async fn every_account_route_requires_a_token() {
    let (h, _, _) = harness_with_accounts();
    for (method, uri) in [
        ("GET", "/api/v1/accounts"),
        ("POST", "/api/v1/accounts/connect"),
        ("POST", "/api/v1/accounts/1/reconnect"),
        ("POST", "/api/v1/accounts/imap"),
        ("POST", "/api/v1/accounts/1/reconnect/imap"),
        ("DELETE", "/api/v1/accounts/1"),
        ("PUT", "/api/v1/accounts/1/history"),
    ] {
        let res = send(&h.router, method, uri).await;
        assert_eq!(res.status(), 401, "{method} {uri}");
        assert_eq!(json(res).await["error"]["code"], "unauthorized");
    }
}

#[tokio::test]
async fn list_returns_accounts_and_connectable_providers() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    assert_eq!(res.status(), 200);
    let body = json(res).await;
    assert_eq!(body["connectable"], json!(["gmail"]));
    let accounts = body["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1);
    let account = &accounts[0];
    assert_eq!(account["id"], id);
    assert_eq!(account["provider"], "gmail");
    assert_eq!(account["email"], "alice@example.com");
    assert_eq!(account["status"], "connected");
    assert_eq!(account["last_error"], Value::Null);
    assert_eq!(account["history_enabled"], false);
    assert!(account["created_at"].is_string());
    assert_eq!(account["last_sync_at"], Value::Null);
}

#[tokio::test]
async fn list_without_oauth_has_nothing_connectable() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await, json!({"accounts": [], "connectable": []}));
}

#[tokio::test]
async fn connect_returns_the_authorize_url() {
    let (h, _, _) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "POST",
        "/api/v1/accounts/connect",
        r#"{"provider":"gmail"}"#,
    )
    .await;
    assert_eq!(res.status(), 200);
    let url = json(res).await["authorize_url"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(url.starts_with("https://auth.example.com/?state="), "{url}");
}

#[tokio::test]
async fn connect_without_oauth_is_provider_not_configured() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "POST",
        "/api/v1/accounts/connect",
        r#"{"provider":"gmail"}"#,
    )
    .await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "provider_not_configured");
}

#[tokio::test]
async fn connect_an_unknown_provider_is_invalid_request() {
    let (h, _, _) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "POST",
        "/api/v1/accounts/connect",
        r#"{"provider":"aol"}"#,
    )
    .await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn reconnect_returns_the_authorize_url() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let res = send_auth(
        &h.router,
        "POST",
        &format!("/api/v1/accounts/{id}/reconnect"),
        &token,
    )
    .await;
    assert_eq!(res.status(), 200);
    let state = state_of(json(res).await["authorize_url"].as_str().unwrap());
    oauth.push_exchange(grant("alice@example.com"));
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?code=auth-code&state={state}"),
    )
    .await;
    assert_redirect(&res, "reconnected");
}

#[tokio::test]
async fn reconnect_unknown_is_404() {
    let (h, _, _) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "POST", "/api/v1/accounts/42/reconnect", &token).await;
    assert_eq!(res.status(), 404);
    assert_eq!(json(res).await["error"]["code"], "not_found");
}

#[tokio::test]
async fn remove_answers_202_and_the_job_succeeds() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let res = send_auth(
        &h.router,
        "DELETE",
        &format!("/api/v1/accounts/{id}"),
        &token,
    )
    .await;
    assert_eq!(res.status(), 202);
    let body = json(res).await;
    let job_id = body["job_id"].as_i64().unwrap();
    assert_eq!(body, json!({"job_id": job_id}));

    let mut status = Value::Null;
    for _ in 0..200 {
        let res = send_auth(&h.router, "GET", &format!("/api/v1/jobs/{job_id}"), &token).await;
        let job = json(res).await;
        assert_eq!(job["kind"], "account_removal");
        status = job["status"].clone();
        if status != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(status, "succeeded");
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    assert_eq!(json(res).await["accounts"], json!([]));
    assert_eq!(oauth.revoked(), ["token-a"]);
}

#[tokio::test]
async fn remove_unknown_or_twice_is_404() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "DELETE", "/api/v1/accounts/42", &token).await;
    assert_eq!(res.status(), 404);
    assert_eq!(json(res).await["error"]["code"], "not_found");

    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let uri = format!("/api/v1/accounts/{id}");
    assert_eq!(
        send_auth(&h.router, "DELETE", &uri, &token).await.status(),
        202
    );
    assert_eq!(
        send_auth(&h.router, "DELETE", &uri, &token).await.status(),
        404
    );
}

#[tokio::test]
async fn history_returns_the_updated_account() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let res = with_body(
        &h,
        &token,
        "PUT",
        &format!("/api/v1/accounts/{id}/history"),
        r#"{"enabled":true}"#,
    )
    .await;
    assert_eq!(res.status(), 200);
    let body = json(res).await;
    assert_eq!(body["id"], id);
    assert_eq!(body["history_enabled"], true);
}

#[tokio::test]
async fn history_unknown_is_404() {
    let (h, _, _) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "PUT",
        "/api/v1/accounts/42/history",
        r#"{"enabled":true}"#,
    )
    .await;
    assert_eq!(res.status(), 404);
    assert_eq!(json(res).await["error"]["code"], "not_found");
}

// The callback

#[tokio::test]
async fn callback_without_token_connects() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let state = start(&h, &token).await;
    oauth.push_exchange(grant("alice@example.com"));
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?code=auth-code&state={state}"),
    )
    .await;
    assert_redirect(&res, "connected");
    assert_eq!(oauth.exchanges()[0].0, "auth-code");
}

#[tokio::test]
async fn callback_access_denied_is_denied() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let state = start(&h, &token).await;
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?error=access_denied&state={state}"),
    )
    .await;
    assert_redirect(&res, "denied");
    assert!(oauth.exchanges().is_empty());
}

#[tokio::test]
async fn callback_decodes_percent_and_plus() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let state = start(&h, &token).await;
    oauth.push_exchange(grant("alice@example.com"));
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?code=4%2Fauth+code&state={state}"),
    )
    .await;
    assert_redirect(&res, "connected");
    assert_eq!(oauth.exchanges()[0].0, "4/auth code");
}

#[tokio::test]
async fn callback_with_a_malformed_query_is_expired() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let state = start(&h, &token).await;
    for uri in [
        CALLBACK.to_owned(),
        format!("{CALLBACK}?state=a&state={state}&code=auth-code"),
        format!("{CALLBACK}?state=%FF&code=auth-code"),
        format!("{CALLBACK}?state&code"),
    ] {
        let res = send(&h.router, "GET", &uri).await;
        assert_redirect(&res, "expired");
    }
    assert!(oauth.exchanges().is_empty());
}

#[tokio::test]
async fn callback_first_repeated_key_wins() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let state = start(&h, &token).await;
    oauth.push_exchange(grant("alice@example.com"));
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?state={state}&state=other&code=auth-code"),
    )
    .await;
    assert_redirect(&res, "connected");
}

#[tokio::test]
async fn callback_undecodable_code_is_missing() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let state = start(&h, &token).await;
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?state={state}&code=%FF"),
    )
    .await;
    // No usable code and no error: the use case's `failed`.
    assert_redirect(&res, "failed");
    assert!(oauth.exchanges().is_empty());
}

#[tokio::test]
async fn callback_storage_failure_is_failed() {
    let (h, accounts, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let state = start(&h, &token).await;
    oauth.push_exchange(grant("alice@example.com"));
    accounts.fail_next(RepositoryError("down".into()));
    let res = send(
        &h.router,
        "GET",
        &format!("{CALLBACK}?code=auth-code&state={state}"),
    )
    .await;
    assert_redirect(&res, "failed");
}

#[tokio::test]
async fn microsoft_callback_connects_an_outlook_account() {
    let (h, google, microsoft) = harness_with_both_providers();
    let (_, token) = pair(&h, "Phone").await;
    let state = start_for(&h, &token, "outlook").await;
    microsoft.push_exchange(grant("alice@example.com"));
    let res = send(
        &h.router,
        "GET",
        &format!("{MICROSOFT_CALLBACK}?code=auth-code&state={state}"),
    )
    .await;
    assert_redirect(&res, "connected");
    assert_eq!(microsoft.exchanges()[0].0, "auth-code");
    assert!(google.exchanges().is_empty());
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    let body = json(res).await;
    assert_eq!(body["accounts"][0]["provider"], "outlook");
}

#[tokio::test]
async fn a_state_is_refused_on_the_other_provider_callback() {
    let (h, google, microsoft) = harness_with_both_providers();
    let (_, token) = pair(&h, "Phone").await;
    for (provider, other_callback) in [("outlook", CALLBACK), ("gmail", MICROSOFT_CALLBACK)] {
        let state = start_for(&h, &token, provider).await;
        let res = send(
            &h.router,
            "GET",
            &format!("{other_callback}?code=auth-code&state={state}"),
        )
        .await;
        assert_redirect(&res, "expired");
    }
    assert!(google.exchanges().is_empty());
    assert!(microsoft.exchanges().is_empty());
}

#[tokio::test]
async fn callback_is_not_in_the_contract() {
    let doc = serde_json::to_value(http_api::openapi()).unwrap();
    let paths = doc["paths"].as_object().unwrap();
    assert!(paths.keys().all(|p| !p.contains("oauth")), "{paths:?}");
    assert_eq!(http_api::GOOGLE_CALLBACK_PATH, CALLBACK);
    assert_eq!(http_api::MICROSOFT_CALLBACK_PATH, MICROSOFT_CALLBACK);
}

fn prune(status: domain::PruneStatus, accepted: Option<u64>) -> domain::ResyncState {
    domain::ResyncState {
        prune: Some(domain::PruneState {
            status,
            at: chrono::Utc.with_ymd_and_hms(2026, 1, 1, 3, 0, 0).unwrap(),
            kept: 200,
            missing: 25,
            removed: 2,
            waiting: 1,
            accepted,
            total: 41,
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn list_accounts_prune_null_then_each_status() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let list = || async {
        let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
        json(res).await["accounts"][0].clone()
    };
    assert_eq!(list().await["prune"], Value::Null);
    for (status, code, accepted) in [
        (domain::PruneStatus::Done, "done", None),
        (domain::PruneStatus::Suspended, "suspended", Some(25)),
        (domain::PruneStatus::Skipped, "skipped", None),
    ] {
        h.resync
            .set(domain::AccountId::new(id), prune(status, accepted));
        assert_eq!(
            list().await["prune"],
            json!({
                "status": code,
                "at": "2026-01-01T03:00:00Z",
                "kept": 200,
                "missing": 25,
                "removed": 2,
                "waiting": 1,
                "accepted": accepted,
                "total": 41,
            })
        );
    }
}

#[tokio::test]
async fn set_account_history_answers_prune() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let uri = format!("/api/v1/accounts/{id}/history");
    let res = with_body(&h, &token, "PUT", &uri, r#"{"enabled":true}"#).await;
    assert_eq!(json(res).await["prune"], Value::Null);
    h.resync.set(
        domain::AccountId::new(id),
        prune(domain::PruneStatus::Suspended, None),
    );
    let res = with_body(&h, &token, "PUT", &uri, r#"{"enabled":true}"#).await;
    let body = json(res).await;
    assert_eq!(body["prune"]["status"], "suspended");
    assert_eq!(body["prune"]["accepted"], Value::Null);
    assert_eq!(body["prune"]["total"], 41);
}

#[tokio::test]
async fn account_lists_its_history_state() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    connect(&h, &oauth, &token, "alice@example.com").await;
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    let body = json(res).await;
    assert_eq!(
        body["accounts"][0]["history"],
        json!({
            "running": false,
            "job_id": null,
            "indexed": 0,
            "last_run_at": null,
            "done_at": null,
            "next_run_at": null,
            "error": null,
        })
    );
}

#[tokio::test]
async fn enabling_history_reports_next_run() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let uri = format!("/api/v1/accounts/{id}/history");
    let res = with_body(&h, &token, "PUT", &uri, r#"{"enabled":true}"#).await;
    let body = json(res).await;
    let now = ports::Clock::now(h.clock.as_ref());
    let next = body["history"]["next_run_at"].as_str().unwrap();
    assert_eq!(next.parse::<chrono::DateTime<chrono::Utc>>().unwrap(), now);
    assert_eq!(body["history"]["running"], false);
}

#[tokio::test]
async fn history_error_is_a_code() {
    let (h, accounts, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let uri = format!("/api/v1/accounts/{id}/history");
    with_body(&h, &token, "PUT", &uri, r#"{"enabled":true}"#).await;
    let done = chrono::Utc.with_ymd_and_hms(2026, 1, 1, 3, 0, 0).unwrap();
    ports::AccountRepository::record_history(
        accounts.as_ref(),
        domain::AccountId::new(id),
        7,
        Some(done),
        Some(domain::HistoryErrorCode::TooManyFailures),
    )
    .await
    .unwrap();
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    let history = &json(res).await["accounts"][0]["history"];
    assert_eq!(history["error"], "too_many_failures");
    assert_eq!(history["indexed"], 7);
    assert_eq!(history["done_at"], "2026-01-01T03:00:00Z");
}

#[tokio::test]
async fn account_with_a_running_history_job_lists_it() {
    let (h, _, oauth) = harness_with_accounts();
    let (_, token) = pair(&h, "Phone").await;
    let id = connect(&h, &oauth, &token, "alice@example.com").await;
    let uri = format!("/api/v1/accounts/{id}/history");
    with_body(&h, &token, "PUT", &uri, r#"{"enabled":true}"#).await;
    h.sync
        .history
        .lock()
        .unwrap()
        .insert(domain::AccountId::new(id), domain::JobId::new(42));
    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    let history = &json(res).await["accounts"][0]["history"];
    assert_eq!(history["running"], true);
    assert_eq!(history["job_id"], 42);
    assert!(history["next_run_at"].is_null());
}

fn imap_login() -> Value {
    json!({
        "host": "127.0.0.1", "port": 1143, "tls": "starttls",
        "username": "alice", "password": "pw-a",
    })
}

fn imap_account(email: &str) -> String {
    let mut body = imap_login();
    body["email"] = email.into();
    body.to_string()
}

fn accepted() -> Result<ProviderCredentials, ConnectFailure> {
    Ok(ProviderCredentials::new(Secret::new("stored".to_owned())))
}

#[tokio::test]
async fn an_imap_account_connects_once_its_certificate_is_confirmed() {
    let (h, password) = harness_with_imap();
    let (_, token) = pair(&h, "Phone").await;
    let uri = "/api/v1/accounts/imap";
    password.push(Err(ConnectFailure::CertificateUnknown {
        fingerprint: "ab".repeat(32),
    }));
    let res = with_body(&h, &token, "POST", uri, &imap_account("alice@example.com")).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({"status": "certificate_unknown", "fingerprint": "ab".repeat(32)})
    );

    password.push(accepted());
    let mut body = imap_login();
    body["email"] = "alice@example.com".into();
    body["certificate"] = "ab".repeat(32).into();
    body["authserv_id"] = "mx.example.com".into();
    let res = with_body(&h, &token, "POST", uri, &body.to_string()).await;
    assert_eq!(res.status(), 200);
    let answer = json(res).await;
    assert_eq!(answer["status"], "connected");
    let id = answer["account_id"].as_i64().unwrap();
    let login = &password.logins()[1];
    assert_eq!((login.host.as_str(), login.port), ("127.0.0.1", 1143));
    assert_eq!(login.tls, ServerTls::StartTls);
    assert_eq!(login.username, "alice");
    assert_eq!(login.password.expose(), "pw-a");
    assert_eq!(login.certificate, Some("ab".repeat(32)));
    assert_eq!(login.authserv_id.as_deref(), Some("mx.example.com"));

    let res = send_auth(&h.router, "GET", "/api/v1/accounts", &token).await;
    let list = json(res).await;
    assert_eq!(list["connectable"], json!(["imap"]));
    assert_eq!(list["accounts"][0]["email"], "alice@example.com");
    assert_eq!(list["accounts"][0]["provider"], "imap");

    password.push(accepted());
    let uri = format!("/api/v1/accounts/{id}/reconnect/imap");
    let res = with_body(&h, &token, "POST", &uri, &imap_login().to_string()).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({"status": "reconnected", "account_id": id})
    );
}

#[tokio::test]
async fn each_imap_refusal_has_its_code() {
    let (h, password) = harness_with_imap();
    let (_, token) = pair(&h, "Phone").await;
    let detail = || "imap_move_missing".to_owned();
    for (failure, status, code) in [
        (ConnectFailure::LoginRefused, 422, "login_refused"),
        (
            ConnectFailure::Unsupported { detail: detail() },
            422,
            "server_unsupported",
        ),
        (
            ConnectFailure::Invalid { field: "host" },
            422,
            "invalid_request",
        ),
        (
            ConnectFailure::Unavailable { detail: detail() },
            503,
            "provider_unavailable",
        ),
    ] {
        password.push(Err(failure));
        let body = imap_account("alice@example.com");
        let res = with_body(&h, &token, "POST", "/api/v1/accounts/imap", &body).await;
        assert_eq!(res.status(), status, "{code}");
        assert_eq!(json(res).await["error"]["code"], code);
    }

    password.push(accepted());
    let body = imap_account("alice@example.com").replace("starttls", "tls");
    let (mut id, mut last) = (0, Value::Null);
    for status in [200, 409] {
        let res = with_body(&h, &token, "POST", "/api/v1/accounts/imap", &body).await;
        assert_eq!(res.status(), status);
        last = json(res).await;
        id = last["account_id"].as_i64().unwrap_or(id);
    }
    assert_eq!(last["error"]["code"], "account_exists");

    assert_eq!(password.logins().last().unwrap().tls, ServerTls::Tls);
    h.accounts.begin_removal_now(domain::AccountId::new(id));
    let plain = body.replace("\"tls\":\"tls\"", "\"tls\":\"none\"");
    let unnamed = body.replace("alice@example.com", "alice");
    for (method, uri, body, status, code) in [
        (
            "POST",
            "/api/v1/accounts/imap",
            plain.as_str(),
            422,
            "invalid_request",
        ),
        (
            "POST",
            "/api/v1/accounts/imap",
            &unnamed,
            422,
            "invalid_request",
        ),
        (
            "POST",
            "/api/v1/accounts/imap",
            &body,
            409,
            "account_removing",
        ),
        (
            "POST",
            "/api/v1/accounts/99/reconnect/imap",
            &imap_login().to_string(),
            404,
            "not_found",
        ),
        (
            "POST",
            "/api/v1/accounts/connect",
            r#"{"provider":"imap"}"#,
            422,
            "provider_uses_password",
        ),
    ] {
        let res = with_body(&h, &token, method, uri, body).await;
        assert_eq!(res.status(), status, "{uri}");
        assert_eq!(json(res).await["error"]["code"], code, "{uri}");
    }
}
