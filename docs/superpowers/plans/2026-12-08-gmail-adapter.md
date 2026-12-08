# Gmail adapter and `MailProvider` port Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the provider-neutral `MailProvider` port and its Gmail
implementation (OAuth primitives, listing, fetch, labels, moves), wired
into `Deps` and the configuration, tested without network.

**Architecture:** `domain` gains the DMARC rule and `MessageKey`;
`ports` gains `MailConnector`, `OAuthConnector`, `MailProvider` and
their types; `application` gains `MailConnectors` in `Deps` and
in-memory fakes; a new `adapters/gmail` crate implements the ports over
the Gmail REST API with `reqwest`; `app` reads three variables and
builds the connector.

**Tech Stack:** Rust 2024, `async-trait`, `reqwest` 0.13 (rustls; the
`form` and `query` features, optional since 0.13, enabled in the
`gmail` crate), `serde`/`serde_json`, `base64` (URL-safe), `tokio`,
`encoding_rs` (body charsets, new workspace dependency), `wiremock` 0.6
for tests. The PKCE pair is computed by #17, not here: no `sha2`.

**Spec:** `docs/superpowers/specs/2026-12-08-gmail-adapter-design.md`
(read it first; section names below refer to it).

## Global Constraints

- Branch `feat/gmail-adapter`; every commit Conventional Commits, scopes
  `domain`, `gmail`, `app` or none; `Refs: #16` footer.
- `domain` stays pure; `ports` depends only on `domain`; `application`
  only on `domain` and `ports` (`app/tests/layering.rs`).
- No `Delete` anywhere; the adapter never calls `messages.delete`,
  `messages.batchDelete`, `drafts.delete` or `labels.delete`.
- No secret (client secret, access or refresh token, authorization code,
  `state`, PKCE verifier) in `Debug`, `Display`, an error `detail` or a
  log. Errors carry codes, never mail content.
- Tests use invented data only (`example.com`, `alice@example.com`) and
  never reach the network: `wiremock` for every Google URL.
- All dependencies through `[workspace.dependencies]`; `[lints]
  workspace = true`.
- Labels: tags `Mailbot/<key>`, lock `Mailbot/Verrouillé`. No `Claude/`
  handling.
- Retries: idempotent calls only, at most 3 attempts, wait
  `Retry-After` (seconds or HTTP date) if ≤ 30 s else 1 s then 2 s;
  a wait over 30 s or the last failure → `Unavailable { retry_at }`.
  The 401 refresh-and-retry is once, outside the 3 attempts.
  `labels.create` never retried.
- `cargo` commands run in `server/`; `mise run …` from anywhere.
- Each task ends with `mise run ci:server` green before its commit;
  the last task runs `mise run ci`.

## Review Focus

1. A From header with no parsable address (common in spam): `fetch`
   still returns a mail with `sender: None`; `dmarc_passed` is then true
   only for `dmarc=pass` without `header.from` (Mailbot compares with
   an empty domain) → test in Task 6.
2. A `text/plain` part in a non-UTF-8 charset or with invalid bytes:
   body decoded with replacement, never an error → test in Task 6.
3. A mail carrying two `Mailbot/` tag labels (left by Mailbot or by
   hand): `fetch` returns one deterministically (first in label-name
   order), `set_tag` removes both → tests in Tasks 6 and 7.
4. A Google error body that is not JSON (HTML 502 from a proxy): mapped
   by status, never `Failed { "gmail_response_unreadable" }` → test in
   Task 4.
5. A user label named like a system-looking path (`Mailbot`, or
   `Clients/Mailbot`): only names starting with `Mailbot/` and the exact
   `Mailbot` are the tool's own → test in Task 6.

---

### Task 1: `domain`: DMARC rule and `MessageKey`

**Files:**
- Create: `server/crates/domain/src/dmarc.rs`
- Modify: `server/crates/domain/src/lib.rs` (module, re-export, doc list)
- Modify: `server/crates/domain/src/mail.rs` (add `MessageKey`,
  `MailError::EmptyMessageKey`)

**Interfaces:**
- Produces: `domain::dmarc::passed(first_auth_results: Option<&str>,
  sender: Option<&EmailAddress>) -> bool`;
  `domain::MessageKey::new(impl Into<String>) -> Result<MessageKey,
  MailError>`, `as_str()`, derives `Clone, Debug, PartialEq, Eq, Hash`.

- [ ] **Step 1: Write the failing tests** in `dmarc.rs`, porting
  Mailbot `app/providers/base.py:dmarc_pass` exactly (only the first
  header counts; lowercased; `dmarc=pass` required; the regex
  `dmarc=pass[^;]*header\.from=([a-z0-9.-]+)`, when it matches, must
  equal the sender's domain; no sender means domain `""`):

```rust
fn addr(s: &str) -> EmailAddress { EmailAddress::parse(s).unwrap() }
#[test] fn no_header_fails() { assert!(!passed(None, Some(&addr("a@example.com")))); }
#[test] fn pass_with_matching_from() {
    assert!(passed(Some("mx.example.net; dmarc=pass (p=none) header.from=example.com; spf=pass"), Some(&addr("a@example.com"))));
}
#[test] fn uppercase_is_read() {
    assert!(passed(Some("mx; DMARC=PASS header.from=Example.com"), Some(&addr("a@example.com"))));
}
#[test] fn pass_without_header_from_passes() { assert!(passed(Some("mx; dmarc=pass"), Some(&addr("a@example.com")))); }
#[test] fn other_domain_fails() {
    assert!(!passed(Some("mx; dmarc=pass header.from=evil.example"), Some(&addr("a@example.com"))));
}
#[test] fn subdomain_is_not_the_domain() {
    assert!(!passed(Some("mx; dmarc=pass header.from=mail.example.com"), Some(&addr("a@example.com"))));
}
#[test] fn header_from_after_semicolon_is_another_clause() {
    // `[^;]*`: a header.from in the next clause is not DMARC's.
    assert!(passed(Some("mx; dmarc=pass; spf=pass header.from=evil.example"), Some(&addr("a@example.com"))));
}
#[test] fn fail_fails() { assert!(!passed(Some("mx; dmarc=fail header.from=example.com"), Some(&addr("a@example.com")))); }
#[test] fn no_sender_passes_only_without_header_from() {
    assert!(passed(Some("mx; dmarc=pass"), None));
    assert!(!passed(Some("mx; dmarc=pass header.from=example.com"), None));
}
```

  And in `mail.rs`: `MessageKey::new("")` is `Err(EmptyMessageKey)`,
  `MessageKey::new("<a@example.com>").unwrap().as_str()` keeps the
  value as given.

- [ ] **Step 2:** `cd server && cargo test -p domain dmarc` → FAIL (no
  module).
- [ ] **Step 3: Implement** without the `regex` crate (not in the
  workspace), with the regex's exact semantics on the lowercased
  header: try each occurrence of `dmarc=pass` in order; in the text up
  to the next `;`, take the *last* `header.from=` (the `[^;]*` is
  greedy) followed by at least one `[a-z0-9.-]`; the first occurrence
  that yields one decides (equal to the sender's domain, from
  `EmailAddress::domain`, or `""` without sender). No occurrence
  yields one: `true` (a `dmarc=pass` was found). Add a test for two
  `dmarc=pass` clauses where only the second names `header.from`.
  Module doc names the Mailbot source and why only the first header
  counts.
- [ ] **Step 4:** `cargo test -p domain` → PASS; `mise run ci:server`.
- [ ] **Step 5: Commit** `feat(domain): add the DMARC rule and MessageKey`.

---

### Task 2: `ports`: the mail port

**Files:**
- Create: `server/crates/ports/src/mail_provider.rs`
- Modify: `server/crates/ports/src/lib.rs` (module, `pub use`, doc list)

**Interfaces:**
- Produces (all in `ports`):
  - `pub struct ProviderCredentials(Secret)` with `new(Secret)`,
    `expose(&self) -> &str`; `Clone`; manual `Debug` →
    `ProviderCredentials(***)`.
  - `pub enum ListScope { Inbox, Junk, Sent }` (`Clone, Copy, Debug,
    PartialEq, Eq`).
  - `pub struct Listed { pub id: ProviderMailId, pub key:
    Option<MessageKey>, pub is_read: bool }`;
    `pub struct Listing { pub items: Vec<Listed>, pub complete: bool }`
    (`Clone, Debug, PartialEq, Eq`).
  - `pub struct FetchedMail { pub meta: MailMeta, pub message_key:
    Option<MessageKey>, pub body: String, pub tag: Option<String> }`
    (`Clone, Debug`).
  - `pub struct ConnectedAccount { pub email: EmailAddress, pub
    credentials: ProviderCredentials }` (`Clone, Debug`).
  - `pub enum MailProviderError { Unavailable { detail: String,
    retry_at: Option<DateTime<Utc>> }, Reconnect { detail: String },
    NotFound, Rejected { detail: String }, Failed { detail: String } }`
    (`thiserror`, `Clone, Debug, PartialEq, Eq`; `#[error]` messages
    are codes: `"mail provider unavailable: {detail}"` etc.).
  - Traits, `#[async_trait]`, `Send + Sync`, every method returning
    `Result<_, MailProviderError>` (`_` below is shorthand for it):

```rust
pub trait MailConnector: Send + Sync {
    async fn open(&self, account: AccountId, credentials: ProviderCredentials)
        -> Result<Arc<dyn MailProvider>, MailProviderError>;
}
pub trait OAuthConnector: Send + Sync {
    fn authorize_url(&self, state: &str, code_challenge: &str) -> String;
    async fn exchange(&self, code: &str, code_verifier: &str) -> Result<ConnectedAccount, MailProviderError>;
    async fn revoke(&self, credentials: &ProviderCredentials) -> Result<(), MailProviderError>;
}
pub trait MailProvider: Send + Sync {
    async fn list(&self, scope: ListScope, since: DateTime<Utc>, limit: usize) -> Result<Listing, _>;
    async fn fetch(&self, id: &ProviderMailId) -> Result<FetchedMail, _>;
    async fn move_to(&self, id: &ProviderMailId, from: &Location, to: &Move) -> Result<ProviderMailId, _>;
    async fn set_tag(&self, id: &ProviderMailId, tag: Option<&TagKey>) -> Result<(), _>;
    async fn set_locked(&self, id: &ProviderMailId, locked: bool) -> Result<(), _>;
    async fn set_read(&self, id: &ProviderMailId, read: bool) -> Result<(), _>;
    async fn tagged(&self, keys: &[TagKey]) -> Result<Vec<(ProviderMailId, String)>, _>;
    async fn locked_ids(&self) -> Result<Vec<ProviderMailId>, _>;
    async fn present(&self, limit: usize) -> Result<Listing, _>;
    async fn folders(&self) -> Result<Vec<FolderPath>, _>;
}
```

  Doc comments carry the contract from the spec's "`ports`: the mail
  port" and "Gmail mapping rules" sections (what `from` is for, that
  `move_to` returns the new id, `complete`, `since` only on `list`,
  that `Reconnect` means the caller sets the credentials to `NULL`).

- [ ] **Step 1: Write the failing tests**: `ProviderCredentials`
  `Debug` is `ProviderCredentials(***)` and does not contain the value;
  `MailProviderError::Unavailable { detail: "x".into(), retry_at: None
  }.to_string()` contains `x`.
- [ ] **Step 2:** `cargo test -p ports mail_provider` → FAIL.
- [ ] **Step 3: Implement** the module as above.
- [ ] **Step 4:** `cargo test -p ports` → PASS; `mise run ci:server`.
- [ ] **Step 5: Commit** `feat: add the MailProvider port`.

---

### Task 3: `application`: `MailConnectors` in `Deps` and fakes

**Files:**
- Create: `server/crates/application/src/mail.rs`
- Modify: `server/crates/application/src/lib.rs`,
  `server/crates/application/src/deps.rs`,
  `server/crates/application/src/testing.rs`
- Modify every `Deps { … }` literal (add `mail:
  MailConnectors::default()`): `app/src/main.rs:113,~444`,
  `http/tests/common/mod.rs`, `http/tests/events.rs`,
  `application/src/{audit/list_audit.rs, audit/purge_audit.rs,
  tags/mod.rs, settings/mod.rs, senders/mod.rs,
  classifier/status.rs}` (find them all with
  `grep -rn 'classifier_spend:' server/crates`).

**Interfaces:**
- Produces:
  - `application::mail::MailConnectorEntry { pub connector: Arc<dyn
    MailConnector>, pub oauth: Option<Arc<dyn OAuthConnector>> }`
    (`Clone`);
  - `application::mail::MailConnectors` (`Clone, Default`) with
    `with(self, kind: ProviderKind, entry: MailConnectorEntry) -> Self`
    and `get(&self, kind: ProviderKind) -> Option<&MailConnectorEntry>`;
  - `Deps.mail: MailConnectors`;
  - `application::testing::FakeMailProvider` and `FakeMailConnector`:
    - `FakeMailProvider::new() -> Arc<FakeMailProvider>`;
      `insert(&self, mail: FetchedMail)`; `mail(&self, id: &str) ->
      Option<FetchedMail>` (current state); `calls(&self) ->
      Vec<String>`, one line per call with `Debug` of the arguments
      (`"move_to m1 Inbox Junk"`, `"set_tag m1 Some(\"work\")"`);
      `fail_next(&self, error: MailProviderError)`;
    - behaviour: `move_to` updates `meta.location` (a `Move` maps to
      the `Location` of the same name) and returns the same id;
      `set_tag`/`set_locked`/`set_read` update `tag`, `meta.locked`,
      `meta.is_read`; `list` keeps the mails whose location matches
      the scope (`Inbox`, `Junk`, `Sent`) and `received_at >= since`,
      newest first, cut at `limit` with `complete`, `is_read =
      meta.is_read.unwrap_or(false)`, `key = message_key`; `present`
      is every mail, cut at `limit`; `tagged` every `(id, tag)`;
      `locked_ids` the locked ones; `folders` the distinct
      `Location::Folder` paths, sorted; `fetch` or a write on an
      unknown id is `NotFound`;
    - `FakeMailConnector::new(provider: Arc<FakeMailProvider>)`, whose
      `open` returns that provider and records the account id.

- [ ] **Step 1: Write the failing tests** in `testing.rs` (`#[cfg(test)]`):
  `move_to` then `mail()` shows the new location and `calls()` the
  move; `list(Inbox, since, 1)` over two inbox mails returns the newer
  with `complete == false`; `fail_next(NotFound)` makes only the next
  call fail; `MailConnectors::default().get(ProviderKind::Gmail)` is
  `None`, after `with` it is `Some`.
- [ ] **Step 2:** `cargo test -p application --features testing mail`
  → FAIL.
- [ ] **Step 3: Implement**, then add `mail` to every `Deps` literal.
- [ ] **Step 4:** `cargo test --workspace` → PASS; `mise run ci:server`.
- [ ] **Step 5: Commit** `feat: add mail connectors to Deps with fakes`.

---

### Task 4: `gmail` crate: config, credentials, HTTP core

Hard task (retries, token refresh concurrency): run on opus.

**Files:**
- Create: `server/crates/adapters/gmail/{Cargo.toml, src/lib.rs,
  src/config.rs, src/credentials.rs, src/http.rs, src/token.rs,
  src/error.rs}`, `tests/common/mod.rs`, `tests/core.rs`,
  `tests/fixtures/`
- Modify: `server/Cargo.toml` (`gmail = { path =
  "crates/adapters/gmail" }` in the internal block)
- `gmail/Cargo.toml` on `claude-api`'s model: `async-trait`, `chrono`,
  `domain`, `ports`, `reqwest` (`features = ["form", "query"]`),
  `serde`, `serde_json`, `thiserror`, `tracing`, `tokio` (`sync`,
  `time`); dev: `tokio`, `wiremock`, `application` (`testing`). Task 6
  adds `base64` and `encoding_rs`.

**Interfaces:**
- Produces:
  - `gmail::GmailConfig { pub client_id: String, pub client_secret:
    Secret, pub redirect_uri: String, pub api_base: reqwest::Url, pub
    auth_url: reqwest::Url, pub token_url: reqwest::Url, pub
    revoke_url: reqwest::Url, pub timeout: Duration, pub retry_delay:
    Duration }` (`Clone, Debug`; the secret's `Debug` is already
    hidden), and `GmailConfig::new(client_id: String, client_secret:
    Secret, redirect_uri: String) -> Self` filling Google's URLs
    (`https://gmail.googleapis.com/`,
    `https://accounts.google.com/o/oauth2/v2/auth`,
    `https://oauth2.googleapis.com/token`,
    `https://oauth2.googleapis.com/revoke`), `DEFAULT_TIMEOUT` 30 s and
    `DEFAULT_RETRY_DELAY` 1 s (the first wait without `Retry-After`;
    the second is twice it; tests set 1 ms so they do not sleep);
    `pub const REDIRECT_PATH: &str = "/oauth/google/callback";`;
    `pub use reqwest::Url;` so `app` parses `BASE_URL` without its own
    `reqwest` dependency.
  - `gmail::GmailConnector::new(config: GmailConfig, clock: Arc<dyn
    Clock>) -> Result<GmailConnector, ClientBuildError>`; manual
    `Debug` without secrets. `MailConnector` is implemented in Task 6,
    with `GmailProvider`. For tests of this task only:
    `#[doc(hidden)] pub async fn probe(&self, account: AccountId,
    credentials: &ProviderCredentials) -> Result<serde_json::Value,
    MailProviderError>`, a `GET gmail/v1/users/me/profile` through
    `Api::send`.
  - `credentials::StoredCredentials { refresh_token: Secret, scope:
    String }` with `to_provider(&self) -> ProviderCredentials` (JSON
    `{"v":1,"refresh_token":…,"scope":…}`) and
    `from_provider(&ProviderCredentials) -> Result<Self,
    MailProviderError>` (`Reconnect { "gmail_credentials_unreadable" }`
    on bad JSON or `v != 1`).
  - `http::Api` (crate-private):
    - `async fn send(&self, account: AccountId, refresh: &Secret,
      request: RequestSpec) -> Result<serde_json::Value,
      MailProviderError>`, where `RequestSpec { method, path, query,
      body: Option<Value>, idempotent: bool }`; takes the token from
      `TokenCache`, applies the retry policy and the 401 rule, maps
      errors;
    - `async fn send_with_token(&self, access: &Secret, request:
      RequestSpec)`: same retries and mapping, no cache, a 401 is
      `Reconnect { "gmail_unauthorized" }` (used by Task 5 for
      `getProfile` right after the exchange);
    - `async fn token_request(&self, form: &[(&str, &str)]) ->
      Result<TokenResponse, MailProviderError>`, `TokenResponse {
      access_token: Secret, expires_in: u64, refresh_token:
      Option<Secret>, scope: Option<String> }`: POST to `token_url`,
      retried as idempotent, token-endpoint error mapping; used by the
      refresh and by Task 5's exchange.
  - `token::TokenCache`: per-`AccountId` `{ access: Secret, expires_at
    }`, `async fn access(&self, account, refresh: &Secret) ->
    Result<Secret, _>` refreshing when `now >= expires_at - 60 s`;
    one refresh in flight per account (a `tokio::sync::Mutex` per
    account in a `std::sync::Mutex<HashMap<…>>`); `invalidate(account)`
    after a 401.
- Error mapping (spec "Errors and retries" table), `detail` codes:
  transport error or timeout `gmail_unreachable`; 429 and 403
  rate-limit reasons `gmail_rate_limited`; 403 daily or quota reasons
  `gmail_quota_exceeded`; 5xx `gmail_http_<status>`; 401 after the
  refresh `gmail_unauthorized`; 403 `insufficientPermissions` or
  `ACCESS_TOKEN_SCOPE_INSUFFICIENT` `gmail_insufficient_scope`; other
  4xx `gmail_http_<status>` or `gmail_http_<status>_<reason>`; token
  endpoint `gmail_invalid_grant`, `gmail_oauth_client_rejected`;
  unreadable 2xx `gmail_response_unreadable`. Reason read from
  `error.errors[0].reason` (Gmail) or `error` (token endpoint) when the
  body is JSON; else the status alone.

- [ ] **Step 1: Write the failing tests** in `tests/core.rs` against
  `wiremock` through `GmailConnector::probe`, `FixedClock` at
  `2026-01-01T00:00:00Z`, token endpoint mocked returning
  `{"access_token":"at-1","expires_in":3600,"token_type":"Bearer"}`:
  Config with `retry_delay` 1 ms. Do not use `tokio::time::pause`: it
  would fire `reqwest`'s timeout at once.
  - `retries_503_then_succeeds`: 503, 503, 200 → Ok, 3 calls.
  - `gives_up_after_three_attempts`: 503 ×3 →
    `Unavailable { detail: "gmail_http_503", retry_at: None }`, 3 calls.
  - `retry_after_seconds_is_honoured`: 429 with `Retry-After: 1` then
    200 → Ok, 2 calls, elapsed ≥ 1 s (one real sleep).
  - `retry_after_over_30s_returns_retry_at`: 429 `Retry-After: 120` →
    `Unavailable { retry_at: Some(clock + 120 s) }`, 1 call.
  - `retry_after_http_date`: `Retry-After: Thu, 01 Jan 2026 00:10:00
    GMT` → `retry_at` that date.
  - `rate_limit_403_is_retried`: 403 body `{"error":{"code":403,
    "errors":[{"reason":"userRateLimitExceeded"}]}}` ×3 →
    `Unavailable { detail: "gmail_rate_limited" }`.
  - `daily_limit_is_not_retried`: 403 `dailyLimitExceeded` →
    `Unavailable { detail: "gmail_quota_exceeded" }`, 1 call.
  - `insufficient_permissions_is_reconnect`: 403
    `insufficientPermissions` → `Reconnect { "gmail_insufficient_scope" }`.
  - `not_found_is_not_found`: 404 → `NotFound`.
  - `bad_request_is_rejected`: 400 `{"error":{"errors":[{"reason":
    "invalidArgument"}]}}` → `Rejected { "gmail_http_400_invalidArgument" }`.
  - `html_502_maps_by_status` (Review Focus 4): 502 `text/html` ×3 →
    `Unavailable { detail: "gmail_http_502" }`.
  - `unreadable_200_is_failed`.
  - `401_refreshes_once_then_succeeds`: 401 then 200 → Ok, token
    endpoint called twice (initial + after 401).
  - `401_twice_is_reconnect`: → `Reconnect { "gmail_unauthorized" }`,
    2 API calls.
  - `invalid_grant_is_reconnect`: token endpoint 400
    `{"error":"invalid_grant"}` → `Reconnect { "gmail_invalid_grant" }`.
  - `invalid_client_is_failed`: token endpoint 401
    `{"error":"invalid_client"}` → `Failed { "gmail_oauth_client_rejected" }`.
  - `token_is_cached_and_refreshed_before_expiry`: two calls → 1
    refresh; advance clock 3541 s → second refresh.
  - `concurrent_calls_share_one_refresh`: `join!` of 5 calls → token
    endpoint `expect(1)`.
  - `credentials_roundtrip` and `bad_credentials_are_reconnect`
    (`"{}"`, `{"v":2,…}`).
  - `no_secret_in_debug`: `format!("{connector:?}")` contains neither
    the client secret nor `at-1`.
  - Bearer header is `Authorization: Bearer at-1` (wiremock `header`
    matcher).
- [ ] **Step 2:** `cargo test -p gmail` → FAIL.
- [ ] **Step 3: Implement.** Mark the `Authorization` value and the
  token form body sensitive; drop `reqwest` errors
  (`map_err(|_| …)`); `ClientBuildError` as in `claude-api`.
- [ ] **Step 4:** `cargo test -p gmail` → PASS; `mise run ci:server`.
- [ ] **Step 5: Commit** `feat(gmail): add the Gmail client core with
  retries and token refresh`.

---

### Task 5: `gmail`: OAuth primitives

**Files:**
- Create: `server/crates/adapters/gmail/src/oauth.rs`,
  `tests/oauth.rs`

**Interfaces:**
- Consumes: Task 4 `GmailConnector`, `StoredCredentials`, the token
  endpoint mapping.
- Produces: `impl OAuthConnector for GmailConnector`.
  - `authorize_url(state, code_challenge)`: `auth_url` with
    `client_id`, `redirect_uri`, `response_type=code`,
    `scope=https://www.googleapis.com/auth/gmail.modify`,
    `access_type=offline`, `prompt=consent`, `state`,
    `code_challenge`, `code_challenge_method=S256`, URL-encoded.
  - `exchange(code, verifier)`: POST form to `token_url`
    (`grant_type=authorization_code`, `code`, `code_verifier`,
    `client_id`, `client_secret`, `redirect_uri`); the granted `scope`
    must contain `https://www.googleapis.com/auth/gmail.modify` else
    `Rejected { "gmail_scope_missing" }`; no `refresh_token` →
    `Rejected { "gmail_no_refresh_token" }`; then `GET
    gmail/v1/users/me/profile` through `Api::send_with_token` with the
    new access token, `emailAddress` parsed with `EmailAddress::parse`
    (unparsable → `Failed { "gmail_profile_unreadable" }`). Both calls
    through Task 4's `token_request` / `send_with_token`.
  - `revoke(credentials)`: POST `revoke_url` form `token=<refresh
    token>`; 200 → Ok; 400 `invalid_token` → Ok (already revoked);
    other errors mapped as in Task 4.

- [ ] **Step 1: Write the failing tests** (`tests/oauth.rs`):
  `authorize_url_has_every_parameter` (parse with `reqwest::Url`,
  compare the query pairs), `exchange_returns_email_and_credentials`
  (wiremock asserts the form body contains `code_verifier=v-test` and
  `client_secret=cs-test`; result email `alice@example.com`, credentials
  roundtrip to refresh token `rt-test`), `exchange_without_modify_scope_is_rejected`,
  `exchange_without_refresh_token_is_rejected`,
  `exchange_invalid_grant_is_reconnect`, `revoke_posts_the_refresh_token`,
  `revoke_of_revoked_token_is_ok`.
- [ ] **Step 2:** `cargo test -p gmail --test oauth` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** PASS; `mise run ci:server`.
- [ ] **Step 5: Commit** `feat(gmail): add OAuth authorization, exchange and revocation`.

---

### Task 6: `gmail`: reading (labels, list, present, fetch, tagged, folders)

**Files:**
- Create: `server/crates/adapters/gmail/src/{provider.rs, labels.rs,
  message.rs}`, `tests/read.rs`, fixtures
  `tests/fixtures/{labels.json, message_plain.json,
  message_multipart.json, message_html_only.json,
  message_no_sender.json, message_latin1.json}` (invented; bodies
  base64url-encoded)

**Interfaces:**
- Consumes: Task 4 `Api::send`, Task 1 `dmarc::passed`, `MessageKey`.
- Produces: `impl MailConnector for GmailConnector` (`open` parses the
  credentials with `StoredCredentials::from_provider` and returns a
  `GmailProvider` sharing the connector's `Api` and token cache; no
  network); `GmailProvider` implementing `MailProvider`, with the
  write methods returning `Failed { "gmail_not_implemented" }` until
  Task 7; crate-private `labels::LabelCache` with
  `async fn id_of(&self, name) -> Result<Option<String>, _>`
  (case-insensitive, reload once on miss), `name_of(id)` (reload once
  on unknown id), `async fn ensure(&self, name) -> Result<String, _>`
  (create without retry; on error reload and look up again; used by
  Task 7), `user_labels()`.
- Rules (spec "Gmail mapping rules"):
  - `list`: `q = "<in:inbox|in:spam|in:sent> after:<since epoch s>"`,
    `includeSpamTrash=true` for `Junk` only, `maxResults =
    min(500, remaining)`, follow `nextPageToken`; second listing with
    `q + " is:unread"`, same limit; `key: None`.
  - `present(limit)`: no `q`, `includeSpamTrash=true`.
  - `fetch`: `format=full`; From parsed into address and name; To
    addresses (unparsable dropped); Subject (`""` if absent);
    `received_at` from `internalDate`; `thread` from `threadId`;
    `message_key` from `Message-ID`; DMARC from the first
    `Authentication-Results`; `is_read: Some(!UNREAD)`; `locked` if
    the `Mailbot/Verrouillé` label (case-insensitive) is present;
    `tag`: the key of the first `Mailbot/<key>` label in name order,
    excluding the lock; `location` by the precedence TRASH, SPAM,
    INBOX, user label (first case-insensitive, parsed with
    `FolderPath::parse`), SENT, Archive; body: joined `text/plain`
    parts, else HTML stripped to text, else `snippet`; charset from
    the part's `Content-Type` decoded with `encoding_rs`
    (`Encoding::for_label`, as Python's codecs did in Mailbot), unknown
    or missing charset read as UTF-8 with replacement.
  - Header values: Gmail returns them decoded (Mailbot used them as
    is). From and To are parsed for `Name <addr>`, bare `addr` and
    quoted names containing commas; the parser is the builder's
    (hand-written, or a crate such as `mailparse` added to the
    workspace). An address `EmailAddress::parse` refuses is dropped
    (From: `sender: None`, the display name kept).
  - `tagged(_keys)`: for each `Mailbot/<key>` label except the lock,
    `messages.list` with `labelIds=<id>`, `includeSpamTrash=true`, up
    to 100,000 ids.
  - `locked_ids()`: same over the lock label; `[]` if it does not
    exist.
  - `folders()`: user labels (`type == "user"`), not `Mailbot` and not
    starting with `Mailbot/` (case-insensitive), sorted
    case-insensitively, parsed with `FolderPath::parse` (skip a name
    that does not parse).

- [ ] **Step 1: Write the failing tests** (`tests/read.rs`):
  `list_builds_query_per_scope` (inbox/junk/sent query and
  `includeSpamTrash` asserted with `query_param`), `list_paginates_to_limit`
  (two pages, limit 3 → 3 items, `complete == false`),
  `list_complete_when_all_fit`, `list_marks_unread_from_second_listing`,
  `present_includes_spam_and_trash`,
  `fetch_reads_headers_and_plain_body` (sender, name, two recipients,
  subject, received_at, thread, message key, `is_read`),
  `fetch_prefers_plain_over_html`, `fetch_falls_back_to_html_text`,
  `fetch_falls_back_to_snippet`, `fetch_decodes_latin1_body` (Review
  Focus 2: `"café"` from ISO-8859-1; and an invalid UTF-8 byte gives
  `U+FFFD`, not an error), `fetch_without_sender_address` (Review
  Focus 1: From `"Totally Legit Bank"`, `sender == None`,
  `sender_name == Some(…)`), `fetch_dmarc_uses_first_header_only`
  (first `dmarc=fail`, second `dmarc=pass` → false),
  `fetch_location_precedence` (table: `[TRASH, INBOX]`→Trash,
  `[SPAM]`→Junk, `[INBOX, Label_7]`→Inbox, `[Label_7 "Clients/Acme",
  Label_8 "Archive old"]`→`Folder("Archive old")`, `[SENT]`→Sent,
  `[]`→Archive), `fetch_reads_tag_and_lock`, `fetch_two_tags_picks_first_by_name`
  (Review Focus 3: `Mailbot/news` and `Mailbot/work` → `"news"`),
  `fetch_unknown_label_reloads_cache_once` (`labels.list` `expect(2)`),
  `fetch_missing_is_not_found`, `tagged_lists_each_mailbot_label`,
  `locked_ids_without_lock_label_is_empty`,
  `folders_excludes_own_labels` (Review Focus 5: `Mailbot`,
  `Mailbot/work`, `mailbot/x` excluded; `Clients/Mailbot` and
  `Clients` kept, sorted).
- [ ] **Step 2:** `cargo test -p gmail --test read` → FAIL.
- [ ] **Step 3: Implement.** The HTML-to-text function is the builder's
  (spec "Left to the builder"): strip tags, decode `&nbsp; &amp; &lt;
  &gt;`, collapse blank runs, as Mailbot `base.py:html_to_text`; a new
  crate is acceptable if added to the workspace.
- [ ] **Step 4:** PASS; `mise run ci:server`.
- [ ] **Step 5: Commit** `feat(gmail): read mails, labels and folders`.

---

### Task 7: `gmail`: writes (moves, tag, lock, read state)

**Files:**
- Modify: `server/crates/adapters/gmail/src/provider.rs`
- Create: `server/crates/adapters/gmail/tests/write.rs`

**Interfaces:**
- Consumes: Task 6 `LabelCache::ensure`, `id_of`.
- Produces: the write methods of `MailProvider` on `GmailProvider`.
  All `messages.modify` calls are `POST
  gmail/v1/users/me/messages/{id}/modify` with `addLabelIds` /
  `removeLabelIds`, idempotent.
  - `move_to(id, from, to)`: if `from == Trash`, `POST
    …/{id}/untrash` first; then `Inbox` → add `INBOX`, remove `SPAM`;
    `Archive` → remove `INBOX`, `SPAM`; `Junk` → add `SPAM`, remove
    `INBOX`; `Trash` → `POST …/{id}/trash`, except `from == Trash`
    where nothing is sent and the id is returned; `Folder(path)` → ensure
    each level (`A`, `A/B`, …), add the full path's label, remove
    `INBOX`, `SPAM`. Returns the same id.
  - `set_tag(id, Some(key))`: ensure `Mailbot/<key>`, add it, remove
    every other `Mailbot/` label except the lock (from the cache, by
    name); `None` removes them all.
  - `set_locked(id, true|false)`: ensure/add or remove the lock label
    (`false` and no such label → no call).
  - `set_read(id, read)`: remove/add `UNREAD`.

- [ ] **Step 1: Write the failing tests** (`tests/write.rs`), each
  asserting the JSON body with `body_json`:
  `move_inbox_rescues`, `move_archive_removes_inbox_and_spam`,
  `move_junk_adds_spam`, `move_trash_calls_trash`,
  `move_out_of_trash_untrashes_first` (`from = Trash`, to `Archive`:
  untrash then modify, order checked with received requests),
  `move_to_folder_creates_missing_levels` (`Clients` exists,
  `Clients/Acme` created once, then modify adds it),
  `label_create_is_not_retried` (create returns 503 → reload labels;
  label now listed → modify proceeds; create `expect(1)`),
  `label_create_failure_is_returned` (create 503, label still absent
  after the reload → `Unavailable { "gmail_http_503" }`, no modify),
  `move_trash_from_trash_sends_nothing`,
  `set_tag_replaces_other_tags_and_keeps_lock` (Review Focus 3: mail
  with `Mailbot/news`, `Mailbot/work`, lock → remove both tags, add
  `Mailbot/personal`), `set_tag_none_removes_all_tags`,
  `set_locked_adds_lock_label`, `set_read_removes_unread`,
  `no_delete_is_ever_called`: run every write method once with a
  catch-all `Mock::given(method("DELETE")).respond_with(500).expect(0)`
  and `path_regex(".*/(batchDelete|delete)$")` `expect(0)`.
- [ ] **Step 2:** `cargo test -p gmail --test write` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** PASS; `mise run ci:server`.
- [ ] **Step 5: Commit** `feat(gmail): move, tag, lock and mark mails`.

---

### Task 8: `app`: configuration, wiring and documentation

**Files:**
- Modify: `server/crates/app/Cargo.toml` (`gmail.workspace = true`),
  `server/crates/app/src/config.rs`, `server/crates/app/src/main.rs`
- Modify: `README.md` (Configuration table, new "Connect Gmail"
  section), `.env.example`
- Create: `server/crates/adapters/gmail/README.md`

**Interfaces:**
- Consumes: `gmail::{GmailConfig, GmailConnector, REDIRECT_PATH}`,
  `application::mail::{MailConnectors, MailConnectorEntry}`.
- Produces: `Config.gmail: Option<GmailConfig>`; `KNOWN_VARIABLES`
  grows to 22 with `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`,
  `BASE_URL`.
- Rules (spec "`app` and configuration"):
  - `BASE_URL`, when set, is always checked (ntfy links will use it
    too, #53): parsed with `gmail::Url`, scheme `https`, or `http` with
    host `localhost` or `127.0.0.1`; no path other than `/`, no query,
    no fragment.
  - `GOOGLE_CLIENT_ID` unset or blank → `gmail: None`;
    `GOOGLE_CLIENT_SECRET` is then ignored.
  - set → `GOOGLE_CLIENT_SECRET` required, visible ASCII, error never
    quotes it; `BASE_URL` required; `redirect_uri = BASE_URL without
    trailing slash + REDIRECT_PATH`.
  - `main.rs`: when `config.gmail` is set, build `GmailConnector`
    (exit on `ClientBuildError`), `Arc` it once and register it as both
    `connector` and `oauth` for `ProviderKind::Gmail`; log
    `gmail = true|false` in the "store ready" line.

- [ ] **Step 1: Write the failing tests** in `config.rs`:
  `gmail_disabled_without_client_id`, `invalid_base_url_refused_without_gmail`, `gmail_parsed` (id, secret,
  `https://box.example.ts.net` → redirect
  `https://box.example.ts.net/oauth/google/callback`),
  `gmail_requires_secret_and_base_url` (two errors, variables named),
  `base_url_rules` (`http://box.example.ts.net` refused,
  `http://localhost:8000` accepted, `https://x.example/path` and
  `https://x.example/?q=1` refused), `google_secret_never_in_errors_or_debug`
  (value with a space → error without the value; `Debug` of `Config`
  without the secret).
- [ ] **Step 2:** `cargo test -p app config` → FAIL.
- [ ] **Step 3: Implement** the parser and wiring.
- [ ] **Step 4: Documentation.**
  - README Configuration table: three rows (default unset; meaning and
    rules above; secret never logged).
  - README "Connect Gmail": create a Google Cloud project, enable the
    Gmail API, create an OAuth client of type "Web application",
    register `$BASE_URL/oauth/google/callback`, set the publishing
    status to "In production" (in "Testing", refresh tokens expire
    after 7 days), scope `gmail.modify` only; `BASE_URL` through
    `tailscale serve` (`https://<machine>.<tailnet>.ts.net`); note that
    connecting an account comes with #17.
  - `.env.example`: the three variables, commented, with one-line
    explanations, in the style of the file.
  - Crate README on `claude-api`'s model: prerequisites (reads no file
    or variable), usage, configuration (`GmailConfig`), errors table,
    retries, labels it writes, testing.
- [ ] **Step 5:** `mise run ci` (client included) → green.
- [ ] **Step 6: Commit** `feat(app): configure and wire the Gmail connector`.

---

## End of branch

Per CLAUDE.md "Branches and pull requests": run `branch-reviewer`,
`test-reviewer` and `issue-auditor` with this plan and the spec, fix,
re-run `mise run ci`, then open the PR with `Closes #16` (`pr-shepherd`).
Comment on #17 (the callback query out of `TraceLayer`, revocation at
removal, `REDIRECT_PATH`, `Reconnect` → credentials `NULL`).
