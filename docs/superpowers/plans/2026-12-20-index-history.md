# Index History Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps
> use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A background task that indexes, per account and without
Claude, the archive, the user's folders or labels and the inbox older
than the sync window, as a `history_index` job with lasting state on
the account.

**Architecture:** The listing is `MailProvider::inventory` (no port
change). A domain `HistoryState` carries the due rule; an
`IndexHistoryMail` use case stores one mail; an `IndexHistory` use case
runs one pass for one account; an `app` loop (`spawn_history`) runs due
accounts one at a time. The HTTP layer adds `AccountDto.history`.

**Tech Stack:** Rust workspace (`server/crates`), sqlx/SQLite, axum,
utoipa, tokio in `app` only.

**Spec:** `docs/superpowers/specs/2026-12-20-index-history-design.md`

All paths below are relative to `server/crates/` unless they start with
`docs/`, `api/`, `client/` or `README.md`.

## Global Constraints

- `domain` and `application` stay free of tokio, sqlx, reqwest, axum.
- No call that writes to the mailbox from the history pass: no
  `move_to`, `set_tag`, `set_tag_many`, `set_read`, `set_locked`.
- No Claude call from the history pass.
- Constants: `HISTORY_RESCAN` = 1 day, `HISTORY_RETRY` = 30 minutes,
  checkpoint every 25 mails (`HISTORY_CHUNK`), abort after 10 fetch
  failures in a row (`HISTORY_MAX_FAILURES`), inventory limit
  `INVENTORY_LIMIT` (500,000, `application/src/sync/inventory.rs:20`).
- Error codes, exact strings: `reconnect`, `unavailable`,
  `listing_failed`, `too_many_failures`, `mails_failed`, `listing_cut`.
- Job kind: `history_index`. Counters: `indexed`, `skipped`, `known`.
- A history mail: `source = Location::Inbox`, `ai_outcome = NotAsked`
  unless a live tag is adopted (`AiOutcome::Adopted`), no audit entry.
- Test data invented (`example.test` addresses). No network.
- Every commit follows Conventional Commits with the session trailers;
  run `mise run ci:server` before each commit that touches Rust.

## Review Focus

- An inbox mail received inside `window(Inbox)` (new, or deferred while
  the classifier is paused) must never be stored by the history pass.
  Pinned in Task 5.
- A mail that the sync pass stored between the listing and the fetch
  must count as known, not failed. Pinned in Task 5
  (`already_known_on_insert`).
- The switch turned off during a pass, then on again before the next
  checkpoint: the pass must go on, and the next one must run at once.
  Pinned in Tasks 6 and 1.
- A pass stopped by shutdown must not count as complete, so it runs
  again at the next start. Pinned in Task 6.
- An account removed during a pass: the pass stops at the checkpoint and
  writes nothing to a gone account. Pinned in Task 6.

---

### Task 1: Domain history state and due rule

**Files:**

- Create: `domain/src/history.rs`
- Modify: `domain/src/lib.rs` (`pub mod history;`, `pub use history::*;`,
  doc bullet), `domain/src/account.rs:70-80` (field),
  `domain/src/job.rs:32` (const)
- Modify (compile only): `adapters/sqlite/src/accounts.rs:43-52`,
  `application/src/testing.rs:3724` (`history: HistoryState::default()`)

**Interfaces:**

- Produces:
  - `pub enum HistoryErrorCode { Reconnect, Unavailable, ListingFailed,
    TooManyFailures, MailsFailed, ListingCut }`, derives `Copy, Clone,
    Debug, PartialEq, Eq`, `pub fn as_str(self) -> &'static str`,
    `pub fn parse(raw: &str) -> Option<HistoryErrorCode>`.
  - `#[derive(Clone, Debug, Default, PartialEq, Eq)] pub struct
    HistoryState { pub run_at: Option<DateTime<Utc>>, pub done_at:
    Option<DateTime<Utc>>, pub error: Option<HistoryErrorCode>, pub
    indexed: u64 }`.
  - `impl HistoryState { pub fn complete(&self) -> bool; pub fn
    next_run(&self, enabled: bool, now: DateTime<Utc>) ->
    Option<DateTime<Utc>> }`.
  - `pub const HISTORY_RESCAN: TimeDelta` (1 day), `pub const
    HISTORY_RETRY: TimeDelta` (30 minutes).
  - `Account.history: HistoryState`.
  - `JobKind::HISTORY_INDEX: &'static str = "history_index"`.

- [ ] **Step 1: Write the failing tests** in `domain/src/history.rs`
  (`#[cfg(test)] mod tests`), with `t0()` = 2026-12-20 10:00 UTC:
  - `off_never_runs`: any state, `next_run(false, t0)` is `None`.
  - `never_run_runs_now`: default state, `Some(t0)`.
  - `complete_runs_a_day_later`: `run_at` t0-2h, `done_at` t0-1h, no
    error: `Some(t0 - 1h + 1 day)`.
  - `complete_with_failed_mails_runs_a_day_later`: same with
    `MailsFailed`: same result; same with `ListingCut`.
  - `aborted_retries_after_30_minutes`: `run_at` t0-10min, `done_at`
    `None`, `TooManyFailures`: `Some(t0 + 20min)`.
  - `aborted_after_a_complete_pass_retries_after_30_minutes`: `done_at`
    t0-1 day, `run_at` t0-10min, `Reconnect`: `Some(t0 + 20min)`.
  - `stopped_without_error_runs_now`: `run_at` t0-10min, `done_at`
    older, no error: `Some(t0)`.
  - `error_code_round_trip`: every variant `parse(as_str())` back;
    `parse("other")` is `None`; the six strings of Global Constraints.
  - In `job.rs` tests: `JobKind::new(JobKind::HISTORY_INDEX)` is `Ok`.

- [ ] **Step 2: Run them to see them fail**

  Run: `cargo test -p domain history`
  Expected: compile error, `HistoryState` not found.

- [ ] **Step 3: Implement** `history.rs` as in Interfaces. `complete()`
  is `done_at.is_some_and(|d| run_at.is_none_or(|r| d >= r))`.
  `next_run` follows the spec's four ordered branches. Add the field to
  `Account` and fill it with `HistoryState::default()` in the two
  `Account` literals (Task 2 reads the real columns).

- [ ] **Step 4: Run the tests**

  Run: `cargo test -p domain && cargo build --workspace`
  Expected: PASS, build ok.

- [ ] **Step 5: Commit** `feat(domain): add the history state and its due rule`

### Task 2: Store the history state

**Files:**

- Create: `adapters/sqlite/migrations/0022_account_history.sql`
- Modify: `ports/src/accounts.rs:110-115` (doc, two new methods),
  `adapters/sqlite/src/accounts.rs` (`COLUMNS` 27-28, mapper 30-55,
  `set_history` 298-331, new methods),
  `application/src/testing.rs` (`InMemoryAccounts`, 3562-3583 and
  3862-3885)
- Test: `adapters/sqlite/src/accounts.rs` tests,
  `adapters/sqlite/src/schema_tests.rs`

**Interfaces:**

- Consumes: `HistoryState`, `HistoryErrorCode` (Task 1).
- Produces on `AccountRepository`:
  - `set_history` (signature unchanged): on `enabled == true`, also sets
    `history_done_at` and `history_error` to `NULL`, even when the
    switch was already on; the audit is still written on change only.
  - `async fn start_history(&self, id: AccountId, at: DateTime<Utc>) ->
    Result<bool, RepositoryError>`: `run_at = at`, `error = NULL`;
    `false` when the account is unknown or being removed.
  - `async fn record_history(&self, id: AccountId, indexed: u64,
    done_at: Option<DateTime<Utc>>, error: Option<HistoryErrorCode>) ->
    Result<bool, RepositoryError>`: `indexed` added, `done_at` set only
    when `Some`, `error` set as given (`None` clears it); `false` when
    unknown or being removed.
  - `InMemoryAccounts` gets the same behavior, and a reader
    `history(id) -> HistoryState` for tests.

- [ ] **Step 1: Migration test** in `schema_tests.rs`:
  `migration_0022_adds_history_columns`: an account inserted with
  `account(..)` reads `history_run_at`, `history_done_at`,
  `history_error` as `NULL` and `history_indexed` as `0`.

- [ ] **Step 2: Repository tests** in `accounts.rs`:
  - `history_state_round_trips`: `start_history(t0)`, then
    `record_history(5, None, None)`, then `record_history(3, Some(t1),
    Some(MailsFailed))`: `get` gives `run_at t0`, `done_at t1`,
    `MailsFailed`, `indexed 8`.
  - `start_history_clears_the_error`.
  - `set_history_on_resets_done_and_error_even_when_on`: on, record
    done and error, on again: both `None`, `indexed` and `run_at` kept,
    one audit row only (from the first change).
  - `set_history_off_keeps_the_state`.
  - `history_writes_skip_a_removing_account`: after `begin_removal`,
    both methods return `false`.
  - In `application/src/accounts/mod.rs` tests, the same reset for
    `InMemoryAccounts` (`set_history_on_resets_the_history_state`).

- [ ] **Step 3: Run them to see them fail**

  Run: `cargo test -p sqlite accounts`, `cargo test -p sqlite schema`,
  `cargo test -p application accounts`
  Expected: FAIL.

- [ ] **Step 4: Implement.** Migration:

  ```sql
  ALTER TABLE accounts ADD COLUMN history_run_at TEXT;
  ALTER TABLE accounts ADD COLUMN history_done_at TEXT;
  ALTER TABLE accounts ADD COLUMN history_error TEXT;
  ALTER TABLE accounts ADD COLUMN history_indexed INTEGER NOT NULL DEFAULT 0;
  ```

  Times through `crate::time::{to_db, from_db}`. An unknown stored code
  is a corrupt row (`corrupt`). `set_history` on: one `UPDATE` setting
  the switch and clearing both columns, in the same transaction as the
  audit insert.

- [ ] **Step 5: Run the tests**

  Run: `mise run ci:server`
  Expected: PASS.

- [ ] **Step 6: Commit** `feat(sqlite): store the history state of an account`

### Task 3: Interrupt a running job

**Files:**

- Modify: `application/src/jobs/handle.rs:89-111`
- Test: `application/src/jobs/mod.rs` tests

**Interfaces:**

- Produces: `pub async fn interrupt(self) -> JobStatus` on `RunningJob`:
  `self.progress.finish(JobStatus::Interrupted, None)`, returns
  `Interrupted`.

- [ ] **Step 1: Test** `running_job_can_be_interrupted`: start a job,
  `step(true)`, `interrupt()`: the stored job is `Interrupted` with
  `done 1`, `finished_at` set, and the last `Event::Job` published says
  `Interrupted`.
- [ ] **Step 2: Run it**, `cargo test -p application jobs`: FAIL.
- [ ] **Step 3: Implement** as in Interfaces; doc comment says it is for
  work stopped before its end (switch off, shutdown).
- [ ] **Step 4: Run** `cargo test -p application jobs`: PASS.
- [ ] **Step 5: Commit** `feat: let a running job end as interrupted`

### Task 4: Gmail inventory without drafts and chats

**Files:**

- Modify: `adapters/gmail/src/provider.rs:561-565`,
  `ports/src/mail_provider.rs:304-311` (doc)
- Test: `adapters/gmail/tests/read.rs` (`mount_all_ids` 389-403, new
  test)

**Interfaces:**

- Produces: the inventory's all-mail listing sends
  `q=-in:drafts -in:chats`. Per-label listings unchanged.

- [ ] **Step 1: Test.** Change `mount_all_ids` to match
  `query_param("q", "-in:drafts -in:chats")` instead of
  `query_param_is_missing("q")`. Add
  `inventory_leaves_out_drafts_and_chats`: the all-mail mock matches
  only with that `q` and `.expect(1)`; the inventory succeeds.
- [ ] **Step 2: Run** `cargo test -p gmail --test read inventory`: FAIL.
- [ ] **Step 3: Implement**: `q: Some("-in:drafts -in:chats".to_owned())`
  on `all`. Port doc: drafts and chats are not part of the inventory.
- [ ] **Step 4: Run** `mise run ci:server`: PASS.
- [ ] **Step 5: Commit** `fix(gmail): leave drafts and chats out of the inventory`

### Task 5: `IndexHistoryMail`

**Files:**

- Create: `application/src/mails/index_history.rs`
- Modify: `application/src/mails/mod.rs` (`mod index_history;`,
  `pub use index_history::*;`), `application/src/mails/process_mail.rs:293`
  (`adopted` becomes `pub(crate)`)

**Interfaces:**

- Consumes: `NewMail`, `Inserted`, `BODY_MAX_CHARS`, `ProcessError`,
  `adopted`, `SyncPolicy::window(SyncFolder::Inbox)`.
- Produces:

  ```rust
  pub struct HistoryMailToIndex {
      pub account: AccountId,
      pub provider: Arc<dyn MailProvider>,
      pub id: ProviderMailId,
  }
  pub enum HistoryIndexed { Stored(MailId), AlreadyKnown, Skipped, AccountGone }
  pub struct IndexHistoryMail(Deps);
  impl IndexHistoryMail {
      pub fn new(deps: Deps) -> Self;
      pub async fn execute(&self, mail: HistoryMailToIndex)
          -> Result<HistoryIndexed, ProcessError>;
  }
  ```

- [ ] **Step 1: Tests**, fixture copied from `index_sent.rs:140-220`,
  `t0()` 2026-12-20 10:00 UTC, `sync_policy()` (inbox window
  `max(index_days, backfill_days)` days):
  - `stores_an_archived_mail_without_classification`: `Archive`,
    unread: one row, `source Inbox`, location `Archive`, `is_read
    Some(false)`, `NotAsked`, no category, no action, no audit entry,
    `ScriptedClassifier::requests()` empty.
  - `folder_mail_keeps_its_folder`: `Location::Folder("Travel")`.
  - `adopts_a_live_tag`: tag `" Work "` with a live `work` tag:
    category `work`, `AiOutcome::Adopted`.
  - `ignores_a_dead_tag`: `oldtag`: no category, `NotAsked`.
  - `stores_an_old_inbox_mail`: `Inbox`, `received_at` one day before
    the window: stored.
  - `skips_an_inbox_mail_inside_the_window`: `Inbox`, `received_at`
    t0-1h: `Skipped`, nothing stored.
  - `skips_sent_junk_and_trash`: each gives `Skipped`.
  - `known_mail_is_not_fetched`: no `fetch` in `calls()`.
  - `a_mail_stored_meanwhile_is_known`: `mails.already_known_on_insert()`:
    `AlreadyKnown`.
  - `fetch_error_is_returned`, `long_body_is_cut`,
    `removed_account_is_gone`: as in `index_sent.rs`.
- [ ] **Step 2: Run** `cargo test -p application index_history`: FAIL.
- [ ] **Step 3: Implement** in the order of the spec (exists, fetch,
  location guard, inbox window guard against `deps.clock.now()`, live
  tags from `deps.tags.list()`, insert). An adopted tag stores what
  `ProcessMail` stores for one (`process_mail.rs:128-133`): category,
  `AiOutcome::Adopted`, no classification, no usage; `classified_at`
  and `ai_tried_at` as `ProcessMail` sets them for that case. No
  action, no audit entry.
- [ ] **Step 4: Run** `cargo test -p application index_history`: PASS.
- [ ] **Step 5: Commit** `feat: store a history mail without Claude`

### Task 6: `IndexHistory`, one pass for one account

**Files:**

- Create: `application/src/history/mod.rs`, `application/src/history/pass.rs`
- Modify: `application/src/lib.rs` (`pub mod history;`,
  `pub use history::*;`, doc bullet),
  `application/src/sync/runtime.rs` (field and `Default`)

**Interfaces:**

- Consumes: Tasks 1, 2, 3, 5; `StartJob`, `RunningJob`, `Progress`
  (`set_total`, `step`, `count`, `flush`); `INVENTORY_LIMIT`; provider
  opening as in `sync/account.rs:548-570` (`Ok(None)` and
  `CredentialsError::Undecryptable`: `Aborted(Reconnect)`;
  `CredentialsError::Repository`: `Err`).
- Produces:
  - `SyncRuntime.history: Mutex<HashMap<AccountId, JobId>>`, the
    running history job per account, with
    `pub fn history_job(&self, id: AccountId) -> Option<JobId>`.
  - `pub const HISTORY_CHUNK: usize = 25;`,
    `pub const HISTORY_MAX_FAILURES: u32 = 10;`
  - `pub enum HistoryEnd { Complete, Aborted(HistoryErrorCode), Stopped }`
  - `pub struct IndexHistory(Deps)`, `new(deps)`,
    `pub async fn execute(&self, account: AccountId, stop: &dyn StopSignal)
    -> Result<HistoryEnd, RepositoryError>`.

  Behavior, in order: `start_history(now)` (false: `Stopped`); start the
  job (`total None`), insert into `SyncRuntime.history`, publish
  `AccountsChanged`; open the provider (credentials as above, open
  error mapped as below); `inventory`; keep
  `Inbox | Archive | Folder(_)` items, drop `location: None`; `known`
  in pages of 1,000 ids, counted in `known`; `set_total`; chunks of 25,
  each starting with the stop signal and an `accounts.get` (gone or
  switch off: `Stopped`); per mail `IndexHistoryMail`; after each chunk
  `record_history(chunk_stored, None, None)`. End: `record_history(0,
  Some(now), code)` for `Complete` (code `ListingCut` when
  `!complete.present || !complete.locations`, else `MailsFailed` when
  any failed, else `None`), `record_history(n, None, Some(code))` for
  `Aborted`, where `n` is the mails stored in the cut chunk and not
  recorded yet; nothing for `Stopped` (it is only seen at a checkpoint,
  after the chunk was recorded). Job: `finish(Ok(()))`,
  `finish(Err(JobError(code.as_str().to_owned())))`, or `interrupt()`. Remove from
  `SyncRuntime.history` and publish `AccountsChanged` on every end.

  Error mapping: `Reconnect` → `reconnect`, `Unavailable` →
  `unavailable`, other inventory or open errors → `listing_failed`;
  per mail `NotFound` → skipped, `Rejected`/`Failed` → failed and the
  streak grows, 10 in a row → `too_many_failures`; `Reconnect` or
  `Unavailable` on a fetch aborts with that code. A storage error ends
  the pass with `Err`, after finishing the job as failed (`storage`)
  and clearing the map; no history code is written, so the loop tries
  again at its next round.

- [ ] **Step 1: Tests** (`FakeMailProvider`, `InMemoryAccounts`,
  `InMemoryMails`, `InMemoryJobs`, `RecordingBus`, `StopFlag`), one
  account with history on:
  - `indexes_inbox_archive_and_folders_only`: inventory with Inbox
    (old), Archive, Folder, Sent, Junk, Trash and one known mail: three
    stored; job `total 3`, counters `indexed 3`, `known 1`; `Complete`;
    `done_at` now, `indexed 3`.
  - `failed_mail_still_completes`: `fail_on("fetch m2", Failed)`:
    `Complete`, `MailsFailed`, job `failed 1`.
  - `ten_failures_in_a_row_abort`: 2 good, then 10 failing, then 1
    good: `Aborted(TooManyFailures)`, `done_at` unchanged, `indexed 2`
    (the cut chunk is recorded), job status `failed`.
  - `failures_with_a_success_between_do_not_abort`: 9 failing, 1 good,
    9 failing: `Complete`.
  - `reconnect_aborts_without_marking_the_account`: fetch `Reconnect`:
    `Aborted(Reconnect)`, account `last_error` and status unchanged.
  - `unavailable_inventory_aborts`, `failed_inventory_is_listing_failed`.
  - `cut_inventory_completes_as_listing_cut`: `cut_inventory` with
    `present: false`; and with `locations: false`.
  - `fetch_not_found_is_skipped`: counters `skipped 1`, job `failed 0`.
  - Test hook, added to `testing.rs`: `FakeMailProvider::on_fetch(&self,
    id: &str, hook: impl Fn() + Send + Sync + 'static)`, run (once)
    before the fetch of that id; and synchronous helpers on
    `InMemoryAccounts` for hooks: `set_history_now(id, bool)` and
    `begin_removal_now(id)`.
  - `switch_off_stops_at_the_checkpoint`: 30 mails, hook on the fetch
    of the 10th turns the switch off: 25 stored, `Stopped`, job
    `interrupted`, `done_at` unchanged.
  - `switch_off_then_on_before_the_checkpoint_goes_on`: hooks turn it
    off at the 10th fetch and on at the 20th: `Complete`, 30 stored.
  - `removed_account_stops`: hook removes the account at the 10th
    fetch: `Stopped` at the next checkpoint, no fetch after the 25th,
    job `interrupted`.
  - `stop_signal_stops`: hook calls `StopFlag::stop()` at the 10th
    fetch: 25 stored, `Stopped`, job `interrupted`, then
    `history(id).next_run(true, now)` is now.
  - `never_writes_to_the_mailbox`: no `calls()` line starts with
    `move_to`, `set_tag`, `set_read` or `set_locked`.
  - `running_job_is_visible_then_cleared`: `history_job` is `Some`
    during the pass (read from a fetch hook or the first
    `AccountsChanged`), `None` after.
  - `does_not_take_the_account_lock`: hold `deps.sync.account(id)`
    during the pass: the pass completes.
- [ ] **Step 2: Run** `cargo test -p application history`: FAIL.
- [ ] **Step 3: Implement** `pass.rs` as in Interfaces; chunk
  processing sequential (the spec leaves it to the builder; sequential
  keeps the failure streak exact).
- [ ] **Step 4: Run** `mise run ci:server`: PASS.
- [ ] **Step 5: Commit** `feat: index an account's history in one pass`

### Task 7: History in the accounts use cases

**Files:**

- Modify: `application/src/deps.rs` (field),
  `application/src/accounts/set_history.rs`,
  `application/src/accounts/list_accounts.rs`, every `Deps { .. }`
  literal (`grep -rn "resync_waker:" server/crates`, 21 places plus
  those Tasks 5 and 6 added; tests get `RecordingWaker::new()`),
  `app/src/main.rs` (`let history_wake = Arc::new(Notify::new());` next
  to `sync_wake`, and `history_waker:
  Arc::new(system::NotifyWaker(history_wake.clone()))`; Task 8 hands
  `history_wake` to the loop)

**Interfaces:**

- Produces:
  - `Deps.history_waker: Arc<dyn SyncWaker>`.
  - `pub struct HistoryView { pub state: HistoryState, pub job:
    Option<JobId>, pub next_run_at: Option<DateTime<Utc>> }` in
    `application/src/history/mod.rs`, with `pub fn history_view(deps:
    &Deps, account: &Account) -> HistoryView`.
  - `AccountList.history: HashMap<AccountId, HistoryView>`.
  - `history_view`: `job` from `deps.sync.history_job`; `next_run_at`
    is `None` while a job runs, else `state.next_run(enabled,
    deps.clock.now())`.
  - `SetHistory::execute` returns `Result<(Account, Option<PruneState>,
    HistoryView), HistoryError>`; the returned account carries the reset
    state (re-read after the write).

- [ ] **Step 1: Tests** in `application/src/accounts/mod.rs`:
  - `switching_history_on_wakes_the_task`: one wake; on again: two
    wakes, and `AccountsChanged` published both times, one audit entry.
  - `switching_history_off_wakes_once_on_change`: off when on: one
    wake; off again: no new wake, no event.
  - `history_view_reports_next_run_and_job`: never run, enabled:
    `next_run_at` now, `job None`; with `SyncRuntime.history` holding a
    job: `job Some`, `next_run_at None` (a running pass has no next
    run); disabled: `next_run_at None`.
  - `list_accounts_carries_history_views`.
- [ ] **Step 2: Run** `cargo test -p application accounts`: FAIL.
- [ ] **Step 3: Implement.** Add the field to every literal first
  (`cargo build --workspace --all-targets` lists the rest).
- [ ] **Step 4: Run** `mise run ci:server`: PASS.
- [ ] **Step 5: Commit** `feat: wake the history task and report its state`

### Task 8: The history loop

**Files:**

- Create: `app/src/history.rs`
- Modify: `app/src/main.rs` (`mod history;` next to `mod sync;`;
  `serve` takes `history_wake`; 308-340: `spawn_history`, join and
  panic warning)

**Interfaces:**

- Consumes: `IndexHistory`, `HistoryState::next_run`, `NotifyWaker`,
  `WatchStop`, `sync::sleep_or_forever`, `sync::shutdown_signaled`.
- Produces: `pub fn spawn_history(deps: Deps, notify: Arc<Notify>,
  shutdown: watch::Receiver<bool>) -> JoinHandle<()>`.

  Loop: list accounts; for each in id order whose `next_run(enabled,
  now) <= now`, run `IndexHistory` (a `RepositoryError` is logged with
  code `history_pass_failed` and the account id, never mail data);
  then always wait, until the earliest `next_run` still in the future,
  at most 60 s (`HISTORY_TICK`), or a `notify`, or shutdown; an
  account still due (after a storage error) waits the full tick. Each
  pass logs `info!` at its end with the account id and the
  `HistoryEnd` (the counts are in the job).

- [ ] **Step 1: Tests** in `app/src/history.rs` (tokio test, fakes from
  `application::testing`):
  - `runs_a_due_account_and_skips_a_disabled_one`: two accounts, one on:
    one `history_index` job, for the enabled account.
  - `wakes_on_notify`: the loop idles (account complete), then
    `set_history` on and `notify_one()`: a new pass runs before 60 s
    (paused tokio clock).
  - `stops_on_shutdown`: shutdown sent: the handle ends.
- [ ] **Step 2: Run** `cargo test -p app history`: FAIL.
- [ ] **Step 3: Implement** as in Interfaces, shaped like
  `spawn_sync`.
- [ ] **Step 4: Run** `mise run ci:server`: PASS.
- [ ] **Step 5: Commit** `feat(app): run the history task in the background`

### Task 9: API, contract and documentation

**Files:**

- Modify: `http/src/accounts.rs` (`AccountDto` 70-113, `new` 171-186,
  `list_accounts` 244-265, `set_account_history` 343-367),
  `http/tests/accounts.rs`, `api/openapi.json` (generated),
  `client/src/lib/api/schema.d.ts` (generated), `README.md` (Sync
  section 249, Accounts 620, Jobs 166, Configuration untouched)

**Interfaces:**

- Produces:

  ```rust
  #[derive(Debug, Serialize, ToSchema)]
  pub struct HistoryDto {
      pub running: bool,
      #[schema(required = true, nullable)] pub job_id: Option<i64>,
      pub indexed: u64,
      #[schema(required = true, nullable)] pub last_run_at: Option<DateTime<Utc>>,
      #[schema(required = true, nullable)] pub done_at: Option<DateTime<Utc>>,
      #[schema(required = true, nullable)] pub next_run_at: Option<DateTime<Utc>>,
      #[schema(required = true, nullable)] pub error: Option<HistoryErrorDto>,
  }
  ```

  `HistoryErrorDto` a snake_case enum of the six codes.
  `AccountDto.history: HistoryDto`; `AccountDto::new(account, prune,
  history: HistoryView)`.

- [ ] **Step 1: Tests** in `http/tests/accounts.rs`:
  - `account_lists_its_history_state`: a fresh account:
    `history.running false`, `indexed 0`, `next_run_at null`
    (disabled), `error null`.
  - `enabling_history_reports_next_run`: `PUT .../history {enabled:
    true}`: `history.next_run_at` is the harness clock's now.
  - `history_error_is_a_code`: an account with `record_history(..,
    Some(TooManyFailures))`: `"error": "too_many_failures"`.
- [ ] **Step 2: Run** `cargo test -p http-api --test accounts history`:
  FAIL.
- [ ] **Step 3: Implement** the DTOs and their `From` impls.
- [ ] **Step 4: Regenerate the contract**: `mise run openapi`, then in
  `client/`: `npm run generate && npm run check:contract`. Use the
  `contract-checker` agent to confirm no breaking change beyond the
  added field.
- [ ] **Step 5: Documentation**, `README.md`:
  - a "History" subsection under Sync: what is indexed (inbox older
    than the window, archive, folders or labels), what is not (sent,
    drafts, chats, junk, trash), off by default per account, runs to
    the end then daily, retry after 30 minutes, the error codes, no
    Claude and no write to the mailbox, ignores the sync pause and
    dry-run, the first pass can take hours and grow the database;
  - Accounts: `PUT /accounts/{id}/history` on also restarts a pass;
    `history` in the account;
  - Jobs: the `history_index` kind and its counters.
  Lint with `npx markdownlint-cli2 README.md`.
- [ ] **Step 6: Run** `mise run ci` (from the worktree, after `npm ci`
  in `client/`): PASS.
- [ ] **Step 7: Commit** `feat(api): expose the history state of an account`
