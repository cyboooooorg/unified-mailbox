# Gmail adapter and the `MailProvider` port

Issue: #16 (phase #3, roadmap #60).
Related: #17 (account management: connect, remove), #18 (sync loop),
#22 (decision engine), #23 (dry-run), #27 (Outlook), #12
(configuration), #11 (SQLite, secret encryption), #24 (known senders),
#26 (audit log).

## Intent

Give the server its first mailbox: a provider-neutral `MailProvider`
port that #17, #18, #22 and #23 build on without a redesign, and its
Gmail implementation over the Gmail REST API, with the OAuth primitives
(authorization URL, code exchange, refresh, revocation) #17 needs to
connect and remove an account.

Nothing calls the port yet: #17 adds the routes and the accounts
repository, #18 the sync loop, #22 the actions. This step wires the
Gmail connector into `Deps` and the configuration, and gives the later
issues an in-memory fake of the port.

## Mailbot's behavior (reference)

From `app/providers/gmail.py` (G), `app/providers/base.py` (B),
`app/worker.py` (W), `app/main.py` (M), `app/config.py`, `app/db.py`
and the tests named below:

- OAuth: scope `gmail.modify` only (G:21). Web client with a secret
  (`GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, config.py:70-71).
  `GET /auth/google` asks `access_type=offline`, `prompt=consent`
  (M:2377-2384), keeps `state -> code_verifier` in an unbounded
  in-memory dict (M:67). Redirect URI `{BASE_URL}/auth/google/callback`
  (G:45). The callback exchanges the code, reads the address with
  `users.getProfile` (G:49-51), upserts the account
  (`ON CONFLICT`, clears `last_error`, db.py:993-1000). In Google's
  "Testing" publishing mode refresh tokens expire after 7 days (README
  697-699).
- Token storage: `Credentials.to_json()` in plain text in
  `accounts.credentials`: access token, refresh token, client id and
  client secret. Refreshed before use (G:55-67) and written back after
  almost every provider use (W:450 and others). Any refresh failure
  becomes `AuthError` (G:66-67); the sync stores it in `last_error` and
  alerts once per outage (W:459-463). Removing an account does not
  revoke the token (db.py:1011-1020).
- Listing (G:72-95): `messages.list` with `q = "<in:inbox|in:spam|in:sent>
  after:<epoch>"`, `includeSpamTrash` only for junk, pages of up to 500
  until the limit; a second list with `is:unread` gives the read state.
  No history API, no push: polling only (W:339-359).
- Fetch: `messages.get(format=full)` (G:166). Headers `from`, `to`,
  `subject`, `list-unsubscribe`, `authentication-results`;
  `internalDate` (ms, UTC); `threadId`; read state from the `UNREAD`
  label. Body: joined `text/plain` parts, else HTML stripped to text,
  else `snippet` (G:513-530).
- DMARC (B:169-182): only the first `Authentication-Results` header
  counts (later ones may be added by the sender); it must contain
  `dmarc=pass`; when it names `header.from=<domain>`, that domain must
  equal the sender's.
- Labels: tags are `Mailbot/<key>` (G:24); a legacy `Claude/<key>` is
  still read and replaced (G:25, G:408-410). The lock is the label
  `Mailbot/Verrouillé` (G:27), not a tag. A mail carries one tag label
  at a time: applying one removes the others, the lock stays
  (G:333-351). Labels are found ignoring case (Gmail refuses names
  differing only by case, G:447-450) and created without retry, since a
  replayed create duplicates the label (G:452-464). A short-lived cache
  maps names to ids, reloaded once when a mail carries an unknown id
  (G:398-410). Folders are labels with `/` nesting; moving to one
  creates each level (G:378-388).
- Moves (single-message `messages.modify`): spam adds `SPAM` and removes
  `INBOX`; archive removes `INBOX` and `SPAM`; rescue adds `INBOX` and
  removes `SPAM`; trash is `messages.trash`; leaving the trash is
  `messages.untrash` then rescue (G:341-376). `messages.delete` is never
  called (`labels.delete` only for the legacy rename).
- Errors: `num_retries=4` of the Google client library (429, 5xx,
  network); no own handling of `Retry-After` or of 403
  `rateLimitExceeded`; no special 404 (a vanished mail fails its own
  processing only, W:420-424). The Gmail client is not thread-safe,
  so calls are serialized per account (W:374-376).
- Tests: none of the OAuth routes, refresh, listing, fetch, DMARC or
  moves are tested; only the legacy relabel (`tests/test_relabel.py`)
  and compose (`tests/test_compose_providers.py`) use fakes. DMARC
  gating of known senders: `tests/test_known_senders.py`.

## Approaches

1. **One account-bound trait** (chosen by the user). A connector opens
   an account from its stored credentials and returns a
   `MailProvider` bound to it; every operation takes mail ids only.
   Outlook and IMAP implement the same trait.
2. **Separate read and write traits.** Finer, but every provider
   implements both, and every caller holds both: more types for no
   caller that needs only one.
3. **A provider-agnostic trait taking the account and credentials on
   every call.** Pushes token refresh and caches into the callers.
   Rejected.

## Decisions

### Kept from Mailbot

- Scope `gmail.modify`, `access_type=offline`, `prompt=consent` (a
  refresh token on every consent).
- The address of the account read with `users.getProfile`, no extra
  `openid email` scope.
- Tag labels `Mailbot/<key>`, one at a time; the lock label
  `Mailbot/Verrouillé`, so locks already set by Mailbot in the user's
  mailbox are read.
- Labels found ignoring case; `labels.create` never retried.
- Folders as `/`-nested labels, each level created.
- The move semantics above, including untrash followed by rescue.
- Read state from the `UNREAD` label.
- Polling (#18); the port does not assume push.
- The DMARC rule, read more strictly since (see "`domain`: DMARC").
- The `includeSpamTrash` rule (junk listing, presence listing,
  tagged and locked listings).

### Changed from Mailbot

- Date from `internalDate`, falling back to first seen
  (`2026-12-14-received-at-fallback-design.md`, amended by
  `2026-12-15-received-at-followups-design.md`: the sender's `Date`
  header is never used).
- Credentials: only the refresh token and its granted scope are stored,
  encrypted by the existing `accounts.credentials` mechanism (#11). The
  client secret comes from the configuration, never from the database.
  The access token lives in memory only, so nothing is written back
  after a refresh (Google does not rotate refresh tokens; a new one
  returned by the token endpoint is ignored).
- PKCE (`S256`) on top of the client secret.
- Account removal revokes the token at Google, best effort: a failure
  is logged as a code and does not block the removal (#17 calls it).
- An explicit retry policy honouring `Retry-After`, and 403 rate-limit
  reasons handled as quota errors (see Errors).
- Typed error codes instead of French sentences.
- A listing says whether it is complete (`Listing::complete`), instead
  of returning `None` from `list_present` only.
- Calls for one account may run concurrently (`reqwest` is safe to
  share); #18's per-box concurrency bounds them. No per-account lock.
- The DMARC rule moves to `domain`, shared with Outlook and IMAP.
- A move out of a folder removes the folder's label. Mailbot kept the
  source label (G:378-388), so a mail moved from one folder to another,
  or archived, still showed in the old one; here the port's `from`
  names the source, the move removes its label, and `fetch` reports the
  new place.

### Dropped or moved

- The legacy `Claude/` prefix, its reading and `rename_legacy_labels`
  (the open question of #16: no data to migrate).
- `OAUTHLIB_INSECURE_TRANSPORT`.
- Drafts, compose, send, the HTML view, attachments, inbox counts, web
  links and the history indexing listing: later issues, each adding its
  own trait. Note: `gmail.modify` allows sending; nothing here sends.
- The OAuth HTTP routes, the pending-`state` store and the accounts
  repository: #17.

## Design

### `domain`: DMARC

`domain::dmarc::passed(first_auth_results: Option<&str>, sender:
Option<&EmailAddress>) -> bool`, pure, porting B:169-182 and its edge
cases (no header, `dmarc=pass` matched case-insensitively, `header.from`
present and different from the sender's domain, no sender). Unit tests
take Mailbot's cases.

Deviation from Mailbot, added on 2026-12-23. Mailbot searches `dmarc=pass`
anywhere in the header, but the receiving server copies there text the sender
chose, such as the envelope address. The header is now read clause by clause
(RFC 8601), by the same code for Gmail, Outlook and IMAP:

- comments and quoted strings are dropped; one that is not closed fails;
- by the RFC a `"` in a comment is ordinary text, but a server may copy a
  quoted address there. Where the comment ends is then unknown, so a comment
  that holds an unescaped `"` fails;
- only a clause whose method is `dmarc` gives a verdict;
- exactly one verdict is accepted, and at most one `header.from`. Mailbot
  took the first `dmarc=pass` that names a domain;
- a clause that mentions `header.from` without a domain that can be read
  fails. Mailbot took it for a pass that names none.

A pass that does not mention `header.from` still counts for Gmail and
Outlook, as in Mailbot. No bypass was seen on a real mail. Known limit: a
server that copies the sender's text without escaping it, even inside a
comment, can still be fooled, sometimes despite a `dmarc` result of its own.

### `ports`: the mail port

Module `mail_provider`:

- `ProviderCredentials(Secret)`: an opaque serialized credential the
  adapter owns (JSON text for Gmail), stored encrypted by #17's
  repository. `Debug` prints nothing of it.
- `MailConnector` (`async_trait`, `Send + Sync`):
  `open(&self, account: AccountId, credentials: ProviderCredentials) ->
  Result<Arc<dyn MailProvider>, MailProviderError>`. Opening does no
  network call.
- `OAuthConnector` (implemented by Gmail now, Outlook later; IMAP uses
  passwords and does not implement it):
  - `authorize_url(&self, state: &str, code_challenge: &str) -> String`;
  - `exchange(&self, code: &str, code_verifier: &str) ->
    Result<ConnectedAccount { email: EmailAddress, credentials:
    ProviderCredentials }, MailProviderError>`;
  - `revoke(&self, credentials: &ProviderCredentials) -> Result<(),
    MailProviderError>`.
  `state` and the PKCE pair are generated by #17 (through
  `SecretGenerator`); the redirect URI is fixed by the configuration.
- `MailProvider` (`async_trait`, `Send + Sync`), bound to one account:
  - `list(scope: ListScope, since: DateTime<Utc>, limit: usize) ->
    Listing`; `ListScope` is `Inbox`, `Junk`, `Sent`; `Listing { items:
    Vec<Listed { id: ProviderMailId, key: Option<MessageKey>, is_read:
    bool }>, complete: bool }`. For Gmail `key` is `None` (ids are
    stable); Outlook fills it from the Message-ID.
  - `fetch(id) -> FetchedMail { meta: MailMeta, message_key:
    Option<MessageKey>, body: String, tag: Option<String> }`. `meta`
    carries recipients as `Vec<EmailAddress>` (see #16's comment from
    #24), `dmarc_passed` from `domain::dmarc`, `locked`, `is_read`,
    `location`. `tag` is the raw key read from a `Mailbot/<key>` label;
    whether it is a live tag is #22's call. `MessageKey` is a non-empty
    string type (in `domain::mail` if it fits there).
  - `move_to(id, from: &Location, Move) -> ProviderMailId`: returns
    the mail's id after the move (the same for Gmail; Outlook and IMAP
    change it). `from` is the location the caller has stored: IMAP must
    select the source folder to move a mail, and Gmail untrashes only a
    mail coming from the trash, without reading it first.
    `Move::Inbox` from the trash restores it; `Move::Trash` is used
    only for confirmed spam and user actions. There is no delete.
  - `set_tag(id, Option<&TagKey>)`: apply one tag, removing the others,
    or remove all; the lock is untouched.
  - `set_locked(id, bool)`, `set_read(id, bool)`.
  - `tagged(keys: &[TagKey]) -> Vec<(ProviderMailId, String)>` and
    `locked_ids() -> Vec<ProviderMailId>`, across inbox, archive, spam
    and trash (`keys` because Outlook searches one category at a time;
    Gmail lists every `Mailbot/` label).
  - `present(limit) -> Listing`: every id in the mailbox, spam and trash
    included, `complete: false` when over `limit` (#18's prune
    concludes nothing from an incomplete listing).
  - `folders() -> Vec<FolderPath>`: the user's folders, without the
    tool's own labels.
- `MailProviderError` (`thiserror`, `Clone`, `PartialEq`), `detail`
  holds a code, never mail content, a token or a URL with a query:
  - `Unavailable { detail, retry_at: Option<DateTime<Utc>> }`;
  - `Reconnect { detail }`: the credentials no longer work; the caller
    sets `accounts.credentials` to `NULL`;
  - `NotFound`: the mail no longer exists; fails that mail only;
  - `Rejected { detail }`: the provider refused the request as made;
  - `Failed { detail }`.

`application::Deps` gets `mail: MailConnectors`, a map from
`ProviderKind` to its `Arc<dyn MailConnector>` and, where it applies,
`Arc<dyn OAuthConnector>`; Gmail is present only when configured.
`application::testing` gets `FakeMailProvider` and `FakeMailConnector`:
an in-memory mailbox (ids, locations, tag, lock, read state), recording
calls, with a way to make the next call fail with a given error, for
#17, #18, #22 and #23.

### `adapters/gmail` (package `gmail`)

- `GmailConfig { client_id: String, client_secret: Secret,
  redirect_uri: String, api_base: Url, token_url: Url, auth_url: Url,
  revoke_url: Url, timeout: Duration, retry_delay: Duration }`; the
  URLs default to Google's and `retry_delay` to 1 s (the first wait
  without `Retry-After`), overridden only by tests. Built in `app`.
- `GmailConnector::new(config, clock) -> Result<_, ClientBuildError>`
  builds one `reqwest::Client` (workspace features) and implements
  `MailConnector` and `OAuthConnector`.
- Credentials JSON: `{ "v": 1, "refresh_token": "…", "scope": "…" }`.
  An unreadable value or unknown version: `Reconnect {
  "gmail_credentials_unreadable" }`. A granted scope without
  `gmail.modify` at exchange time: `Rejected { "gmail_scope_missing" }`.
- Access tokens: cached in the connector per `AccountId` with their
  expiry and a SHA-256 of the refresh token they came from, shared by
  the providers it opened; refreshed 60 s before expiry, on a 401, or
  when the refresh token differs (an account id reused by SQLite, new
  credentials after a reconnection), by one refresh at a time per
  account (concurrent callers wait for it). `revoke` drops every cached
  token of the revoked refresh token. A 401 after a fresh token:
  `Reconnect`.
- Label cache in each `GmailProvider`: loaded on first need with
  `labels.list`, reloaded once when a mail carries an unknown label id
  or a create reports a conflict.
- Body: `text/plain` parts joined, else HTML reduced to text, else
  `snippet`; base64url decoded, unknown charsets read as UTF-8 with
  replacement (any charset `encoding_rs` knows is decoded). Truncation
  to 50,000 characters stays with the writer
  (#18).
- `Authorization` and token-endpoint form values are marked sensitive;
  `reqwest` errors are dropped, as in `claude-api`; the classifier's
  manual `Debug` pattern for anything holding a secret.

### Gmail mapping rules

Settled after the builder check (calls of the main session, not
Mailbot's code unless said):

- `fetch` sets `meta.location` from the labels, first match wins:
  `TRASH` → `Trash`; `SPAM` → `Junk`; `INBOX` → `Inbox` (a mail sent
  to oneself is in the inbox); a user label (not a system label, not
  under `Mailbot/`) → `Folder`, the first in case-insensitive order
  when there are several (Mailbot's history listing order, G:119-135);
  `SENT` → `Sent`; otherwise `Archive`.
- `meta.is_read` is `Some(!UNREAD)`; `meta.account` is the account the
  provider was opened for.
- `list` returns the newest mails first (Gmail's order), at most
  `limit`; `complete` is `false` when the limit cut the listing. The
  unread listing uses the same query plus `is:unread` and the same
  limit: every unread mail of the kept set is among the newest `limit`
  unread mails, so the read state is right even when cut. `since`
  applies to `list` only; `present`, `tagged` and `locked_ids` span the
  whole mailbox. `tagged` and `locked_ids` read at most 100,000 ids per
  label; a label cut there logs the warning `gmail_label_listing_cut`
  (account id and cap, no mail id). `present` costs one `messages.list` per 500 ids; #18
  sets the limit (Mailbot: 20,000).
- `folders()` returns every user label not under `Mailbot/` (and not
  `Mailbot` itself), intermediate levels included, sorted
  case-insensitively.
- A move with `from: Trash` calls `messages.untrash` first, whatever
  the target. `Move::Junk` adds `SPAM` and removes `INBOX`;
  `Move::Folder(path)` adds the path's label and removes `INBOX` and
  `SPAM` (Mailbot, G:378-388). Every `messages.modify` move (Inbox,
  Archive, Junk, Folder) whose `from` is `Folder(source)` also removes
  the source's label when it exists and is not the target's; other
  user labels stay. Skipping a move
  to where the mail already is stays with the caller, from the stored
  location (Mailbot's worker, W:1255-1293): the adapter does not read
  the mail first.
- `Rejected` and `Failed` are both final for the call; how often a
  caller tries the same mail again is #18's and #22's (the classifier's
  `MailFailures` pattern).
- The 401 refresh-and-retry happens once and does not count in the 3
  attempts.
- `ProviderCredentials` wraps `ports::Secret` (a zeroized `String` with
  `expose()`); `Listing`, `Listed`, `FetchedMail`, `ConnectedAccount`
  live in `ports`.

### Errors and retries

Retries live in the adapter (#16 asks for them), for idempotent calls
only (`list`, `get`, `modify`, `trash`, `untrash`, `labels.list`,
token refresh): at most 3 attempts, waiting `Retry-After` when given
(seconds or HTTP date) if at most 30 s, else 1 s then 2 s. A wait over
30 s, or the last failure, returns `Unavailable { retry_at }`.
`labels.create` is never retried: on failure the label list is reloaded
and the label looked up again. The code exchange is not retried either: a
code is single-use, a replay after a lost answer would get
`invalid_grant` (`Reconnect`); a transport error or a 5xx there is
`Unavailable`, and the user starts the consent again.

| Gmail answer | Error |
|---|---|
| 429; 403 `rateLimitExceeded`, `userRateLimitExceeded` | retried, then `Unavailable` |
| 403 `dailyLimitExceeded`, `quotaExceeded` | `Unavailable`, `retry_at` from `Retry-After` or `None` |
| 500, 502, 503, 504; transport error, timeout | retried, then `Unavailable` |
| 401 | one refresh and one retry, then `Reconnect` |
| 403 `insufficientPermissions` or a scope reason | `Reconnect` |
| 404 on a message | `NotFound` |
| 400, other 4xx | `Rejected { "gmail_http_<status>_<reason>" }` |
| token endpoint 400 `invalid_grant` | `Reconnect { "gmail_invalid_grant" }` |
| token endpoint 401 `invalid_client` | `Failed { "gmail_oauth_client_rejected" }` |
| unreadable 2xx body | `Failed { "gmail_response_unreadable" }` |

### OAuth flow (Gmail part here, routes in #17)

1. #17's route, behind the device bearer token, generates `state` and
   the PKCE pair, keeps them in memory (TTL 10 minutes, bounded count),
   returns `authorize_url`.
2. Google redirects to `{BASE_URL}/oauth/google/callback`; #17 checks
   `state`, calls `exchange`, then upserts the account and its
   encrypted credentials in one transaction (`ON CONFLICT DO UPDATE`).
3. Refresh is internal to the adapter.
4. `Reconnect` makes the caller set the credentials to `NULL`
   (#17, #18).
5. Account removal calls `revoke` first, best effort (#17).

`BASE_URL` must be the server's HTTPS tailnet name
(`https://<machine>.<tailnet>.ts.net`, through `tailscale serve`) or
`http://localhost`: Google refuses other plain-HTTP and private-address
redirect URIs. Registering a `ts.net` URI must be checked with a real
Google project before #17 ships.

Never logged: the client secret, tokens, the authorization code, the
`state`. #17 must keep the callback's query string out of
`TraceLayer`'s spans.

### Invariants

- No permanent deletion: the adapter never calls `messages.delete`,
  `messages.batchDelete`, `drafts.delete` or `labels.delete`. A test
  mounts those routes with `expect(0)`.
- Spam goes to `SPAM`, confirmed spam to the trash (`messages.trash`).
- Dry-run is not the adapter's: the port obeys every call, and #23's
  use cases decide which calls to make (a wrapper could not tell an
  automatic action from one the user confirmed).

### `app` and configuration

| Variable | Type | Default | Rule |
|---|---|---|---|
| `GOOGLE_CLIENT_ID` | string | unset | Unset or blank: Gmail is disabled |
| `GOOGLE_CLIENT_SECRET` | secret | unset | Required when the id is set; visible ASCII |
| `BASE_URL` | URL | unset | Checked whenever set; required when the id is set; `https://`, or `http://localhost`/`127.0.0.1`; no path, query or fragment |

Added to `KNOWN_VARIABLES`, the root README Configuration table (with a
"Connect Gmail" setup section: Google Cloud project, Gmail API enabled,
OAuth web client, the redirect URI to register, publishing the app so
refresh tokens do not expire after 7 days) and `.env.example`. Errors
name the variable, never the value. `app` builds `GmailConnector` and
puts it in `Deps.mail`.

The crate gets a README on `claude-api`'s model: prerequisites (reads
no file and no environment variable), usage, configuration, errors,
testing.

## Tests

- `domain::dmarc`: Mailbot's cases and the edge cases above.
- `gmail` against `wiremock`, invented JSON fixtures in
  `tests/fixtures/`, `FixedClock`:
  - listing: query built per scope and `since`, pagination up to the
    limit, `complete`, read state from the unread listing,
    `includeSpamTrash` per scope;
  - fetch: headers, multipart body choice, base64url, HTML fallback,
    snippet fallback, DMARC from the first header only, tag and lock
    read from labels, recipients as addresses, a From with no address;
  - each `Move` sends the right label changes; trash and untrash;
    folder move creates each missing level;
  - `set_tag` removes other `Mailbot/` tags and keeps the lock;
    case-insensitive label lookup; `labels.create` called once on
    failure;
  - every row of the error table, `Retry-After` in seconds and as a
    date, the 30 s cap, a 401 followed by refresh and success;
  - token cache: one refresh for concurrent calls, refresh before
    expiry;
  - OAuth: authorize URL parameters (scope, offline, consent, PKCE,
    state, redirect), exchange (form body, `getProfile`, credentials
    JSON), missing scope, `invalid_grant`, revoke;
  - no delete route ever called;
  - no secret in `Debug`, errors or `detail`.
- `app`: configuration parsing and bounds, secret never printed.
- No test reaches Google or the network.

## Non-goals

- The OAuth routes, the accounts repository, the sync loop, the
  decision and dry-run use cases (#17, #18, #22, #23).
- Gmail push (Pub/Sub) and the history API (#18's open question).
- Batch calls (`batchModify`).

## Left to the builder

- Module and file layout inside the crate.
- The HTML-to-text crate or function for the body fallback, and the
  address parser for From and To. Body charsets are decoded with
  `encoding_rs` (Mailbot decoded any charset Python knows).
- Whether `MessageKey` lives in `domain::mail` or `ports`.
- The bound on pending entries is #17's; the 60 s refresh margin, the
  30 s cap and the 3 attempts may be tuned in the plan with a reason.
