//! The HTTP core shared by every Gmail call: one `reqwest::Client`, the
//! retry policy, the 401 rule and the error mapping.
//!
//! Retries: idempotent calls only (not `labels.create`, not the code
//! exchange), at most [`MAX_ATTEMPTS`]; the wait is
//! `Retry-After` when Google gives one and it is at most
//! [`MAX_RETRY_AFTER`], else `retry_delay` then twice it. A longer
//! `Retry-After`, or the last failure, returns `Unavailable { retry_at }`.
//! A 401 refreshes the access token and tries again once, outside the
//! attempts.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use domain::AccountId;
use ports::{Clock, MailProviderError, Secret};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use reqwest::{Method, Response, StatusCode};
use serde::Deserialize;
use serde_json::Value;

use crate::GmailConfig;
use crate::credentials::Grant;
use crate::error::{
    ClientBuildError, Failure, gmail_failure, token_failure, unauthorized, unreachable, unreadable,
};
use crate::token::TokenCache;

/// Attempts of one idempotent call, the 401 retry aside.
pub(crate) const MAX_ATTEMPTS: u32 = 3;

/// The longest `Retry-After` the adapter waits; a longer one is returned
/// to the caller as `retry_at`.
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// How long a download may take: a file takes longer than any other call.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// One call of the Gmail API.
#[derive(Clone, Debug)]
pub(crate) struct RequestSpec {
    pub method: Method,
    /// Relative to `api_base`, without a leading slash
    /// (`gmail/v1/users/me/profile`).
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
    /// Whether the call may be sent again after a failure. `labels.create`
    /// is not.
    pub idempotent: bool,
}

impl RequestSpec {
    /// An idempotent `GET` without query.
    pub(crate) fn get(path: impl Into<String>) -> Self {
        Self {
            method: Method::GET,
            path: path.into(),
            query: Vec::new(),
            body: None,
            idempotent: true,
        }
    }
}

/// A successful answer of the token endpoint.
#[derive(Debug)]
pub(crate) struct TokenResponse {
    pub access_token: Secret,
    /// Seconds from now.
    pub expires_in: u64,
    /// Sent on the code exchange, rarely on a refresh.
    pub refresh_token: Option<Secret>,
    /// The granted scopes, space-separated.
    pub scope: Option<String>,
}

#[derive(Deserialize)]
struct RawToken {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

/// The client, the configuration and the clock: what both the API calls
/// and the token cache need.
pub(crate) struct Core {
    client: reqwest::Client,
    config: GmailConfig,
    clock: Arc<dyn Clock>,
}

impl Core {
    fn new(config: GmailConfig, clock: Arc<dyn Clock>) -> Result<Self, ClientBuildError> {
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            // The source error is dropped on purpose: keep any text it
            // carries out of logs.
            .map_err(|_| ClientBuildError)?;
        Ok(Self {
            client,
            config,
            clock,
        })
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    pub(crate) fn config(&self) -> &GmailConfig {
        &self.config
    }

    /// Runs `once` up to [`MAX_ATTEMPTS`] times while it fails with a
    /// transient failure and `idempotent` allows it.
    pub(crate) async fn retrying<T, F, Fut>(
        &self,
        idempotent: bool,
        mut once: F,
    ) -> Result<T, Failure>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, Failure>>,
    {
        let mut attempt = 1;
        loop {
            let (detail, retry_at) = match once().await {
                Err(Failure::Transient { detail, retry_at }) => (detail, retry_at),
                other => return other,
            };
            let give_up = |retry_at| {
                Err(Failure::Final(MailProviderError::Unavailable {
                    detail: detail.clone(),
                    retry_at,
                }))
            };
            if !idempotent || attempt >= MAX_ATTEMPTS {
                tracing::debug!(%detail, attempt, "gmail call failed");
                return give_up(retry_at);
            }
            let wait = match retry_at {
                Some(at) => {
                    let wait = (at - self.now()).to_std().unwrap_or(Duration::ZERO);
                    if wait > MAX_RETRY_AFTER {
                        tracing::debug!(%detail, attempt, "gmail asks to wait too long");
                        return give_up(Some(at));
                    }
                    wait
                }
                None => self.config.retry_delay * 2u32.pow(attempt - 1),
            };
            tracing::debug!(%detail, attempt, ?wait, "gmail call failed, retrying");
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    /// One Gmail API call with `access`, retries included; a 401 comes
    /// back as [`Failure::Unauthorized`].
    async fn call(&self, access: &Secret, request: &RequestSpec) -> Result<Value, Failure> {
        let value = self.call_within(access, request, None).await?;
        Ok(value.unwrap_or_default())
    }

    /// [`Self::call`] for a download when `max` is given: an answer of more
    /// than `max` bytes is `None`, its reading stopped there, and it has
    /// [`DOWNLOAD_TIMEOUT`].
    async fn call_within(
        &self,
        access: &Secret,
        request: &RequestSpec,
        max: Option<usize>,
    ) -> Result<Option<Value>, Failure> {
        let url = self
            .config
            .api_base
            .join(&request.path)
            .map_err(|_| base_url_invalid())?;
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", access.expose()))
            // An unusable token (control characters) yields an empty
            // value: Gmail then answers 401.
            .unwrap_or_else(|_| HeaderValue::from_static(""));
        bearer.set_sensitive(true);
        self.retrying(request.idempotent, || async {
            let mut builder = self
                .client
                .request(request.method.clone(), url.clone())
                .header(AUTHORIZATION, bearer.clone());
            if !request.query.is_empty() {
                builder = builder.query(&request.query);
            }
            if let Some(body) = &request.body {
                builder = builder.json(body);
            }
            if max.is_some() {
                builder = builder.timeout(DOWNLOAD_TIMEOUT);
            }
            let (status, headers, body) = read_within(builder.send().await, max).await?;
            let Some(body) = body else {
                return Ok(None);
            };
            if !status.is_success() {
                return Err(gmail_failure(status, &headers, &body, self.now()));
            }
            if body.iter().all(u8::is_ascii_whitespace) {
                // `batchModify` and the like answer an empty body.
                return Ok(Some(Value::Null));
            }
            serde_json::from_slice(&body)
                .map(Some)
                .map_err(|_| Failure::Final(unreadable()))
        })
        .await
    }

    /// POSTs `form` to the token endpoint. A refresh is retried as
    /// idempotent; a code exchange is not (`idempotent: false`): the code
    /// is single-use, and a replay after a lost answer would get
    /// `invalid_grant`.
    pub(crate) async fn token_request(
        &self,
        form: &[(&str, &str)],
        idempotent: bool,
    ) -> Result<TokenResponse, MailProviderError> {
        self.retrying(idempotent, || async {
            // The form carries the client secret and a token or code:
            // neither the request nor a `reqwest` error is ever logged.
            let sent = self
                .client
                .post(self.config.token_url.clone())
                .form(form)
                .send()
                .await;
            let (status, headers, body) = read(sent).await?;
            if !status.is_success() {
                return Err(token_failure(status, &headers, &body, self.now()));
            }
            let raw: RawToken =
                serde_json::from_slice(&body).map_err(|_| Failure::Final(unreadable()))?;
            Ok(TokenResponse {
                access_token: Secret::new(raw.access_token),
                expires_in: raw.expires_in,
                refresh_token: raw.refresh_token.map(Secret::new),
                scope: raw.scope,
            })
        })
        .await
        .map_err(Failure::into_error)
    }

    /// POSTs `token` to the revocation endpoint, retried as idempotent.
    /// A token Google no longer knows (`invalid_token`) is already revoked.
    pub(crate) async fn revoke_request(&self, token: &Secret) -> Result<(), MailProviderError> {
        self.retrying(true, || async {
            let sent = self
                .client
                .post(self.config.revoke_url.clone())
                .form(&[("token", token.expose())])
                .send()
                .await;
            let (status, headers, body) = read(sent).await?;
            if status.is_success() {
                return Ok(());
            }
            let already_revoked = status == StatusCode::BAD_REQUEST
                && serde_json::from_slice::<Value>(&body)
                    .is_ok_and(|v| v.get("error").and_then(Value::as_str) == Some("invalid_token"));
            if already_revoked {
                return Ok(());
            }
            Err(token_failure(status, &headers, &body, self.now()))
        })
        .await
        .map_err(Failure::into_error)
    }
}

/// Status, headers and body of an answer; a transport error, a timeout or
/// a body cut short is [`unreachable`]. The `reqwest` error is dropped: it
/// may carry the URL and its query.
async fn read(
    sent: Result<Response, reqwest::Error>,
) -> Result<(StatusCode, reqwest::header::HeaderMap, Vec<u8>), Failure> {
    let (status, headers, body) = read_within(sent, None).await?;
    Ok((status, headers, body.unwrap_or_default()))
}

/// [`read`] that stops past `max` bytes of a successful answer: its body is
/// then `None`.
async fn read_within(
    sent: Result<Response, reqwest::Error>,
    max: Option<usize>,
) -> Result<(StatusCode, reqwest::header::HeaderMap, Option<Vec<u8>>), Failure> {
    let mut response = sent.map_err(|_| unreachable())?;
    let status = response.status();
    let headers = response.headers().clone();
    let max = max.filter(|_| status.is_success()).unwrap_or(usize::MAX);
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unreachable())? {
        if chunk.len() > max - body.len() {
            return Ok((status, headers, None));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, headers, Some(body)))
}

fn base_url_invalid() -> Failure {
    Failure::Final(MailProviderError::Failed {
        detail: "gmail_base_url_invalid".into(),
    })
}

/// The Gmail API for every account of a connector: shared, through
/// clones, by the providers it opens, with one access-token cache.
#[derive(Clone)]
pub(crate) struct Api {
    core: Arc<Core>,
    tokens: Arc<TokenCache>,
}

impl Api {
    pub(crate) fn new(
        config: GmailConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ClientBuildError> {
        let core = Arc::new(Core::new(config, clock)?);
        let tokens = Arc::new(TokenCache::new(core.clone()));
        Ok(Self { core, tokens })
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.core.now()
    }

    pub(crate) fn config(&self) -> &GmailConfig {
        &self.core.config
    }

    /// Calls the Gmail API for `account`, opened with `grant`: takes the
    /// access token from the cache (refreshing it when needed), applies the
    /// retry policy, and on a 401 refreshes the token and tries once more; a
    /// second 401 is `Reconnect`. A `Reconnect` names the grant's
    /// credentials.
    pub(crate) async fn send(
        &self,
        account: AccountId,
        grant: &Grant,
        request: RequestSpec,
    ) -> Result<Value, MailProviderError> {
        self.send_with_refresh(account, &grant.refresh_token, request, None)
            .await
            .map(Option::unwrap_or_default)
            .map_err(|error| error.refusing(&grant.credentials))
    }

    /// [`Self::send`] for a download: `None` when the answer has more than
    /// `max` bytes, its reading stopped there.
    pub(crate) async fn download(
        &self,
        account: AccountId,
        grant: &Grant,
        request: RequestSpec,
        max: usize,
    ) -> Result<Option<Value>, MailProviderError> {
        self.send_with_refresh(account, &grant.refresh_token, request, Some(max))
            .await
            .map_err(|error| error.refusing(&grant.credentials))
    }

    async fn send_with_refresh(
        &self,
        account: AccountId,
        refresh: &Secret,
        request: RequestSpec,
        max: Option<usize>,
    ) -> Result<Option<Value>, MailProviderError> {
        let access = self.tokens.access(account, refresh).await?;
        match self.core.call_within(&access, &request, max).await {
            Err(Failure::Unauthorized) => {}
            other => return other.map_err(Failure::into_error),
        }
        tracing::debug!(account = account.get(), "gmail refused the access token");
        self.tokens.invalidate(account, &access).await;
        let access = self.tokens.access(account, refresh).await?;
        match self.core.call_within(&access, &request, max).await {
            Err(Failure::Unauthorized) => Err(unauthorized()),
            other => other.map_err(Failure::into_error),
        }
    }

    /// Calls the Gmail API with an access token just obtained, outside the
    /// cache: same retries and mapping, a 401 is `Reconnect`.
    pub(crate) async fn send_with_token(
        &self,
        access: &Secret,
        request: RequestSpec,
    ) -> Result<Value, MailProviderError> {
        self.core
            .call(access, &request)
            .await
            .map_err(Failure::into_error)
    }

    /// POSTs a code exchange to the token endpoint, once: a code is
    /// single-use, so a failure is not retried.
    pub(crate) async fn exchange_code(
        &self,
        form: &[(&str, &str)],
    ) -> Result<TokenResponse, MailProviderError> {
        self.core.token_request(form, false).await
    }

    /// Revokes the grant behind `token` at Google. The access tokens
    /// cached for it are dropped first, whatever Google answers: the
    /// caller is removing the account.
    pub(crate) async fn revoke(&self, token: &Secret) -> Result<(), MailProviderError> {
        self.tokens.forget(token).await;
        self.core.revoke_request(token).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use application::testing::FixedClock;
    use chrono::TimeZone;
    use reqwest::Url;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn api(server: &MockServer) -> Api {
        let base: Url = format!("{}/", server.uri()).parse().unwrap();
        let mut config = GmailConfig::new(
            "client-id-test".into(),
            Secret::new("cs-test-not-real".into()),
            "https://mailbox.example.com/oauth/google/callback".into(),
        );
        config.api_base = base.clone();
        config.token_url = base.join("token").unwrap();
        config.retry_delay = Duration::from_millis(1);
        let clock = FixedClock::new(Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap());
        Api::new(config, Arc::new(clock)).unwrap()
    }

    async fn count(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    #[tokio::test]
    async fn non_idempotent_call_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/gmail/v1/users/me/labels"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let request = RequestSpec {
            method: Method::POST,
            path: "gmail/v1/users/me/labels".into(),
            query: Vec::new(),
            body: Some(serde_json::json!({"name": "Mailbot/test"})),
            idempotent: false,
        };

        let result = api(&server)
            .send_with_token(&Secret::new("at-test".into()), request)
            .await;

        assert_eq!(
            result,
            Err(MailProviderError::Unavailable {
                detail: "gmail_http_503".into(),
                retry_at: None,
            })
        );
        assert_eq!(count(&server).await, 1);
    }

    #[tokio::test]
    async fn send_with_token_401_is_reconnect_without_refresh() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let result = api(&server)
            .send_with_token(
                &Secret::new("at-test".into()),
                RequestSpec::get("gmail/v1/users/me/profile"),
            )
            .await;

        assert_eq!(result, Err(unauthorized()));
        assert_eq!(count(&server).await, 1);
    }

    #[tokio::test]
    async fn query_and_empty_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/gmail/v1/users/me/messages"))
            .and(wiremock::matchers::query_param("q", "in:inbox after:1"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let mut request = RequestSpec::get("gmail/v1/users/me/messages");
        request.query.push(("q".into(), "in:inbox after:1".into()));

        let result = api(&server)
            .send_with_token(&Secret::new("at-test".into()), request)
            .await;

        assert_eq!(result, Ok(Value::Null));
    }

    #[tokio::test]
    async fn token_request_returns_every_field() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"access_token":"at-x","expires_in":3599,"refresh_token":"rt-x","scope":"s1 s2","token_type":"Bearer"}"#,
                "application/json",
            ))
            .mount(&server)
            .await;

        let token = api(&server)
            .exchange_code(&[("grant_type", "authorization_code")])
            .await
            .unwrap();

        assert_eq!(token.access_token.expose(), "at-x");
        assert_eq!(token.expires_in, 3599);
        assert_eq!(token.refresh_token.unwrap().expose(), "rt-x");
        assert_eq!(token.scope.as_deref(), Some("s1 s2"));
    }
}
