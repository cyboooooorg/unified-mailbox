# Outlook adapter (Microsoft Graph)

Issue: #27 (phase #4, roadmap #60).
Related: #16 (Gmail adapter, the model), #17 (accounts and the
connection flow), #29 (reconciliation, `locate`), #111 (full resync,
`inventory`, `tagged`), #122 (`set_tag_many`), #160 (`Tagged` per key),
issues #119 and #165 (`Listed.is_read`), #30 (sent mail), #31 (history
indexing), #12 (configuration).

## Intent

Connect Outlook.com, Hotmail and Microsoft 365 mailboxes to the server.
The adapter implements `MailProvider`, `MailConnector` and
`OAuthConnector` over Microsoft Graph, so the sync loop, the
reconciliation, the full resync, the label check and the history pass
work for Outlook as they do for Gmail. The Gmail adapter
(`server/crates/adapters/gmail`) is the model: same structure, same
error discipline, same test approach.

The work ships as two pull requests:

- **PR 1, connect and read.**
  - Port changes: `locate` with the key, `tagged` with the keys, the
    credentials sink, the provider-neutral scope code.
  - The `outlook` crate, configuration and wiring.
  - OAuth and the `/oauth/microsoft/callback` route.
  - Every read: `list`, `fetch`, `locate`, `inventory`, `tagged`,
    `locked_ids` and `folders`.
  - Every write returns `Rejected { detail: "outlook_write_unsupported" }`.
- **PR 2, writes.** `move_to`, `set_tag`, `set_locked`, `set_read` and
  the creation of folders.

After PR 1, a test account can be connected on `develop` and its sync,
inventory and history checked in dry-run mode. A rule or a manual
action fails cleanly until PR 2.

## Mailbot's behavior (reference)

From `app/providers/outlook.py` (O), `app/main.py` (M), `app/config.py`,
`app/worker.py` (W), `README.md` and the tests named below.

- **OAuth.**
  - msal `ConfidentialClientApplication` with `MS_CLIENT_ID` and
    `MS_CLIENT_SECRET` (O:46-52). The authority is
    `https://login.microsoftonline.com/common` (O:19), which accepts
    personal and work accounts.
  - API scopes are `Mail.ReadWrite` and `User.Read`. Login also asks
    `Mail.Send` (O:22-24, M:2409). msal adds `offline_access`,
    `openid` and `profile`.
  - Routes are `GET /auth/microsoft` and
    `GET /auth/microsoft/callback` (M:2405-2428). The state is kept in
    an unbounded in-memory dict.
  - The address is `id_token_claims.preferred_username`, lowercased,
    with the fallback `"compte outlook"` (M:2424). Two accounts without
    that claim share the address, so the second one overwrites the
    first one's credentials.
- **Tokens.** The whole msal token cache is stored as the credentials
  and written back after use (W:1347,1360,1371). `_token()` refreshes
  silently through msal. A failure raises `AuthError`.
- **No `Mail.Send`.** `can_send()` asks msal for a `Mail.Send` token
  (O:88-92). Without it, sending is refused and drafts still work. A
  reconnection grants it.
- **HTTP** (O:101-133).
  - Base URL `https://graph.microsoft.com/v1.0`. An `@odata.nextLink`
    URL is followed as is.
  - Timeout 30 s, 5 attempts.
  - GET and PATCH are retried on 429, 500, 502, 503, 504 and on network
    errors. POST and DELETE are retried on 429 only: the comment says a
    5xx or a cut connection does not tell whether a move happened.
  - `Retry-After` is read in seconds only and capped at 60 s, else the
    backoff is `2^attempt` s.
  - `tests/test_outlook_retry.py` pins four cases:
    - POST 429 then 201 succeeds in 2 calls.
    - POST 503 is raised after 1 call.
    - A POST timeout is raised after 1 call.
    - GET 503, then a connection error, then 200 succeeds in 3 calls.
- **Categories** (O:27-31,59-65,522-532).
  - A tag is the category `Mailbot: <key>`. The legacy `Claude: <key>`
    is still read.
  - The lock is the category `Mailbot: Verrouillé`.
  - Setting a tag:
    - It GETs the message's `categories`.
    - It keeps the user's categories and the lock.
    - It drops any other tool tag, then PATCHes.
  - No master category is created, so there are no colors.
  - Listing by tag: `/me/messages` with
    `$filter=categories/any(c:c eq '<category>')` (quotes doubled),
    `$top=1000` and `@odata.nextLink` paging, one request per key,
    because Graph filters categories only on an exact value
    (O:308-328).
- **Folders and moves.**
  - `POST /me/messages/{id}/move` with
    `{"destinationId": <well-known name or folder id>}`. The id changes
    on every move, and the response carries the new one.
    `internetMessageId` is the stable key (`base.py:61`).
  - Destinations by well-known name: spam is `junkemail`, archive is
    `archive`, trash is `deleteditems`, and rescue goes to `inbox`.
  - Custom folders resolve a `A/B/C` path from `msgfolderroot`,
    matching `displayName` case-insensitively. Missing levels are
    created with `POST .../childFolders` (O:586-598).
  - There is no permanent delete.
- **Listing** (O:135-151).
  - `GET /me/mailFolders/{inbox|junkemail|sentitems}/messages` with
    `$filter=receivedDateTime ge <since>`,
    `$orderby=receivedDateTime desc`,
    `$select=id,isRead,internetMessageId` and `$top=1000`, paged until
    the limit.
  - The read state is per message.
  - The presence listing walks every folder, hidden ones included,
    drafts included ("too wide only keeps one more mail", O:164-204).
- **History** (O:206-241). Folders are walked from the root, skipping
  sentitems, drafts, deleteditems, outbox, junkemail,
  conversationhistory, syncissues and searchfolders. A bug: the walk
  still enters the subfolders of a skipped folder.
- **Fetch** (O:330-361).
  - The `$select` is subject, from, toRecipients, receivedDateTime,
    body, internetMessageHeaders, isRead, internetMessageId, categories
    and conversationId.
  - The header `Prefer: outlook.body-content-type="text"` makes Graph
    return a text body.
  - DMARC comes from the first `Authentication-Results` header.
  - The unsubscribe URL comes from `List-Unsubscribe`.
  - The thread is `conversationId`.
- **Read state.** `PATCH {"isRead": true|false}`.

## Approaches

Two choices had real alternatives. The user picked the first option of
each.

1. **HTTP and token code.**
   - **Picked:** the `outlook` crate copies the Gmail adapter's
     structure (`http.rs`, `error.rs`, `token.rs`) and adapts it. Graph
     errors differ in shape (`error.code`, `innerError`), Microsoft
     rotates refresh tokens, and Gmail stays untouched.
   - **Rejected:** extracting a shared HTTP and OAuth crate and moving
     Gmail onto it. It is cleaner in the long run, but it changes Gmail
     inside an Outlook pull request and doubles the review. It is filed
     as a backlog issue, to do when a third HTTP adapter appears.
   - **Dropped:** a Rust Graph SDK, judged too immature.
2. **How `inventory` walks the mailbox.**
   - **Picked:** one flat listing of `/me/messages`, which covers every
     folder, with `parentFolderId`. A folder map built once per call
     turns each `parentFolderId` into a `Location`. One paging loop
     yields all three completeness flags.
   - **Rejected:** Mailbot's per-folder walk. It needs one paged listing
     per folder, the limit applies per folder, and completeness has to
     be aggregated over all of them.

## Decisions

### Kept from Mailbot

- Authority `common`: personal and work accounts.
- `Mail.Send` is asked at connection but not required (decided in the
  brainstorming). Nothing sends yet. The accounts will be ready when
  compose arrives, without a reconnection.
- Categories `Mailbot: <key>` for tags and `Mailbot: Verrouillé` for the
  lock. The user's categories are kept on every write. No master
  categories, no colors.
- One listing per category with an exact `eq` filter.
- `internetMessageId` as the stable key. The id changes on a move.
- POST is retried on 429 only. GET and PATCH are retried on 429, 500,
  502, 503, 504 and network errors.
- The text body comes from `Prefer: outlook.body-content-type="text"`,
  so no HTML-to-text conversion is done in the adapter.
- Well-known folder names for moves: `inbox`, `archive`, `junkemail`,
  `deleteditems`.
- Custom folders matched case-insensitively from `msgfolderroot`,
  missing levels created (PR 2).
- The DMARC rule (`domain::dmarc::passed`, first header only; read more
  strictly since, see the Gmail spec).

### Changed from Mailbot

- **The account address** comes from `GET /me?$select=mail,userPrincipalName`:
  `mail` when it parses as an `EmailAddress`, else `userPrincipalName`.
  When neither parses, the connection fails with
  `Rejected { detail: "outlook_address_missing" }`, which ends as
  `ConnectOutcome::Failed`. Mailbot's `"compte outlook"` fallback is
  dropped: it is not an address (`EmailAddress::parse` needs an `@`),
  and it merged distinct accounts.
- **Credentials.**
  - Only the refresh token and the granted scopes are stored, as JSON
    `{"v":1,"refresh_token":…,"scope":…}` inside `ProviderCredentials`.
    They are encrypted by the existing `accounts.credentials` mechanism.
  - The access token lives in memory.
  - Microsoft returns a new refresh token on every refresh, and each
    one expires 90 days after it was issued. The adapter therefore
    writes the new refresh token back through a credentials sink (see
    Design, `ports`). An account stays connected as long as it syncs.
- **PKCE (`S256`)** on top of the client secret, as for Gmail.
- **Removal.** `revoke` forgets the cached tokens only. Microsoft has no
  endpoint to revoke one delegated grant: `revokeSignInSessions` would
  sign the user out everywhere. The README tells the user where to
  withdraw the app's consent: the account's privacy page for personal
  accounts, My Apps for work accounts.
- **Retry policy, aligned with Gmail.**
  - 3 attempts.
  - `Retry-After` in seconds or as an HTTP date, used when it is 30 s
    or less.
  - Beyond that, or once the attempts are exhausted,
    `Unavailable { retry_at }` lets the sync loop come back later.
  - Mailbot slept up to 60 s inside the call.
- **Typed error codes** (`outlook_*`) instead of French sentences.
- **Completeness flags** on every listing, instead of returning `None`
  from `list_present`.
- **Inventory.**
  - It leaves out drafts, the Outbox, the conversation history (Teams
    chats and Skype) and the sync-issue folders, subfolders included.
  - Mailbot's presence listing kept them, and its history walk entered
    their subfolders.
- **Read state.** It is `Some(isRead)` for every listed mail. It is
  never inferred from a mail's absence.
- **Immutable ids.** Every Graph request sends
  `Prefer: IdType="ImmutableId"`. Microsoft documents that an immutable
  id survives a move between folders of the same mailbox, and changes
  only on a move to an archive mailbox or an export and re-import.
  - The documentation does not say whether personal accounts support
    it.
  - It also describes `/move` as creating a copy.
  - So the design keeps the key-based fallback (`locate` with the key,
    the new id stored on a change, resume through the key) as the safety
    net.
  - Manual testing on `develop` checks whether a moved mail keeps its id
    on the test account. If it does, the fallback stays as insurance.

### Dropped or moved

- The legacy `Claude: <key>` prefix and `rename_legacy_labels`, as for
  Gmail: there is no Mailbot data to migrate.
- `can_send`, drafts, compose, send, attachments, the HTML view, inline
  images, inbox counts and web links: later issues, each adding its own
  trait. A backlog issue records that `can_send` must read the granted
  scopes stored in the credentials (`scope` contains `Mail.Send`).
- The `Mail.Send` reconnect hint: it belongs to compose.
- Graph `$batch` for `set_tag_many`. PR 2 keeps the trait's default,
  which loops over `set_tag`. A backlog issue covers the override: up
  to 20 requests per batch, each sub-response with its own status and
  429.

## Design

### `ports`

- **`locate`.**
  - Its signature becomes:

    ```rust
    async fn locate(
        &self,
        id: &ProviderMailId,
        key: Option<&MessageKey>,
    ) -> Result<Located, MailProviderError>;

    pub struct Located { pub id: ProviderMailId, pub location: Location }
    ```

  - `NotFound` means the provider has the mail neither under `id` nor
    under `key`.
  - Gmail ignores `key` and returns the same id.
  - The doc states that `Located.id` may differ from `id` (Outlook,
    IMAP), and that the caller then stores the new id.
- **`tagged`.**
  - Its signature becomes `tagged(&self, keys: &[TagKey])`.
  - `keys` are the live tag keys. The label check already ignores any
    carried key that is not live (`domain::label_check::box_tag`).
  - Gmail keeps listing its `Mailbot/*` labels and may ignore `keys`.
  - Outlook lists one category per key.
  - The doc of `Tagged` is unchanged.
- **The credentials sink.**
  - A new trait:

    ```rust
    #[async_trait]
    pub trait CredentialsSink: Send + Sync {
        async fn store(
            &self,
            account: AccountId,
            previous: &ProviderCredentials,
            new: &ProviderCredentials,
        ) -> Result<bool, RepositoryError>;
    }
    ```

  - `MailConnector::open` gains a parameter
    `sink: Arc<dyn CredentialsSink>`.
  - Gmail ignores it.
  - Outlook calls it after each refresh whose refresh token differs from
    the one it holds. A failure to store is logged as a code
    (`outlook_credentials_not_stored`) and does not fail the call. The
    old refresh token stays valid until its own expiry, so the next
    refresh retries the store.
- **`AccountRepository::rotate_credentials`**, with the signature
  `(id, previous: &ProviderCredentials, new: &ProviderCredentials)
  -> Result<bool, RepositoryError>`.
  - It is a compare-and-set. In one transaction, it decrypts the stored
    credentials. It writes `new`, encrypted, only when the stored value
    equals `previous` and the account is not being removed.
  - A reconnect mark (NULL), a removal, or a reconnection that stored a
    newer grant is never undone by a late refresh.
  - The sink's `store` takes `previous` and `new` too, and returns
    whether the write happened. `previous` is the last value known to be
    stored, not the last token held: after a failed store, the next
    refresh must still match what the database holds.
  - It writes no audit entry: this is token housekeeping, not a user
    action.
  - It returns whether a row was written.
- **The scope code.** `MailProviderError::Rejected { detail }` with the
  provider-neutral detail `"scope_missing"` replaces the Gmail-only
  `"gmail_scope_missing"` check in `application/src/accounts/finish_connect.rs:79`.
  Gmail's `exchange` returns the new code.

### `application` and `domain`

- **`domain::reconcile::located_step`** takes the `Located`. When
  `Located.id` differs from the stored provider id, the update carries
  `provider_id: Some(new)`. This happens even when the location did not
  change: a mail moved out and back has a new id.
- **`sync::reconcile`** passes `row.stored.message_key` to `locate`.
- **An id that belongs to another row.** When `locate` answers with a new
  id that another stored mail of the account already holds, the row's own
  mail is gone. This happens when the inbox copy of a mail sent to
  oneself is deleted: the key then finds the Sent copy. `reconcile`,
  `locks` and `resume` share one helper that turns it into `NotFound`.
- **Rows matched by key alone.** Both copies of a mail sent to oneself
  carry the same key, so a key names no single mail. Where a listing is
  matched to the stored rows (`match_listed`, the full inventory):
  - A listed entry serves one row, and never one whose id another row
    holds. A row takes the first such entry that is left.
  - The inventory prefers an entry on the row's side of Sent: an inbox
    row takes the Sent copy only when no other is left, as `locate`
    does.
  - A cut inventory gives no new id: the row's own mail may be past the
    cut.
  - In a pass, the stored id is looked up first, without the key. A live
    id wins and gives the mail's place; `NotFound` lets the row take the
    listed id; any other failure leaves the row for the next pass. These
    lookups run in a full pass too and are not capped: a row left out
    would see its mail indexed as a new one.
- **`sync::locks`** passes the stored key (`LockState` gains
  `message_key`). When the mail is found under a new id that the lock
  listing contains, the lock is still on and the row is left alone;
  otherwise the unlock is taken. The id update is left to the
  reconciliation.
  With immutable ids this case should not occur in practice.
- **`sync::resume`** (`ResumePendingAction`). When `fetch` answers
  `NotFound` and the row has a message key, it calls `locate` once:
  - If `locate` finds the mail, it fetches again under `Located.id` and
    goes on with that id. The new id is recorded with the result.
  - If not, the row fails as today (`pending_not_found`).
  - `PendingMail` gains `message_key: Option<MessageKey>`, read by the
    query that loads pending rows.
- **`label_check`** loads the live tags before calling `tagged`, and
  passes their keys.
- **`open` callers** (`sync/account.rs:560`, `history/pass.rs:127` and
  any other found by the compiler) pass a sink built from
  `deps.accounts`.
- **The fakes** in `application/src/testing.rs`, `app/src/sync.rs` and
  `app/src/loops_e2e.rs` follow the new signatures. The fake provider
  can be told to return a different id from `locate`, so the new
  branches are reachable in tests.

### `adapters/outlook` (package `outlook`)

The files mirror Gmail's: `lib.rs`, `config.rs`, `credentials.rs`,
`error.rs`, `http.rs`, `token.rs`, `oauth.rs`, `provider.rs`,
`folders.rs`, `categories.rs`, `message.rs`, `README.md`, and `tests/`
with wiremock and invented JSON fixtures.

- **`OutlookConfig`** holds:
  - `client_id`, `client_secret: Secret`, `redirect_uri`;
  - `authorize_url`, `token_url` and `api_base`, overridable in tests,
    with these defaults:
    - `https://login.microsoftonline.com/common/oauth2/v2.0/authorize`;
    - `https://login.microsoftonline.com/common/oauth2/v2.0/token`;
    - `https://graph.microsoft.com/v1.0/`;
  - `timeout` (30 s) and `retry_delay` (1 s);
  - `REDIRECT_PATH = "/oauth/microsoft/callback"`.
- **`OutlookConnector`** implements `MailConnector` and
  `OAuthConnector`.
- **`OutlookProvider`** implements `MailProvider`.
- **Ids in URLs.** A mail id is percent-encoded as one path segment.
  Graph ids are base64url-like and may contain `=`, `-` and `_`. An
  empty id is refused before any call.

### OAuth

- **`authorize_url`** sends `client_id`, `response_type=code`,
  `redirect_uri`, `response_mode=query`, `state`, `code_challenge` and
  `code_challenge_method=S256`, plus
  `scope=offline_access User.Read Mail.ReadWrite Mail.Send`. It sends
  no `prompt`: Microsoft shows consent when the grant changes.
- **`exchange`** POSTs the code, the verifier, the redirect URI and the
  secret to the token URL, then checks the result:
  - The granted `scope` must contain `Mail.ReadWrite`, else
    `Rejected { "scope_missing" }`. `Mail.Send` is optional.
  - A missing `refresh_token` gives
    `Rejected { "outlook_no_refresh_token" }`.
  - The address comes from `GET me?$select=mail,userPrincipalName`, as
    described under Changed.
  - The code is never retried.
- **Token errors.**
  - `invalid_grant` gives `Reconnect { "outlook_invalid_grant" }`.
  - `invalid_client` or `unauthorized_client` gives
    `Failed { "outlook_oauth_client_rejected" }`.
  - A consent withdrawn since gives `invalid_grant`, which is the same
    path.
- **The callback route.**
  - `http` adds `MICROSOFT_CALLBACK_PATH = "/oauth/microsoft/callback"`
    and a handler that calls
    `finish_connect.execute(ProviderKind::Outlook, params)`.
  - The outcome mapping is the same as for Google:
    - `access_denied` gives `Denied`.
    - `scope_missing` gives `ScopeMissing`.
    - `consent_required` or `interaction_required` from Microsoft give
      `Denied`.
  - `app` tests that `outlook::REDIRECT_PATH` equals the mounted path,
    like the Google test.

### Graph mapping rules

- **`list(scope, since, limit)`.** Sent items carry a
  `receivedDateTime` set by Exchange at send time, so the same filter
  serves `Sent`.
  - `GET me/mailFolders/{inbox|junkemail|sentitems}/messages` with
    `$filter=receivedDateTime ge <since, UTC Z>`,
    `$orderby=receivedDateTime desc`,
    `$select=id,isRead,internetMessageId` and `$top=min(limit,1000)`.
  - It follows `@odata.nextLink` until `limit`. `complete` is true when
    every item was read: exactly `limit` items with no next link is
    complete.
  - Each item is `Listed { id, key: internetMessageId, is_read: Some(isRead) }`.
  - `limit == 0` sends nothing and reports a cut, as Gmail does.
- **`fetch(id)`.**
  - `GET me/messages/{id}` with the Mailbot `$select` plus
    `parentFolderId`, and the `Prefer` text header.
  - `MailMeta` is filled as follows:
    - `thread` is `conversationId`.
    - `received_at` comes from `receivedDateTime` through
      `domain::received`, with the same first-seen fallback as Gmail.
    - `sender` and `sender_name` come from `from.emailAddress`.
    - `recipients` come from `toRecipients`, and unparsable addresses
      are dropped.
    - `is_read` is `Some(isRead)`.
    - `locked` is whether the lock category is present.
    - `location` comes from the folder map (below).
  - `tag` is the first category that is a tool tag. A case-insensitive
    match on the `Mailbot:` prefix (followed by a space) is the
    adapter's call, documented.
  - `message_key` is `internetMessageId`.
  - `dmarc_passed` comes from the first `Authentication-Results` value
    of `internetMessageHeaders`. A mail without headers, such as one
    the user sent, does not pass.
  - `has_unsubscribe` is whether a `List-Unsubscribe` header exists.
- **`locate(id, key)`.**
  - `GET me/messages/{id}?$select=id,parentFolderId` gives
    `Located { id, location }`.
  - On 404 with a key, it calls
    `GET me/messages?$filter=internetMessageId eq '<key, quotes doubled>'&$select=id,parentFolderId,isDraft`.
    - Drafts and mails in excluded folders are dropped from the
      candidates.
    - A mail sent to oneself exists twice with the same key, once in
      Sent and once in the inbox. With several candidates left, the
      ones outside Sent are preferred.
    - Exactly one candidate gives `Located` with its id.
    - Still several gives
      `Failed { "outlook_key_ambiguous" }`. The callers count it as a
      failed locate and change nothing, so it is never marked gone.
    - None gives `NotFound`.
  - If Graph refuses the filter (400), the answer is
    `Failed { "outlook_key_filter_refused" }`, never `NotFound`.
  - On 404 without a key, the answer is `NotFound`.
- **The folder map** is built once per `inventory`, and on demand for
  `fetch` and `locate`, cached for the provider's life and reloaded
  once when a `parentFolderId` is unknown.
  - The well-known ids come from `GET me/mailFolders/{name}?$select=id`
    for `inbox`, `archive`, `junkemail`, `deleteditems`, `sentitems`,
    `drafts`, `outbox`, `conversationhistory` and `syncissues`. A
    well-known folder that does not exist (404) is left out.
  - The tree comes from `msgfolderroot` through
    `childFolders?includeHiddenFolders=true&$select=id,displayName,childFolderCount&$top=100`,
    paged, to a depth of 10.
  - Each folder is mapped to a `Location`:
    - `inbox` gives `Inbox`, `archive` gives `Archive`, `junkemail`
      gives `Junk`, `deleteditems` gives `Trash`, and `sentitems`
      gives `Sent`.
    - A subfolder of `junkemail`, `deleteditems` or `sentitems` takes
      its parent's location.
    - Any other folder, subfolders of `inbox` and `archive` included,
      gives `Folder(path)`. The path is the `displayName`s from the
      root, joined with `/`.
    - `FolderPath` splits on `/`. A `/` inside a `displayName` is
      replaced by `∕` (U+2215) in the path, so a folder named
      `2025/2026` stays usable.
    - A folder below depth 10, or created since the map was read, is
      unknown. After one reload, `fetch` and `locate` answer
      `Rejected { "outlook_folder_unknown" }`. The id is remembered, so
      it triggers no other reload for the provider's life.
    - `fetch` and `locate` by id answer `NotFound` for a mail in an
      excluded folder.
    - The excluded folders (`drafts`, `outbox`, `conversationhistory`,
      `syncissues`) and their subtrees are marked excluded.
- **`inventory(limit)`.**
  - `GET me/messages?$select=id,isRead,internetMessageId,parentFolderId,isDraft&$top=1000`,
    paged to `limit`. Entries are deduplicated by id, here and in
    `list`: Graph pages by offset, so a mail arriving during the listing
    shows up twice. It sends no `$filter` and no `$orderby`, to avoid
    Graph's refusals of costly filters on large mailboxes.
  - Drafts and mails in an excluded folder are dropped as read.
  - `limit` counts the items read, dropped ones included, so a
    listing is always bounded.
  - Two mails may share a key (a mail sent to oneself). Both are
    inventoried with their own id and location. The matching handles
    the shared key (see "Rows matched by key alone").
  - A mail whose `parentFolderId` is still unknown after one reload
    gets `location: None`, which says "unknown" for that mail alone:
    `complete.locations` stays true, or one such mail would freeze the
    place of every stored mail. The resync keeps its stored place and
    does not mark it gone; the history does not store it. One warning,
    `outlook_inventory_folder_unknown`, gives their number.
  - `present`, `locations` and `read` are all true only when the
    listing was not cut.
  - Each mail is an `Inventoried` with `provider_id`, `key` set to
    `internetMessageId`, `location` and `is_read: Some(isRead)`.
- **`tagged(keys)`.**
  - For each key, it lists
    `GET me/messages?$filter=categories/any(c:c eq 'Mailbot: <key>')&$select=id&$top=1000`
    and fills the key's set as pages arrive.
  - The cap is `LISTING_LIMIT = 1_000_000` ids, all keys together, as
    for Gmail. A cut sets `complete: false` and logs one warning,
    `outlook_category_listing_cut`, without mail ids.
  - Drafts may appear. They are harmless: no stored mail is a draft.
- **`locked_ids()`** uses the same listing on the lock category.
- **`folders()`** returns the folder map's `Folder` paths, sorted
  case-insensitively.
- **Writes, PR 2.**
  - **`move_to(id, from, to)`.**
    - It sends `POST me/messages/{id}/move` with `destinationId` set to
      the well-known name, or to the folder id resolved, and created
      level by level, from the `FolderPath`.
    - It returns the new id from the response.
    - When `to` already names the current location, nothing is sent
      and the id is returned. The current location comes from `from`;
      the adapter does not read the mail first.
    - A path is resolved as `folders()` lists it: names trimmed, `∕`
      for a `/`, case ignored; of several folders sharing a path, the
      first listed.
    - It is refused, `Rejected { "outlook_folder_reserved" }`, unless
      the final folder is `Folder(path)`: the inbox, archive, junk,
      deleted items and sent folders, the subfolders of the last three
      and the excluded folders would be read back as something else.
      `Inbox/New` is allowed. Nothing is created under an excluded
      folder, junk, trash or sent.
    - More than 10 levels gives
      `Rejected { "outlook_folder_too_deep" }`.
    - A parent gone while a level is created gives
      `Rejected { "outlook_folder_unknown" }`.
    - When the move to a folder answers that the destination is missing
      (404 `ErrorFolderNotFound` or `ErrorToFolderNotFound`, 400
      `ErrorInvalidIdMalformed`), nothing was moved: the folder map is
      reloaded, the path resolved again, and the move sent once more. A
      second such answer is `Rejected`. A well-known destination has no
      map to reload.
  - **`set_tag(id, tag)`.**
    - It GETs `categories`.
    - It keeps every category that is not a tool tag; the lock and the
      user's categories stay.
    - It adds `Mailbot: <key>` when `tag` is `Some`.
    - It PATCHes only when the list changed.
    - The PATCH replaces the whole list, so it is never replayed as it
      is: after a transient failure the categories are read again, then
      written, within the same 3 attempts and waits.
  - **`set_locked`** works the same way with the lock category.
  - **`set_read`** sends `PATCH {"isRead": …}`.
  - **`set_tag_many`** keeps the trait's default.
  - Folder creation (`POST me/mailFolders/{parent}/childFolders`) is a
    POST, so it is retried on 429 only. On a 409 (the folder already
    exists), the adapter reloads the folder map and looks the name up
    again.

### Errors and retries

- **Graph error body.** It is `{"error":{"code":…,"message":…}}`. The
  message is never logged or returned, because it may quote mail data.
  Only the status and the code are used.
- **Status mapping.**
  - 401 refreshes the token once and retries. A second 401 gives
    `Reconnect { "outlook_unauthorized" }`.
  - 403 on `me` (exchange and profile) or with
    `Authorization_RequestDenied` gives
    `Reconnect { "outlook_insufficient_scope" }`.
  - `ErrorAccessDenied` on one message or folder gives
    `Rejected { "outlook_http_403_ErrorAccessDenied" }`. A denial on
    one item must not clear the account's credentials.
  - 404, or `ErrorItemNotFound`, gives `NotFound`. A 404 with
    `ErrorFolderNotFound` or `ErrorToFolderNotFound` (what Graph answers
    to a move whose destination is gone) gives `Rejected`, as the 400
    `ErrorInvalidIdMalformed` of a malformed folder id does: a missing
    destination must not read as a missing mail.
  - 429 is transient (`outlook_throttled`). So are 500, 502, 503 and
    504 (`outlook_http_<code>`).
  - Any other 5xx gives `Unavailable`, not retried.
  - Any other 4xx gives `Rejected { "outlook_http_<code>[_<code-name>]" }`.
    The code name is kept only when it is a plain identifier.
  - A transport error is transient (`outlook_unreachable`).
  - An unreadable 2xx body gives `Failed { "outlook_response_unreadable" }`.
  - A `MailboxNotEnabledForRESTAPI` or `MailboxNotSupported` error
    gives `Rejected { "outlook_mailbox_unsupported" }` at connection
    and during use. This covers an on-premises Exchange or an inactive
    mailbox.
- **Retry.**
  - There are 3 attempts.
  - Only idempotent requests are retried: GET and PATCH on transient
    errors, and POST on 429 only.
  - The wait is `Retry-After` when it is 30 s or less, else
    `retry_delay * 2^(attempt-1)`.
  - A `Retry-After` over 30 s, or exhausted attempts, gives
    `Unavailable { retry_at }`.
- **Token cache.**
  - It lives on the connector, with one async-mutex slot per account.
  - A slot holds the access token and its expiry, the current refresh
    token, the credentials last known to be stored, and its lineage: the
    SHA-256 of every refresh token it was opened with or rotated to.
  - The refresh margin is 60 s.
  - A refresh that returns a new refresh token replaces it in the slot,
    then calls the sink with the last stored credentials and the new
    ones.
  - **Lineage.** `open` compares the refresh token it is given with the
    slot.
    - If its hash is in the lineage, the slot is kept. This covers a
      failed store, and a pass that read the database just before
      another one rotated the token. When the last store did not
      succeed, the credentials given become the last stored ones.
    - If its hash belongs to a grant that a reconnection already
      replaced in this slot, the slot is kept too: the pass read the
      database before the reconnection. The slot remembers the hashes of
      the grants it replaced for this.
    - That second rule holds only while the last store succeeded. After a
      restart the slot cannot know which of two grants is the older: a
      late pass can put the old one back. Its next rotation is then
      refused by the database, and from there the credentials given win:
      the slot is reset from them.
    - A refresh that ends in `Reconnect` empties the slot: the grant is
      dead at Microsoft and will never rotate. The next `open` starts from
      what the database holds, whatever it is. Until then, a provider
      still open gets `Reconnect` without another token request. Any other
      refresh error keeps the slot.
    - Any other value means the database is newer: the user
      reconnected. The slot is reset from it.
  - A sync pass and a history pass may hold providers of the same
    account at once. They share the connector's slot, so only one
    refresh runs at a time.

### Paging

- An `@odata.nextLink` is followed only when its scheme, host and port
  are those of `api_base`; otherwise the call fails with
  `Failed { "outlook_next_link_refused" }` and the bearer token is not
  sent. A next link equal to the page just read is
  `outlook_response_unreadable`.
- A mail deleted during a paged listing can hide another one from it.
  The inventory may then mark that mail gone by mistake; the next
  listing that shows it clears the mark, and `PRUNE_DELAY` keeps the row
  until then.

### Invariants

- No permanent deletion. The adapter never sends a `DELETE` on a
  message or a folder. Tests mount every DELETE route with `expect(0)`.
- Mail content never reaches logs or error details. Error details are
  codes.
- No secret in `Debug` or logs: the client secret, the refresh token
  and the access token. The bearer header is marked sensitive.
- The adapter decides nothing. It only does what the port asks.

### `app` and configuration

- **`MS_CLIENT_ID`.** Blank or unset disables Outlook.
- **`MS_CLIENT_SECRET`** is required when `MS_CLIENT_ID` is set. Its
  value must be visible ASCII, and it is wrapped in `Secret`. No error
  ever quotes it.
- **`BASE_URL`** is required when either `GOOGLE_CLIENT_ID` or
  `MS_CLIENT_ID` is set. Its error is reported once.
- The redirect URI is `BASE_URL` followed by `/oauth/microsoft/callback`.
- Both variables are added to `KNOWN_VARIABLES`, to the README's
  Configuration table and to `.env.example`. There is no tenant
  variable: the tenant is `common`, as in Mailbot.
- `main.rs` registers `ProviderKind::Outlook` in `MailConnectors` with
  the connector and its OAuth entry, as for Gmail. The startup log adds
  `outlook = <bool>`.
- `app` wires nothing for the `CredentialsSink`: `application` builds it
  from `deps.accounts`.

### Documentation

- **`README.md`.**
  - The Configuration table gets the two variables, and the `BASE_URL`
    row is updated.
  - A new section, "Connect Outlook", covers the Microsoft Entra app
    registration:
    - the supported account types;
    - a Web redirect URI;
    - the client secret, and its expiry;
    - the delegated permissions;
    - how to withdraw consent.
  - The Accounts section gets the Microsoft callback.
  - The sync notes say what Outlook does where Gmail is named:
    - listing cut;
    - label listing per key;
    - `set_tag_many`, which uses the default loop;
    - the reception date.
- **`server/crates/adapters/outlook/README.md`** follows the Gmail
  adapter's README.
- **`.env.example`** gets the two variables, commented.
- **`api/openapi.json`** does not change. `ProviderDto` already has
  `outlook`, and the callback is outside the contract.

## Tests

No test reaches Microsoft. Every test runs against a wiremock server
with invented JSON fixtures, `example.com` addresses and made-up ids.

- **Retry.** These are Mailbot's four cases, adapted:
  - POST 429 with `Retry-After: 1`, then 201, succeeds in 2 calls.
  - POST 503 fails in 1 call.
  - A POST transport error fails in 1 call.
  - GET 503, then a transport error, then 200, succeeds in 3 calls.
  - New cases:
    - `Retry-After` as an HTTP date;
    - a `Retry-After` over 30 s gives `Unavailable` with `retry_at`;
    - attempts exhausted;
    - PATCH retried on 503.
- **OAuth.**
  - The authorize URL carries every parameter.
  - `exchange` succeeds with `mail`.
  - `mail` null falls back to `userPrincipalName`.
  - With neither address, the result is `outlook_address_missing`.
  - Without `Mail.ReadWrite`, the result is `scope_missing`.
  - Without `Mail.Send`, the connection succeeds.
  - A missing refresh token is refused.
  - `invalid_grant` gives `Reconnect`.
- **Rotation.**
  - A refresh that returns a new refresh token calls the sink once with
    it, and the next refresh uses it.
  - The same token returned does not call the sink.
  - A sink failure does not fail the call.
  - `rotate_credentials` leaves NULL credentials, a removing account
    and credentials that differ from `previous` untouched.
  - `open` with a token of the slot's lineage keeps the slot; `open`
    with an unrelated token resets it.
  - After a failed store, the next rotation passes the last stored
    credentials as `previous`.
- **`list`.**
  - It pages through a next link.
  - The limit cuts the listing and sets `complete = false`.
  - `is_read` and `key` are filled.
  - `limit == 0` sends nothing.
- **`fetch`.**
  - It maps the fields.
  - DMARC uses the first header only.
  - A mail without headers does not pass.
  - The location comes from `parentFolderId`.
  - The lock and tag categories are read, and user categories ignored.
- **`locate`.**
  - Every request carries `Prefer: IdType="ImmutableId"`.
  - Found by id.
  - A key matching a Sent copy and an inbox copy gives the inbox one.
  - A key matching two inbox copies gives `outlook_key_ambiguous`.
  - A 404 with a key is found under a new id.
  - A 404 with a key matching only a draft gives `NotFound`.
  - A 400 on the key filter gives `Failed`, not `NotFound`.
  - A 404 without a key gives `NotFound`.
- **The folder map.**
  - Each well-known folder maps to its location.
  - Subfolders of Junk, Trash and Sent take the parent's location.
  - A subfolder of the inbox gives `Folder`.
  - Excluded subtrees are excluded.
  - A missing `archive` (404) is skipped.
  - A `/` in a name becomes `∕`.
  - An unknown parent triggers one reload.
- **`inventory`.**
  - All flags are true on a full listing.
  - All flags are false on a cut.
  - Excluded folders are dropped.
  - An unknown parent gives `location: None`; all flags stay true.
  - Drafts are dropped and still count toward `limit`.
- **`tagged` and `locked_ids`.**
  - Two keys give two sets.
  - A mail under two keys is in both.
  - The cap gives `complete: false`, the partial sets and one warning.
  - Quotes in a key are doubled.
- **Errors.**
  - `ErrorAccessDenied` on a message gives `Rejected`, not
    `Reconnect`.
  - A 403 on `me` gives `Reconnect`.
- **Application.**
  - `located_step` with a new id.
  - Reconciliation stores the new id.
  - Resume finds a pending mail under a new id through its key.
  - Resume without a key still fails.
  - `FinishConnect` maps `scope_missing`.
  - The label check passes the live keys to `tagged`.
- **Writes, PR 2.**
  - `move_to` returns the new id and uses well-known names.
  - A folder path is created level by level.
  - A 409 on creation triggers a reload.
  - `set_tag` keeps the user's categories and the lock, and replaces
    another tool tag.
  - `set_tag(None)` removes the tag.
  - No PATCH is sent when nothing changes.
  - `set_read`.
  - DELETE is never called.
- **Config.**
  - Outlook is disabled without an id.
  - The secret is required.
  - `BASE_URL` is required with `MS_CLIENT_ID` alone.
  - The secret never appears in errors or `Debug`.
  - The redirect path matches the mounted route.

## Non-goals

- Compose, send, drafts, `can_send`, attachments and the HTML view.
- Push notifications or delta queries. The sync polls, as for Gmail.
- Shared mailboxes and a single-tenant authority.
- Migrating Mailbot's `Claude:` categories.
- Graph `$batch`.

## Left to the builder

- The exact split of modules inside the crate, and whether `folders.rs`
  holds the map's cache.
- Whether the fake provider's "new id on locate" is a builder option or
  a per-id table.
- Log levels, as long as codes follow the `outlook_*` pattern and carry
  no mail data or ids.
- The wording of the README sections.
