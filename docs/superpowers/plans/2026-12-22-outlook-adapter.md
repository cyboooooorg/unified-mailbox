# Outlook adapter Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Connect, sync and sort Outlook.com, Hotmail and Microsoft 365
mailboxes over Microsoft Graph (#27).

**Architecture:** A new crate `adapters/outlook` implements
`MailProvider`, `MailConnector` and `OAuthConnector`, with the structure
of `adapters/gmail`. The ports change first (`locate` with the message
key, `tagged` with the live keys, refresh token rotation), then the crate
is built from its HTTP core up, then wired into `app` and `http`.

**Tech Stack:** Rust workspace in `server/` (edition 2024), reqwest,
serde_json, tokio, sha2, wiremock for tests, sqlx (SQLite).

**Spec:** `docs/superpowers/specs/2026-12-22-outlook-adapter-design.md`

Paths below are under `server/crates/` unless they start with `docs/`,
`server/` or a root file name. Tasks 1 to 11 are PR 1, on branch
`feat/outlook`, worktree `~/Developer/Cyboooooorg/um-feat-outlook`.
Tasks 12 to 14 are PR 2, on branch `feat/outlook-writes`, created from
`main` once PR 1 is merged.

## Global Constraints

- `domain`, `ports` and `application` gain no I/O dependency
  (`app/tests/layering.rs`).
- Error details are codes prefixed `outlook_`, except the neutral
  `scope_missing`. No Graph message, mail id, address, subject or secret
  reaches a log, an error or a `Debug`.
- No `DELETE` request is ever sent.
- Every Graph request carries `Prefer: IdType="ImmutableId"`.
- No test reaches the network. Fixtures use invented data and
  `example.com` addresses.
- `api/openapi.json` does not change.
- Every task ends with `cargo fmt`, `cargo clippy --workspace
  --all-targets -- -D warnings` and `cargo test --workspace` green, run
  from `server/`, before its commit.
- Commits follow Conventional Commits, with the footer `Refs: #27` and
  the session's attribution lines.

## Review Focus

- The inbox copy of a mail sent to oneself is deleted: its row is marked
  gone, and does not become a second row for the Sent copy (Task 1,
  `an_id_held_by_another_row_is_gone`).
- A refresh token could not be stored, then rotates again: the next store
  still matches the database (Task 5,
  `a_failed_store_is_retried_against_the_stored_value`).
- A next link points to another host: the bearer token is not sent there
  (Task 4, `next_link_to_another_origin_is_refused`).
- A mail arrives while the inbox is being paged: it is listed once
  (Task 9, `list_drops_an_id_seen_twice`).
- A folder is named `2025/2026`: its mails get a location and the folder
  is offered to the user (Task 7, `slash_in_a_name_is_replaced`).

## File Structure

| File | Responsibility |
| --- | --- |
| `application/src/sync/locate.rs` | `locate_row`: `locate` plus the "id held by another row" rule |
| `application/src/accounts/rotation.rs` | `AccountCredentialsSink` over `AccountRepository` |
| `adapters/outlook/src/config.rs` | `OutlookConfig`, default URLs, `REDIRECT_PATH` |
| `adapters/outlook/src/credentials.rs` | `StoredCredentials`, JSON `v: 1` |
| `adapters/outlook/src/error.rs` | `Failure`, status mapping, `Retry-After` |
| `adapters/outlook/src/http.rs` | `RequestSpec`, `Replay`, `Core`, `Api`, paging |
| `adapters/outlook/src/token.rs` | `TokenCache`: slots, lineage, rotation |
| `adapters/outlook/src/oauth.rs` | `OAuthConnector` |
| `adapters/outlook/src/folders.rs` | `FolderMap`: folder id to `Place` |
| `adapters/outlook/src/categories.rs` | Category names, tag and lock |
| `adapters/outlook/src/message.rs` | Graph message to `FetchedMail` |
| `adapters/outlook/src/provider.rs` | `MailConnector`, `MailProvider` |

---

## PR 1: connect and read

### Task 1: `locate` takes the message key

**Files:**

- Create: `application/src/sync/locate.rs`
- Modify: `domain/src/reconcile.rs:168-184`,
  `ports/src/mail_provider.rs:219`, `application/src/sync/mod.rs`,
  `application/src/sync/reconcile.rs:167-191`,
  `application/src/sync/locks.rs:115`, `adapters/gmail/src/provider.rs:348`,
  `ports/src/mails.rs:96` and `adapters/sqlite/src/mails.rs:307-352`
  (`LockState` and its two queries)
- Modify (signatures of fakes): `application/src/testing.rs:1242,2450,3121`,
  `application/src/sync/account.rs:1473`, `app/src/sync.rs:352`,
  `app/src/loops_e2e.rs:123`
- Test: in-file `mod tests` of each, `adapters/gmail/tests/read.rs`

**Interfaces:**

- Produces, in `domain::reconcile`, re-exported like `Inventoried`:

  ```rust
  /// Where the provider has a mail now, and under which id.
  #[derive(Clone, Debug, PartialEq, Eq)]
  pub struct Located { pub id: ProviderMailId, pub location: Location }

  pub fn located_step(stored: &Stored, located: Result<Located, Gone>) -> ReconcileStep;
  ```

- Produces, in `MailProvider`:

  ```rust
  async fn locate(
      &self,
      id: &ProviderMailId,
      key: Option<&MessageKey>,
  ) -> Result<Located, MailProviderError>;
  ```

- Produces: `LockState.message_key: Option<MessageKey>`, in
  `ports::mails`.
- Produces, in `application::sync::locate`:

  ```rust
  pub(crate) async fn locate_row(
      deps: &Deps,
      account: AccountId,
      provider: &dyn MailProvider,
      id: &ProviderMailId,
      key: Option<&MessageKey>,
  ) -> Result<Result<Located, MailProviderError>, RepositoryError>;
  ```

- Produces, in `application::testing`:
  `FakeMailProvider::change_id(&self, old: &str, new: &str)`, which
  renames a mail of the box, its extra tags included. The fake's `locate`
  looks up by id, then by key, and records `locate <id>` as today.

- [ ] **Step 1: Write the failing domain tests** in
  `domain/src/reconcile.rs`:
  - `located_under_a_new_id_updates_the_id`: stored `m1` in `Inbox`,
    located `m2` in `Archive`; the update has
    `provider_id == Some(id("m2"))` and
    `location == Some(Location::Archive)`.
  - `located_in_place_under_a_new_id_updates_only_the_id`: stored `m1`
    in `Inbox`, located `m2` in `Inbox`; the update equals
    `MailUpdate { provider_id: Some(id("m2")), ..Default::default() }`.
  - Adapt the existing `located_step` tests: `Ok(Location::X)` becomes
    `Ok(Located { id: m.provider_id.clone(), location: Location::X })`,
    with unchanged expectations.

- [ ] **Step 2: Run** `cargo test -p domain located`. Expected: does not
  compile, `Located` is missing.

- [ ] **Step 3: Implement `Located` and `located_step`.** `gone` is
  cleared whenever the row was gone, as today. Same id and same location
  stays `Nothing`.

- [ ] **Step 4: Write the failing application tests.** In
  `application/src/sync/reconcile.rs`:
  - `a_mail_moved_under_a_new_id_keeps_its_row`: the row `m1`, key
    `<a@example.test>`, stored in `Inbox`. The box has it as `m2` in
    `Archive`, and both listings are complete and empty. After
    `execute`, the row has provider id `m2` and location `Archive`,
    `counts.moved == 1` and `counts.gone == 0`.
  - `an_id_held_by_another_row_is_gone`: rows `m1` in `Inbox` and `s1`
    in `Sent` share the key; the box only has `s1`. After `execute`, `m1`
    is gone with its id unchanged, and `s1` is untouched.

  In `application/src/sync/locks.rs`:
  - `a_locked_mail_under_a_new_id_stays_locked`: the row `m1` is locked
    on both sides, and the box has the mail as `m2`, still locked. The
    row is not gone, stays `(true, true)`, and no audit entry is written.
  - `a_mail_unlocked_under_a_new_id_is_unlocked`: same, but `m2` is no
    longer locked in the box. The row becomes `(false, false)`, with one
    `Unlocked` entry.

  In `adapters/sqlite/src/mails.rs`, extend
  `lock_states_returns_a_row_the_box_no_longer_lists`: the state carries
  the row's message key.

- [ ] **Step 5: Change the port and its callers.** `locate_row` calls
  `provider.locate(id, key)`. When the answer's id differs from `id` and
  `deps.mails.known(account, &[new])` contains it, it returns
  `Ok(Err(MailProviderError::NotFound))`. `reconcile` and `locks` call
  `locate_row` instead of `provider.locate`. In `locks`, when the
  located id differs from the row's and `in_box` contains it, the lock is
  still on: skip the row. Otherwise take the unlock as today. `locks`
  never writes the new id: the reconciliation or the inventory does.
  Gmail returns `Located { id: id.clone(), location }` and ignores `key`.
  The doc of `locate` states:
  - `NotFound` when neither `id` nor `key` finds the mail;
  - `Located.id` may differ from `id`, and the caller stores it.

- [ ] **Step 6: Run** `cargo test --workspace`. Expected: PASS.

- [ ] **Step 7: Commit** `feat: locate a mail by its message key`.

### Task 2: a pending action follows its mail to a new id

**Files:**

- Modify: `ports/src/mails.rs:69-80`, `adapters/sqlite/src/mails.rs:139-181`,
  `application/src/sync/resume.rs:42-140`, and the `PendingMail` literals
  in `application/src/testing.rs:3005`, `application/src/sync/account.rs`
  and `application/src/sync/resume.rs:322`

**Interfaces:**

- Consumes: `locate_row` and `FakeMailProvider::change_id` (Task 1).
- Produces: `PendingMail.message_key: Option<MessageKey>`.

- [ ] **Step 1: Write the failing tests.** In
  `adapters/sqlite/src/mails.rs`, extend
  `pending_lists_only_pending_rows` so the stored mail has a key and the
  expected `PendingMail` carries it. In
  `application/src/sync/resume.rs`:
  - `a_pending_mail_under_a_new_id_is_resumed`: pending archive of `m1`
    with a key, the box has it as `m2` in `Inbox`. Returns
    `Resumed::Applied`; the recorded result has provider id `m2` and
    location `Archive`.
  - `a_pending_mail_already_moved_under_a_new_id_is_applied`: same, but
    `m2` is already in `Archive`. Returns `Resumed::Applied`, and the
    fake's `calls()` hold no `move_to`.
  - `a_pending_mail_without_a_key_still_fails`: returns
    `Resumed::Failed`, and `calls()` hold no `locate`.
  - `a_pending_locate_outage_keeps_the_row_pending`: `fetch` finds
    nothing and `locate` fails with `Unavailable`; returns
    `ResumeError::Provider(Unavailable { .. })` and records nothing.

- [ ] **Step 2: Run** `cargo test -p sqlite pending` and
  `cargo test -p application resume`. Expected: does not compile.

- [ ] **Step 3: Implement.** Add `message_key` to the `pending` query. In
  `resume`, on `fetch` → `NotFound` with a key, call `locate_row` once,
  then `fetch` under the located id. Every later use of
  `row.provider_id` (`apply_action`, the results) takes that id. A
  `NotFound` from `locate_row` or from the second `fetch` takes today's
  `pending_not_found` path. Any other `locate_row` error returns
  `ResumeError::Provider`.

- [ ] **Step 4: Run** `cargo test --workspace`. Expected: PASS.

- [ ] **Step 5: Commit**
  `feat: resume a pending action by its message key`.

### Task 3: `tagged` takes the live keys, and a neutral scope code

**Files:**

- Modify: `ports/src/mail_provider.rs:276-293`,
  `application/src/sync/label_check.rs:499`,
  `application/src/accounts/finish_connect.rs:62-83`,
  `application/src/accounts/mod.rs:539`,
  `adapters/gmail/src/provider.rs:479`, `adapters/gmail/src/oauth.rs:58`,
  `adapters/gmail/tests/oauth.rs:108`, `adapters/gmail/README.md`,
  `http/tests/logging.rs:127`, and the fakes in
  `application/src/testing.rs`, `application/src/sync/account.rs:1464`,
  `app/src/sync.rs:345`, `app/src/loops_e2e.rs:120`

**Interfaces:**

- Produces:

  ```rust
  async fn tagged(&self, keys: &[TagKey]) -> Result<Tagged, MailProviderError>;

  /// The `Rejected` detail of `OAuthConnector::exchange` when the user
  /// did not grant a required permission.
  pub const SCOPE_MISSING: &str = "scope_missing"; // in ports::mail_provider
  ```

- [ ] **Step 1: Write the failing tests.**
  - `application/src/sync/label_check.rs`,
    `the_listing_is_asked_for_the_live_keys`: with live tags `personal`
    and `invoices`, the fake's recorded call holds both keys. The fake
    records `tagged <keys joined by ",">`; the existing assertions match
    on the prefix `tagged` and stay as they are.
  - `application/src/accounts/mod.rs`,
    `a_refused_consent_is_denied`: for each of `access_denied`,
    `consent_required` and `interaction_required` as the callback's
    `error`, the outcome is `ConnectOutcome::Denied`; for
    `server_error`, it is `Failed`.
  - The existing scope tests expect `ports::SCOPE_MISSING`.

- [ ] **Step 2: Run** `cargo test -p application`. Expected: does not
  compile.

- [ ] **Step 3: Implement.** The label check passes the keys of
  `run.tags`. Gmail ignores `keys` and keeps listing its own labels. The
  doc of `tagged` says that an adapter may list only `keys`.
  `finish_connect` compares with `SCOPE_MISSING` and maps the three
  consent errors to `Denied`.

- [ ] **Step 4: Run** `cargo test --workspace`. Expected: PASS.

- [ ] **Step 5: Commit** in two commits:
  `refactor: list tagged mails by the live keys`, then
  `feat: report a refused consent whatever the provider`.

### Task 4: the crate and its HTTP core

**Files:**

- Create: `adapters/outlook/Cargo.toml`, `src/lib.rs`, `src/config.rs`,
  `src/error.rs`, `src/http.rs` (all under `adapters/outlook/`)
- Modify: `server/Cargo.toml` (add
  `outlook = { path = "crates/adapters/outlook" }`), `server/Cargo.lock`
- Test: `mod tests` in `src/config.rs`, `src/error.rs` and `src/http.rs`

`Cargo.toml` copies Gmail's, without `base64`, `encoding_rs` and `dhat`.

`lib.rs` starts with `#![allow(dead_code)]` and the comment `Removed once
the provider uses every item (Task 9).`: clippy runs with `-D warnings`,
and most crate-private items have no caller before Task 9.

**Interfaces:**

- Produces, public:

  ```rust
  pub const REDIRECT_PATH: &str = "/oauth/microsoft/callback";
  pub struct OutlookConfig {
      pub client_id: String,
      pub client_secret: Secret,
      pub redirect_uri: String,
      pub api_base: Url,       // https://graph.microsoft.com/v1.0/
      pub authorize_url: Url,  // https://login.microsoftonline.com/common/oauth2/v2.0/authorize
      pub token_url: Url,      // https://login.microsoftonline.com/common/oauth2/v2.0/token
      pub timeout: Duration,     // 30 s
      pub retry_delay: Duration, // 1 s
  }
  impl OutlookConfig {
      pub fn new(client_id: String, client_secret: Secret, redirect_uri: String) -> Self;
  }
  pub struct ClientBuildError;
  pub use reqwest::Url;
  ```

- Produces, crate-private, in `http.rs`:

  ```rust
  pub(crate) enum Replay {
      Safe,  // GET, PATCH, token refresh: any transient failure
      Never, // the code exchange
  }
  pub(crate) enum Target { Path(Vec<String>), Next(Url) }
  pub(crate) struct RequestSpec {
      pub method: Method,
      pub target: Target,
      pub query: Vec<(String, String)>,
      pub body: Option<Value>,
      pub text_body: bool, // adds outlook.body-content-type="text"
      pub replay: Replay,
  }
  impl RequestSpec { pub(crate) fn get(segments: &[&str]) -> Self; }

  impl Core {
      pub(crate) fn new(config: OutlookConfig, clock: Arc<dyn Clock>) -> Result<Self, ClientBuildError>;
      pub(crate) async fn call(&self, access: &Secret, request: &RequestSpec) -> Result<Value, Failure>;
      pub(crate) async fn token_request(&self, form: &[(&str, &str)], replay: Replay)
          -> Result<TokenResponse, MailProviderError>;
      pub(crate) fn next_link(&self, page: &Value) -> Result<Option<Url>, MailProviderError>;
  }
  ```

  `Failure` and `TokenResponse` are Gmail's. The replay of a POST on a
  429 only comes with the first POST, in Task 13.

- [ ] **Step 1: Write the failing tests.** In `http.rs`, against
  wiremock, with a `retry_delay` of 1 ms and `FixedClock`:
  - `get_survives_a_503_then_a_timeout`: a client timeout of 200 ms;
    503, an answer delayed by 1 s, then 200; 3 requests.
  - `get_429_waits_retry_after`: `Retry-After: 0`, then 200; 2 requests.
  - `patch_503_is_replayed`: 2 requests.
  - `three_failures_give_up`: GET, 3 requests, `Unavailable`.
  - `a_long_retry_after_is_returned`: `Retry-After: 31`; 1 request,
    `retry_at == Some(now + 31 s)`.
  - `retry_after_reads_an_http_date`.
  - `every_request_asks_for_immutable_ids`: the `Prefer` header is
    `IdType="ImmutableId"`, and with `text_body` it is
    `IdType="ImmutableId", outlook.body-content-type="text"`.
  - `path_segments_are_encoded`: the id `a/b?c=` reaches the server as
    the single segment `a%2Fb%3Fc=`; the segments `.` and `..` give
    `NotFound` without a request.
  - `next_link_to_another_origin_is_refused`: an `api_base` on one mock
    server and a next link on another give
    `Failed { "outlook_next_link_refused" }`, and the second server
    received nothing.

  In `error.rs`, a table test `graph_answers_map_to_errors`:

  | Status | `error.code` | Expected |
  | --- | --- | --- |
  | 401 | any | `Failure::Unauthorized` |
  | 403 | `Authorization_RequestDenied` | `Reconnect outlook_insufficient_scope` |
  | 403 | `ErrorAccessDenied` | `Rejected outlook_http_403_ErrorAccessDenied` |
  | 404 | any other | `NotFound` |
  | 404 | `ErrorFolderNotFound` | `Rejected outlook_http_404_ErrorFolderNotFound` |
  | 400 | `ErrorItemNotFound` | `NotFound` |
  | 400 | `ErrorInvalidRequest` | `Rejected outlook_http_400_ErrorInvalidRequest` |
  | 400 | `bad code <x>` | `Rejected outlook_http_400` |
  | 404 | `MailboxNotEnabledForRESTAPI` | `Rejected outlook_mailbox_unsupported` |
  | 400 | `MailboxNotSupported` | `Rejected outlook_mailbox_unsupported` |
  | 429 | any | transient, `outlook_throttled` |
  | 503 | HTML body | transient, `outlook_http_503` |
  | 501 | none | `Unavailable outlook_http_501`, not retried |

  And `token_answers_map_to_errors`:

  | Status | `error` | Expected |
  | --- | --- | --- |
  | 400 | `invalid_grant` | `Reconnect outlook_invalid_grant` |
  | 400 | `interaction_required`, `consent_required` | `Reconnect outlook_invalid_grant` |
  | 401 | `invalid_client` | `Failed outlook_oauth_client_rejected` |
  | 400 | `unauthorized_client` | `Failed outlook_oauth_client_rejected` |
  | 429 | any | transient, `outlook_throttled` |

  In `config.rs`: `built_in_urls_parse` and
  `debug_hides_the_client_secret`.

- [ ] **Step 2: Run** `cargo test -p outlook`. Expected: does not
  compile.

- [ ] **Step 3: Implement**, starting from Gmail's `http.rs` and
  `error.rs`. `MAX_ATTEMPTS` is 3 and `MAX_RETRY_AFTER` is 30 s. Log
  texts say `outlook`. Every `reqwest` error is dropped, as in Gmail: its
  text may hold a URL with a message key. `next_link` compares scheme,
  host and port with `api_base`.

- [ ] **Step 4: Run** `cargo test -p outlook`. Expected: PASS.

- [ ] **Step 5: Commit**
  `feat(outlook): add the Graph HTTP core and its error mapping`.

### Task 5: refresh token rotation

**Files:**

- Create: `application/src/accounts/rotation.rs`,
  `adapters/outlook/src/credentials.rs`, `adapters/outlook/src/token.rs`
- Modify: `ports/src/accounts.rs`, `ports/src/mail_provider.rs:174`,
  `adapters/sqlite/src/accounts.rs`, `application/src/accounts/mod.rs`,
  `application/src/sync/account.rs:564`, `application/src/history/pass.rs:130`,
  `adapters/gmail/src/provider.rs:55`, `adapters/outlook/src/http.rs`,
  `adapters/outlook/src/lib.rs`, and every `open` in tests and fakes
  (`application/src/testing.rs:1484,2656,3720`,
  `application/src/sync/all.rs:196`, `app/src/loops_e2e.rs:150`,
  `adapters/gmail/tests/{read,write,listing_memory}.rs`)

**Interfaces:**

- Consumes: `Core` (Task 4).
- Produces, in `ports`:

  ```rust
  #[async_trait]
  pub trait CredentialsSink: Send + Sync {
      /// Replaces `previous` by `new`; `false` when something else is stored.
      async fn store(&self, account: AccountId, previous: &ProviderCredentials,
          new: &ProviderCredentials) -> Result<bool, RepositoryError>;
  }
  // MailConnector
  async fn open(&self, account: AccountId, credentials: ProviderCredentials,
      sink: Arc<dyn CredentialsSink>) -> Result<Arc<dyn MailProvider>, MailProviderError>;
  // AccountRepository
  async fn rotate_credentials(&self, id: AccountId, previous: &ProviderCredentials,
      new: &ProviderCredentials) -> Result<bool, RepositoryError>;
  ```

- Produces, in `application`: `AccountCredentialsSink(Arc<dyn
  AccountRepository>)`, which forwards to `rotate_credentials`.
- Produces, in `application::testing`: `RecordingSink`, a
  `CredentialsSink` with `calls(&self) -> Vec<(String, String)>`
  (`previous` and `new`, failed calls included), `fail_next(&self)` and
  `refuse_next(&self)` (the next call answers `Ok(false)`).
- Produces, in `outlook`:

  ```rust
  pub struct StoredCredentials { pub refresh_token: Secret, pub scope: String }
  // to_provider / from_provider as Gmail's, code outlook_credentials_unreadable

  impl TokenCache {
      pub(crate) async fn adopt(&self, account: AccountId, credentials: ProviderCredentials,
          sink: Arc<dyn CredentialsSink>) -> Result<(), MailProviderError>;
      pub(crate) async fn access(&self, account: AccountId) -> Result<Secret, MailProviderError>;
      pub(crate) async fn invalidate(&self, account: AccountId, stale: &Secret);
      pub(crate) async fn forget(&self, refresh: &Secret);
  }
  impl Api {
      pub(crate) fn new(config: OutlookConfig, clock: Arc<dyn Clock>)
          -> Result<Self, ClientBuildError>;
      // adopt and forget, forwarded to the TokenCache;
      // next_link, forwarded to the Core;
      // config and exchange_code as Gmail's
      pub(crate) async fn send(&self, account: AccountId, request: RequestSpec)
          -> Result<Value, MailProviderError>;
      pub(crate) async fn send_with_token(&self, access: &Secret, request: RequestSpec)
          -> Result<Value, MailProviderError>;
  }
  ```

- [ ] **Step 1: Write the failing SQLite tests** in
  `adapters/sqlite/src/accounts.rs`:
  - `rotate_credentials_replaces_the_stored_value`: returns `true`; the
    new value is read back; no audit entry is added; `last_error` is
    unchanged.
  - `rotate_credentials_keeps_a_newer_grant`: a `previous` that is not
    stored returns `false`, and the stored value stays.
  - `rotate_credentials_leaves_null_and_removing_accounts`: returns
    `false` in both cases, and NULL stays NULL.

- [ ] **Step 2: Run** `cargo test -p sqlite rotate`. Expected: does not
  compile.

- [ ] **Step 3: Implement the ports, SQLite, the sink and the callers.**
  `rotate_credentials` reads, decrypts, compares and writes in one write
  transaction, since the ciphertexts of equal values differ. An
  undecryptable value returns `false`. Gmail ignores the sink. Both
  `open` callers pass
  `Arc::new(AccountCredentialsSink(deps.accounts.clone()))`.

- [ ] **Step 4: Run** `cargo test --workspace`. Expected: PASS.

- [ ] **Step 5: Commit** `feat: let a provider replace its credentials`.

- [ ] **Step 6: Write the failing token tests** in
  `adapters/outlook/src/token.rs`, against wiremock:
  - `an_access_token_is_reused_until_a_minute_before_expiry`.
  - `a_new_refresh_token_is_stored_and_used_next`: the first refresh
    returns `rt-2`. The sink holds one pair, `rt-1` then `rt-2`, and the
    second refresh posts `rt-2`.
  - `the_same_refresh_token_is_not_stored`: also when the answer has no
    refresh token.
  - `a_failed_store_is_retried_against_the_stored_value`: the store of
    `rt-2` fails, the call succeeds, and the next refresh returns
    `rt-3`. The sink then gets `previous` with `rt-1` and `new` with
    `rt-3`.
  - `adopt_keeps_a_slot_of_the_same_lineage`: after a rotation to
    `rt-2`, adopting `rt-1` again sends no refresh and keeps the access
    token.
  - `adopt_learns_what_the_database_holds`: the store of `rt-2` fails
    although the database took it. Adopting `rt-2`, then rotating to
    `rt-3`, calls the sink with `previous` holding `rt-2`. The same after
    a store that answered `Ok(false)`.
  - `adopt_resets_on_an_unrelated_token`: adopting `rt-9` makes the
    next refresh post `rt-9`.
  - `two_callers_share_one_refresh`: two concurrent `access` calls, 1
    token request.
  - `a_forgotten_grant_asks_to_reconnect`: `forget` with a token of the
    lineage, then `access` gives `Reconnect outlook_unauthorized`.
  - In `http.rs`: `a_401_refreshes_once` and
    `a_second_401_is_reconnect` (`outlook_unauthorized`).

- [ ] **Step 7: Run** `cargo test -p outlook`. Expected: does not
  compile.

- [ ] **Step 8: Implement `TokenCache`.** A slot is
  `Arc<tokio::sync::Mutex<Option<Grant>>>`, with:

  ```rust
  struct Grant {
      current: StoredCredentials,
      /// The value last known to be in the database.
      stored: ProviderCredentials,
      /// The last store did not answer `Ok(true)`.
      unsaved: bool,
      lineage: HashSet<[u8; 32]>, // SHA-256 of each refresh token
      access: Option<Access>,     // token, expires_at
      sink: Arc<dyn CredentialsSink>,
  }
  ```

  The refresh posts `grant_type`, `refresh_token`, `client_id` and
  `client_secret`, with no `scope`, so the grant keeps what was
  consented. The granted `scope` of the answer replaces the stored one
  when present. `stored` advances only on `Ok(true)`; anything else sets
  `unsaved`. When `adopt` keeps an `unsaved` slot, the credentials it was
  given become `stored`, since they were just read from the database.
  `Err` logs
  `outlook_credentials_not_stored` as a warning; `Ok(false)` logs it at
  debug level. The margin is 60 s.

- [ ] **Step 9: Run** `cargo test -p outlook`. Expected: PASS.

- [ ] **Step 10: Commit**
  `feat(outlook): refresh access tokens and store rotated grants`.

### Task 6: OAuth

**Files:**

- Create: `adapters/outlook/src/oauth.rs`,
  `adapters/outlook/tests/common/mod.rs`,
  `adapters/outlook/tests/oauth.rs`,
  `adapters/outlook/tests/fixtures/{token,me}.json`
- Modify: `adapters/outlook/src/lib.rs`

**Interfaces:**

- Consumes: `Api`, `StoredCredentials`, `ports::SCOPE_MISSING`.
- Produces: `OutlookConnector::new(config: OutlookConfig, clock: Arc<dyn
  Clock>) -> Result<OutlookConnector, ClientBuildError>`, implementing
  `OAuthConnector`. `tests/common/mod.rs` has Gmail's helpers (`config`,
  `env`, `credentials`, `json`, `mount_token`, `calls`), and `env()` also
  holds a `RecordingSink`.

- [ ] **Step 1: Write the failing tests:**
  - `authorize_url_carries_every_parameter`: exactly `client_id`,
    `response_type=code`, `redirect_uri`, `response_mode=query`,
    `scope=offline_access User.Read Mail.ReadWrite Mail.Send`, `state`,
    `code_challenge` and `code_challenge_method=S256`.
  - `exchange_reads_the_address_from_mail`: `mail` is
    `Alice@example.com`; the account's email is `alice@example.com`, and
    the stored JSON has `v`, `refresh_token` and `scope`.
  - `exchange_falls_back_to_the_principal_name`: `mail` is null; then
    the same with an unparsable `mail`.
  - `exchange_without_an_address_is_refused`:
    `Rejected outlook_address_missing`.
  - `exchange_without_mail_readwrite_is_refused`: `scope_missing`, and
    `/me` is not called.
  - `exchange_without_mail_send_connects`.
  - `exchange_accepts_scopes_given_as_urls`:
    `https://graph.microsoft.com/Mail.ReadWrite`, in any case.
  - `exchange_without_a_refresh_token_is_refused`:
    `outlook_no_refresh_token`.
  - `a_code_is_sent_once`: a 503 from the token URL, 1 request.
  - `a_403_on_me_is_reconnect`: with `ErrorAccessDenied`,
    `outlook_insufficient_scope`.
  - `revoke_calls_nobody`: `Ok(())`, and the server received nothing.
  - `secrets_stay_out_of_debug_and_errors`: on the connector, the
    connected account and each error above.

- [ ] **Step 2: Run** `cargo test -p outlook --test oauth`. Expected:
  does not compile.

- [ ] **Step 3: Implement.** `exchange` maps a 403 on `GET me` to
  `outlook_insufficient_scope` whatever its code. `revoke` calls
  `Api::forget` only; its doc says why.

- [ ] **Step 4: Run** `cargo test -p outlook`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(outlook): connect an account with OAuth`.

### Task 7: folders

**Files:**

- Create: `adapters/outlook/src/folders.rs`,
  `adapters/outlook/src/provider.rs`, `adapters/outlook/tests/folders.rs`
- Modify: `adapters/outlook/src/http.rs`, `adapters/outlook/src/lib.rs`

**Interfaces:**

- Consumes: `Api::send`, `Api::next_link`, `Api::adopt`.
- Produces, in `http.rs`, the one paging loop every listing uses:

  ```rust
  /// Hands each item of `value` to `on_item`, at most `limit`, following
  /// the next links. Returns whether everything was read. `limit == 0`
  /// sends nothing and returns `false`.
  pub(crate) async fn each_item(&self, account: AccountId, first: RequestSpec,
      limit: usize, on_item: impl FnMut(&Value) + Send) -> Result<bool, MailProviderError>;
  ```

- Produces, in `folders.rs`:

  ```rust
  #[derive(Clone, Debug, PartialEq, Eq)]
  pub(crate) enum Place { At(Location), Excluded }

  pub(crate) struct FolderCache { /* tokio Mutex<Option<Arc<FolderMap>>> */ }
  impl FolderCache {
      /// The place of a folder, after one reload when it is unknown.
      /// An id still unknown after a reload is remembered: it triggers no
      /// other one for the provider's life.
      pub(crate) async fn place(&self, folder_id: &str) -> Result<Option<Place>, MailProviderError>;
      pub(crate) async fn reload(&self) -> Result<Arc<FolderMap>, MailProviderError>;
  }
  impl FolderMap {
      pub(crate) fn place(&self, folder_id: &str) -> Option<&Place>;
      pub(crate) fn folders(&self) -> Vec<FolderPath>;
  }
  ```

  And `OutlookConnector: MailConnector`, whose `open` calls `adopt` and
  sends no request. `OutlookProvider: MailProvider` implements `folders`;
  its other required methods return
  `Rejected { detail: "outlook_write_unsupported" }` until Tasks 8 and 9
  (reads) and PR 2 (writes) replace them. `set_tag_many` is not
  overridden: the trait's default is used from the start.

- [ ] **Step 1: Write the failing tests** (through `folders()` and
  in-file tests on `FolderMap`):
  - `well_known_folders_have_their_location`: the five locations of the
    spec.
  - `subfolders_of_junk_trash_and_sent_take_the_parent_location`.
  - `a_subfolder_of_the_inbox_is_a_folder`: with the inbox displayed as
    `Boîte de réception`, the path is `Boîte de réception/Projets`.
  - `excluded_folders_exclude_their_subtree`: `drafts`, `outbox`,
    `conversationhistory` and `syncissues`.
  - `a_missing_well_known_folder_is_skipped`: a 404 on `archive`, with
    `ErrorItemNotFound` and with `ErrorFolderNotFound`.
  - `slash_in_a_name_is_replaced`: `2025/2026` gives the single level
    `2025∕2026`.
  - `children_are_paged_and_leaves_are_not_listed`: a folder with
    `childFolderCount: 0` gets no request.
  - `the_walk_stops_at_depth_ten`.
  - `an_unknown_folder_reloads_once`: asked twice, one reload in all.
  - In `http.rs`: `a_next_link_to_itself_is_unreadable`.
  - `folders_lists_user_folders_sorted`: no well-known folder and no
    subfolder of junk, trash or sent; case-insensitive order.
  - `open_sends_no_request`, and `open_refuses_unreadable_credentials`
    (`Reconnect outlook_credentials_unreadable`).

- [ ] **Step 2: Run** `cargo test -p outlook --lib --test folders`.
  Expected: does not compile.

- [ ] **Step 3: Implement** with the requests of the spec's "folder map".

- [ ] **Step 4: Run** `cargo test -p outlook`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(outlook): map the mail folders`.

### Task 8: `fetch` and `locate`

**Files:**

- Create: `adapters/outlook/src/categories.rs`,
  `adapters/outlook/src/message.rs`, `adapters/outlook/tests/read.rs`,
  `adapters/outlook/tests/fixtures/message.json`
- Modify: `adapters/outlook/src/provider.rs`

**Interfaces:**

- Consumes: `FolderCache::place`.
- Produces, in `categories.rs`:

  ```rust
  pub(crate) const LOCK_CATEGORY: &str = "Mailbot: Verrouillé";
  pub(crate) fn category_of(key: &TagKey) -> String;       // "Mailbot: <key>"
  pub(crate) fn tag_key(category: &str) -> Option<&str>;   // None for the lock
  pub(crate) fn is_lock(category: &str) -> bool;
  ```

- [ ] **Step 1: Write the failing tests:**
  - `tag_key_reads_only_tool_tags`: `Mailbot: invoices` gives
    `invoices`, `mailbot: Invoices` gives `Invoices`, and the lock,
    `Red`, `Mailbot:` and `Claude: x` give `None`.
  - `fetch_maps_every_field`: each field of `FetchedMail` against the
    fixture, with `thread` from `conversationId`, the sender lowercased,
    an unparsable recipient dropped, and the text body.
  - `fetch_asks_for_a_text_body`: the `Prefer` header and the `$select`
    of the spec.
  - `fetch_uses_the_first_authentication_results_only`: a first header
    with `dmarc=fail` and a second one with `dmarc=pass` do not pass.
  - `fetch_without_headers_does_not_pass_dmarc`.
  - `fetch_without_a_date_uses_first_seen`.
  - `fetch_without_a_from_has_no_sender`.
  - `fetch_reads_the_tag_and_the_lock_and_ignores_user_categories`.
  - `fetch_in_an_excluded_folder_is_not_found`.
  - `fetch_in_an_unknown_folder_is_rejected`: `outlook_folder_unknown`
    after one reload.
  - `locate_finds_by_id`: no key lookup is sent.
  - `locate_falls_back_to_the_key`: a 404, then the new id; the filter
    is `internetMessageId eq '<o''brien@example.com>'` for the key
    `<o'brien@example.com>`.
  - `locate_prefers_the_copy_outside_sent`.
  - `locate_accepts_a_lone_sent_copy`.
  - `locate_with_two_copies_is_ambiguous`:
    `Failed outlook_key_ambiguous`.
  - `locate_ignores_drafts_and_excluded_folders`: `NotFound`.
  - `locate_in_an_unknown_folder_is_rejected`: by id, and for the lone
    key candidate; `outlook_folder_unknown`, never `NotFound`.
  - `locate_without_a_key_is_not_found`.
  - `a_refused_key_filter_is_not_an_absence`: a 400 gives
    `Failed outlook_key_filter_refused`.

- [ ] **Step 2: Run** `cargo test -p outlook --test read`. Expected:
  FAIL with `outlook_write_unsupported`.

- [ ] **Step 3: Implement.** The body is `body.content` as given. The
  date goes through `domain::received_at` and logs `received_at_fallback`
  as Gmail does.

- [ ] **Step 4: Run** `cargo test -p outlook`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(outlook): fetch and locate a mail`.

### Task 9: listings

**Files:**

- Modify: `adapters/outlook/src/provider.rs`, `adapters/outlook/src/lib.rs`
- Create: `adapters/outlook/tests/listing.rs`

**Interfaces:**

- Consumes: `Api::each_item`, `FolderCache::reload` (Task 7),
  `category_of`, `LOCK_CATEGORY` (Task 8).

- [ ] **Step 1: Write the failing tests:**
  - `list_reads_each_scope`: `inbox`, `junkemail` and `sentitems`, with
    the filter `receivedDateTime ge 2026-01-01T00:00:00Z`, the order,
    `$select=id,isRead,internetMessageId` and `$top=1000`; `$top=20` for
    a limit of 20.
  - `list_follows_the_next_link`: items of both pages, `complete`.
  - `list_stops_at_the_limit`: `complete == false`.
  - `list_with_exactly_limit_items_and_no_next_link_is_complete`.
  - `list_with_limit_zero_sends_nothing`.
  - `list_drops_an_id_seen_twice`.
  - `list_fills_the_key_and_the_read_state`: a blank
    `internetMessageId` gives `key: None`; a missing `isRead` gives
    `is_read: None`.
  - `inventory_reports_every_folder`: location, key and read state per
    mail, all three flags `true`; the request has no `$filter` and no
    `$orderby`.
  - `inventory_leaves_out_drafts_and_excluded_folders`.
  - `a_cut_inventory_concludes_nothing`: limit 2 and 3 mails, one of the
    first two a draft; 1 mail, all three flags `false`.
  - `inventory_with_an_unknown_folder_keeps_the_mail`:
    `location: None`, `locations == false`, `present` and `read` true,
    one reload for the whole listing.
  - `inventory_reads_a_folder_map_of_its_own`: a second call lists the
    folders again.
  - `tagged_lists_one_category_per_key`: two keys, two sets, a mail in
    both; the filter `categories/any(c:c eq 'Mailbot: invoices')`.
  - `tagged_doubles_quotes`, in the unit test of the filter builder.
  - `tagged_without_keys_sends_nothing`: empty and `complete`.
  - `tagged_stops_at_the_listing_guard`, in `provider.rs`'s own
    `mod tests`: the guard is a private field of the provider, set to 3
    there; the partial set is kept,
    `complete == false`, the remaining keys are not listed, and one
    `outlook_category_listing_cut` warning holds no id.
  - `locked_ids_lists_the_lock_category`, and next to the previous test
    `locked_ids_stops_at_the_listing_guard`.
  - `writes_are_refused`: `move_to`, `set_tag`, `set_tag_many`,
    `set_locked` and `set_read` give
    `Rejected outlook_write_unsupported` and send nothing.

- [ ] **Step 2: Run** `cargo test -p outlook --lib --test listing`.
  Expected: FAIL.

- [ ] **Step 3: Implement.** `LISTING_LIMIT` is 1,000,000, shared by all
  the keys of one `tagged` call. `inventory` reloads the folder map
  first, reads the whole listing, then reloads once if a folder is
  unknown. Remove `#![allow(dead_code)]` from `lib.rs`, and any item
  clippy then reports.

- [ ] **Step 4: Run** `cargo test -p outlook`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(outlook): list mails, tags and locks`.

### Task 10: wiring, configuration and documentation

**Files:**

- Modify: `app/Cargo.toml`, `server/Cargo.lock`, `app/src/config.rs`, `app/src/main.rs:131-149`,
  `http/src/oauth.rs`, `http/src/lib.rs:3,39`, `http/tests/accounts.rs`,
  `http/tests/logging.rs`, `README.md`, `.env.example`
- Create: `adapters/outlook/README.md`

**Interfaces:**

- Consumes: `OutlookConnector`, `OutlookConfig`, `outlook::REDIRECT_PATH`.
- Produces: `http_api::MICROSOFT_CALLBACK_PATH` and
  `Config.outlook: Option<OutlookConfig>`.

- [ ] **Step 1: Write the failing tests.** In `app/src/config.rs`,
  mirroring the Google ones:
  - `outlook_is_disabled_without_a_client_id`, blank included;
  - `outlook_is_parsed`: the redirect URI is
    `https://box.example.ts.net/oauth/microsoft/callback`;
  - `outlook_requires_its_secret`: `is required when MS_CLIENT_ID is
    set`;
  - `base_url_is_required_by_either_provider`: with both client ids and
    no `BASE_URL`, one `BASE_URL` error; with `MS_CLIENT_ID` alone, its
    message names `MS_CLIENT_ID`;
  - `ms_secret_never_in_errors_or_debug`;
  - `microsoft_redirect_path_is_the_mounted_callback`.

  In `http/tests/accounts.rs`:
  - `microsoft_callback_connects_an_outlook_account`;
  - `a_state_is_refused_on_the_other_provider_callback`: a `state`
    started for Outlook and sent to Google's callback gives `expired`;
  - `callback_is_not_in_the_contract` also asserts the Microsoft path.

  In `http/tests/logging.rs`, the callback test also covers the Microsoft
  path.

- [ ] **Step 2: Run** `cargo test -p app -p http-api`. Expected: does not
  compile.

- [ ] **Step 3: Implement.** The two providers share the parsing of the
  client id, the secret and `BASE_URL` in one `Parser` helper, and the two
  callbacks share one function that takes the `ProviderKind`. The
  startup log gains `outlook = config.outlook.is_some()`.

- [ ] **Step 4: Write the documentation.**
  - `README.md`: the Configuration rows and the "Connect Outlook"
    section with the steps of the spec, the Accounts section, and the
    sync notes. It states that the server cannot change an Outlook
    mailbox yet, and to keep `DRY_RUN=true` until it can.
  - `adapters/outlook/README.md`: Gmail's sections, plus "Refresh
    tokens" (rotation, 90 days) and "Ids" (immutable ids, the key
    fallback).
  - `.env.example`: `MS_CLIENT_ID` and `MS_CLIENT_SECRET`, commented.

- [ ] **Step 5: Run** `mise run ci` from the root. Expected: PASS, and
  `git status` shows no change to `api/openapi.json`.

- [ ] **Step 6: Commit** `feat(server): connect Outlook accounts`.

### Task 11: end of PR 1

- [ ] **Step 1:** Run `branch-reviewer` and `test-reviewer` in parallel,
  given the branch, the spec and this plan. Fix their findings, then run
  `mise run ci` again.
- [ ] **Step 2:** Run `issue-auditor` with both reports and the draft PR
  text. File through `issue-writer`, planned in the roadmap:
  - Graph `$batch` for `set_tag_many`;
  - `can_send` read from the granted scopes;
  - a shared HTTP and OAuth crate for the Gmail and Outlook adapters.
- [ ] **Step 3:** Open the PR with `pr-shepherd`:
  `feat(outlook): connect and read Outlook mailboxes`, with `Refs #27`.
- [ ] **Step 4:** Try it on `develop` in dry-run mode, once the user has
  created the Entra application. Check:
  - the connection of a personal account, and its scopes;
  - that a mail moved in the webmail keeps its immutable id, and that
    the reconciliation follows it;
  - that `/me/messages` lists subfolders and hidden folders;
  - that Graph accepts the `internetMessageId` and category filters;
  - that a refresh stores the rotated token, and that a restart uses it;
  - an inventory and a history run with `present` true.

  Report the runs on the PR, without addresses or mail content.

  The tools for these checks live outside the repository, in
  `~/Developer/Cyboooooorg/um-test-tools`: `env.sh` (the user enters the
  secrets) and `bin/ol`, the Outlook counterpart of `bin/gm`. `bin/ol`
  reads the stored grant and never writes back a rotated token.

---

## PR 2: writes

### Task 12: tags, lock and read state

**Files:**

- Modify: `adapters/outlook/src/categories.rs`,
  `adapters/outlook/src/provider.rs`
- Create: `adapters/outlook/tests/write.rs`

**Interfaces:**

- Produces:

  ```rust
  /// The categories with `tag` as the only tool tag; the user's and the
  /// lock stay, in order.
  pub(crate) fn with_tag(categories: &[String], tag: Option<&TagKey>) -> Vec<String>;
  pub(crate) fn with_lock(categories: &[String], locked: bool) -> Vec<String>;
  ```

- [ ] **Step 1: Write the failing tests:**
  - `set_tag_replaces_only_the_tool_tag`: `["Red", "Mailbot: Verrouillé",
    "Mailbot: old"]` with `personal` PATCHes `["Red",
    "Mailbot: Verrouillé", "Mailbot: personal"]`.
  - `set_tag_none_removes_the_tag`.
  - `set_tag_already_there_sends_no_patch`.
  - `set_locked_adds_and_removes_the_lock`, and
    `set_locked_already_there_sends_no_patch`.
  - `set_read_patches_is_read`: `{"isRead": true}` and
    `{"isRead": false}`.
  - `set_tag_many_writes_each_mail`: two ids, 2 GET and 2 PATCH; an
    empty list sends nothing.
  - `a_write_on_a_missing_mail_is_not_found`.

- [ ] **Step 2: Run** `cargo test -p outlook --test write`. Expected:
  FAIL with `outlook_write_unsupported`.
- [ ] **Step 3: Implement.** The GET selects `categories`. PATCH is
  `Replay::Safe`. Shrink `writes_are_refused` (Task 9) to `move_to`.
- [ ] **Step 4: Run** `cargo test -p outlook`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(outlook): write tags, locks and read state`.

### Task 13: moves

**Files:**

- Modify: `adapters/outlook/src/error.rs`, `adapters/outlook/src/http.rs`,
  `adapters/outlook/src/folders.rs`, `adapters/outlook/src/provider.rs`,
  `adapters/outlook/tests/write.rs`, `adapters/outlook/tests/listing.rs`

**Interfaces:**

- Produces: `Replay::ThrottledOnly` (a POST, replayed on a 429 only) and
  `Failure::Transient { throttled: bool, .. }`, true for a 429.
- Produces: `FolderCache::ensure(&self, path: &FolderPath) ->
  Result<String, MailProviderError>`, the id of the folder, created level
  by level when missing.

- [ ] **Step 1: Write the failing tests.** In `http.rs`, Mailbot's POST
  cases:
  - `post_429_then_201_succeeds`: `Retry-After: 1`; 2 requests.
  - `post_503_is_not_replayed`: 1 request, `Unavailable` with
    `outlook_http_503`.
  - `post_timeout_is_not_replayed`: 1 request, `outlook_unreachable`.

  In `tests/write.rs`:
  - `moves_use_the_well_known_names`: `inbox`, `archive`, `junkemail`
    and `deleteditems` as `destinationId`; the returned id is the
    answer's.
  - `a_move_to_the_same_place_sends_nothing`.
  - `a_move_to_a_folder_uses_its_id`: found whatever the case, and a
    level `2025∕2026` finds the folder `2025/2026`.
  - `missing_levels_are_created`: `A/B/C` with `A` present sends two
    `POST .../childFolders`, then the move; a second move to the same
    path creates nothing.
  - `a_folder_created_meanwhile_is_found`: a 409 reloads the map and
    uses the folder's id.
  - `a_move_is_not_replayed_on_503`: 1 request.
  - `a_missing_destination_is_not_a_missing_mail`: a 404
    `ErrorFolderNotFound` gives `Rejected`, not `NotFound`.
  - `a_move_answer_without_an_id_is_unreadable`.
  - `nothing_is_ever_deleted`: across every write, with DELETE mounted
    `expect(0)`.

- [ ] **Step 2: Run** `cargo test -p outlook --lib --test write`.
  Expected: does not compile.
- [ ] **Step 3: Implement.** Move and folder creation are
  `Replay::ThrottledOnly`. `ensure` holds the cache's lock while it
  creates, so two moves do not create the same folder; it reloads
  through an inner function that takes the held guard, since calling
  `reload` there would deadlock. `FolderMap` keeps the id of each path,
  compared in lowercase. Remove `writes_are_refused`.
- [ ] **Step 4: Run** `cargo test -p outlook`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(outlook): move mails between folders`.

### Task 14: end of PR 2

- [ ] **Step 1:** Remove the read-only notice from `README.md` and
  document the moves and tags in `adapters/outlook/README.md`. Commit
  `docs(outlook): document the writes`.
- [ ] **Step 2:** Run `mise run ci`, then the end-of-branch agents, as in
  Task 11.
- [ ] **Step 3:** Open the PR with `pr-shepherd`:
  `feat(outlook): sort Outlook mailboxes`, with `Closes #27`.
- [ ] **Step 4:** Try it on `develop` with `DRY_RUN=false`. The server
  then sorts every mail of the account, so use a test account that holds
  invented mails only. Check a tag, a lock, a read state, a move to each
  destination, `archive` included on an account that never archived, and
  a move that creates a nested folder.
