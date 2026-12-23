//! The OAuth primitives against a local `wiremock` server.

mod common;

use std::collections::HashMap;

use common::*;
use outlook::{StoredCredentials, Url};
use ports::{ConnectedAccount, MailProviderError, OAuthConnector};
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

fn token_body(scope: &str, refresh: bool) -> String {
    let mut body = serde_json::json!({
        "access_token": ACCESS_TOKEN,
        "expires_in": 3600,
        "scope": scope,
        "token_type": "Bearer",
    });
    if refresh {
        body["refresh_token"] = REFRESH_TOKEN.into();
    }
    body.to_string()
}

async fn mount_exchange(env: &Env, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(response)
        .mount(&env.server)
        .await;
}

async fn mount_me(env: &Env, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(ME_PATH))
        .respond_with(response)
        .mount(&env.server)
        .await;
}

async fn exchange(env: &Env) -> Result<ConnectedAccount, MailProviderError> {
    env.connector.exchange("code-test", "v-test").await
}

/// An exchange granted `scope` whose `GET me` answers `me`.
async fn connect(scope: &str, me: &str) -> Result<ConnectedAccount, MailProviderError> {
    let env = env().await;
    mount_exchange(&env, json(200, &token_body(scope, true))).await;
    mount_me(&env, json(200, me)).await;
    exchange(&env).await
}

fn rejected(detail: &str) -> MailProviderError {
    MailProviderError::Rejected {
        detail: detail.into(),
    }
}

#[tokio::test]
async fn authorize_url_carries_every_parameter() {
    let env = env().await;

    let url: Url = env
        .connector
        .authorize_url("state-1 &x", "challenge-1")
        .parse()
        .unwrap();

    let pairs: Vec<_> = url.query_pairs().into_owned().collect();
    let expected: HashMap<String, String> = [
        ("client_id", CLIENT_ID),
        ("response_type", "code"),
        ("redirect_uri", REDIRECT_URI),
        ("response_mode", "query"),
        ("scope", "offline_access User.Read Mail.ReadWrite Mail.Send"),
        ("state", "state-1 &x"),
        ("code_challenge", "challenge-1"),
        ("code_challenge_method", "S256"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    assert_eq!(pairs.len(), expected.len(), "no parameter twice");
    assert_eq!(pairs.into_iter().collect::<HashMap<_, _>>(), expected);
    assert_eq!(url.path(), "/authorize");
}

#[tokio::test]
async fn exchange_reads_the_address_from_mail() {
    let env = env().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=code-test"))
        .and(body_string_contains("code_verifier=v-test"))
        .and(body_string_contains("client_id=client-id-test"))
        .and(body_string_contains("client_secret=cs-test-not-real"))
        .and(body_string_contains(
            "redirect_uri=https%3A%2F%2Fmailbox.example.com%2Foauth%2Fmicrosoft%2Fcallback",
        ))
        .respond_with(json(200, &token_body(SCOPE, true)))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(ME_PATH))
        .and(query_param("$select", "mail,userPrincipalName"))
        .and(header("authorization", "Bearer at-1"))
        .respond_with(json(
            200,
            r#"{"mail":"Alice@example.com","userPrincipalName":"other@example.com"}"#,
        ))
        .expect(1)
        .mount(&env.server)
        .await;

    let account = exchange(&env).await.unwrap();

    assert_eq!(account.email.as_str(), "alice@example.com");
    let stored: serde_json::Value = serde_json::from_str(account.credentials.expose()).unwrap();
    assert_eq!(
        stored,
        serde_json::json!({"v": 1, "refresh_token": REFRESH_TOKEN, "scope": SCOPE})
    );
}

#[tokio::test]
async fn exchange_falls_back_to_the_principal_name() {
    for mail in ["null", r#""not an address""#] {
        let me = format!(r#"{{"mail":{mail},"userPrincipalName":"bob@example.com"}}"#);

        let account = connect(SCOPE, &me).await.unwrap();

        assert_eq!(account.email.as_str(), "bob@example.com", "mail: {mail}");
    }
}

#[tokio::test]
async fn exchange_without_an_address_is_refused() {
    let me = r#"{"mail":null,"userPrincipalName":"not an address"}"#;

    let result = connect(SCOPE, me).await;

    assert_eq!(result.unwrap_err(), rejected("outlook_address_missing"));
}

#[tokio::test]
async fn exchange_without_mail_readwrite_is_refused() {
    for scope in ["Mail.Read Mail.Send User.Read", "Mail.ReadWrite.Shared", ""] {
        let env = env().await;
        mount_exchange(&env, json(200, &token_body(scope, true))).await;
        mount_me(&env, json(200, ME)).await;

        let result = exchange(&env).await;

        assert_eq!(
            result.unwrap_err(),
            rejected(ports::SCOPE_MISSING),
            "scope: {scope}"
        );
        assert_eq!(calls(&env.server, ME_PATH).await, 0);
    }
}

#[tokio::test]
async fn exchange_without_mail_send_connects() {
    let account = connect("Mail.ReadWrite User.Read", ME).await.unwrap();

    let stored = StoredCredentials::from_provider(&account.credentials).unwrap();
    assert_eq!(stored.scope, "Mail.ReadWrite User.Read");
}

#[tokio::test]
async fn exchange_accepts_scopes_given_as_urls() {
    for scope in [
        "https://graph.microsoft.com/Mail.ReadWrite",
        "HTTPS://GRAPH.MICROSOFT.COM/MAIL.READWRITE",
        "mail.readwrite",
    ] {
        let result = connect(scope, ME).await;

        assert!(result.is_ok(), "scope: {scope}");
    }
}

#[tokio::test]
async fn exchange_without_a_refresh_token_is_refused() {
    let env = env().await;
    mount_exchange(&env, json(200, &token_body(SCOPE, false))).await;

    let result = exchange(&env).await;

    assert_eq!(result.unwrap_err(), rejected("outlook_no_refresh_token"));
}

#[tokio::test]
async fn a_code_is_sent_once() {
    let env = env().await;
    mount_exchange(&env, ResponseTemplate::new(503)).await;

    let result = exchange(&env).await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Unavailable {
            detail: "outlook_http_503".into(),
            retry_at: None
        }
    );
    assert_eq!(calls(&env.server, TOKEN_PATH).await, 1);
}

#[tokio::test]
async fn a_403_on_me_is_reconnect() {
    let env = env().await;
    mount_exchange(&env, json(200, &token_body(SCOPE, true))).await;
    mount_me(&env, json(403, r#"{"error":{"code":"ErrorAccessDenied"}}"#)).await;

    let result = exchange(&env).await;

    assert_eq!(
        result.unwrap_err(),
        MailProviderError::Reconnect {
            detail: "outlook_insufficient_scope".into(),
            refused: None,
        }
    );
}

#[tokio::test]
async fn another_failure_on_me_keeps_its_mapping() {
    let env = env().await;
    mount_exchange(&env, json(200, &token_body(SCOPE, true))).await;
    mount_me(
        &env,
        json(400, r#"{"error":{"code":"ErrorInvalidRequest"}}"#),
    )
    .await;

    let result = exchange(&env).await;

    assert_eq!(
        result.unwrap_err(),
        rejected("outlook_http_400_ErrorInvalidRequest")
    );
}

#[tokio::test]
async fn revoke_calls_nobody() {
    let env = env().await;

    env.connector.revoke(&credentials()).await.unwrap();

    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn secrets_stay_out_of_debug_and_errors() {
    let secrets = [
        CLIENT_SECRET,
        REFRESH_TOKEN,
        "bearer-secret",
        "code-test",
        "v-test",
        "alice@example.com",
    ];
    let token = |scope: &str, refresh: bool| {
        token_body(scope, refresh).replace(ACCESS_TOKEN, "bearer-secret")
    };
    let check = |shown: String, secrets: &[&str]| {
        for secret in secrets {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
    };

    let env = env().await;
    check(format!("{:?}", env.connector), &secrets);
    mount_exchange(&env, json(200, &token(SCOPE, true))).await;
    mount_me(&env, json(200, ME)).await;
    let account = exchange(&env).await.unwrap();
    // The account's `Debug` names its address: only the secrets are checked.
    check(format!("{account:?}"), &secrets[..secrets.len() - 1]);

    let denied = r#"{"error":{"code":"ErrorAccessDenied","message":"alice@example.com"}}"#;
    let cases = [
        (json(200, &token("Mail.Read", true)), json(200, ME)),
        (json(200, &token(SCOPE, false)), json(200, ME)),
        (json(200, &token(SCOPE, true)), json(200, "{}")),
        (json(200, &token(SCOPE, true)), json(403, denied)),
        (
            json(
                400,
                r#"{"error":"invalid_grant","error_description":"code-test alice@example.com"}"#,
            ),
            json(200, ME),
        ),
        (ResponseTemplate::new(503), json(200, ME)),
    ];
    for (token_response, me_response) in cases {
        let env = common::env().await;
        mount_exchange(&env, token_response).await;
        mount_me(&env, me_response).await;

        let error = exchange(&env).await.unwrap_err();

        check(format!("{error} {error:?}"), &secrets);
    }
}
