# Index sent mail

Issue #30, part of phase 4 (#4). Each sync pass also reads the account's
Sent folder and stores the mails it does not know yet, without Claude,
rules or a decision.

Branch `feat/index-sent-threads`. Closes #30.

## Intent

Mailbot indexes the Sent folder on every sync (`index_sent`,
`app/worker.py:762`). Sent mails feed three features:

- known senders: an address the user wrote to is known, so a mail from
  it that passed DMARC is spared junk;
- "to reply": an incoming mail followed by a later sent mail in the
  same thread is answered;
- "waiting for reply": a sent mail that is the last of its thread after
  `FOLLOWUP_DAYS`.

The rewrite already has the known-sender clause that reads sent mail
(`IS_KNOWN`, `adapters/sqlite/src/senders.rs:108`), but no pass stores
sent mail, so the clause never matches. "To reply" and "waiting for
reply" are issue #39: they need the sent mails this branch stores.

## Goals

- Every sync pass lists the Sent folder over the inbox's window and
  stores its unknown mails, `INDEX_PER_CYCLE` at most, with its own
  `sync_state` row, like the inbox and junk folders.
- A sent mail is stored with `source = 'sent'`, read, its thread id,
  recipients, subject and body, and no category, classification or
  action.
- The known-sender clause "the user wrote to this address" works.
- Sent mails never reach Claude, rules or a decision, the label check
  included.

## Non-goals

- "To reply", "waiting for reply", the conversation view, mute and
  snooze: #39 and #42.
- Storing `Cc`, `Bcc`, `In-Reply-To` or `References`.
- Thread reconstruction from headers for IMAP (Proton Mail Bridge): the
  IMAP adapter's work (#28), when it needs it.
- Any API, SSE or client change.

## Anti-goals

- A sent mail sent to Claude, given a category or an action, or counted
  "unclassified" by the label check.
- A sent listing failure that loses the inbox or junk work of the same
  pass.
- A disconnected account whose Sent listing error is swallowed, so the
  account is never marked to reconnect.
- A mail the user sent to themself stored unclassified when the inbox
  pass would have classified it.

## Mailbot's behavior (reference)

From `legacy-reader`:

- `index_sent` (`app/worker.py:762-800`) runs after the inbox and junk
  folders, on every sync, full ones included. It ignores the `full`
  flag.
- Window: `index_days("inbox")`, the larger of `INDEX_DAYS` and the
  inbox's classification window. Once `sync_state` `sent` covers it,
  the listing is incremental (2 days, 500 mails); before, the whole
  window (20,000 mails).
- A listing error is logged and swallowed: nothing is marked, the next
  cycle retries.
- Dedup on `provider_id` (`known_ids`), then `INSERT OR IGNORE`.
- `index_per_cycle` (200) mails per cycle; more set the backlog flag.
  The window is marked covered only when nothing is left and nothing
  failed.
- Each mail is fetched one by one; a fetch error is counted and
  skipped.
- Stored: `source` and `folder` `sent`, `is_read = 1`, thread id,
  message key, sender, recipients (the `To` header only), subject, body
  (truncated), `authenticated`. No category, no rule, no audit entry.
  The body is full-text indexed.
- Gmail: `in:sent after:<epoch>`, spam and trash excluded. A mail sent
  to oneself carries `INBOX` and `SENT` with one id: the inbox pass
  stores it first, the sent pass sees it known.
- Reconcile never touches sent rows (they are not in its folders).
  Prune of gone mails covers them: a sent mail deleted from the mailbox
  is deleted locally.
- Known senders (`db.py:2257`): an address is known when a row with
  `folder = 'sent'` has it among its recipients (exact address, case
  ignored, all accounts). Pinned by `tests/test_known_senders.py:50-55`.
- Sent mails are excluded from the rules, the history backfill, the
  dashboard counters and the default list.
- `backfill_threads` (`app/worker.py:802-819`) fills, once per account,
  the `thread_id` of rows stored before that column existed, from a
  listing of the whole mailbox.
- No Mailbot test covers `index_sent` or `backfill_threads`.

## Approaches

1. **A third folder in the same loop.** `SyncFolder::Sent` is listed
   with the inbox and junk, then indexed with them, outside the
   reconciliation. The least code. But a Sent listing error, or a cut,
   ends the pass before the inbox is indexed.
2. **A phase of its own, after the inbox and junk are indexed**
   (chosen). `SyncFolder::Sent` exists for `sync_state` and the window;
   the Sent folder is listed and indexed at the end of the pass, as
   Mailbot does. A Sent failure costs nothing already done.
3. A task outside `SyncAccount`. Dropped: it would take the account
   lock, the provider and the stop signal again.

The store path is its own use case, `IndexSentMail`, rather than a flag
in `ProcessMail`: it reads no tags, mode or language, asks nobody and
decides nothing.

## Decisions

### Kept from Mailbot

- The Sent folder is read after the inbox and junk folders, on every
  pass, full ones included.
- Window: the inbox's (`SyncPolicy::window(Inbox)`), incremental once
  covered, with the same limits.
- `INDEX_PER_CYCLE` mails per pass, backlog flag, window marked covered
  only after a clean pass.
- Stored read, with thread id, message key, sender, `To` recipients,
  subject and body; full-text indexed; no category, action or audit
  entry.
- A fetch error is counted and skipped.
- Reconcile never touches a sent row; the inventory of a full resync
  marks a sent mail gone from the mailbox, and prune deletes it locally.
- A mail sent to oneself is the inbox pass's: classified there.
- The address match of the known-sender clause (exact, case ignored,
  every account but one being removed).

### Changed from Mailbot

- A Sent listing error of kind `Reconnect` or `Unavailable` ends the
  pass like any listing error: the account is marked to reconnect or
  unavailable. The rest of the pass is already done. Mailbot swallowed
  every error. Any other error (`NotFound`, `Other`, for example a
  mailbox without a Sent folder) is logged and swallowed, as in
  Mailbot: a permanent error must not mark the account unavailable for
  good.
- The Sent phase runs last, after the inventory and the lock mirror, so
  that a Sent failure can only cost the Sent phase. Mailbot ran it
  before its spam purge.
- `IndexSentMail` skips a fetched mail whose location is `Inbox` or
  `Junk`: the folder passes store it. Mailbot relied on the order of
  the passes only; here a cut inbox pass ends before the Sent phase, but
  the guard keeps the rule independent of the order.
- The known-sender clause reads `source = 'sent'` instead of the
  location. A sent mail Gmail files under a user label
  (`Location::Folder`) or that went to trash still says the user wrote
  to the address. Mailbot matched `folder = 'sent'`.
- The label check skips `source = 'sent'` rows explicitly. Mailbot's
  equivalent passes never read them.

### Dropped

- `backfill_threads`: the rewrite stores `thread_id` from the first
  insert (Gmail's `threadId`, `adapters/gmail/src/message.rs`), so no
  row lacks one. The test database has none. Outlook's
  `conversationId` will be stored the same way (#27). IMAP has no
  native thread id; building threads from headers is left to #28.
- The `reconciled` event with the count of indexed sent mails: the pass
  report carries the counts (see Design).

## Design

### `domain`

- `SyncFolder` gains `Sent`. `SyncFolder::all()` stays the listing
  folders of the first phase, Inbox then Junk; rename it if the builder
  finds a clearer name (for example `listed_first`), keeping one place
  that says which folders reconcile.
- `SyncFolder::Sent.location()` is `Location::Sent` (the `sync_state`
  key `sent`, already allowed by the table's CHECK).
- `SyncPolicy::window(Sent)` is `window(Inbox)`.
  `SyncPolicy::ask_window(Sent)` is zero: no sent mail is asked about.
- Every exhaustive `match` on `SyncFolder` handles `Sent`
  (`application/src/sync/reconcile.rs` `seen_of`, never reached with
  `Sent`, says so).

### `ports`

- `NewMail.source`: the doc says Inbox, Junk or Sent.
- `MailProvider::inventory`: the doc says the Sent folder is part of
  "every message id of the mailbox", since stored sent mails absent
  from a complete inventory are pruned.
- `ListScope::Sent` exists already; no change.

### `sqlite`: migration `0021_mails_source_sent`

- Rebuild `mails` so that `source` accepts `'sent'`:
  `CHECK (source IN ('inbox', 'junk', 'sent'))`. Same columns, same
  order, same constraints otherwise, data copied as is.
- Recreate every index on `mails` and the three FTS triggers
  (`mails_fts_insert`, `mails_fts_delete`, `mails_fts_update`). The FTS
  table's content and rowids are unchanged: `mails.id` is copied.
- `Store::open` already turns foreign keys off around the migrations
  and runs `PRAGMA foreign_key_check` after (`store.rs:111-133`), as for
  `0008_accounts`.
- `IS_KNOWN`: the sent clause matches `m.source = 'sent'`. A partial
  index, `mails_sent ON mails (source) WHERE source = 'sent'`, lets
  SQLite search that clause instead of scanning `mails`; the rebuild
  creates it with the others.
- `label_rows`: adds `AND source <> 'sent'`.

### `application`

#### `IndexSentMail`

`application/src/mails/index_sent.rs`.

```rust
pub struct SentMailToIndex {
    pub account: AccountId,
    pub provider: Arc<dyn MailProvider>,
    pub id: ProviderMailId,
}

pub enum Indexed {
    Stored(MailId),
    AlreadyKnown,
    /// The fetched mail is in the inbox or junk: their pass stores it.
    NotSent,
    AccountGone,
}

pub async fn execute(&self, mail: SentMailToIndex) -> Result<Indexed, ProcessError>;
```

1. `mails.exists`: `AlreadyKnown`.
2. `provider.fetch`. A provider error is returned as for `ProcessMail`
   (`ProcessError::Provider`), so the batch's handling of `Reconnect`,
   `Unavailable`, `Gone` and `NotFound` is the same.
3. `meta.location` `Inbox` or `Junk`: `NotSent`, nothing stored.
4. Insert a `NewMail`: `source: Location::Sent`, `meta` as fetched
   (sender, `dmarc_passed`, `locked`, thread, recipients, subject) with
   `is_read: Some(true)`, `message_key` as fetched, the fetched `tag`
   ignored (no category is adopted), the location as fetched (`Sent`, or `Folder`
   or `Archive` for a labelled or archived sent mail), body cut to
   `BODY_MAX_CHARS`, `category`, `classification`, `usage`, `action`,
   `action_status` `None`, `ai_outcome: AiOutcome::NotAsked`,
   `classified_at` and `ai_tried_at` `None`, no audit entry.

#### `SyncAccount`

- Last in `run`, after the inventory and the lock mirror, when the
  pass has not ended and is not cut: list the Sent folder, then index
  it. The label check of a full run still comes after `run`, as today.
- Listing: `list_folder(Sent)`'s window, limits and cut rules. On a
  listing error, `Reconnect` and `Unavailable` end the pass through
  `ended_by` as for the other folders; any other error is logged
  (`warn!`, code `sync_sent_listing_failed`, account id, no mail data)
  and the Sent phase stops, `sync_state` untouched, the pass going on
  to its end.
- The Sent listing is not passed to `Reconcile`.
- Indexing reuses `index_folder` and its `sync_state`, backlog and
  retry rules. Its batch calls `IndexSentMail` instead of
  `ProcessMail`, with the same concurrency and the same outcome
  mapping. `Stored` counts in a new `PassReport.sent` field, not in
  `processed`: `processed` is the resync report's `new` mails
  (`ResyncCounts.new`) and the pass's "new mails" figure, which stay
  about received mail. `NotSent` and `AlreadyKnown` count in nothing; a
  fetch failure counts in `failed`, as for the other folders. The
  classifier pause does not defer it (zero ask window).
- A Sent backlog sets `pass.report.backlog` as for the other folders,
  so the backlog loop drains it quickly, as Mailbot's flag did. Until
  it is drained, a full run's label check waits (`label_check_due`):
  accepted, it only happens while the first window is indexed.
- A full listing (full resync, inventory phase) lists Sent over the
  same window as the other folders. The listing mode is fixed before
  the inventory moves the phase on (`Pass.lists_full`), so a full pass
  lists Sent over the full window.
- A stop raised during the Sent phase cuts the pass like any stop, so
  `finish` does not record the pass (`last_sync_at` unchanged).
  Accepted: the mails are stored and the next pass records.
- A Sent listing cut, an error or a stop follows `list_folder`'s
  existing rules.

### `app`, `http`, client

No change. No new setting: the Sent folder uses `INDEX_DAYS`,
`BACKFILL_DAYS` and `INDEX_PER_CYCLE`.

## Tests

Expected behavior from Mailbot and this spec.

- `domain`: `window(Sent) == window(Inbox)`, `ask_window(Sent)` zero,
  `Sent.location()`.
- `IndexSentMail` (fakes): stores a sent mail with `source` Sent, read,
  no category, no action, `NotAsked`, no audit entry; `AlreadyKnown`
  without a fetch; `NotSent` for a fetched inbox or junk mail, nothing
  stored; a fetch error returned; never calls the classifier; body cut.
- `SyncAccount`:
  - a pass lists Inbox, Junk, then Sent, and Sent after the inbox's
    mails are stored (call order on the fake);
  - sent mails stored, `sync_state` `Sent` days set after a clean pass,
    incremental listing once covered;
  - more than `index_per_cycle` sent mails: backlog, days not set;
  - a Sent listing `Unavailable` or `Reconnect`: the inbox mails of the
    pass are stored, the pass ends as for any listing error;
  - a pass ended or cut before the Sent phase does not list Sent;
  - the classifier paused: sent mails are still stored;
  - a Sent listing `NotFound` or `Other`: logged, the pass goes on and
    is not marked unavailable, Sent `sync_state` untouched;
  - stored sent mails count in `PassReport.sent`, not in `processed`;
  - the Sent listing is not reconciled (a sent row's read state or
    location is not changed by an incremental pass);
  - a full pass lists Sent over the full window;
  - the inventory treats a stored sent row like any other: located when
    listed, marked gone when absent from a complete inventory.
- `sqlite`:
  - migration: `source = 'sent'` accepted, another value rejected; rows,
    ids, indexes and FTS search survive the rebuild (a mail inserted
    before the migration is found by full-text search after it, and an
    insert after it is indexed);
  - `IS_KNOWN`: an address in the recipients of a `source = 'sent'` row
    is known, with the row's location `sent`, `folder` or `trash`; an
    address that only appears in the recipients of an inbox row is not;
    exact address (`apapa@example.test` does not match
    `papa@example.test`), from Mailbot's test;
  - `label_rows` returns no `source = 'sent'` row.
- `app`: the e2e listing assertion (`app/src/sync.rs`) stops the server
  during the inbox fetch, so the pass never reaches Sent and the
  assertion keeps `[Inbox, Junk]`.

## Documentation

- `README.md`, the sync loop section: the Sent folder, read after the
  inbox and junk, over the inbox's window, stored without
  classification; the known-sender rule reads it. `INDEX_DAYS` and
  `INDEX_PER_CYCLE` rows mention the Sent folder.
- `server/crates/adapters/sqlite/README.md`, if it lists the migrations
  or the `source` values.

## Left to other issues

- "To reply", "waiting for reply", conversations: #39.
- Storing `Cc` so that a person copied counts as written to: not in
  Mailbot; file an issue if wanted.
- Threads from headers for IMAP: #28.

## Left to the builder

Calls made by the spec's author after the builder check (correct them
in review if wrong): the Sent phase last in the pass; non-`Reconnect`,
non-`Unavailable` Sent listing errors swallowed; the separate `sent`
counter; the Sent backlog kept on the shared flag; fetched fields
stored as fetched, the tag ignored; the wasted fetch of a self-sent
mail the inbox pass has not stored yet accepted (it stops once the
inbox pass stores it).

- The name of the first-phase folder list.
- How `index_folder` chooses the per-mail use case (a parameter, an
  enum, or a closure).
- Whether the rebuild of `mails` also adds a partial index on
  `source = 'sent'` for `IS_KNOWN`.
