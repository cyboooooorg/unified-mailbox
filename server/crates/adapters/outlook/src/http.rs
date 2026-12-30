//! The HTTP core shared by every Graph call: one `reqwest::Client`, the
//! retry policy and the error mapping.
//!
//! Retries: calls marked [`Replay::Safe`] after any transient failure,
//! those marked [`Replay::ThrottledOnly`] after a 429, at most
//! [`MAX_ATTEMPTS`] in all;
//! the wait is `Retry-After` when Microsoft gives one and it is at most
//! [`MAX_RETRY_AFTER`], else `retry_delay` then twice it. A longer
//! `Retry-After`, or the last failure, returns `Unavailable { retry_at }`.
//!
//! Every Graph request asks for immutable ids, so that a mail keeps its id
//! when it moves between folders.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use domain::AccountId;
use ports::{Clock, CredentialsSink, MailProviderError, ProviderCredentials, Secret};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::{Method, Response, StatusCode, Url};
use serde::Deserialize;
use serde_json::Value;

use crate::OutlookConfig;
use crate::error::{
    ClientBuildError, Failure, graph_failure, token_failure, unreachable, unreadable,
};
use crate::token::TokenCache;

/// Attempts of one replayable call.
pub(crate) const MAX_ATTEMPTS: u32 = 3;

/// The longest `Retry-After` the adapter waits; a longer one is returned
/// to the caller as `retry_at`.
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// How long a download may take: a file takes longer than any other call.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

const PREFER_IMMUTABLE: &str = r#"IdType="ImmutableId""#;
const PREFER_IMMUTABLE_TEXT: &str = r#"IdType="ImmutableId", outlook.body-content-type="text""#;

/// Whether a call may be sent again after a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Replay {
    /// GET, PATCH and the token refresh: after any transient failure.
    Safe,
    /// The other POSTs, a move and a folder creation: after a 429 only.
    /// Otherwise the answer may be lost after Microsoft acted.
    ThrottledOnly,
    /// The code exchange: a code is single-use.
    Never,
}

/// Where a Graph request goes. No `Debug`: both hold mail ids.
#[derive(Clone)]
pub(crate) enum Target {
    /// Segments appended to `api_base`, each percent-encoded.
    Path(Vec<String>),
    /// A next link returned by [`Core::next_link`].
    Next(Url),
}

/// One call of the Graph API. No `Debug`: it holds mail ids and keys.
#[derive(Clone)]
pub(crate) struct RequestSpec {
    pub method: Method,
    pub target: Target,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
    /// Asks Graph for mail bodies as plain text.
    pub text_body: bool,
    pub replay: Replay,
}

impl RequestSpec {
    /// A replayable `GET` without query.
    pub(crate) fn get(segments: &[&str]) -> Self {
        Self {
            method: Method::GET,
            target: Target::Path(segments.iter().map(|&s| s.to_owned()).collect()),
            query: Vec::new(),
            body: None,
            text_body: false,
            replay: Replay::Safe,
        }
    }

    /// A `POST` of `body`, replayed on a 429 only.
    pub(crate) fn post(segments: &[&str], body: Value) -> Self {
        Self {
            method: Method::POST,
            body: Some(body),
            replay: Replay::ThrottledOnly,
            ..Self::get(segments)
        }
    }
}

/// A successful answer of the token endpoint.
#[derive(Debug)]
pub(crate) struct TokenResponse {
    pub access_token: Secret,
    /// Seconds from now.
    pub expires_in: u64,
    /// Sent when `offline_access` was granted; a refresh rotates it.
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
    config: OutlookConfig,
    clock: Arc<dyn Clock>,
}

impl Core {
    pub(crate) fn new(
        config: OutlookConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ClientBuildError> {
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

    pub(crate) fn config(&self) -> &OutlookConfig {
        &self.config
    }

    /// Runs `once` up to [`MAX_ATTEMPTS`] times while it fails with a
    /// transient failure and `replay` allows it.
    async fn retrying<T, F, Fut>(&self, replay: Replay, mut once: F) -> Result<T, Failure>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, Failure>>,
    {
        let mut attempt = 1;
        loop {
            let (detail, retry_at, throttled) = match once().await {
                Err(Failure::Transient {
                    detail,
                    retry_at,
                    throttled,
                }) => (detail, retry_at, throttled),
                other => return other,
            };
            let give_up = |retry_at| {
                Err(Failure::Final(MailProviderError::Unavailable {
                    detail: detail.clone(),
                    retry_at,
                }))
            };
            let replayable = match replay {
                Replay::Safe => true,
                Replay::ThrottledOnly => throttled,
                Replay::Never => false,
            };
            if !replayable || attempt >= MAX_ATTEMPTS {
                tracing::debug!(%detail, attempt, "outlook call failed");
                return give_up(retry_at);
            }
            let wait = match retry_at {
                Some(at) => {
                    let wait = (at - self.now()).to_std().unwrap_or(Duration::ZERO);
                    if wait > MAX_RETRY_AFTER {
                        tracing::debug!(%detail, attempt, "outlook asks to wait too long");
                        return give_up(Some(at));
                    }
                    wait
                }
                None => self.config.retry_delay * 2u32.pow(attempt - 1),
            };
            tracing::debug!(%detail, attempt, ?wait, "outlook call failed, retrying");
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    /// The URL of `target`. An empty, `.` or `..` segment names no mail or
    /// folder, and would address another resource: `NotFound`.
    fn url(&self, target: &Target) -> Result<Url, Failure> {
        let segments = match target {
            Target::Next(url) => return Ok(url.clone()),
            Target::Path(segments) => segments,
        };
        if segments
            .iter()
            .any(|s| matches!(s.as_str(), "" | "." | ".."))
        {
            return Err(Failure::Final(MailProviderError::NotFound));
        }
        let mut url = self.config.api_base.clone();
        url.path_segments_mut()
            .map_err(|()| {
                Failure::Final(MailProviderError::Failed {
                    detail: "outlook_base_url_invalid".into(),
                })
            })?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    /// The URL a request is sent to, query included; `None` when it names
    /// none.
    fn request_url(&self, request: &RequestSpec) -> Option<Url> {
        let mut url = self.url(&request.target).ok()?;
        if !request.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&request.query);
        }
        Some(url)
    }

    /// One Graph API call with `access`, retries included; a 401 comes
    /// back as [`Failure::Unauthorized`]. An empty answer is `Null`.
    pub(crate) async fn call(
        &self,
        access: &Secret,
        request: &RequestSpec,
    ) -> Result<Value, Failure> {
        self.retrying(request.replay, || self.once(access, request))
            .await
    }

    /// One attempt of [`Self::call`], whatever `request.replay` says.
    async fn once(&self, access: &Secret, request: &RequestSpec) -> Result<Value, Failure> {
        let response = self.sent(access, request, None).await?;
        let body = response.bytes().await.map_err(|_| unreachable())?;
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&body).map_err(|_| Failure::Final(unreadable()))
    }

    /// One attempt of a download, its bytes as they are: `None` past `max`
    /// bytes, the reading stopped there. It has [`DOWNLOAD_TIMEOUT`].
    async fn once_bytes(
        &self,
        access: &Secret,
        request: &RequestSpec,
        max: usize,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let mut response = self.sent(access, request, Some(DOWNLOAD_TIMEOUT)).await?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unreachable())? {
            if chunk.len() > max - body.len() {
                return Ok(None);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Some(body))
    }

    /// Sends `request` once and gives its answer when it is a success, the
    /// body still to be read.
    async fn sent(
        &self,
        access: &Secret,
        request: &RequestSpec,
        timeout: Option<Duration>,
    ) -> Result<Response, Failure> {
        let url = self.url(&request.target)?;
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", access.expose()))
            // An unusable token (control characters) yields an empty
            // value: Graph then answers 401.
            .unwrap_or_else(|_| HeaderValue::from_static(""));
        bearer.set_sensitive(true);
        let prefer = if request.text_body {
            PREFER_IMMUTABLE_TEXT
        } else {
            PREFER_IMMUTABLE
        };
        let mut builder = self
            .client
            .request(request.method.clone(), url.clone())
            .header(AUTHORIZATION, bearer.clone())
            .header("Prefer", prefer);
        if !request.query.is_empty() {
            builder = builder.query(&request.query);
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        if let Some(timeout) = timeout {
            builder = builder.timeout(timeout);
        }
        let response = builder.send().await.map_err(|_| unreachable())?;
        if response.status().is_success() {
            return Ok(response);
        }
        let (status, headers, body) = read(Ok(response)).await?;
        Err(graph_failure(status, &headers, &body, self.now()))
    }

    /// POSTs `form` to the token endpoint. A refresh is [`Replay::Safe`];
    /// a code exchange is [`Replay::Never`]: the code is single-use, and a
    /// replay after a lost answer would get `invalid_grant`.
    pub(crate) async fn token_request(
        &self,
        form: &[(&str, &str)],
        replay: Replay,
    ) -> Result<TokenResponse, MailProviderError> {
        self.retrying(replay, || async {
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

    /// The `@odata.nextLink` of `page`, if any. It is followed with the
    /// bearer token, so it must have the scheme, host and port of
    /// `api_base`.
    pub(crate) fn next_link(&self, page: &Value) -> Result<Option<Url>, MailProviderError> {
        let link = match page.get("@odata.nextLink") {
            None | Some(Value::Null) => return Ok(None),
            Some(link) => link.as_str().ok_or_else(unreadable)?,
        };
        let base = &self.config.api_base;
        Url::parse(link)
            .ok()
            .filter(|url| {
                url.scheme() == base.scheme()
                    && url.host_str() == base.host_str()
                    && url.port_or_known_default() == base.port_or_known_default()
            })
            .map(Some)
            .ok_or_else(|| MailProviderError::Failed {
                detail: "outlook_next_link_refused".into(),
            })
    }
}

/// The Graph API for the accounts of one connector: the [`Core`] and the
/// tokens, shared by its clones.
#[derive(Clone)]
pub(crate) struct Api {
    core: Arc<Core>,
    tokens: Arc<TokenCache>,
}

impl Api {
    pub(crate) fn new(
        config: OutlookConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ClientBuildError> {
        let core = Arc::new(Core::new(config, clock)?);
        let tokens = Arc::new(TokenCache::new(core.clone()));
        Ok(Self { core, tokens })
    }

    pub(crate) fn config(&self) -> &OutlookConfig {
        self.core.config()
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.core.now()
    }

    /// See [`Core::next_link`].
    pub(crate) fn next_link(&self, page: &Value) -> Result<Option<Url>, MailProviderError> {
        self.core.next_link(page)
    }

    /// See [`TokenCache::adopt`]. Called before the first [`Self::send`]
    /// for `account`.
    pub(crate) async fn adopt(
        &self,
        account: AccountId,
        credentials: ProviderCredentials,
        sink: Arc<dyn CredentialsSink>,
    ) -> Result<(), MailProviderError> {
        self.tokens.adopt(account, credentials, sink).await
    }

    /// See [`TokenCache::forget`].
    pub(crate) async fn forget(&self, refresh: &Secret) {
        self.tokens.forget(refresh).await;
    }

    /// Calls Graph for `account`: takes the access token from the cache
    /// (refreshing it when needed), applies the retry policy, and on a 401
    /// refreshes the token and tries once more; a second 401 is
    /// `Reconnect`. A `Reconnect` names the credentials behind the refused
    /// token.
    pub(crate) async fn send(
        &self,
        account: AccountId,
        request: RequestSpec,
    ) -> Result<Value, MailProviderError> {
        let granted = self.tokens.access(account).await?;
        match self.core.call(&granted.token, &request).await {
            Err(Failure::Unauthorized) => {}
            other => {
                return other.map_err(|failure| failure.into_error().refusing(&granted.stored));
            }
        }
        tracing::debug!(account = account.get(), "graph refused the access token");
        self.tokens.invalidate(account, &granted.token).await;
        let granted = self.tokens.access(account).await?;
        self.send_with_token(&granted.token, request)
            .await
            .map_err(|error| error.refusing(&granted.stored))
    }

    /// One attempt for `account`, with the same 401 handling as
    /// [`Self::send`] and no retry: for requests retried together by
    /// [`Self::retrying`].
    pub(crate) async fn attempt(
        &self,
        account: AccountId,
        request: &RequestSpec,
    ) -> Result<Value, Failure> {
        self.with_token(account, |access| async move {
            self.core.once(&access, request).await
        })
        .await
    }

    /// The bytes a `GET` answers, with the token, the retries and the errors
    /// of [`Self::send`]: `None` past `max` bytes, the reading stopped there.
    pub(crate) async fn download(
        &self,
        account: AccountId,
        request: RequestSpec,
        max: usize,
    ) -> Result<Option<Vec<u8>>, MailProviderError> {
        let request = &request;
        self.retrying(|| {
            self.with_token(account, move |access| async move {
                self.core.once_bytes(&access, request, max).await
            })
        })
        .await
    }

    /// Runs `once` with the access token of `account`, and again with a new
    /// one when Graph refuses it.
    async fn with_token<T, F, Fut>(&self, account: AccountId, once: F) -> Result<T, Failure>
    where
        F: Fn(Secret) -> Fut,
        Fut: Future<Output = Result<T, Failure>>,
    {
        let granted = self.tokens.access(account).await.map_err(Failure::Final)?;
        match once(granted.token.clone()).await {
            Err(Failure::Unauthorized) => {}
            other => return other.map_err(|failure| failure.refusing(&granted.stored)),
        }
        tracing::debug!(account = account.get(), "graph refused the access token");
        self.tokens.invalidate(account, &granted.token).await;
        let granted = self.tokens.access(account).await.map_err(Failure::Final)?;
        once(granted.token.clone())
            .await
            .map_err(|failure| failure.refusing(&granted.stored))
    }

    /// Runs `once`, made of [`Self::attempt`] calls, as one replayable call:
    /// the same attempts and waits.
    pub(crate) async fn retrying<T, F, Fut>(&self, once: F) -> Result<T, MailProviderError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, Failure>>,
    {
        self.core
            .retrying(Replay::Safe, once)
            .await
            .map_err(Failure::into_error)
    }

    /// Hands each item of `value` to `on_item`, at most `limit`, following
    /// the next links. Returns whether everything was read. `limit == 0`
    /// sends nothing and returns `false`. A next link equal to the page
    /// just read is `outlook_response_unreadable`: following it would read
    /// the same items again.
    pub(crate) async fn each_item(
        &self,
        account: AccountId,
        first: RequestSpec,
        limit: usize,
        mut on_item: impl FnMut(&Value) + Send,
    ) -> Result<bool, MailProviderError> {
        if limit == 0 {
            return Ok(false);
        }
        let mut read = 0;
        let mut request = first;
        loop {
            let current = self.core.request_url(&request);
            let page = self.send(account, request.clone()).await?;
            let items = page
                .get("value")
                .and_then(Value::as_array)
                .ok_or_else(unreadable)?;
            for item in items {
                if read == limit {
                    return Ok(false);
                }
                on_item(item);
                read += 1;
            }
            let Some(next) = self.next_link(&page)? else {
                return Ok(true);
            };
            if current.as_ref() == Some(&next) {
                return Err(unreadable());
            }
            if read == limit {
                return Ok(false);
            }
            // The link carries the query of the first request.
            request.target = Target::Next(next);
            request.query.clear();
        }
    }

    /// Calls Graph with an access token just obtained, outside the cache:
    /// same retries and mapping, a 401 is `Reconnect`.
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
        self.core.token_request(form, Replay::Never).await
    }
}

/// Status, headers and body of an answer; a transport error, a timeout or
/// a body cut short is [`unreachable`]. The `reqwest` error is dropped: it
/// may carry the URL, with a mail id or a message key.
async fn read(
    sent: Result<Response, reqwest::Error>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), Failure> {
    let response = sent.map_err(|_| unreachable())?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.bytes().await.map_err(|_| unreachable())?;
    Ok((status, headers, body.to_vec()))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use application::testing::{FixedClock, RecordingSink};
    use chrono::{DateTime, TimeDelta, TimeZone, Utc};
    use ports::MailProviderError;
    use reqwest::Url;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::OutlookConfig;

    pub(crate) fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    pub(crate) fn config(server: &MockServer) -> OutlookConfig {
        let base: Url = format!("{}/v1.0/", server.uri()).parse().unwrap();
        let mut config = OutlookConfig::new(
            "client-id-test".into(),
            Secret::new("cs-test-not-real".into()),
            "https://mailbox.example.com/oauth/microsoft/callback".into(),
        );
        config.token_url = base.join("token").unwrap();
        config.api_base = base;
        config.retry_delay = Duration::from_millis(1);
        config
    }

    fn core_with(config: OutlookConfig) -> Core {
        Core::new(config, Arc::new(FixedClock::new(now()))).unwrap()
    }

    fn core(server: &MockServer) -> Core {
        core_with(config(server))
    }

    async fn call(core: &Core, request: &RequestSpec) -> Result<Value, MailProviderError> {
        core.call(&Secret::new("at-test".into()), request)
            .await
            .map_err(Failure::into_error)
    }

    async fn count(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    async fn answer(server: &MockServer, response: ResponseTemplate) {
        Mock::given(wiremock::matchers::any())
            .respond_with(response)
            .mount(server)
            .await;
    }

    async fn answer_once(server: &MockServer, response: ResponseTemplate) {
        Mock::given(wiremock::matchers::any())
            .respond_with(response)
            .up_to_n_times(1)
            .mount(server)
            .await;
    }

    fn ok() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": true}))
    }

    fn unavailable(detail: &str, retry_at: Option<DateTime<Utc>>) -> MailProviderError {
        MailProviderError::Unavailable {
            detail: detail.into(),
            retry_at,
        }
    }

    fn patch() -> RequestSpec {
        RequestSpec {
            method: Method::PATCH,
            body: Some(serde_json::json!({"isRead": true})),
            ..RequestSpec::get(&["me", "messages", "id-1"])
        }
    }

    #[tokio::test]
    async fn get_survives_a_503_then_a_timeout() {
        let server = MockServer::start().await;
        answer_once(&server, ResponseTemplate::new(503)).await;
        answer_once(&server, ok().set_delay(Duration::from_secs(1))).await;
        answer(&server, ok()).await;
        let mut config = config(&server);
        config.timeout = Duration::from_millis(200);

        let result = call(&core_with(config), &RequestSpec::get(&["me"])).await;

        assert_eq!(result, Ok(serde_json::json!({"ok": true})));
        assert_eq!(count(&server).await, 3);
    }

    #[tokio::test]
    async fn get_429_waits_retry_after() {
        let server = MockServer::start().await;
        answer_once(
            &server,
            ResponseTemplate::new(429).insert_header("Retry-After", "0"),
        )
        .await;
        answer(&server, ok()).await;
        let mut config = config(&server);
        // Ignoring the header would sleep this long.
        config.retry_delay = Duration::from_secs(60);
        let core = core_with(config);

        let request = RequestSpec::get(&["me"]);
        let result = tokio::time::timeout(Duration::from_secs(5), call(&core, &request))
            .await
            .expect("Retry-After is honoured");

        assert!(result.is_ok());
        assert_eq!(count(&server).await, 2);
    }

    #[tokio::test]
    async fn patch_503_is_replayed() {
        let server = MockServer::start().await;
        answer_once(&server, ResponseTemplate::new(503)).await;
        Mock::given(method("PATCH"))
            .and(path("/v1.0/me/messages/id-1"))
            .and(body_json(serde_json::json!({"isRead": true})))
            .respond_with(ok())
            .mount(&server)
            .await;

        let result = call(&core(&server), &patch()).await;

        assert!(result.is_ok());
        assert_eq!(count(&server).await, 2);
    }

    fn post() -> RequestSpec {
        RequestSpec::post(
            &["me", "messages", "id-1", "move"],
            serde_json::json!({"destinationId": "archive"}),
        )
    }

    #[tokio::test]
    async fn post_429_then_201_succeeds() {
        let server = MockServer::start().await;
        answer_once(
            &server,
            ResponseTemplate::new(429).insert_header("Retry-After", "1"),
        )
        .await;
        answer(
            &server,
            ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": "id-2"})),
        )
        .await;

        let result = call(&core(&server), &post()).await;

        assert_eq!(result, Ok(serde_json::json!({"id": "id-2"})));
        assert_eq!(count(&server).await, 2);
    }

    #[tokio::test]
    async fn post_503_is_not_replayed() {
        let server = MockServer::start().await;
        answer(&server, ResponseTemplate::new(503)).await;

        let result = call(&core(&server), &post()).await;

        assert_eq!(result, Err(unavailable("outlook_http_503", None)));
        assert_eq!(count(&server).await, 1);
    }

    #[tokio::test]
    async fn post_timeout_is_not_replayed() {
        let server = MockServer::start().await;
        answer(&server, ok().set_delay(Duration::from_secs(1))).await;
        let mut config = config(&server);
        config.timeout = Duration::from_millis(200);

        let result = call(&core_with(config), &post()).await;

        assert_eq!(result, Err(unavailable("outlook_unreachable", None)));
        assert_eq!(count(&server).await, 1);
    }

    #[tokio::test]
    async fn three_failures_give_up() {
        let server = MockServer::start().await;
        answer(&server, ResponseTemplate::new(503)).await;

        let result = call(&core(&server), &RequestSpec::get(&["me"])).await;

        assert_eq!(result, Err(unavailable("outlook_http_503", None)));
        assert_eq!(count(&server).await, 3);
    }

    #[tokio::test]
    async fn a_long_retry_after_is_returned() {
        let server = MockServer::start().await;
        answer(
            &server,
            ResponseTemplate::new(429).insert_header("Retry-After", "31"),
        )
        .await;

        let result = call(&core(&server), &RequestSpec::get(&["me"])).await;

        assert_eq!(
            result,
            Err(unavailable(
                "outlook_throttled",
                Some(now() + TimeDelta::seconds(31))
            ))
        );
        assert_eq!(count(&server).await, 1);
    }

    #[tokio::test]
    async fn retry_after_reads_an_http_date() {
        let server = MockServer::start().await;
        answer(
            &server,
            ResponseTemplate::new(503)
                .insert_header("Retry-After", "Thu, 01 Jan 2026 00:02:00 GMT"),
        )
        .await;

        let result = call(&core(&server), &RequestSpec::get(&["me"])).await;

        assert_eq!(
            result,
            Err(unavailable(
                "outlook_http_503",
                Some(now() + TimeDelta::seconds(120))
            ))
        );
        assert_eq!(count(&server).await, 1);
    }

    /// When each attempt of a call that always fails with `retry_at` was
    /// made, from the first. The time must be paused.
    async fn attempts(retry_at: Option<DateTime<Utc>>) -> Vec<Duration> {
        let core = core_with(OutlookConfig::new(
            "client-id-test".into(),
            Secret::new("cs-test-not-real".into()),
            "https://mailbox.example.com/oauth/microsoft/callback".into(),
        ));
        let start = tokio::time::Instant::now();
        let mut made = Vec::new();
        let result: Result<(), Failure> = core
            .retrying(Replay::Safe, || {
                made.push(start.elapsed());
                std::future::ready(Err(Failure::Transient {
                    detail: "outlook_http_503".into(),
                    retry_at,
                    throttled: false,
                }))
            })
            .await;
        assert_eq!(
            result,
            Err(Failure::Final(unavailable("outlook_http_503", retry_at)))
        );
        made
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_doubles_without_a_retry_after() {
        assert_eq!(attempts(None).await, [0, 1, 3].map(Duration::from_secs));
    }

    #[tokio::test(start_paused = true)]
    async fn the_longest_retry_after_is_waited() {
        let at = now() + TimeDelta::seconds(30);
        assert_eq!(
            attempts(Some(at)).await,
            [0, 30, 60].map(Duration::from_secs)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_past_retry_date_retries_at_once() {
        let at = now() - TimeDelta::hours(1);
        assert_eq!(attempts(Some(at)).await, [Duration::ZERO; 3]);
    }

    #[tokio::test]
    async fn every_request_asks_for_immutable_ids() {
        let server = MockServer::start().await;
        answer(&server, ok()).await;
        let core = core(&server);
        let text = RequestSpec {
            text_body: true,
            ..RequestSpec::get(&["me"])
        };

        call(&core, &RequestSpec::get(&["me"])).await.unwrap();
        call(&core, &text).await.unwrap();
        call(&core, &patch()).await.unwrap();

        let sent: Vec<String> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| {
                let values: Vec<_> = request.headers.get_all("prefer").iter().collect();
                assert_eq!(values.len(), 1);
                assert_eq!(request.headers["authorization"], "Bearer at-test");
                values[0].to_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(
            sent,
            [
                r#"IdType="ImmutableId""#,
                r#"IdType="ImmutableId", outlook.body-content-type="text""#,
                r#"IdType="ImmutableId""#,
            ]
        );
    }

    #[tokio::test]
    async fn path_segments_are_encoded() {
        let server = MockServer::start().await;
        answer(&server, ok()).await;
        let core = core(&server);

        call(&core, &RequestSpec::get(&["me", "messages", "a/b?c="]))
            .await
            .unwrap();
        for refused in [".", "..", ""] {
            let result = call(&core, &RequestSpec::get(&["me", "messages", refused])).await;
            assert_eq!(result, Err(MailProviderError::NotFound), "{refused:?}");
        }

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url.path(), "/v1.0/me/messages/a%2Fb%3Fc=");
        assert_eq!(requests[0].url.query(), None);
    }

    #[tokio::test]
    async fn query_and_empty_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/messages"))
            .and(query_param("$top", "5"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let mut request = RequestSpec::get(&["me", "messages"]);
        request.query.push(("$top".into(), "5".into()));

        let result = call(&core(&server), &request).await;

        assert_eq!(result, Ok(Value::Null));
    }

    #[tokio::test]
    async fn an_unreadable_answer_fails() {
        let server = MockServer::start().await;
        answer(
            &server,
            ResponseTemplate::new(200).set_body_string("<html>"),
        )
        .await;

        let result = call(&core(&server), &RequestSpec::get(&["me"])).await;

        assert_eq!(
            result,
            Err(MailProviderError::Failed {
                detail: "outlook_response_unreadable".into()
            })
        );
        assert_eq!(count(&server).await, 1);
    }

    #[tokio::test]
    async fn a_401_is_left_to_the_caller() {
        let server = MockServer::start().await;
        answer(&server, ResponseTemplate::new(401)).await;

        let result = core(&server)
            .call(&Secret::new("at-test".into()), &RequestSpec::get(&["me"]))
            .await;

        assert_eq!(result, Err(Failure::Unauthorized));
        assert_eq!(count(&server).await, 1);
    }

    #[tokio::test]
    async fn next_link_is_followed_on_the_same_origin() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/messages"))
            .and(query_param("$skip", "10"))
            .respond_with(ok())
            .expect(1)
            .mount(&server)
            .await;
        let core = core(&server);
        let page = serde_json::json!({
            "@odata.nextLink": format!("{}/v1.0/me/messages?$skip=10", server.uri()),
        });

        let next = core.next_link(&page).unwrap().unwrap();
        let request = RequestSpec {
            target: Target::Next(next),
            ..RequestSpec::get(&[])
        };

        assert!(call(&core, &request).await.is_ok());
        assert_eq!(core.next_link(&serde_json::json!({})), Ok(None));
        let null = serde_json::json!({"@odata.nextLink": null});
        assert_eq!(core.next_link(&null), Ok(None));
    }

    #[tokio::test]
    async fn next_link_to_another_origin_is_refused() {
        let server = MockServer::start().await;
        let other = MockServer::start().await;
        answer(&other, ok()).await;
        answer(
            &server,
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "@odata.nextLink": format!("{}/v1.0/me/messages", other.uri()),
            })),
        )
        .await;
        let core = core(&server);
        let page = call(&core, &RequestSpec::get(&["me", "messages"]))
            .await
            .unwrap();

        let result = core.next_link(&page);

        assert_eq!(
            result,
            Err(MailProviderError::Failed {
                detail: "outlook_next_link_refused".into()
            })
        );
        assert_eq!(count(&other).await, 0);
    }

    #[test]
    fn next_link_compares_scheme_host_and_port() {
        let core = core_with(OutlookConfig::new(
            "client-id-test".into(),
            Secret::new("cs-test-not-real".into()),
            "https://mailbox.example.com/oauth/microsoft/callback".into(),
        ));
        let next = |link: Value| core.next_link(&serde_json::json!({"@odata.nextLink": link}));
        let refused = Err(MailProviderError::Failed {
            detail: "outlook_next_link_refused".into(),
        });

        // The default port, written out, is the same origin.
        assert!(matches!(
            next("https://graph.microsoft.com:443/v1.0/me".into()),
            Ok(Some(_))
        ));
        for link in [
            "http://graph.microsoft.com/v1.0/me",
            "http://graph.microsoft.com:443/v1.0/me",
            "https://graph.example.com/v1.0/me",
            "https://graph.microsoft.com:8443/v1.0/me",
            "/v1.0/me",
        ] {
            assert_eq!(next(link.into()), refused, "{link}");
        }
        assert_eq!(
            next(serde_json::json!(5)),
            Err(MailProviderError::Failed {
                detail: "outlook_response_unreadable".into()
            })
        );
    }

    #[tokio::test]
    async fn token_request_returns_every_field() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1.0/token"))
            .and(wiremock::matchers::body_string("grant_type=refresh_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "at-x",
                "expires_in": 3599,
                "refresh_token": "rt-x",
                "scope": "s1 s2",
                "token_type": "Bearer",
            })))
            .mount(&server)
            .await;

        let token = core(&server)
            .token_request(&[("grant_type", "refresh_token")], Replay::Safe)
            .await
            .unwrap();

        assert_eq!(token.access_token.expose(), "at-x");
        assert_eq!(token.expires_in, 3599);
        assert_eq!(token.refresh_token.unwrap().expose(), "rt-x");
        assert_eq!(token.scope.as_deref(), Some("s1 s2"));
    }

    #[tokio::test]
    async fn token_request_replays_only_when_safe() {
        for (replay, sent) in [(Replay::Safe, 3), (Replay::Never, 1)] {
            let server = MockServer::start().await;
            answer(&server, ResponseTemplate::new(503)).await;

            let result = core(&server)
                .token_request(&[("grant_type", "authorization_code")], replay)
                .await;

            assert_eq!(result.unwrap_err(), unavailable("outlook_http_503", None));
            assert_eq!(count(&server).await, sent);
        }
    }

    fn stored(refresh: &str) -> ProviderCredentials {
        crate::StoredCredentials {
            refresh_token: Secret::new(refresh.into()),
            scope: "s1".into(),
        }
        .to_provider()
    }

    /// An `Api` with account 1 opened on `rt-1`, whose token endpoint
    /// gives `at-1` with `rt-2`, then `at-2` with `rt-3`.
    async fn api(server: &MockServer) -> Api {
        for body in [
            serde_json::json!({
                "access_token": "at-1", "expires_in": 3600, "refresh_token": "rt-2",
            }),
            serde_json::json!({
                "access_token": "at-2", "expires_in": 3600, "refresh_token": "rt-3",
            }),
        ] {
            Mock::given(method("POST"))
                .and(path("/v1.0/token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .up_to_n_times(1)
                .mount(server)
                .await;
        }
        let api = Api::new(config(server), Arc::new(FixedClock::new(now()))).unwrap();
        let sink = Arc::new(application::testing::RecordingSink::new());
        api.adopt(AccountId::new(1), stored("rt-1"), sink)
            .await
            .unwrap();
        api
    }

    /// `POST` for each token request, the bearer of each Graph one.
    async fn trace(server: &MockServer) -> Vec<String> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .map(|request| match request.headers.get("authorization") {
                Some(bearer) => bearer.to_str().unwrap().to_owned(),
                None => request.method.to_string(),
            })
            .collect()
    }

    #[tokio::test]
    async fn a_401_refreshes_once() {
        let server = MockServer::start().await;
        let api = api(&server).await;
        Mock::given(method("GET"))
            .and(header("authorization", "Bearer at-2"))
            .respond_with(ok())
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let result = api.send(AccountId::new(1), RequestSpec::get(&["me"])).await;

        assert_eq!(result, Ok(serde_json::json!({"ok": true})));
        assert_eq!(
            trace(&server).await,
            ["POST", "Bearer at-1", "POST", "Bearer at-2"]
        );
    }

    #[tokio::test]
    async fn a_second_401_is_reconnect() {
        let server = MockServer::start().await;
        let api = api(&server).await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let result = api.send(AccountId::new(1), RequestSpec::get(&["me"])).await;

        assert_eq!(
            result,
            Err(MailProviderError::Reconnect {
                detail: "outlook_unauthorized".into(),
                refused: Some(stored("rt-3")),
            })
        );
        assert_eq!(count(&server).await, 4);
    }

    /// Both call paths name what the database holds: the token was rotated
    /// before the call, and once more after a first 401.
    #[tokio::test]
    async fn a_refusal_names_the_rotated_credentials() {
        let denied = r#"{"error":{"code":"Authorization_RequestDenied"}}"#;
        for (status, body, detail, refused) in [
            (401, "", "outlook_unauthorized", "rt-3"),
            (403, denied, "outlook_insufficient_scope", "rt-2"),
        ] {
            for attempt in [false, true] {
                let server = MockServer::start().await;
                let api = api(&server).await;
                Mock::given(method("GET"))
                    .respond_with(ResponseTemplate::new(status).set_body_string(body))
                    .mount(&server)
                    .await;
                let (account, request) = (AccountId::new(1), RequestSpec::get(&["me"]));

                let result = if attempt {
                    api.retrying(|| api.attempt(account, &request)).await
                } else {
                    api.send(account, request).await
                };

                assert_eq!(
                    result,
                    Err(MailProviderError::Reconnect {
                        detail: detail.into(),
                        refused: Some(stored(refused)),
                    }),
                    "{status}, attempt: {attempt}"
                );
            }
        }
    }

    #[tokio::test]
    async fn send_with_token_never_refreshes() {
        let server = MockServer::start().await;
        let api = api(&server).await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let result = api
            .send_with_token(&Secret::new("at-x".into()), RequestSpec::get(&["me"]))
            .await;

        assert_eq!(
            result,
            Err(MailProviderError::Reconnect {
                detail: "outlook_unauthorized".into(),
                refused: None,
            })
        );
        assert_eq!(trace(&server).await, ["Bearer at-x"]);
    }

    async fn paged_api(server: &MockServer) -> (Api, AccountId) {
        Mock::given(method("POST"))
            .and(path("/v1.0/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "at-test",
                "expires_in": 3600,
            })))
            .mount(server)
            .await;
        let api = Api::new(config(server), Arc::new(FixedClock::new(now()))).unwrap();
        let account = AccountId::new(1);
        let credentials = crate::StoredCredentials {
            refresh_token: Secret::new("rt-test-not-real".into()),
            scope: "Mail.ReadWrite".into(),
        }
        .to_provider();
        api.adopt(account, credentials, Arc::new(RecordingSink::new()))
            .await
            .unwrap();
        (api, account)
    }

    async fn gets(server: &MockServer) -> usize {
        let requests = server.received_requests().await.unwrap();
        requests.iter().filter(|r| r.method == Method::GET).count()
    }

    /// Reads `me/messages` and returns the items read and the outcome.
    async fn read_items(
        api: &Api,
        account: AccountId,
        limit: usize,
    ) -> (usize, Result<bool, MailProviderError>) {
        let mut request = RequestSpec::get(&["me", "messages"]);
        request.query.push(("$top".into(), "2".into()));
        let mut read = 0;
        let outcome = api.each_item(account, request, limit, |_| read += 1).await;
        (read, outcome)
    }

    fn page(items: usize, next: Option<String>) -> ResponseTemplate {
        let mut body = serde_json::json!({"value": vec![serde_json::json!({}); items]});
        if let Some(next) = next {
            body["@odata.nextLink"] = next.into();
        }
        ResponseTemplate::new(200).set_body_json(body)
    }

    #[tokio::test]
    async fn each_item_counts_the_items_toward_the_limit() {
        let server = MockServer::start().await;
        let (api, account) = paged_api(&server).await;
        let next = format!("{}/v1.0/me/messages?$skip=2", server.uri());
        Mock::given(query_param("$skip", "2"))
            .respond_with(page(2, None))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(page(2, Some(next)))
            .mount(&server)
            .await;

        assert_eq!(read_items(&api, account, 5).await, (4, Ok(true)));
        assert_eq!(read_items(&api, account, 4).await, (4, Ok(true)));
        assert_eq!(read_items(&api, account, 3).await, (3, Ok(false)));
        let sent = gets(&server).await;
        // The limit is reached with a next link left: it is not followed.
        assert_eq!(read_items(&api, account, 2).await, (2, Ok(false)));
        assert_eq!(gets(&server).await, sent + 1);
        assert_eq!(read_items(&api, account, 0).await, (0, Ok(false)));
        assert_eq!(gets(&server).await, sent + 1);
    }

    #[tokio::test]
    async fn a_next_link_to_itself_is_unreadable() {
        let server = MockServer::start().await;
        let (api, account) = paged_api(&server).await;
        let itself = format!("{}/v1.0/me/messages?%24top=2", server.uri());
        Mock::given(method("GET"))
            .respond_with(page(1, Some(itself)))
            .mount(&server)
            .await;

        let outcome = read_items(&api, account, 100).await;

        assert_eq!(outcome, (1, Err(unreadable())));
        assert_eq!(gets(&server).await, 1);
    }

    #[tokio::test]
    async fn a_later_next_link_to_itself_is_unreadable() {
        let server = MockServer::start().await;
        let (api, account) = paged_api(&server).await;
        let next = format!("{}/v1.0/me/messages?$skip=2", server.uri());
        Mock::given(method("GET"))
            .respond_with(page(1, Some(next)))
            .mount(&server)
            .await;

        let outcome = read_items(&api, account, 100).await;

        assert_eq!(outcome, (2, Err(unreadable())));
        assert_eq!(gets(&server).await, 2);
    }

    #[tokio::test]
    async fn a_page_without_value_is_unreadable() {
        let server = MockServer::start().await;
        let (api, account) = paged_api(&server).await;
        Mock::given(method("GET"))
            .respond_with(ok())
            .mount(&server)
            .await;

        let outcome = read_items(&api, account, 100).await;

        assert_eq!(outcome, (0, Err(unreadable())));
    }
}
