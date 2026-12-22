//! The Gmail client core against a local `wiremock` server: retries,
//! error mapping, the 401 rule, the access-token cache and the stored
//! credentials. Calls go through `GmailConnector::probe`
//! (`GET users/me/profile`).

mod common;

use std::time::{Duration, Instant};

use chrono::{TimeDelta, TimeZone, Utc};
use common::*;
use domain::AccountId;
use gmail::StoredCredentials;
use ports::{MailProviderError, OAuthConnector, ProviderCredentials, Secret};
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, ResponseTemplate};

const USER_RATE_LIMIT: &str = include_str!("fixtures/error_user_rate_limit.json");
const DAILY_LIMIT: &str = include_str!("fixtures/error_daily_limit.json");
const INSUFFICIENT_PERMISSIONS: &str = include_str!("fixtures/error_insufficient_permissions.json");
const SCOPE_INSUFFICIENT: &str = include_str!("fixtures/error_scope_insufficient.json");
const INVALID_ARGUMENT: &str = include_str!("fixtures/error_invalid_argument.json");
const FORBIDDEN: &str = include_str!("fixtures/error_forbidden.json");
const BAD_GATEWAY: &str = include_str!("fixtures/bad_gateway.html");
const INVALID_GRANT: &str = include_str!("fixtures/token_invalid_grant.json");
const INVALID_CLIENT: &str = include_str!("fixtures/token_invalid_client.json");

fn account() -> AccountId {
    AccountId::new(1)
}

async fn probe(env: &Env) -> Result<serde_json::Value, MailProviderError> {
    env.connector.probe(account(), &credentials()).await
}

fn unavailable(detail: &str) -> MailProviderError {
    MailProviderError::Unavailable {
        detail: detail.into(),
        retry_at: None,
    }
}

// --- Retries -------------------------------------------------------------

#[tokio::test]
async fn retries_503_then_succeeds() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, ResponseTemplate::new(503), 2).await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    let profile = probe(&env).await.unwrap();

    assert_eq!(profile["emailAddress"], "alice@example.com");
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 3);
}

#[tokio::test]
async fn gives_up_after_three_attempts() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, ResponseTemplate::new(503), 10).await;

    assert_eq!(probe(&env).await, Err(unavailable("gmail_http_503")));
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 3);
}

/// Answers 503 and records when each request arrived.
#[derive(Clone, Default)]
struct Arrivals(std::sync::Arc<std::sync::Mutex<Vec<Instant>>>);

impl wiremock::Respond for Arrivals {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        self.0.lock().unwrap().push(Instant::now());
        ResponseTemplate::new(503)
    }
}

#[tokio::test]
async fn backoff_waits_the_delay_then_twice_it() {
    let env = env().await;
    mount_token(&env.server).await;
    let delay = Duration::from_millis(150);
    let mut config = config(&env.server);
    config.retry_delay = delay;
    let connector = gmail::GmailConnector::new(config, env.clock.clone()).unwrap();
    let arrivals = Arrivals::default();
    Mock::given(method("GET"))
        .and(path(PROFILE_PATH))
        .respond_with(arrivals.clone())
        .mount(&env.server)
        .await;

    let result = connector.probe(account(), &credentials()).await;

    assert_eq!(result, Err(unavailable("gmail_http_503")));
    let at = arrivals.0.lock().unwrap().clone();
    assert_eq!(at.len(), 3);
    let (first, second) = (at[1] - at[0], at[2] - at[1]);
    assert!(first >= delay, "first wait {first:?}");
    assert!(second >= delay * 2, "second wait {second:?}");
}

#[tokio::test]
async fn retry_after_in_the_past_retries_at_once() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        ResponseTemplate::new(503).insert_header("Retry-After", "Wed, 31 Dec 2025 23:00:00 GMT"),
        1,
    )
    .await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    let started = Instant::now();
    probe(&env).await.unwrap();

    assert_eq!(calls(&env.server, PROFILE_PATH).await, 2);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn retry_after_of_exactly_30s_is_waited() {
    // The spec retries a `Retry-After` of at most 30 s: the call is still
    // waiting, not returned with `retry_at`, half a second later.
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        ResponseTemplate::new(429).insert_header("Retry-After", "30"),
        1,
    )
    .await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    let waited = tokio::time::timeout(Duration::from_millis(500), probe(&env)).await;

    assert!(waited.is_err(), "returned instead of waiting: {waited:?}");
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn retry_after_seconds_is_honoured() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        ResponseTemplate::new(429).insert_header("Retry-After", "1"),
        1,
    )
    .await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    let started = Instant::now();
    probe(&env).await.unwrap();

    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 2);
}

#[tokio::test]
async fn retry_after_over_30s_returns_retry_at() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        ResponseTemplate::new(429).insert_header("Retry-After", "120"),
        10,
    )
    .await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Unavailable {
            detail: "gmail_rate_limited".into(),
            retry_at: Some(now() + TimeDelta::seconds(120)),
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn retry_after_http_date() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        ResponseTemplate::new(503).insert_header("Retry-After", "Thu, 01 Jan 2026 00:10:00 GMT"),
        10,
    )
    .await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Unavailable {
            detail: "gmail_http_503".into(),
            retry_at: Some(Utc.with_ymd_and_hms(2026, 1, 1, 0, 10, 0).unwrap()),
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn rate_limit_403_is_retried() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(403, USER_RATE_LIMIT), 10).await;

    assert_eq!(probe(&env).await, Err(unavailable("gmail_rate_limited")));
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 3);
}

#[tokio::test]
async fn daily_limit_is_not_retried() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(403, DAILY_LIMIT), 10).await;

    assert_eq!(probe(&env).await, Err(unavailable("gmail_quota_exceeded")));
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn daily_limit_keeps_its_retry_after() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        json(403, DAILY_LIMIT).insert_header("Retry-After", "3600"),
        10,
    )
    .await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Unavailable {
            detail: "gmail_quota_exceeded".into(),
            retry_at: Some(now() + TimeDelta::seconds(3600)),
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn transport_error_is_unreachable() {
    let env = env().await;
    mount_token(&env.server).await;
    let mut config = config(&env.server);
    // Port 9 (discard) on the loopback: nothing listens, the connection
    // is refused at once.
    config.api_base = "http://127.0.0.1:9/".parse().unwrap();
    let connector = gmail::GmailConnector::new(config, env.clock.clone()).unwrap();

    assert_eq!(
        connector.probe(account(), &credentials()).await,
        Err(unavailable("gmail_unreachable"))
    );
}

// --- Error mapping -------------------------------------------------------

#[tokio::test]
async fn insufficient_permissions_is_reconnect() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(403, INSUFFICIENT_PERMISSIONS), 10).await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Reconnect {
            detail: "gmail_insufficient_scope".into(),
            refused: Some(credentials()),
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn scope_insufficient_detail_is_reconnect() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(403, SCOPE_INSUFFICIENT), 10).await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Reconnect {
            detail: "gmail_insufficient_scope".into(),
            refused: Some(credentials()),
        })
    );
}

#[tokio::test]
async fn other_403_is_rejected_with_its_reason() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(403, FORBIDDEN), 10).await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Rejected {
            detail: "gmail_http_403_forbidden".into()
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn not_found_is_not_found() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, ResponseTemplate::new(404), 10).await;

    assert_eq!(probe(&env).await, Err(MailProviderError::NotFound));
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn bad_request_is_rejected() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(400, INVALID_ARGUMENT), 10).await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Rejected {
            detail: "gmail_http_400_invalidArgument".into()
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

#[tokio::test]
async fn reason_that_is_not_a_code_is_left_out() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        json(400, r#"{"error":{"errors":[{"reason":"bad reason <b>"}]}}"#),
        10,
    )
    .await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Rejected {
            detail: "gmail_http_400".into()
        })
    );
}

#[tokio::test]
async fn html_502_maps_by_status() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        ResponseTemplate::new(502).set_body_raw(BAD_GATEWAY, "text/html"),
        10,
    )
    .await;

    assert_eq!(probe(&env).await, Err(unavailable("gmail_http_502")));
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 3);
}

#[tokio::test]
async fn unreadable_200_is_failed() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(
        &env.server,
        ResponseTemplate::new(200).set_body_raw("<html>not json</html>", "text/html"),
        10,
    )
    .await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Failed {
            detail: "gmail_response_unreadable".into()
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 1);
}

// --- 401 and the token endpoint ------------------------------------------

#[tokio::test]
async fn sends_the_access_token_as_bearer() {
    let env = env().await;
    mount_token(&env.server).await;
    Mock::given(method("GET"))
        .and(path(PROFILE_PATH))
        .and(header("authorization", "Bearer at-1"))
        .respond_with(json(200, PROFILE))
        .expect(1)
        .mount(&env.server)
        .await;

    probe(&env).await.unwrap();
}

#[tokio::test]
async fn refresh_posts_the_refresh_token_and_client() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=rt-test-not-real"))
        .and(body_string_contains("client_secret=cs-test-not-real"))
        .respond_with(json(200, TOKEN))
        .expect(1)
        .mount(&env.server)
        .await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    probe(&env).await.unwrap();
}

#[tokio::test]
async fn refreshes_once_after_401_then_succeeds() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, ResponseTemplate::new(401), 1).await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    probe(&env).await.unwrap();

    assert_eq!(calls(&env.server, TOKEN_PATH).await, 2);
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 2);
}

#[tokio::test]
async fn second_401_is_reconnect() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, ResponseTemplate::new(401), 10).await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Reconnect {
            detail: "gmail_unauthorized".into(),
            refused: Some(credentials()),
        })
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 2);
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 2);
}

#[tokio::test]
async fn retries_after_the_401_refresh_still_count_three() {
    // The refresh-and-retry is outside the 3 attempts: 401, then 3 × 503.
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, ResponseTemplate::new(401), 1).await;
    mount_profile(&env.server, ResponseTemplate::new(503), 10).await;

    assert_eq!(probe(&env).await, Err(unavailable("gmail_http_503")));
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 4);
}

#[tokio::test]
async fn invalid_grant_is_reconnect() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(400, INVALID_GRANT))
        .mount(&env.server)
        .await;
    mount_profile(&env.server, json(200, PROFILE), 10).await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Reconnect {
            detail: "gmail_invalid_grant".into(),
            refused: Some(credentials()),
        })
    );
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 0);
}

#[tokio::test]
async fn invalid_client_is_failed() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(401, INVALID_CLIENT))
        .mount(&env.server)
        .await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Failed {
            detail: "gmail_oauth_client_rejected".into()
        })
    );
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);
}

#[tokio::test]
async fn token_endpoint_503_is_retried() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    probe(&env).await.unwrap();

    assert_eq!(calls(&env.server, TOKEN_PATH).await, 2);
}

#[tokio::test]
async fn unreadable_token_response_is_failed() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, r#"{"token_type":"Bearer"}"#))
        .mount(&env.server)
        .await;

    assert_eq!(
        probe(&env).await,
        Err(MailProviderError::Failed {
            detail: "gmail_response_unreadable".into()
        })
    );
}

// --- Token cache ---------------------------------------------------------

#[tokio::test]
async fn token_is_cached_and_refreshed_before_expiry() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(200, PROFILE), 10).await;

    probe(&env).await.unwrap();
    probe(&env).await.unwrap();
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);

    // 3539 s after the refresh: still more than 60 s before expiry.
    env.clock.advance(TimeDelta::seconds(3539));
    probe(&env).await.unwrap();
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);

    // 3541 s: within the last 60 s.
    env.clock.advance(TimeDelta::seconds(2));
    probe(&env).await.unwrap();
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 2);
}

#[tokio::test]
async fn a_huge_lifetime_is_cached_for_24_hours_at_most() {
    for expires_in in ["1000000000000", "18446744073709551615"] {
        let env = env().await;
        Mock::given(method("POST"))
            .and(path(TOKEN_PATH))
            .respond_with(json(
                200,
                &format!(
                    r#"{{"access_token":"at-1","expires_in":{expires_in},"token_type":"Bearer"}}"#
                ),
            ))
            .mount(&env.server)
            .await;
        mount_profile(&env.server, json(200, PROFILE), 10).await;

        probe(&env).await.unwrap();
        // 24 h minus 61 s: still cached.
        env.clock.advance(TimeDelta::seconds(24 * 3600 - 61));
        probe(&env).await.unwrap();
        assert_eq!(calls(&env.server, TOKEN_PATH).await, 1, "{expires_in}");
        // Within the last 60 s of the 24 h.
        env.clock.advance(TimeDelta::seconds(2));
        probe(&env).await.unwrap();
        assert_eq!(calls(&env.server, TOKEN_PATH).await, 2, "{expires_in}");
    }
}

#[tokio::test]
async fn each_account_has_its_own_token() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(200, PROFILE), 10).await;

    env.connector
        .probe(AccountId::new(1), &credentials())
        .await
        .unwrap();
    env.connector
        .probe(AccountId::new(2), &credentials())
        .await
        .unwrap();

    assert_eq!(calls(&env.server, TOKEN_PATH).await, 2);
}

fn credentials_with(refresh: &str) -> ProviderCredentials {
    StoredCredentials {
        refresh_token: Secret::new(refresh.into()),
        scope: SCOPE.into(),
    }
    .to_provider()
}

#[tokio::test]
async fn a_token_cached_for_another_refresh_token_is_not_served() {
    // SQLite may give a removed account's id to a new one: the cached
    // access token belongs to the old refresh token, not to the id.
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(body_string_contains("refresh_token=rt-old-not-real"))
        .respond_with(json(
            200,
            r#"{"access_token":"at-old","expires_in":3600,"token_type":"Bearer"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(body_string_contains("refresh_token=rt-new-not-real"))
        .respond_with(json(
            200,
            r#"{"access_token":"at-new","expires_in":3600,"token_type":"Bearer"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(PROFILE_PATH))
        .and(header("authorization", "Bearer at-old"))
        .respond_with(json(200, PROFILE))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(PROFILE_PATH))
        .and(header("authorization", "Bearer at-new"))
        .respond_with(json(200, PROFILE))
        .expect(1)
        .mount(&env.server)
        .await;

    env.connector
        .probe(account(), &credentials_with("rt-old-not-real"))
        .await
        .unwrap();
    env.connector
        .probe(account(), &credentials_with("rt-new-not-real"))
        .await
        .unwrap();
}

#[tokio::test]
async fn revoke_drops_the_cached_token() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(200, PROFILE), 10).await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&env.server)
        .await;

    probe(&env).await.unwrap();
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);
    env.connector.revoke(&credentials()).await.unwrap();
    probe(&env).await.unwrap();

    assert_eq!(calls(&env.server, TOKEN_PATH).await, 2);
}

#[tokio::test]
async fn revoke_keeps_the_tokens_of_other_refresh_tokens() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(200, PROFILE), 10).await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&env.server)
        .await;

    probe(&env).await.unwrap();
    env.connector
        .revoke(&credentials_with("rt-other-not-real"))
        .await
        .unwrap();
    probe(&env).await.unwrap();

    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);
}

#[tokio::test]
async fn concurrent_calls_share_one_refresh() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, TOKEN).set_delay(Duration::from_millis(200)))
        .expect(1)
        .mount(&env.server)
        .await;
    mount_profile(&env.server, json(200, PROFILE), 10).await;

    let (a, b, c, d, e) = tokio::join!(
        probe(&env),
        probe(&env),
        probe(&env),
        probe(&env),
        probe(&env)
    );

    for result in [a, b, c, d, e] {
        result.unwrap();
    }
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 5);
}

// --- Credentials and Debug -----------------------------------------------

#[test]
fn credentials_roundtrip() {
    let stored = StoredCredentials {
        refresh_token: Secret::new(REFRESH_TOKEN.into()),
        scope: SCOPE.into(),
    };
    let provider = stored.to_provider();

    let value: serde_json::Value = serde_json::from_str(provider.expose()).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"v": 1, "refresh_token": REFRESH_TOKEN, "scope": SCOPE})
    );

    let back = StoredCredentials::from_provider(&provider).unwrap();
    assert_eq!(back.refresh_token.expose(), REFRESH_TOKEN);
    assert_eq!(back.scope, SCOPE);
}

#[test]
fn bad_credentials_are_reconnect() {
    for raw in [
        "{}",
        "not json",
        r#"{"v":2,"refresh_token":"rt-test-not-real","scope":"s"}"#,
        r#"{"v":1,"scope":"s"}"#,
    ] {
        let credentials = ProviderCredentials::new(Secret::new(raw.into()));
        assert_eq!(
            StoredCredentials::from_provider(&credentials).unwrap_err(),
            MailProviderError::Reconnect {
                detail: "gmail_credentials_unreadable".into(),
                refused: Some(credentials),
            },
            "{raw}"
        );
    }
}

#[test]
fn stored_credentials_debug_hides_the_refresh_token() {
    let stored = StoredCredentials {
        refresh_token: Secret::new(REFRESH_TOKEN.into()),
        scope: SCOPE.into(),
    };
    assert!(!format!("{stored:?}").contains(REFRESH_TOKEN));
}

#[tokio::test]
async fn no_secret_in_debug() {
    let env = env().await;
    mount_token(&env.server).await;
    mount_profile(&env.server, json(200, PROFILE), 10).await;
    // A cached access token must not show either.
    probe(&env).await.unwrap();

    let shown = format!("{:?}", env.connector);

    assert!(!shown.contains(CLIENT_SECRET));
    assert!(!shown.contains(ACCESS_TOKEN));
    assert!(!shown.contains(REFRESH_TOKEN));
    assert!(!format!("{:?}", config(&env.server)).contains(CLIENT_SECRET));
}

#[test]
fn config_defaults_to_google() {
    let config = gmail::GmailConfig::new(
        CLIENT_ID.into(),
        Secret::new(CLIENT_SECRET.into()),
        "https://mailbox.example.com/oauth/google/callback".into(),
    );
    assert_eq!(config.api_base.as_str(), "https://gmail.googleapis.com/");
    assert_eq!(
        config.auth_url.as_str(),
        "https://accounts.google.com/o/oauth2/v2/auth"
    );
    assert_eq!(
        config.token_url.as_str(),
        "https://oauth2.googleapis.com/token"
    );
    assert_eq!(
        config.revoke_url.as_str(),
        "https://oauth2.googleapis.com/revoke"
    );
    assert_eq!(config.timeout, gmail::DEFAULT_TIMEOUT);
    assert_eq!(config.timeout, Duration::from_secs(30));
    assert_eq!(config.retry_delay, gmail::DEFAULT_RETRY_DELAY);
    assert_eq!(config.retry_delay, Duration::from_secs(1));
    assert_eq!(gmail::REDIRECT_PATH, "/oauth/google/callback");
}
