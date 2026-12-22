//! The OAuth primitives against a local `wiremock` server.

mod common;

use std::collections::HashMap;

use common::*;
use gmail::Url;
use ports::{MailProviderError, OAuthConnector};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, ResponseTemplate};

fn exchange_body(scope: &str, refresh: bool) -> String {
    let refresh = if refresh {
        r#""refresh_token":"rt-test","#
    } else {
        ""
    };
    format!(
        r#"{{"access_token":"at-1","expires_in":3600,{refresh}"scope":"{scope}","token_type":"Bearer"}}"#
    )
}

#[test]
fn authorize_url_has_every_parameter() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let env = rt.block_on(env());

    let url: Url = env
        .connector
        .authorize_url("state-1 &x", "challenge-1")
        .parse()
        .unwrap();

    let pairs: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let expected: HashMap<String, String> = [
        ("client_id", CLIENT_ID),
        (
            "redirect_uri",
            "https://mailbox.example.com/oauth/google/callback",
        ),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("state", "state-1 &x"),
        ("code_challenge", "challenge-1"),
        ("code_challenge_method", "S256"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    assert_eq!(pairs, expected);
    assert_eq!(url.path(), "/auth");
    assert!(!url.as_str().contains("state-1 &x"), "state is encoded");
}

#[tokio::test]
async fn exchange_returns_email_and_credentials() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=code-test"))
        .and(body_string_contains("code_verifier=v-test"))
        .and(body_string_contains("client_secret=cs-test-not-real"))
        .respond_with(json(200, &exchange_body(SCOPE, true)))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(PROFILE_PATH))
        .and(wiremock::matchers::header("authorization", "Bearer at-1"))
        .respond_with(json(200, PROFILE))
        .expect(1)
        .mount(&env.server)
        .await;

    let account = env.connector.exchange("code-test", "v-test").await.unwrap();

    assert_eq!(account.email.as_str(), "alice@example.com");
    let stored = gmail::StoredCredentials::from_provider(&account.credentials).unwrap();
    assert_eq!(stored.refresh_token.expose(), "rt-test");
    assert_eq!(stored.scope, SCOPE);
}

#[tokio::test]
async fn exchange_without_modify_scope_is_rejected() {
    let env = env().await;
    let body = exchange_body(
        "https://www.googleapis.com/auth/gmail.readonly openid",
        true,
    );
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, &body))
        .mount(&env.server)
        .await;

    let result = env.connector.exchange("code-test", "v-test").await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Rejected {
            detail: ports::SCOPE_MISSING.into()
        }
    );
    assert_eq!(calls(&env.server, PROFILE_PATH).await, 0);
}

#[tokio::test]
async fn exchange_without_refresh_token_is_rejected() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, &exchange_body(SCOPE, false)))
        .mount(&env.server)
        .await;

    let result = env.connector.exchange("code-test", "v-test").await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Rejected {
            detail: "gmail_no_refresh_token".into()
        }
    );
}

#[tokio::test]
async fn exchange_with_unparsable_profile_address_fails() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, &exchange_body(SCOPE, true)))
        .mount(&env.server)
        .await;
    mount_profile(
        &env.server,
        json(200, r#"{"emailAddress":"not an address"}"#),
        1,
    )
    .await;

    let result = env.connector.exchange("code-test", "v-test").await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Failed {
            detail: "gmail_profile_unreadable".into()
        }
    );
}

#[tokio::test]
async fn exchange_invalid_grant_is_reconnect() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(400, include_str!("fixtures/token_invalid_grant.json")))
        .mount(&env.server)
        .await;

    let result = env.connector.exchange("code-test", "v-test").await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Reconnect {
            detail: "gmail_invalid_grant".into(),
            refused: None,
        }
    );
}

#[tokio::test]
async fn exchange_is_not_retried() {
    // An authorization code is single-use: a replay after a lost answer
    // would get `invalid_grant`, so a 5xx stays `Unavailable`.
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, &exchange_body(SCOPE, true)))
        .mount(&env.server)
        .await;
    mount_profile(&env.server, json(200, PROFILE), 1).await;

    let result = env.connector.exchange("code-test", "v-test").await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Unavailable {
            detail: "gmail_http_503".into(),
            retry_at: None
        }
    );
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);
}

#[tokio::test]
async fn exchange_transport_error_is_unavailable_without_retry() {
    let env = env().await;
    let mut config = config(&env.server);
    // Nothing listens on the loopback's port 9: refused at once.
    config.token_url = "http://127.0.0.1:9/token".parse().unwrap();
    let connector = gmail::GmailConnector::new(config, env.clock.clone()).unwrap();

    let result = connector.exchange("code-test", "v-test").await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Unavailable {
            detail: "gmail_unreachable".into(),
            retry_at: None
        }
    );
}

#[tokio::test]
async fn revoke_posts_the_refresh_token() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .and(body_string_contains("token=rt-test-not-real"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&env.server)
        .await;

    env.connector.revoke(&credentials()).await.unwrap();
}

#[tokio::test]
async fn revoke_of_revoked_token_is_ok() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(json(
            400,
            r#"{"error":"invalid_token","error_description":"Token expired or revoked"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;

    env.connector.revoke(&credentials()).await.unwrap();
}

#[tokio::test]
async fn revoke_failure_is_mapped() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&env.server)
        .await;

    let result = env.connector.revoke(&credentials()).await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Unavailable {
            detail: "gmail_http_503".into(),
            retry_at: None
        }
    );
    assert_eq!(calls(&env.server, "/revoke").await, 3);
}
