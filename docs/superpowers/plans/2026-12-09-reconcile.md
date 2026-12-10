# Reconciliation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In every sync pass, align the read state and location of the
listed mails with the mailbox, locate the mails that left the inbox and
junk, and mark the ones deleted for good with `gone_since`.

**Architecture:** Pure rules in a new `domain::reconcile` module
(`reconcile_step`, `located_step`, `match_listed`, `covered_since`). A
`Reconcile` step in `application/src/sync/reconcile.rs` runs inside
`SyncAccount` between the listings and the indexing, which this plan
splits apart. Writes go through a compare-and-set
`MailRepository::reconcile` guarded by a new `mails.touched_at` column;
the provider gains `MailProvider::locate` (Gmail
`messages.get?format=minimal`).

**Tech Stack:** Rust workspace (`server/`), sqlx/SQLite, wiremock for
Gmail tests, tokio tests with the fakes of `application/src/testing.rs`.

**Spec:** `docs/superpowers/specs/2026-12-09-reconcile-design.md`

## Global Constraints

- Branch `feat/reconcile`; Conventional Commits, scopes `domain`,
  `sqlite`, `gmail`, `app`; footer `Refs: #29` (the last commit
  `Closes: #29`).
- `domain` stays free of I/O; `application` depends only on `domain`
  and `ports`.
- Test data invented (`example.test` addresses, ids like `m1`).
- No real network: Gmail through wiremock, the rest through fakes.
- Logs carry codes and counters only, never a mail id, subject or
  address: `reconcile_locate_failed` and the per-account counters.
- Values verbatim from the spec: absence margin 1 h; at most 100
  `locate` calls per pass and account; migration `0012_reconcile.sql`;
  column `touched_at TEXT`.
- Reconciliation never writes to the mailbox and runs the same in
  dry-run; no new `ActionOrigin`.
- Audit: actor `Actor::mailbox(account.id, &account.email)`, actions
  `moved` or `rescued` only, for location changes only; no entry for
  read state nor for `gone_since`.
- No API change: `api/openapi.json` must not change (`mise run ci`
  checks it).
- `mise run ci` green at the end of every task.
- Names: the spec sketches `RowVersion`, `MarkGone`, `clear_gone` and a
  `listed_at` argument; this plan's names win (`&Stored` as the
  expected version, `MailUpdate.gone`, `reconcile_from`).
- Time guard: `touched_at` is stored with millisecond precision and
  compared strictly (`touched_at < reconcile_from`); a row touched in
  the same millisecond is skipped until the next pass (conservative).
  `FixedClock` does not move by itself: a test that needs a write after
  `reconcile_from` sets its time explicitly (`FixedClock::advance`).

## Review Focus

1. A mail listed in both the inbox and junk listings (Gmail can carry
   `INBOX` and `SPAM` at once): it must count as junk, as Gmail's
   `location_of` does (`SPAM` before `INBOX`). `FakeMailProvider` keeps
   one location per mail, so the test is a unit test of `seen_of` in
   Task 5.
2. A stale listing: `locate` answers `Inbox` for a stored inbox mail the
   listing missed: nothing written, no audit entry. Test in Task 1
   (`located_step`) and Task 5.
3. A stored mail with `is_read = NULL` listed unread: written `false`,
   not counted in `read` (Mailbot counted only a known value). Test in
   Task 1 and Task 5.
4. A stop raised during reconciliation: the pass is cut, nothing is
   indexed and the pass is not recorded. Test in Task 5.
5. A Claude move recorded after `reconcile_from` but before the
   reconciliation's write (Mailbot `test_stale_listings.py`): the row
   keeps the server's location. Test in Task 2 (SQLite guard) and
   Task 5.

---

### Task 1: `domain::reconcile`, the pure rules

**Files:**
- Create: `server/crates/domain/src/reconcile.rs`
- Modify: `server/crates/domain/src/lib.rs` (module, re-export, module
  doc line)

**Interfaces:**
- Produces:

```rust
pub const ABSENCE_MARGIN: TimeDelta; // 1 hour

/// A mail as stored, the fields reconciliation compares.
pub struct Stored {
    pub provider_id: ProviderMailId,
    pub message_key: Option<MessageKey>,
    pub location: Location,          // with its folder path
    pub is_read: Option<bool>,
    pub received_at: DateTime<Utc>,
    pub gone: bool,                  // gone_since is set
}
/// A mail as a listing shows it.
pub struct Seen {
    pub provider_id: ProviderMailId,
    pub key: Option<MessageKey>,
    pub location: Location,          // Inbox or Junk
    pub is_read: bool,
}
pub enum Absence { Conclusive, Unknown }
#[derive(Default)]
pub struct MailUpdate {
    pub location: Option<Location>,
    pub is_read: Option<bool>,
    pub provider_id: Option<ProviderMailId>,
    pub message_key: Option<MessageKey>,
    pub review: Option<Review>,      // only Some(Review::Rescued)
    pub gone: Option<bool>,          // Some(true) set, Some(false) clear
}
pub enum ReconcileStep { Nothing, Update(MailUpdate), Locate }
pub struct Gone; // the provider no longer has the mail

pub fn covered_since(sinces: &[DateTime<Utc>]) -> DateTime<Utc>;
pub fn absence(stored: &Stored, listings_complete: bool, covered: DateTime<Utc>) -> Absence;
pub fn reconcile_step(stored: &Stored, seen: Option<&Seen>, absence: Absence) -> ReconcileStep;
pub fn located_step(stored: &Stored, located: Result<Location, Gone>) -> ReconcileStep;
/// For each stored mail, the index of its listed entry: by provider id,
/// else by message key unless that entry's id is another stored mail's.
pub fn match_listed(stored: &[Stored], seen: &[Seen]) -> Vec<Option<usize>>;
impl MailUpdate { pub fn is_empty(&self) -> bool; }
```

Rules (spec "Design", `domain`):

- `covered_since`: `max(sinces) + ABSENCE_MARGIN`.
- `absence`: `Conclusive` iff `listings_complete`, location is `Inbox`
  or `Junk`, `received_at >= covered`, `!gone`. Pending rows never get
  here: `reconcile_rows` leaves them out and `reconcile` refuses them
  (Task 2).
- `reconcile_step` with `Some(seen)`: an update of what differs:
  `location` when it differs (`Folder` compared with its path);
  `review = Some(Rescued)` when stored `Junk` and seen `Inbox`;
  `is_read` when `Some(seen.is_read) != stored.is_read`;
  `provider_id` / `message_key` when the listing's differ and the
  listing has them; `gone = Some(false)` when `stored.gone`. Empty
  update → `Nothing`. `None` + `Conclusive` → `Locate`; `None` +
  `Unknown` → `Nothing`.
- `located_step`: `Ok(loc)` equal to stored → `Nothing`; different →
  `Update { location, review (Junk→Inbox), gone: Some(false) if gone }`;
  `Err(Gone)` → `Update { gone: Some(true) }` when `!stored.gone`, else
  `Nothing`.

- [ ] **Step 1: Write the failing tests** in `reconcile.rs`
  (`#[cfg(test)]`), one per rule, data invented:
  `read_in_the_box`, `read_from_unknown` (`None` → `is_read:
  Some(false)`), `inbox_to_junk`, `junk_to_inbox_is_rescued`
  (`review == Some(Review::Rescued)`), `back_from_archive`,
  `back_from_folder`, `back_from_trash`, `listed_again_clears_gone`,
  `same_state_is_nothing`, `absent_cut_listing_is_nothing`,
  `absent_before_covered_is_nothing`,
  `absent_gone_is_nothing`, `absent_conclusive_locates`,
  `located_same_is_nothing`, `located_folder_moves`
  (`Folder(["Work","2026"])` vs `Folder(["Work"])` differ),
  `located_gone_marks`, `located_gone_twice_is_nothing`,
  `covered_since_is_max_plus_one_hour`, `match_by_id`,
  `match_by_key`, `key_match_skipped_when_id_stored_elsewhere`.
- [ ] **Step 2:** `cargo test -p domain reconcile` → FAIL (module
  missing).
- [ ] **Step 3: Implement** the module; doc comments state each rule
  and cite Mailbot `app/worker.py:821-884`.
- [ ] **Step 4:** `cargo test -p domain reconcile` → PASS; `mise run
  ci:server` → green.
- [ ] **Step 5: Commit** `feat(domain): add the reconciliation rules`.

### Task 2: Storage: `touched_at`, `reconcile_rows`, `reconcile`

**Files:**
- Create: `server/crates/adapters/sqlite/migrations/0012_reconcile.sql`
- Modify: `server/crates/ports/src/mails.rs`,
  `server/crates/adapters/sqlite/src/mails.rs` (`record_action`,
  `lock_states`, two new methods),
  `server/crates/application/src/testing.rs` (`InMemoryMails`),
  `server/crates/adapters/sqlite/README.md`

**Interfaces:**
- Consumes: `domain::{Stored, MailUpdate}` (Task 1).
- Produces:

```rust
pub struct ReconcileRow {
    pub id: MailId,
    pub stored: Stored,
    pub subject: String,
    pub touched_at: Option<DateTime<Utc>>,
}
// MailRepository:
/// Rows not pending where provider_id IN listed (chunks of 500), or
/// location IN ('inbox','junk') AND received_at >= since AND gone_since
/// IS NULL. Order: received_at DESC.
async fn reconcile_rows(&self, account: AccountId, since: DateTime<Utc>,
    listed: &[ProviderMailId]) -> Result<Vec<ReconcileRow>, RepositoryError>;
/// One UPDATE guarded by the expected (location, folder_path,
/// provider_id, is_read), `touched_at IS NULL OR touched_at <
/// reconcile_from`, and action_status IS NOT 'pending'. Writes the
/// update's fields; review with review_at = at; gone Some(true) →
/// gone_since = at, Some(false) → NULL. Never sets touched_at. `audit`
/// in the same transaction, only when a row changed. Returns whether it
/// did.
async fn reconcile(&self, id: MailId, expected: &Stored, update: &MailUpdate,
    reconcile_from: DateTime<Utc>, at: DateTime<Utc>,
    audit: Option<AuditEntry>) -> Result<bool, RepositoryError>;
```

- `0012_reconcile.sql`: `ALTER TABLE mails ADD COLUMN touched_at TEXT;`
- `record_action` also sets `touched_at = result.at`.
- `lock_states` adds `AND gone_since IS NULL`.
- `InMemoryMails` gets the same semantics. Its rows are `(MailId,
  NewMail, Option<ActionResult>)` today: keep a per-row current state
  (location, read state, provider id, key, review, `gone_since`,
  `touched_at`) set at insert and updated by both `record_action` and
  `reconcile`, so a later write of either kind wins.
- Test helper, on the model of `change_after_read` for locks:
  `InMemoryMails::touch_after_read(id: MailId, location: Location, at:
  DateTime<Utc>)`: applied right after the next `reconcile_rows`
  returns, as a `record_action` would (location and `touched_at`), to
  simulate a server write racing the reconciliation.

- [ ] **Step 1: Write the failing SQLite tests** in
  `adapters/sqlite/src/mails.rs` tests:
  - `reconcile_rows_reads_listed_ids_over_500` (600 listed ids, all
    returned);
  - `reconcile_rows_skips_pending_and_old_unlisted` (old inbox row
    unlisted absent; same row listed present; pending row absent);
  - `reconcile_rows_skips_gone_unless_listed`;
  - `reconcile_writes_and_audits_in_one_transaction` (location junk,
    one `moved` row in `audit`);
  - `reconcile_refuses_a_stale_version` (expected location differs →
    `false`, no audit row);
  - `reconcile_refuses_a_touched_row` (`record_action` at `t1`, then
    `reconcile(reconcile_from = t0 < t1)` → `false`);
  - `reconcile_sets_and_clears_gone_since`;
  - `reconcile_rescue_sets_review_at`;
  - `record_action_sets_touched_at`;
  - `lock_states_skips_gone_rows`;
  - `migration_0012_keeps_rows` (pattern of the 0011 test).
- [ ] **Step 2:** `cargo test -p sqlite reconcile` → FAIL.
- [ ] **Step 3: Implement** migration, port types and methods, SQLite
  and `InMemoryMails`.
- [ ] **Step 4:** `cargo test -p sqlite && cargo test -p application`
  → PASS.
- [ ] **Step 5:** sqlite README: document `reconcile_rows`,
  `reconcile`, `touched_at` (who writes it, why), and the
  `lock_states` gone filter.
- [ ] **Step 6:** `mise run ci:server` green; commit
  `feat(sqlite): store reconciliation writes behind a touched guard`.

### Task 3: `MailProvider::locate` and Gmail

**Files:**
- Modify: `server/crates/ports/src/mail_provider.rs` (trait method,
  no default),
  `server/crates/adapters/gmail/src/provider.rs`,
  `server/crates/adapters/gmail/src/message.rs` (make `location_of`
  reachable from `provider.rs`),
  `server/crates/adapters/gmail/tests/read.rs`,
  `server/crates/adapters/gmail/README.md`,
  `server/crates/application/src/testing.rs` (`FakeMailProvider`),
  `server/crates/application/src/sync/account.rs` (`HookedProvider`),
  `server/crates/app/src/sync.rs` (`CountingProvider`)

**Interfaces:**
- Produces:

```rust
/// Where the mail is now. `NotFound` when the provider no longer has
/// it. Outlook and IMAP may need the message key (#27, #28).
async fn locate(&self, id: &ProviderMailId) -> Result<Location, MailProviderError>;
// FakeMailProvider:
pub fn set_box_location(&self, id: &str, location: Location); // no call recorded
pub fn set_box_read(&self, id: &str, read: bool);             // no call recorded
pub fn remove_from_box(&self, id: &str);                      // deleted for good
```

`FakeMailProvider::list` already lists by each mail's current location
and `received_at`. `locate` records `locate <id>` in `calls()` and
honours `fail_next` / `fail_on("locate", …)`. `HookedProvider`
delegates `locate` to `inner`; `CountingProvider` (`app/src/sync.rs`)
is a provider of its own: its `locate` answers `NotFound`.

Gmail: `GET {MESSAGES_PATH}/{id}?format=minimal`, retried like
`fetch`; user labels through `self.labels.labels_of`; mapped by
`message::location_of`; 404 → `NotFound`.

- [ ] **Step 1: Write the failing Gmail tests** in `tests/read.rs`
  (wiremock, invented ids): `locate_reads_minimal_labels` (asserts the
  query `format=minimal`; `["INBOX"]` → `Inbox`), `locate_user_label_is_a_folder`
  (user label `Work`, no `INBOX` → `Folder(Work)`), `locate_trash`,
  `locate_without_labels_is_archive`, `locate_404_is_not_found`.
- [ ] **Step 2:** `cargo test -p gmail locate` → FAIL.
- [ ] **Step 3: Implement** the port method, Gmail, fakes and
  delegates.
- [ ] **Step 4:** `cargo test -p gmail -p application -p app` → PASS.
- [ ] **Step 5:** Gmail README: `locate` (call, cost 5 units, mapping).
- [ ] **Step 6:** `mise run ci:server` green; commit
  `feat(gmail): locate a mail through its labels`.

### Task 4: Split the pass into listing then indexing

Behavior-preserving refactor of `SyncAccount`, except the one change the
spec names: a Junk listing error now also skips the inbox indexing.

**Files:**
- Modify: `server/crates/application/src/sync/account.rs`

**Interfaces:**
- Produces (private to `sync`):

```rust
/// One folder's listing and what indexing needs from it.
pub(super) struct FolderListing {
    pub folder: SyncFolder,
    pub state: SyncState,
    pub since: DateTime<Utc>,
    pub complete: bool,       // the folder was already fully indexed
    pub window_days: u32,
    pub listing: Listing,
}
async fn list_folder(&self, id, provider, folder, pass: &mut Pass)
    -> Result<Option<FolderListing>, RepositoryError>; // None: pass ended
async fn index_folder(&self, id, provider, listed: FolderListing,
    progress, stop, pass: &mut Pass) -> Result<(), RepositoryError>;
```

`list_folder` holds today's lines 326-367 (state, since, limit, list,
`listed_at`, the `!complete` handling); `index_folder` holds lines
369-426. `execute` gains `let reconcile_from = deps.clock.now();` right
before the listings (used by Task 5), lists every folder (stop / end
checks as today), then indexes each listed folder.

- [ ] **Step 1: Write the failing test**
  `junk_listing_error_skips_inbox_indexing` in `account.rs` tests: an
  unknown inbox mail, `fail_on("list Junk", Unavailable)` → no `fetch`
  call, report `processed == 0`, `last_error ==
  provider_unavailable`. `calls()` lines of `list` read
  `list {scope:?} {since} {limit}`, so the prefix `"list Junk"`
  matches.
- [ ] **Step 2:** `cargo test -p application sync::account` → the new
  test FAILS, the others pass.
- [ ] **Step 3: Implement** the split.
- [ ] **Step 4:** `cargo test -p application` → PASS (every existing
  sync test unchanged; a test that relied on the old order is fixed
  only if the spec's change explains it, and named in the commit body).
- [ ] **Step 5:** `mise run ci:server` green; commit
  `refactor(app): list every folder before indexing in a pass`.

### Task 5: The `Reconcile` step

**Files:**
- Create: `server/crates/application/src/sync/reconcile.rs`
- Modify: `server/crates/application/src/sync/mod.rs`,
  `server/crates/application/src/sync/account.rs` (call it, counters,
  tests), `README.md` (sync section),
  `docs/superpowers/specs/2026-12-09-lock-mirror-design.md` ("Known
  limits")

**Interfaces:**
- Consumes: Task 1 rules, Task 2 repository methods and
  `touch_after_read`, Task 3 `locate` and the `FakeMailProvider`
  helpers, Task 4 `FolderListing` and `reconcile_from`.
- Produces:

```rust
pub const LOCATE_PER_PASS: usize = 100;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileCounts { pub moved: u64, pub read: u64, pub gone: u64,
    pub back: u64, pub locate_failed: u64, pub locate_deferred: u64 }
pub(crate) enum ReconcileOutcome { Done(ReconcileCounts),
    Ended(MailProviderError, ReconcileCounts), Cut(ReconcileCounts) }
/// The listed mails of both folders; an id in both is `Junk`.
fn seen_of(listings: &[FolderListing]) -> Vec<Seen>;
pub(crate) struct Reconcile(Deps);
impl Reconcile {
    pub(crate) fn new(deps: Deps) -> Self;
    pub(crate) async fn execute(&self, account: &Account,
        provider: &dyn MailProvider, listings: &[FolderListing],
        reconcile_from: DateTime<Utc>, stop: &dyn StopSignal)
        -> Result<ReconcileOutcome, RepositoryError>;
}
// PassReport gains: pub reconciled: ReconcileCounts
```

Flow (spec "`application`: `Reconcile`"): `seen_of(listings)`;
`reconcile_rows(account, min(since), all listed ids)`; `match_listed`;
`absence(…, inbox.complete && junk.complete, covered_since(sinces))`;
per row `stop.stopped()` → `Cut`; `Update` → `mails.reconcile(…, at =
clock.now())`, audit entry only when `update.location` is set
(`Rescued` when `update.review` is set, else `Moved`; resource `mail`,
`resource_id`, `resource_label` = subject, `account_id`, changes
`location` and, when either side is a folder, `folder_path`, as
`AuditValue::Text`); `Locate` rows queued, first `LOCATE_PER_PASS`
(rows already newest first), rest counted `locate_deferred`; per queued
row `stop.stopped()`, `locate`, `located_step`, write as above;
`NotFound` → `Err(Gone)`; `Reconnect` / `Unavailable` → `Ended`; other
errors → warn `reconcile_locate_failed`, `locate_failed += 1`.
Counters: `moved` per location change written, `read` per `is_read`
written over a known value, `gone` per `gone: Some(true)`, `back` per
`gone: Some(false)`. One `info!` per account when a counter is
non-zero. A `false` from `reconcile` counts nothing.

In `execute`: after the listings, when the pass has no `end` and is not
`cut`, run `Reconcile`; `Ended` → `pass.end_with(self.ended_by(…))`,
`Cut` → `pass.cut = true`; then index only when the pass has no `end`
and is not `cut`. A locate failure sets no `last_error`.

- [ ] **Step 1: Write the failing tests** in `account.rs` tests
  (through `SyncAccount`, `FakeMailProvider`, `InMemoryMails`,
  `FixedClock`), each asserting the stored row and the audit entries:
  - `box_move_to_junk_is_audited_as_mailbox` (Mailbot
    `test_audit_worker.py:247-254`: one `moved` entry, actor kind
    `mailbox`, id the account id, label the address, changes
    `location: inbox → junk`);
  - `box_rescue_sets_rescued` (Mailbot `test_rich_view.py:31-46`;
    a control junk mail keeps `review` None);
  - `box_read_updates_without_audit`;
  - `unknown_read_state_is_written_not_counted` (Review Focus 3);
  - `archived_in_box_is_located` (one `locate` call, location
    `Archive`, one `moved` entry);
  - `filed_in_box_is_a_folder`; `moved_between_folders`;
  - `deleted_in_box_marks_gone_once` (pass 1: `gone_since` set, no
    entry; pass 2: no `locate` call);
  - `gone_mail_listed_again_comes_back`;
  - `stale_locate_answer_changes_nothing` (Review Focus 2);
  - `seen_of_puts_a_mail_in_both_listings_in_junk` (unit test of
    `seen_of` in `reconcile.rs`; Review Focus 1);
  - `claude_move_after_listing_wins` (Mailbot
    `test_stale_listings.py`; box moved inbox → junk, and
    `InMemoryMails::touch_after_read(id, Archive, reconcile_from + 1 s)`:
    the row stays `Archive`, no entry; Review Focus 5);
  - `pending_row_is_untouched`;
  - `cut_listing_locates_nothing_but_updates_listed`;
  - `old_absent_row_is_not_located` (received before
    `covered_since`);
  - `locate_is_capped_per_pass` (105 candidates → 100 `locate` calls,
    `locate_deferred == 5`; next pass locates the rest);
  - `locate_unavailable_ends_the_pass` (`provider_unavailable`),
    `locate_reconnect_marks_the_account`,
    `locate_failure_goes_on_without_last_error`;
  - `reconciliation_runs_before_indexing` (a box mail moved inbox →
    junk and a new mail: the move is reconciled and the new one
    indexed once);
  - `dry_run_reconciles_the_same`;
  - `stop_during_reconciliation_cuts_the_pass` (Review Focus 4: no
    `fetch`, not recorded).
- [ ] **Step 2:** `cargo test -p application sync` → the new tests
  FAIL.
- [ ] **Step 3: Implement** `reconcile.rs` and the call.
- [ ] **Step 4:** `cargo test -p application` → PASS.
- [ ] **Step 5: Docs.** README sync section: reconciliation (every
  pass, last 2 days, the mailbox wins, located vs gone, dry-run, the
  read state is not audited, cost: 5 units per located mail, at most
  100 per pass); the lock mirror paragraph: deleted mails within the
  window are skipped. Lock mirror spec "Known limits": the limit now
  holds only for mails older than the window, until #32.
- [ ] **Step 6:** `mise run ci` (whole pipeline, `api/openapi.json`
  unchanged) green; commit `feat(app): reconcile the database with the
  mailbox in every pass` with footer `Closes: #29`.

## After the tasks (main session)

- Issue comments, no new issue unless the audit asks: #27 and #28
  (`locate` by `message_key`, `Listed.key`, a pending row's stale id),
  #32 (`gone_since` written by reconciliation, lock mirror filter),
  #111 (the full resync reuses `Reconcile`, `ReconcileCounts`), #41
  (user actions set `touched_at`).
- A new issue for the client refresh event after a reconciliation,
  planned after #77.
- End-of-branch agents, then the PR (CLAUDE.md "Branches and pull
  requests").
