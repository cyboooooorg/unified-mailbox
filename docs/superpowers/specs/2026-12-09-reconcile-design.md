# Reconciliation: the database follows the webmail

Issue #29 (phase #4, roadmap #60). Builds on the sync loop (#18, spec
`2026-12-09-sync-loop-design.md`) and the lock mirror (#112, spec
`2026-12-09-lock-mirror-design.md`). Related: #32 (prune), #111 (full
resync), #27 (Outlook), #28 (IMAP), #41 (user lock), #116 (lock mirror
test).

## Intent

A mail read, moved, archived, filed, trashed or deleted in the webmail
(or any other mail client) must show the same state in the server. Today
the sync loop only indexes unknown mails: a stored mail keeps the
location and read state it had when it was indexed or last moved by the
server. The client would show a mail in the inbox that the user archived
an hour ago in Gmail.

Reconciliation runs in every sync pass, on the listings the pass already
makes, and costs no extra listing call. Where Mailbot could only say
"elsewhere" for a mail that left the inbox and junk, the server asks the
provider where the mail is now, so a deleted mail is told apart from an
archived one.

## Goals

- Read state and location of the mails in the listed window follow the
  mailbox, every pass.
- A mail that left the inbox or junk gets its real location (archive, a
  folder, trash), or is marked gone when the provider no longer has it.
- A mail coming back to the inbox or junk (from archive, a folder, the
  trash, or gone) is picked up.
- A server-side change made after the listing is never overwritten by
  that stale listing.
- Every move taken from the mailbox is audited, actor `mailbox`.
- The lock mirror no longer reads a recently deleted mail as unlocked.

## Non-goals

- A mail moved between two places outside the inbox and junk (folder to
  folder, archive to a folder, to or from the trash) in the webmail:
  only the inbox and junk are listed, and only rows that leave them are
  located, so such a move is not seen by the incremental pass (as in
  Mailbot). The daily full resync sees it, from its inventory of the
  whole mailbox (spec `2026-12-10-full-resync-design.md`).
- Mails older than the incremental window (2 days): the full resync
  (#111) reconciles over the whole index window and the whole mailbox.
- Removing rows from the index: the prune (#32). This step only sets and
  clears `gone_since`.
- Outlook and IMAP: their adapters (#27, #28) implement the new port
  method and the `message_key` matching (see "Left to other issues").
- Any client screen (#77 first).

## Anti-goals

- Writing anything to the mailbox. Reconciliation reads the mailbox and
  writes the database only.
- Declaring a mail gone or moved from an incomplete listing.
- Losing a user action or a Claude move to a listing read just before it.

## Mailbot's behavior (reference)

From `legacy-reader` (Mailbot `app/worker.py`, `W:`; `app/db.py`, `DB:`):

- `reconcile(account_id, listings, listed_at)` (W:821-884), called by
  `sync_account` after the inbox and junk listings and before indexing
  (W:400-402): a moved Outlook mail has a new id and must be recognised
  before it is taken for a new one.
- Rows examined (`messages_since`, DB:1195): `received_at >= min(since)`
  or folder in archive, folder, elsewhere, trash, whatever the date.
- Matching: by `provider_id`, else by `message_key` unless the listed id
  is already stored for another row; the new id and the key are written.
- Read state: the mailbox wins (W:866-869); Gmail reads it from a second
  listing with `is:unread`.
- Location: a row listed in another folder than stored takes the listed
  folder; junk to inbox sets `review = rescued` (W:864-865,
  `tests/test_rich_view.py:31-46`).
- Absent from both listings: folder `autre` ("Ailleurs", Elsewhere) when
  the row is in inbox or junk, no listing is truncated (`len >= limit`)
  and `received_at >= max(since) + 1 h` (W:839, W:872-875). Archived,
  filed, trashed and deleted cannot be told apart. A row in `autre`
  listed again goes back.
- Stale listing guard: an in-memory map of rows whose provider id,
  folder or read state the server changed, with a monotonic time;
  rows changed since `listed_at` are skipped (DB:1177, W:829,
  `tests/test_stale_listings.py`). Lost on restart.
- Audit: one transaction per account, actor `mailbox` (label "Boîte
  <email>"), changes of every field, read state included
  (`tests/test_audit_worker.py:247-254`). Event `reconciled` with a
  count; counters `moved`, `read`, `gone` merged into the resync stats.
- Dry-run: not consulted (reads the mailbox, writes the database).
- A listing error ends the pass before reconciliation: nothing partial.
- Untested: the truncation guard, the 1 h margin, the `autre` transition.

## Approaches

1. **In `SyncAccount`, on the pass's listings (chosen).** No extra
   listing call: the pass already lists inbox and junk with read state
   and key, and drops them. Serialized with the pass, as the lock
   mirror. Costs a restructured pass: list both folders, reconcile, then
   index.
2. **A task of its own, at its own rhythm.** Its own listings (twice the
   listing calls at the same rhythm), a second scheduler, and it must
   still be serialized with the account's pass. Nothing gained.
3. **Mailbot's blind "Elsewhere"** inside approach 1. Simpler, no new
   port method, but the client cannot tell archived from deleted, and
   the lock mirror's known limit stays until #32.

The user chose 1, with the provider asked where a vanished mail is
(`locate`), instead of 3.

## Decisions

### Kept from Mailbot

- Reconcile once per pass, after the listings, before indexing.
- The mailbox wins for read state and location.
- Matching by provider id; by `message_key` for providers whose ids
  change on a move (the rule lives here, Gmail never needs it).
- A junk to inbox move made in the webmail sets `review = rescued`.
- No absence conclusion from an incomplete listing; moves and read state
  of listed mails still apply.
- The absence window: `received_at >= max(since of both listings) + 1 h`.
- Rows outside inbox and junk are examined whatever their date, when
  their id is listed, so a mail moved back is picked up.
- Audit actor `mailbox`, the change in the same transaction as the
  write, no mail body.
- Reconciliation applies in dry-run.

### Changed from Mailbot

- **No "Elsewhere" state.** A row in inbox or junk absent from both
  complete listings is a *vanished candidate*: the server asks the
  provider for its location (`MailProvider::locate`, Gmail
  `messages.get?format=minimal`, 5 quota units). The answer gives the
  real location (archive, folder, trash, or inbox and junk when the
  listing was stale), or `NotFound`: the mail is deleted for good and
  gets `gone_since`. The domain, the database and the API keep their
  closed `Location` list; no migration of the `location` CHECK.
- **The stale-listing guard is stored**: a `mails.touched_at` column,
  written by every server write of location, provider id or read state
  (`record_action` today, user actions later). Reconciliation skips
  rows with `touched_at >= reconcile_from` (taken before the first
  listing), inside the write's `WHERE`
  (compare-and-set), so it also survives a restart and a write racing
  the read of the rows.
- **Read state is not audited** (Mailbot audited it): reading a mail is
  not a sorting action, and every mail read in the webmail would write
  an entry. Counted in the pass log. Decided with the user: the audit
  is read to understand why a mail is not where it was expected.
- **`gone_since` is set and cleared here** for the mails reconciliation
  sees: set on `NotFound`, cleared when the mail is listed or located
  again. #32 keeps the removal (12 h confirmation, breaker, `present`).
- **The lock mirror skips rows with `gone_since`**: closes its known
  limit for mails deleted within the window (#32 covers older ones
  through `present`).
- **A truncated listing is `!complete`**, the adapter's flag (Gmail:
  the limit reached with a next page left), not `len >= limit`.
- **Bounded `locate` calls**: at most 100 per pass and account; the rest
  stay candidates for the next pass.
- **Pending rows are skipped** (`action_status = 'pending'`):
  `ResumePendingAction` owns them, and already re-reads the location.
- No `reconciled` event: no client yet (#77). The counters go to the
  pass log and `PassReport`, for #111's resync stats.

### Dropped

- The `autre` folder, its search alias and its restore rule ("a mail
  whose origin is unknown returns to the inbox"): nothing reaches it.
- The in-memory `touched` map and its 50,000-entry cap.

## Design

### Pass order (`SyncAccount`)

Today each folder is listed then indexed in turn. It becomes:

1. Open, resume `pending` (unchanged).
2. **List** Inbox then Junk (`since`, limit as today). An error ends the
   pass before any reconciliation or indexing. Change: a Junk listing
   error now also skips the inbox indexing of that pass (today the inbox
   is indexed first); a failing listing almost always means the provider
   is failing for the whole account, and the next pass relists (main
   session's call).
   `reconcile_from = clock.now()` is taken just before the first
   listing: the stale-listing guard's reference. `Pass.listed_at`
   (after the first successful listing) keeps its meaning for
   `record_sync`.
3. **Reconcile** both listings (below).
4. **Index** Inbox then Junk from their listings, as today (unknown ids,
   cap, batch, deferral, `sync_state`). `known()` runs after
   reconciliation, so a mail matched by key there is not indexed again.
5. Lock mirror, finish (unchanged).

A stop raised before step 3 cuts the pass as today. The per-folder
`sync_state` rules (cut incremental listing resets `days`, and so on)
are unchanged; only their place in the pass moves.

### `domain`

- Dates: `received_at` is the provider's date (Gmail `internalDate`,
  read in `server/crates/adapters/gmail/src/message.rs`, `parse`), the
  date Gmail's `after:` filters on, so the window and the listing agree.
  When `internalDate` is missing or implausible it falls back to first
  seen (2026-12-14 spec, amended by the 2026-12-15 follow-ups: no `Date`
  header).
- `reconcile_step(row: &ReconcileRow, seen: Option<&Seen>, absence:
  Absence) -> ReconcileStep`, pure:
  - `seen` is the row's entry in the listings (location, read state,
    id, key), or `None`.
  - `Absence::Conclusive` when both listings are complete and the row is
    in inbox or junk, `received_at >= covered_since`, not pending;
    otherwise `Absence::Unknown`.
  - Result: `Update { location: Option<Location>, read:
    Option<bool>, provider_id: Option<ProviderMailId>, key:
    Option<MessageKey>, review: Option<Review>, clear_gone: bool }`,
    `Locate`, or `Nothing`.
  - Rules: listed → `Update` of what differs (location to the listed
    folder; `review = rescued` when stored junk and listed inbox; read
    state when it differs, including from `NULL`; `clear_gone` when
    `gone_since` is set). Not listed and `Conclusive` → `Locate`. Not
    listed and `Unknown` → `Nothing`.
- `located_step(row, Result<Location, NotFound>) -> ReconcileStep`: a
  location that differs → `Update` (junk to inbox sets `rescued`,
  `clear_gone` if set); same location → `Nothing`; `NotFound` →
  `MarkGone` when `gone_since` is unset, else `Nothing`.
- `covered_since(sinces) = max(sinces) + 1 h`, a constant margin.
- Matching (`match_listed`): by id; then, for an unmatched row with a
  key, by key, unless the listed id is already stored for another row.
  Gmail lists `key = None`, so only the first rule runs today.
- No new `ActionOrigin`: reconciliation is not an action on the mailbox.

### `ports`

- `MailProvider::locate(&ProviderMailId) -> Result<Location,
  MailProviderError>`: where the mail is now; `NotFound` when the
  provider no longer has it. Doc: Outlook and IMAP may need the
  `message_key` (#27, #28 decide; the signature may gain it then).
- `MailRepository` gains:
  - `reconcile_rows(account, since: DateTime, listed: &[ProviderMailId])
    -> Vec<ReconcileRow>`: rows of the account, not pending, where
    `provider_id IN listed` (chunks of 500, as `known`) or (`location
    IN ('inbox', 'junk')` and `received_at >= since` and `gone_since IS
    NULL`). A gone row is not located again on every pass: it comes back
    only by being listed (or through #32's `present`). Rows between the
    two folders' `since` are examined only when listed (absence is
    concluded from `max(since)` only).
    `ReconcileRow { id, provider_id, message_key, location: Location
    (with its folder path), is_read:
    Option<bool>, received_at, subject, gone_since: Option<DateTime>,
    touched_at: Option<DateTime> }`.
  - `reconcile(id, expected: RowVersion, update: &MailUpdate,
    reconcile_from, audit: Option<AuditEntry>) -> bool`: one `UPDATE … WHERE
    id = ? AND <expected location, folder_path, provider_id, is_read>
    AND (touched_at IS NULL OR touched_at < reconcile_from) AND action_status IS
    NOT 'pending'`, the entry in the same transaction, only when a row
    changed. Does not set `touched_at` (the mailbox is not the server).
    `gone_since` set or cleared by the same call.
  - `lock_states` excludes `gone_since IS NOT NULL`.
- `FakeMailProvider` gains `locate` over its in-memory mailbox, with a
  way to make it fail.

### `gmail`

`locate`: `messages.get?format=minimal` (id, labels), retried as `fetch`;
labels mapped by the existing `location_of`
(`server/crates/adapters/gmail/src/message.rs:100`): `TRASH`, `SPAM`,
`INBOX`, then the first user label in case-insensitive order (not under
`Mailbot/`), `SENT`, else archive; through the label cache. A mail with
a user label and no `INBOX` is in that folder. 404 → `NotFound`.

### `sqlite`: migration `0012_reconcile`

- `ALTER TABLE mails ADD COLUMN touched_at TEXT` (NULL: never touched
  by the server since the migration).
- `record_action` sets `touched_at = result.at`. `result.at` is
  `clock.now()` at write time (`process_mail.rs:307`, `resume.rs:173`);
  `record_action` is today the only server writer of location, provider
  id and read state (`mirror_lock` writes locks, the tag refile writes
  `category`). Rows indexed before the migration have `touched_at`
  NULL: no guard for an action written before the upgrade, accepted.
- No audit rebuild: `moved`, `rescued` and the `mailbox` actor exist.

### `application`: `Reconcile`

Called by `SyncAccount` at step 3 with the open provider, both listings,
`reconcile_from` and the stop signal. Skipped when either listing failed
(the pass already ended).

1. `rows = mails.reconcile_rows(account, min(since), listed ids)`.
2. `absence_ok = inbox.complete && junk.complete`; `covered =
   covered_since([inbox.since, junk.since])`.
3. Per row, first `stop.stopped()` → return `Cut` (the pass is marked
   `cut`, not recorded). `reconcile_step`:
   - `Update` → `mails.reconcile(...)`; audit entry when the location
     changed: action `Moved`, or `Rescued` when `review` is set; actor
     `Actor::mailbox(account.id, &account.email)`, resource `mail`,
     `resource_id`, `resource_label` = subject, `account_id`, changes
     `location` (and `folder_path` when a folder) before → after.
     Counters `moved`, `read`. `false` (compare-and-set lost) → next
     pass, no counter.
   - `Locate` → queued. `Update` rows are never capped; only `locate`
     calls are, at most 100 per pass, newest `received_at` first. The
     rest stay candidates and are queued again next pass.
4. Each queued row, after `stop.stopped()`: `provider.locate(provider_id)`, then
   `located_step`, written as in 3; `MarkGone` sets `gone_since =
   now`, no audit entry (the prune audits the removal), counter `gone`.
   `Reconnect` and `Unavailable` end the pass through `ended_by` (as
   the lock mirror); other errors: warn `reconcile_locate_failed`,
   counter `locate_failed`, next row (it stays a candidate).
5. One info log per account when a counter is non-zero: `moved`,
   `read`, `gone`, `back` (gone cleared), `locate_failed`,
   `locate_deferred` (over the cap).

`PassReport` gains `reconciled: ReconcileCounts`. A locate failure does
not set `last_error` (the mail is retried next pass; a persistent
provider failure already shows through the listings).

### `http`

No route or DTO change: locations are the existing ones. `api/openapi.json`
unchanged. The account error doc is unchanged.

### Logs

Codes and counters only, no mail id, subject or address:
`reconcile_locate_failed` and the per-account counters.

## Bounds

| What | Bound |
| --- | --- |
| Rows examined | listed ids, plus inbox and junk rows in the listed window |
| Absence window | `max(since) + 1 h` to now |
| `locate` calls | 100 per pass and account |
| Listing cut | no absence concluded; listed mails still reconciled |
| Listing error | pass ends before reconciliation, as today |

Gmail quota: the incremental pass already makes 5 `messages.list` calls
(about 25 units); reconciliation adds 5 units per vanished mail located,
at most 500 units per pass and account.

## Tests

No network: `FakeMailProvider` (`locate`), `InMemoryMails` (the new
methods), `FixedClock`. Expected behavior from Mailbot's tests where
they exist, from this spec otherwise.

- `domain`: `reconcile_step` and `located_step`, each rule a case:
  read state from the box, from `NULL` (no `read` counter in Mailbot's
  sense, still written), move inbox to junk, junk to inbox (`rescued`,
  Mailbot `test_rich_view.py:31-46`), back from archive, from a folder,
  from trash, from gone (`clear_gone`); absent with a cut listing →
  `Nothing`; absent before `covered_since` → `Nothing`; absent and
  conclusive → `Locate`; `NotFound` with and without `gone_since`;
  matching by key and the "id already stored" exclusion.
- `Reconcile` through `SyncAccount`:
  - inbox to junk in the box → location junk, one `moved` entry by
    `mailbox` with `location: inbox → junk` (Mailbot
    `test_audit_worker.py:247-254`);
  - read in the box → `is_read` updated, no audit entry;
  - archived in the box → `locate` called once, location archive, one
    `moved` entry; filed in a folder → `Folder(path)`;
  - deleted for good → `gone_since` set, no entry, location unchanged;
    next pass → not located again; then listed again → `gone_since`
    cleared;
  - a Junk listing error → no reconciliation, inbox not indexed;
  - a row with `touched_at >= reconcile_from` (a Claude move during the pass,
    Mailbot `test_stale_listings.py`) → not overwritten;
  - a `pending` row → untouched;
  - a cut listing → no `locate`, listed mails still updated;
  - a row older than `covered_since` absent from the listings → no
    `locate`;
  - over 100 candidates → 100 `locate` calls, the rest next pass;
  - `locate` `Unavailable` → pass ends `provider_unavailable`;
    `Reconnect` → `MarkForReconnect`; `Failed` → next row, no
    `last_error`;
  - a listing error → no reconciliation, no indexing;
  - order: reconciliation runs before indexing (a fake whose `known`
    would see the reconciled row);
  - dry-run → reconciliation applies the same way;
  - a stop during reconciliation → the pass is cut, not recorded.
- Lock mirror: a row with `gone_since` is skipped (no `unlocked`
  entry).
- SQLite: `reconcile_rows` over more than 500 listed ids, pending rows
  excluded, old inbox rows excluded unless listed; `reconcile` writes
  and audits in one transaction, and writes nothing when the version or
  `touched_at` guard fails; `record_action` sets `touched_at`; the
  migration keeps existing rows.
- Gmail: `locate` maps `format=minimal` labels as `fetch` does; 404 →
  `NotFound`.

## Documentation

- README: reconciliation in the sync section (every pass, the window,
  who wins, gone, dry-run, cost), and the lock mirror's limit updated.
- Gmail adapter README: `locate`.
- Lock mirror spec, "Known limits": the limit holds only for mails
  older than the window, until #32.
- Doc comments of `reconcile_step`, `locate`, the repository methods.

## Left to other issues

- #27 Outlook, #28 IMAP: `locate` (by `message_key`, ids change on a
  move), `Listed.key` filled, and a `pending` row with a stale id
  resolved through the key before `ResumePendingAction` (comment, no new
  issue).
- #32 prune: removal after 12 h, breaker, `present`; reads the
  `gone_since` this step writes (done: spec
  `2026-12-10-prune-gone-design.md`).
- #111 full resync: reconciles through the same step over the full
  window, with these counters (comment).
- The client's refresh after a reconciliation (an event) with the first
  mail list screen, after #77 (comment on the client issue, or a new
  issue).
- #41: the user's lock and actions set `touched_at` (comment).

## Left to the builder

- Module names; whether `Reconcile` is a use case or a step module of
  `sync`.
- The exact log fields.
