# Account management: connect, reconnect, remove, history flag

Issue: #17 (phase #3, roadmap #60).
Related: #16 (Gmail adapter, `OAuthConnector`), #11 (SQLite, secret
encryption), #26 (audit log), #18 (sync loop), #31 (history indexing), #53
(ntfy), #27 (Outlook), #77 (client style), #62 (i18n).

## Intent

Let the user attach a mailbox to the server and take it away again,
through the API only: start an OAuth connection from a device, finish it
in the browser on Google's redirect, list the accounts with their state,
reconnect one whose grant broke, remove one, and turn on the indexing of
its older history. No client screen: #77 decides the style first.

Issue #16 shipped the OAuth primitives (`OAuthConnector`: authorization URL,
exchange, revocation) and wired `GmailConnector` into `Deps.mail`. This
issue adds what calls them: the pending-`state` store, the routes, the
accounts repository, the audit entries and the SSE hint. The sync (#18) and
the history indexing (#31) build on the repository and the use cases defined
here.

## Goals

- Connect a Gmail account from any paired device, including a phone
  whose browser must come back to the client.
- Reconnect an account in place: same id, same mails, same settings.
- Remove an account: revoke the grant at the provider when possible,
  then delete the account and everything stored for it.
- Expose a machine-readable state per account (`connected`,
  `needs_reconnect`) instead of Mailbot's free text.
- Store the per-account "index the whole history" flag, with its audit
  entry, so #31 has a switch to read.

## Non-goals

- Any client screen or client route component (#77).
- The sync loop, when it calls `MarkForReconnect`, and how it drops a
  pass already running on an account whose removal starts (#18; the
  repository already hides that account from it).
- The history indexing itself and its progress fields (#31).
- The ntfy alert for a disconnected account (#53).
- Outlook and IMAP connection (#27 and the IMAP issue); the design
  keeps the callback and the pending store provider-neutral.

## Anti-goals

- A secret (code, `state`, verifier, token, credentials) in a log,
  an audit entry, an error, a `Debug` output or a redirect URL.
- A reconnect that changes an account's id and so loses its mails.
- A removal that fails because the provider is unreachable.
- A removal that blocks every other write while it deletes a large
  mailbox.
- An audit entry of a removed account that later appears to belong to
  a new account.

## Mailbot's behavior (reference)

From `app/main.py`, `app/db.py`, `app/worker.py`, `app/alerts.py` and
the tests named below:

- Start: `GET /auth/google` (M:2377-2384) redirects to Google with
  `access_type=offline`, `prompt=consent`, scope `gmail.modify`, PKCE
  verifier from the library. `state -> verifier` in a process-global
  dict (M:66-68): no TTL, no bound, lost on restart, popped before the
  exchange (single use).
- Callback `GET /auth/google/callback` (M:2387-2399): unknown `state`
  is a 400; an `error=access_denied`, a failed exchange or a failed
  `getProfile` is an unhandled 500. Success upserts the account, wakes
  the sync and redirects to `/` with no outcome.
- Upsert (db.py:993-1005): `INSERT … ON CONFLICT (provider, email) DO
  UPDATE SET credentials, last_error = NULL`: the id, mails, sync state
  and settings are kept. Audit `ajouté` or `reconnecté`, resource
  `account`, label the address, never the credentials
  (`tests/test_audit_api.py:216-231`).
- Reconnect is a new consent with the same address; a different
  address creates a second account and leaves the broken one.
- Removal `DELETE /api/accounts/{id}` (M:2236-2240, db.py:1011-1020):
  audit `retiré` (`tests/test_audit_api.py:291-294`), FTS rows, then
  the row with its cascades; no revocation; `{"ok": true}` even for an
  unknown id; `muted_threads` left behind (no foreign key); ids can be
  reused (no `AUTOINCREMENT`).
- `last_error` mixes auth failures, per-mail failures and Claude
  pauses as French text. An `AuthError` (refresh refused, empty
  credentials) alerts once per outage, deduplicated on the error text
  (W:459-463), through SSE and ntfy.
- History: `history_enabled` per account, off by default.
  `PUT /api/accounts/{id}/history {enabled}` (M:2354-2371): 404 on an
  unknown id; enabling resets `history_done` and `history_error`;
  audit `historique modifié` with `changes {history_enabled: [old,
  new]}` only when the value changes (`tests/test_audit_api.py:226-231`).
  `GET /api/history` (M:2336-2351) adds the worker's progress fields.
- Untested in Mailbot: the OAuth routes, the cascades, the alert
  deduplication.

## Approaches

For "per-account history", the issue's wording is ambiguous:

- **A, chosen**: #17 stores the `history_enabled` flag, its route and
  audit entry; #31 adds the indexing and its progress fields. The
  account DTO is the one place the client reads an account from.
- B: all of history goes to #31; #17 only connects, lists, reconnects
  and removes. Leaves #31 with a schema change to `accounts` and a
  route on a resource it does not own.
- C: "history" means the account's audit log. Already served by
  `GET /api/v1/audit?account_id=`; nothing to add.

For the browser's return after the callback:

- **A 303 redirect to a client route, chosen**: the client translates
  the outcome (#62) and renders it in the style #77 sets; the server
  renders no HTML.
- A server-rendered page: text outside i18n, a second place with a
  style.
- A deep link or universal link to the native app: needs an
  `apple-app-site-association` and `assetlinks.json` served on the
  tailnet name and a custom scheme; the in-app browser plus SSE gets
  the same result without them.

## Decisions

### Kept from Mailbot

- `UNIQUE (provider, email)` and the upsert that keeps the id; a plain
  connect of a known address counts as a reconnect.
- `prompt=consent` (in the adapter), single-use `state`.
- Audit entries for added, reconnected, removed and history changed,
  with the address as label and never a secret.
- The history flag is off by default and audited only when it changes.

### Changed from Mailbot

- Pending `state`: TTL and bounded count; every callback failure
  becomes an outcome code, never a 500.
- The callback redirects to a client route carrying the outcome.
- A targeted reconnect that comes back with another address is
  refused (`account_mismatch`) and creates nothing.
- `status` (`connected`, `needs_reconnect`) is derived from
  `credentials IS NULL`; `last_error` is a code.
- Disconnection is deduplicated on the state (already
  `needs_reconnect`), not on an error text.
- Removal is a job: the account is hidden at once, the grant revoked
  best effort, the mails deleted in batches, and an interrupted
  removal resumes at the next start. An unknown id is a 404.
- Account ids are never reused (`AUTOINCREMENT`), so the audit log,
  which outlives accounts, never mixes two accounts.
- `muted_threads` and `sync_state` go with the account (cascade, since
  #11).
- Enabling history no longer resets progress columns here: they do not
  exist yet; #31 adds them and their reset.

### Dropped or moved

- The `worker.wake()` after a connect: #18 decides how a new account
  is first synced.
- The disconnection alert through ntfy: #53. The SSE hint is here.
- `GET /api/history`: the flag is in `AccountDto`; #31 adds progress.
- The `"compte outlook"` fallback address: #27.

## Design

### `domain`

- `Account { id: AccountId, provider: ProviderKind, email:
  EmailAddress, status: AccountStatus, last_error: Option<String>,
  history_enabled: bool, created_at, last_sync_at: Option<…> }`.
  No credentials field.
- `AccountStatus { Connected, NeedsReconnect }`.
- `Resource::Account`; `AuditAction::Reconnected`,
  `AuditAction::Disconnected` (`Added`, `Removed`, `Updated` exist).
  `AuditEntry` gains an `account_id(..)` builder method.
- `Event::AccountsChanged`: a hint, no payload, like `TagsChanged`.
- `ConnectOutcome` codes, the redirect's `result` values:
  `connected`, `reconnected`, `denied`, `expired`, `scope_missing`,
  `account_mismatch`, `account_removing`, `unavailable`, `failed`.

### `ports`

`AccountRepository` (implemented on `sqlite::Store`):

- `list() -> Vec<Account>`, ordered by id, without the accounts being
  removed (`removing_at` set).
- `get(id) -> Option<Account>`, `None` for an account being removed.
- `removing() -> Vec<(AccountId, ProviderKind)>`: the accounts whose
  removal must be (re)started, with their provider: `get` hides them,
  and the resumed job needs the provider to revoke the grant.
- `find_by_email(provider, email) -> Option<AccountId>`, an account
  being removed included: `FinishConnect` uses it to decide whether a
  refused grant may be revoked.
- `upsert_connected(provider, email, &ProviderCredentials, at, audit)
  -> Upserted` where `Upserted { Added(id), Reconnected(id), Removing }`.
  The caller passes the entry as for an addition; the repository sets
  its `resource_id` and `account_id` and turns its action into
  `Reconnected` when the row existed. One transaction:
  `INSERT … ON CONFLICT (provider, email) DO UPDATE SET last_error =
  NULL RETURNING id` (and whether the row existed, read before the
  insert in the same transaction; a row being removed is never
  revived: the call returns `Removing` and writes nothing), then `credentials =
  encrypt_secret(id, …)`, then the audit entry. Never `INSERT OR
  REPLACE`.
- `credentials(id) -> Result<Option<ProviderCredentials>,
  CredentialsError>`: `None` when the column is NULL,
  `Undecryptable` when decryption fails.
- `mark_for_reconnect(id, code, audit) -> bool`: sets `credentials =
  NULL` and `last_error = code` only when credentials are not already
  NULL and the account is not being removed; writes the audit entry
  only then; returns whether it changed.
- `begin_removal(id, now, audit) -> bool`: sets `removing_at` and
  writes the audit entry in one transaction; `false` for an unknown
  id or one already being removed.
- `delete_mails(id, limit) -> u64`: deletes at most `limit` mails of
  the account in one transaction (FTS rows go through the trigger) and
  returns how many; `count_mails(id)` gives the job's total.
- `delete(id)`: deletes the row (cascades: remaining mails,
  `muted_threads`, `sync_state`). Only for an account being removed; a
  no-op for any other id.
- `set_history(id, enabled, audit) -> Option<bool>` (previous value,
  `None` for an unknown id); writes the audit entry only when the value
  changes.

`CredentialsError` is `Undecryptable` plus the shared
`RepositoryError`.

`Sleeper` (`sleep(Duration)`), a port too: `application` has no
`tokio`, so a use case that bounds a call in time (the revocation)
races it with `Deps.sleeper.sleep(..)`. `app` supplies the real timer
(`TokioSleeper`); `application::testing` a `FakeSleeper`.

### `sqlite`: migration `0008_accounts`

- Rebuild `accounts` with `id INTEGER PRIMARY KEY AUTOINCREMENT`, a
  new `history_enabled INTEGER NOT NULL DEFAULT 0 CHECK
  (history_enabled IN (0, 1))` and a new `removing_at TEXT` (NULL
  unless a removal has started), keeping the other columns and
  `UNIQUE (provider, email)`.
- Every read of `mails` for the client or for a decision (the known
  sender rule included) ignores the accounts being removed
  (`removing_at` set): their mails are being deleted and no longer
  count.
- Trap: `mails`, `muted_threads` and `sync_state` reference `accounts`
  with `ON DELETE CASCADE`. Dropping the old table with foreign keys on
  would empty them, and the pragma is ignored inside a transaction.
  sqlx 0.8's SQLite driver runs every migration in a transaction and
  ignores `-- no-transaction`, so the migration cannot turn foreign
  keys off itself. `Store::open` therefore runs `PRAGMA foreign_keys =
  OFF` on the write connection before the migrator, then `PRAGMA
  foreign_key_check` (any row fails the start with an error), then
  `PRAGMA foreign_keys = ON`. The check runs only when the migrator
  applied at least one migration (the count of recorded migrations
  changed): it scans every table, and only a migration can leave a
  dangling reference. 0008 is a plain
  rebuild following SQLite's documented procedure. A schema test
  inserts an account with a mail, a muted thread and a sync state,
  runs the migration on a database built up to 0007, and checks that
  all four rows survive and that ids are not reused after a delete; a
  test checks that foreign keys are on after `Store::open`.
- Rebuild `audit` as 0006 did, adding `account` to the resource list
  and `reconnected`, `disconnected` to the action list.

### `application`

`PendingAuthorizations`, in memory, an `Arc` in `Deps`:

- Key: `state`, 32 bytes from `SecretGenerator`, base64url without
  padding. Entry: provider, `code_verifier` (32 bytes, base64url, held
  as a `Secret`), created at (`Clock`), the device that started it,
  and the expected account for a reconnect.
- `code_challenge = base64url(sha256(verifier))` (S256), computed here
  (`sha2` and `base64` are already dependencies).
- TTL 10 minutes; at most 16 entries; expired entries are purged on
  every insert and take; a full store evicts the oldest entry.
- `take(state)` removes the entry before returning it (single use); an
  expired entry is `None`.
- Lost on restart: the callback then answers `expired`.

Use cases (one per action, `Deps` in, own error enum):

- `ListAccounts` → `Vec<Account>` and the connectable providers (the
  kinds whose `MailConnectorEntry.oauth` is `Some`).
- `StartConnect { provider, actor }` → `authorize_url`. Error
  `ProviderNotConfigured`.
- `StartReconnect { account, actor }` → `authorize_url`; the entry
  remembers the account (an account being removed is `NotFound`, like
  in `SetHistory`). Allowed whatever the account's status (a
  user may refresh a grant before it breaks). Errors `NotFound`,
  `ProviderNotConfigured`.
- `FinishConnect { provider, CallbackParams { state, code, error: all
  Option } }` → `ConnectOutcome` only (the redirect carries no account
  id; the client refetches the list), never an `Err` the route would
  turn into a 500, except a storage error:
  1. `take(state)`; missing, expired or for another provider:
     `expired`.
  2. `error` present: `denied` for `access_denied`, `failed` for any
     other value. No code either: `failed`.
  3. `exchange(code, verifier)` once: `Unavailable` → `unavailable`;
     `Rejected { "gmail_scope_missing" }` → `scope_missing`; any other
     error → `failed`. The detail is logged as a code, never the
     input.
  4. For a reconnect whose expected account was removed since:
     `failed`, nothing written. For a reconnect, an address different
     from the expected account's: `account_mismatch`, nothing written.
     In both cases the fresh grant is revoked, best effort, only when
     no account of that provider has that address: Google's revocation
     ends the whole grant of that user to this client, so revoking it
     would also cut a connected account with that address.
  5. `upsert_connected`. The previous credentials of a reconnected
     account are dropped, not revoked: the new consent is for the same
     user and client, and revoking the old token would end the new
     grant too. `Removing`: outcome `account_removing`, nothing
     written, the fresh grant left alone. Audit actor the device
     recorded in the entry
     (a device revoked since is still the actor; the entry records its
     id and label as known then); publish `AccountsChanged`;
     `connected` or `reconnected`. When the write itself fails, the
     fresh grant is revoked best effort under the same rule as step 4
     (only when no account has that address; a failing lookup revokes
     nothing), then the error is returned.
- `RemoveAccount { account, actor }` → `RemovalStarted { job_id, work }`,
  or `NotFound` (unknown id, or a removal already started); `work` is
  the job's future, which the route spawns (`application` spawns
  nothing):
  1. `begin_removal(id, now, audit removed)`: from here the account is
     gone for the client, the sync (#18) and the other use cases;
     publish `AccountsChanged`.
  2. Create a job of kind `account_removal` running `run_removal(id)`,
     and return its id with the future.
- `run_removal(id)`, the job's work, safe to run again from the start:
  1. `credentials(id)`: when present, `oauth.revoke` raced against
     `Deps.sleeper.sleep(10 s)`, best effort: an error or a timeout is logged as a code
     and the removal goes on. NULL or `Undecryptable`: no revocation.
     A provider with no OAuth entry (not configured any more): no
     revocation, logged. Revoking an already revoked grant is `Ok`
     (#16), so a rerun is harmless.
  2. `set_total(count_mails(id))`, then `delete_mails(id, 1000)` until
     it returns 0, advancing the progress by the count of each batch.
     Each batch is its own transaction, so other writes interleave.
  3. `delete(id)`; publish `AccountsChanged`.
  A storage error fails the job; the account stays hidden with
  `removing_at` set and the next start resumes it.
- `ResumeRemovals`, run by `app` at start after `RecoverJobs`: creates
  one `account_removal` job per account of `removing()` and returns
  their futures, which `app` spawns. No new audit entry: the first one
  recorded the decision. A job that cannot be stored is logged and
  skipped.
- `MarkForReconnect { account, code }`, called by #18 on
  `MailProviderError::Reconnect` (code: the error's `detail`, already a
  code such as `gmail_invalid_grant`) and on `Undecryptable` (code
  `secret_undecryptable`): actor `system` with a new `SystemTask::Sync`
  (`sync`); audit `disconnected` with the code in `details`; publish
  `AccountsChanged` only when the state changed. No route.
- `SetHistory { account, enabled, actor }` → the updated `Account` or
  `NotFound`; audit `updated` with `changes {history_enabled: [old,
  new]}` only on change; publish `AccountsChanged` only on change.

`application::testing` gains `FakeSleeper`, `FakeOAuthConnector` (scripted
`exchange` and `revoke` results, recorded calls, an `authorize_url`
that echoes `state` and `code_challenge`) and `InMemoryAccounts`.

### `http`

Routes under `/api/v1`, all behind `CurrentDevice`:

| Method and path | Body | Answer |
|---|---|---|
| `GET /accounts` | | 200 `AccountsDto { accounts: [AccountDto], connectable: [ProviderDto] }` |
| `POST /accounts/connect` | `ConnectRequest { provider }` | 200 `AuthorizeDto { authorize_url }`; 422 `provider_not_configured` |
| `POST /accounts/{id}/reconnect` | | 200 `AuthorizeDto`; 404; 422 `provider_not_configured` |
| `DELETE /accounts/{id}` | | 202 `JobStartedDto { job_id }`; 404 (unknown or already being removed) |
| `PUT /accounts/{id}/history` | `HistoryRequest { enabled }` | 200 `AccountDto`; 404 |

- `AccountDto`: `id`, `provider` (`gmail`, `outlook`, `imap`),
  `email`, `status` (`connected`, `needs_reconnect`), `last_error`
  (code or null: an open, documented set of snake_case codes, typed as
  a string in the contract, since #18 and the providers add their own;
  cleared by a successful connect), `history_enabled`, `created_at`, `last_sync_at`.
- `JobStartedDto` is the first answer of a route that starts a job;
  the client follows it on SSE (`job` events) and with
  `GET /api/v1/jobs/{id}`.
- `ProviderDto` is the provider code enum (`gmail`, `outlook`,
  `imap`), so `connectable` is `["gmail"]` when only Gmail is
  configured. The client holds display names.
- `AuthorizeDto` is not `Debug`: the URL carries the `state`.
- `EventDto::AccountsChanged` (`accounts_changed`).
- `ErrorCode::ProviderNotConfigured` (422).

The callback, outside `/api/v1` and outside the OpenAPI contract (the
client never calls it):

- `GET /oauth/google/callback` (`gmail::REDIRECT_PATH`), no device
  token. Query `code`, `state`, `error`, all optional, parsed
  leniently (a repeated key: the first wins; an undecodable value:
  missing), so a malformed query never gets a JSON error: without a
  usable `state` it answers `expired`.
- Answer: 303 to `/accounts/oauth?result=<outcome>` (relative to the
  server, which is `BASE_URL`), with `Referrer-Policy: no-referrer`
  and the usual `Cache-Control: no-store`. The account id is not in
  the URL; the client refetches the list.
- Mounted before the client fallback; documented in the root README
  (the `http` crate has no README).

The browser's way back:

- Web client: the redirect lands on the client's `/accounts/oauth`
  route; until #77 adds it, the fallback serves `index.html`.
- Native app: opens `authorize_url` in the in-app browser (Capacitor
  Browser), waits for `accounts_changed` on SSE, refetches, closes the
  sheet. A failed outcome shows in the sheet, which the user closes.
  Implemented with the client screens, after #77.

### Never logged

The authorization `code`, `state`, `code_verifier` and
`code_challenge`, the callback's whole query (including
`error_description`), tokens, credentials, the client secret, and
`authorize_url`. `TraceLayer` already records method and path only; a
test checks that a callback request leaves none of its query in the
captured logs. Logs carry the outcome code, the provider and the
account id.

### Audit

| Event | Resource | Action | Actor | Extra |
|---|---|---|---|---|
| First connect | `account` | `added` | device that started | label: address; `account_id` |
| Connect of a known address, or reconnect | `account` | `reconnected` | device | same |
| Grant refused by the provider | `account` | `disconnected` | `system` | `details`: the error code |
| Removal requested | `account` | `removed` | device | label, `account_id`; written when the removal starts, not when the job ends |
| History flag changed | `account` | `updated` | device | `changes {history_enabled: [old, new]}` |

No entry for a refused or failed connection (nothing changed), nor for
a removal of an unknown id.

### `app`

- Keep `BASE_URL` in `Config` (not only inside `GmailConfig`) for
  later links (#53); the callback redirect is relative and does not
  need it.
- Build `PendingAuthorizations` and the accounts repository
  (`store.clone()`) into `Deps`.
- Supply the real `Sleeper` (`TokioSleeper`) in `Deps`.
- Run `ResumeRemovals` at start, after `RecoverJobs`, before serving, and
  spawn the futures it returns (`resume_removals` in `main.rs`).

## Tests

No test reaches Google or the network.

- `domain`: code round trips of the new resource and actions.
- `application` with `FakeOAuthConnector`, `InMemoryAccounts`,
  `FixedClock`, `SeqSecrets`, `RecordingBus`:
  - pending store: TTL boundary, single use, eviction of the oldest at
    17 entries, purge of expired entries, S256 challenge of a known
    verifier (RFC 7636 appendix B vector);
  - `FinishConnect`: every outcome, including an unknown `state`, a
    `state` for another provider, `error=access_denied`, a code with
    `Unavailable`, a reconnect with another address (no write, fresh
    grant revoked), added vs reconnected, the audit actor;
  - `RemoveAccount`: the account is hidden at once (list, get,
    reconnect, history, `mark_for_reconnect`), audit written at the
    start, job id returned, a second request is `NotFound`; unknown
    id;
  - `run_removal`: revoke called before any delete, the removal goes
    on after a revoke error, a timeout, NULL and undecryptable
    credentials; mails deleted in batches (2,500 mails give three
    batches and a total of 2,500); a rerun after a partial run ends
    the removal; a storage error fails the job and leaves the account
    hidden;
  - `ResumeRemovals` starts one job per account being removed;
  - a connect of an address being removed: `account_removing`, the
    account not revived;
  - `MarkForReconnect` twice: one audit entry, one event;
  - `SetHistory` twice with the same value: one audit entry
    (Mailbot's test).
- `sqlite`: upsert keeps the id and the account's mails; credentials
  written encrypted with the id as associated data; `credentials`
  NULL and undecryptable; `begin_removal` hides the account,
  `delete_mails` honours its limit and keeps the FTS index in step,
  `delete` cascades and a deleted id is not reused; the upsert never
  revives an account being removed; migration 0008 on a populated
  0007 database; audit codes
  accepted by the new `CHECK`.
- `http`: each route's statuses and DTOs; 401 without a token on every
  `/api/v1/accounts` route; the callback without a token, each
  outcome's redirect and headers; the log capture test; contract
  regenerated.

Only with a real Google project, as a manual checklist in the pull
request, run on `develop`:

- Google accepts `https://<machine>.<tailnet>.ts.net/oauth/google/callback`
  as a redirect URI (#17's open question).
- A full connect, a reconnect, a removal that revokes (the grant
  disappears from the Google account's third-party access page) and
  whose job ends.
- Unchecking the Gmail scope in the consent screen gives
  `scope_missing`.
- The in-app browser flow on iOS and Android, once the client screen
  exists.

## Left to the builder

- Module and file layout; whether `PendingAuthorizations` sits in its
  own module of `application`.
- The exact signature by which the repository receives an audit entry
  that depends on the upsert's result.
- Whether `ConnectOutcome` lives in `domain` or `application`.
- How the progress advances by a batch (a loop over `step`, or a new
  `Progress` method).
- The SQLite rebuild steps, as long as the schema test above passes.
