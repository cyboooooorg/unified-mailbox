# Full Resync and Mailbox Inventory (PR A) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A daily and manual full resync per account: relist the index
window, reconcile it, index, then take an inventory of the whole
mailbox and reconcile every stored row with it (location, read state,
`gone_since`), followed as a `resync` job with counters.

**Architecture:** Pure rules in `domain` (`inventory_step`,
`ResyncPhase`). A persisted `resync` row per account drives the phase;
`SyncAll` picks a full pass for due accounts and reports finished runs
to the resync jobs kept in `SyncRuntime`. `MailProvider::inventory`
replaces `present`; Gmail builds it from label-filtered
`messages.list` calls and the existing `location_of`. Jobs gain a
`counters` map. The label check is PR B, not here.

**Tech Stack:** Rust workspace (`server/`), sqlx/SQLite, wiremock for
Gmail, tokio tests with the fakes of `application/src/testing.rs`,
axum + utoipa for the route and the contract.

**Spec:** `docs/superpowers/specs/2026-12-10-full-resync-design.md`

## Global Constraints

- Branch `feat/full-resync` (the spec commit is already on it);
  Conventional Commits, scopes `domain`, `sqlite`, `gmail`, `http`,
  `api`, `app`, or none; footers `Refs: #111`, `Refs: #117`; the last
  commit `Closes: #117`.
- `domain` free of I/O; `application` depends only on `domain` and
  `ports`.
- Test data invented (`example.test`, ids like `m1`); no real network.
- Logs carry codes and counters only: never a mail id, subject or
  address. Codes: `inventory_cut`, `inventory_empty`, `inventory_failed`.
- Values verbatim from the spec: `RESYNC_INTERVAL_HOURS` default 24,
  bounds `0..=168`, `0` = manual only; inventory limit 500,000 ids per
  listing; full pass lists both folders over `max(window(Inbox),
  window(Junk))` with limit 20,000 (`FULL_LIMIT`); no `locate` in a
  full pass; migration `0013_resync.sql`; job kind `resync`; route
  `POST /api/v1/sync/resync` → 202 `JobStartedDto`.
- The resync never writes to the mailbox and runs the same in dry-run;
  no new `ActionOrigin`.
- Audit: location changes only, actor `Actor::mailbox(account.id,
  &account.email)`, action `moved` or `rescued`, as `Reconcile` does;
  nothing for read state, `gone_since`, the request or the job.
- Writes go through `MailRepository::reconcile` (compare-and-set,
  `touched_at < reconcile_from`, pending skipped); never another write
  path.
- An API change regenerates `api/openapi.json` and the client's
  generated code in the same commit (`contract-checker`).
- `mise run ci` green at the end of every task.
- Job counters keys in this PR: `new`, `moved`, `read`, `gone`,
  `back`, `inventory_cut`, `inventory_failed`.

## Review Focus

1. A Gmail answer that lists zero ids without an error while the
   account has stored rows: it would mark every row gone. The step
   treats an empty `present` listing over a non-empty store as cut
   (warn `inventory_empty`). Test in Task 5.
2. The first cycle after the upgrade: every account has no `resync`
   row, so all are due at once, some still in their initial indexing
   (`sync_state.days` below the window). The full pass must keep the
   `set_days` rules. Test in Task 6.
3. A resync requested while a run is under way: the run started before
   the request must not end the new request's job, and the account
   must run again. Test in Task 6 (repository) and Task 7 (job).
4. An account removed, or left without credentials, while a job covers
   it: the job must not hang. Test in Task 7.
5. A server write landing while the inventory is listed (minutes on a
   large box): the `touched_at` guard taken before `inventory()` must
   keep it. Test in Task 5.

---

### Task 1: Domain rules for the inventory and the resync phase

**Files:**
- Modify: `server/crates/domain/src/reconcile.rs` (types, `inventory_step`)
- Create: `server/crates/domain/src/resync.rs`; export in `domain/src/lib.rs`
- Modify: `server/crates/domain/src/sync.rs` (`SyncPolicy.resync_interval`), `server/crates/app/src/config.rs:168` (placeholder value)
- Modify: `server/crates/domain/src/job.rs` (`JobKind::RESYNC` or the existing constant style used for `sync`)

**Interfaces:**
- Produces, in `domain::reconcile`:
  - `pub struct Inventoried { pub provider_id: ProviderMailId, pub key: Option<MessageKey>, pub location: Option<Location>, pub is_read: Option<bool> }`
  - `pub struct InventoryComplete { pub present: bool, pub locations: bool, pub read: bool }` (`Copy`)
  - `pub fn inventory_step(stored: &Stored, found: Option<&Inventoried>, complete: InventoryComplete) -> ReconcileStep` (returns `Update` or `Nothing`, never `Locate`)
- Produces, in `domain::resync`:
  - `pub struct ResyncState { pub requested_at: Option<DateTime<Utc>>, pub classify: bool, pub started_at: Option<DateTime<Utc>>, pub inventoried_at: Option<DateTime<Utc>>, pub last_done_at: Option<DateTime<Utc>> }` (`Default`)
  - `pub enum ResyncPhase { Idle, Due { classify: bool }, Inventory { started_at: DateTime<Utc> } }`
  - `impl ResyncState { pub fn phase(&self, now: DateTime<Utc>, interval: Option<Duration>) -> ResyncPhase }`
- Produces: `SyncPolicy { …, pub resync_interval: Option<std::time::Duration> }`.

- [ ] **Step 1: Write the failing tests** in the `tests` modules:

```rust
// reconcile.rs
const ALL: InventoryComplete = InventoryComplete { present: true, locations: true, read: true };
#[test] fn inventory_moves_an_archived_row() // stored Inbox, found Archive → Update{location: Some(Archive), ..}
#[test] fn inventory_moves_folder_to_folder() // Folder("a") → Folder("b")
#[test] fn inventory_junk_to_inbox_is_rescued() // review: Some(Review::Rescued)
#[test] fn inventory_writes_read_from_null() // stored is_read None, found Some(true) → is_read Some(true)
#[test] fn inventory_marks_an_absent_row_gone() // None, ALL → gone: Some(true)
#[test] fn inventory_leaves_a_gone_row_gone() // stored.gone, None → Nothing
#[test] fn inventory_clears_gone_when_found() // stored.gone, found same place → gone: Some(false)
#[test] fn inventory_cut_presence_concludes_no_absence() // present: false, None → Nothing
#[test] fn inventory_cut_locations_keep_location_but_write_read() // locations: false, found Archive + read → only is_read
#[test] fn inventory_cut_read_keeps_read() // read: false → no is_read
#[test] fn inventory_takes_new_id_and_key_from_a_key_match() // found.provider_id differs → provider_id Some(new)
// resync.rs
#[test] fn never_done_is_due() // default state, Some(24h) → Due{classify: false}
#[test] fn done_within_interval_is_idle()
#[test] fn done_past_interval_is_due()
#[test] fn manual_only_is_idle_until_requested() // interval None, last_done None → Idle
#[test] fn request_is_due_with_its_classify_flag() // requested_at Some, classify true → Due{classify: true}
#[test] fn started_run_is_inventory() // started_at Some → Inventory{started_at}
```

- [ ] **Step 2: Run** `cargo test -p domain` — FAIL (types missing).
- [ ] **Step 3: Implement.** `inventory_step`: absent → `Update{gone: Some(true)}` only when `complete.present && !stored.gone`; found → location when `complete.locations`, the found location is `Some` and differs (`review = Rescued` when stored `Junk` and found `Inbox`), `is_read` when `complete.read`, found `Some` and different from the stored value (including `None`), `gone: Some(false)` when `stored.gone`, `provider_id`/`message_key` when they differ; empty update → `Nothing`. Phase order: `started_at` set → `Inventory`; else `requested_at` set → `Due{classify}`; else `last_done_at` unset or older than `interval` → `Due{classify: false}` (`interval` `None` → `Idle`); else `Idle`. Add `resync_interval` to every `SyncPolicy` literal: tests, `testing::sync_policy()` (`Some(24 h)`), and `server/crates/app/src/config.rs:168` with a fixed `Some(Duration::from_secs(24 * 3600))` until Task 8 reads the variable.
- [ ] **Step 4: Run** `cargo test -p domain` — PASS; `mise run ci` green.
- [ ] **Step 5: Commit** `feat(domain): add the inventory step and the resync phase`.

### Task 2: Job counters

**Files:**
- Modify: `server/crates/domain/src/job.rs` (`JobProgress`)
- Modify: `server/crates/application/src/jobs/handle.rs` (`Progress::count`, `JobHandle::start`, `RunningJob`)
- Create: `server/crates/adapters/sqlite/migrations/0013_resync.sql` (jobs part)
- Modify: `server/crates/adapters/sqlite/src/jobs.rs` (read and write `counters`)
- Modify: `server/crates/http/src/jobs.rs` (`JobDto.counters`, also carried by the SSE job event), `api/openapi.json`, client generated code

**Interfaces:**
- Produces: `JobProgress { done, failed, total, pub counters: BTreeMap<String, u64> }`; it loses `Copy` (keeps `Clone`, `Default`).
- Produces: `Progress::count(&self, name: &str, n: u64)` (adds; saved and published like `step`).
- Produces: `JobHandle::start(self) -> RunningJob`; `RunningJob::progress(&self) -> Arc<Progress>`; `RunningJob::finish(self, outcome: Result<(), JobError>) -> impl Future<Output = JobStatus>`. `JobHandle::run` is rewritten over them (same behavior, panics still caught).
- Produces: `JobDto.counters: Option<BTreeMap<String, u64>>`, `None` when empty.

- [ ] **Step 1: Write the failing tests:**
  - `handle.rs`: `count_adds_and_is_saved_at_finish` — `count("moved", 2)`, `count("moved", 1)`, finish → stored job `counters == {"moved": 3}`; `started_job_finishes_succeeded` — `start()`, `progress().step(true)`, `finish(Ok(()))` → `Succeeded`, `done == 1`.
  - sqlite jobs tests: `counters_round_trip` (save_progress then get) and `job_without_counters_reads_empty`.
  - http: `job_dto_has_counters_only_when_some` (empty → field absent or null, per the DTO's serde attributes).
- [ ] **Step 2: Run** `cargo test -p application -p sqlite -p http` — FAIL.
- [ ] **Step 3: Implement.** Migration first line: `ALTER TABLE jobs ADD COLUMN counters TEXT;` (JSON object, NULL when empty). Fix the compile errors from the lost `Copy` by cloning. Regenerate the contract and the client code (`contract-checker`).
- [ ] **Step 4: Run** `mise run ci` — green, contract regenerated.
- [ ] **Step 5: Commit** `feat(api): add counters to jobs`.

### Task 3: Resync repository and inventory rows

**Files:**
- Modify: `server/crates/adapters/sqlite/migrations/0013_resync.sql` (resync table)
- Create: `server/crates/ports/src/resync.rs`; `server/crates/adapters/sqlite/src/resync.rs`
- Modify: `server/crates/ports/src/mails.rs`, `server/crates/adapters/sqlite/src/mails.rs` (`inventory_rows`)
- Modify: `server/crates/application/src/deps.rs` and `testing.rs` (`InMemoryResync`, `InMemoryMails::inventory_rows`); wiring in `app` like `SyncStateRepository`

**Interfaces:**
- Produces: `trait ResyncRepository: Send + Sync` (async):
  - `get(&self, account: AccountId) -> Result<ResyncState, RepositoryError>` (no row → default)
  - `request(&self, account: AccountId, at: DateTime<Utc>, classify: bool)`: sets `requested_at = at` and `classify = stored classify || classify` (an automatic run never lowers a manual request's `true`)
  - `start(&self, account: AccountId, at: DateTime<Utc>)`: `started_at = at` when unset
  - `done(&self, account: AccountId, started_at: DateTime<Utc>)`: `last_done_at = started_at`, clears `started_at`, `inventoried_at`; clears `requested_at` and `classify` only when `requested_at <= started_at`
  - `Deps.resync: Arc<dyn ResyncRepository>`, next to `Deps.sync_state` (`application/src/deps.rs:67`)
- Produces: `MailRepository::inventory_rows(&self, account: AccountId, after: Option<MailId>, limit: usize) -> Result<Vec<ReconcileRow>, RepositoryError>` — rows of the account with `action_status IS NOT 'pending'`, `id > after`, ordered by id, gone rows included.

- [ ] **Step 1: Write the failing tests** (sqlite and in-memory, same cases):
  - `get_without_row_is_default`;
  - `request_then_start_then_done_clears_the_request`;
  - `done_keeps_a_request_made_during_the_run` — `start(t1)`, `request(t2 > t1)`, `done(t1)` → `requested_at == Some(t2)`, `last_done_at == Some(t1)`;
  - `request_keeps_classify_true`;
  - `row_removed_with_its_account` (cascade);
  - `inventory_rows_pages_by_id_skips_pending_keeps_gone` — 3 rows, one pending, one gone, `limit 1` paging returns the two others in id order;
  - `migration_keeps_existing_rows`.
- [ ] **Step 2: Run** `cargo test -p sqlite -p application` — FAIL.
- [ ] **Step 3: Implement.** Table: `resync (account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE, requested_at TEXT, classify INTEGER NOT NULL DEFAULT 0 CHECK (classify IN (0, 1)), started_at TEXT, inventoried_at TEXT, last_done_at TEXT)`; times stored like the other tables (millisecond RFC 3339). `inventoried_at` is unused until PR B.
- [ ] **Step 4: Run** `mise run ci` — green.
- [ ] **Step 5: Commit** `feat(sqlite): store the resync state and page inventory rows`.

### Task 4: `MailProvider::inventory` (port, fake, Gmail)

**Files:**
- Modify: `server/crates/ports/src/mail_provider.rs` (add `inventory`, remove `present`)
- Modify: `server/crates/application/src/testing.rs` (`FakeMailProvider::inventory`, `cut_inventory`)
- Modify: `server/crates/adapters/gmail/src/provider.rs`; `server/crates/app/src/sync.rs:333` test provider; every other `present` impl and test
- Test: `server/crates/adapters/gmail/tests/read.rs`

**Interfaces:**
- Produces: `pub struct Inventory { pub mails: Vec<Inventoried>, pub complete: InventoryComplete }` in `ports`; `async fn inventory(&self, limit: usize) -> Result<Inventory, MailProviderError>` on `MailProvider` (doc: every message id, spam and trash included, with its location and read state; Outlook and IMAP list every folder, #27, #28).
- Produces: `FakeMailProvider::cut_inventory(&self, complete: InventoryComplete)` (flags returned by the next calls); `inventory` returns every stored mail with `Some(location)`, `Some(is_read)`, records `"inventory {limit}"` in `calls()`.

- [ ] **Step 1: Write the failing Gmail tests** (wiremock, invented ids and labels; the label list holds `Label_1 = "Clients"`, `Label_2 = "Clients/Acme"`, `Label_9 = "Mailbot/newsletter"`):
  - `inventory_maps_locations_from_label_listings` — `m1` in `INBOX` and `Label_1` → `Inbox`; `m2` in `Label_2` only → `Folder("Clients/Acme")`; `m3` in `TRASH` → `Trash`; `m4` in `SPAM` → `Junk`; `m5` in `SENT` → `Sent`; `m6` in no listed label (only in the all-ids listing) → `Archive`; `m7` in `Label_9` only → `Archive` (own labels are not folders); all flags `true`;
  - `inventory_reads_unread_from_the_unread_label` — `is_read == Some(false)` for ids in `UNREAD`, `Some(true)` otherwise;
  - `inventory_cut_flags` — a `nextPageToken` past `limit` on `INBOX` → `locations: false`; on `UNREAD` → `read: false`; on the all-ids listing → `present: false`;
  - `inventory_sends_label_ids_and_include_spam_trash` — request matchers on `labelIds` and `includeSpamTrash=true`.
- [ ] **Step 2: Run** `cargo test -p gmail` — FAIL.
- [ ] **Step 3: Implement** with `list_ids` (`ListQuery { q: None, label_id: Some(id), include_spam_trash: true }`) for `INBOX`, `SPAM`, `TRASH`, `SENT`, each `labels.user_labels()` entry that is not `is_own`, and `UNREAD`; then the all-ids listing. Gather each id's label ids, then `location_of(&ids, &user_labels_of_this_mail)`. An id seen in a label listing but not in the all-ids listing is kept. Remove `present` from the trait, Gmail, fakes and tests.
- [ ] **Step 4: Run** `mise run ci` — green.
- [ ] **Step 5: Commit** `feat(gmail): take an inventory of the mailbox from label listings`.

### Task 5: Inventory reconciliation step

**Files:**
- Create: `server/crates/application/src/sync/inventory.rs`
- Modify: `server/crates/application/src/sync/reconcile.rs` (share `write`; `locate: bool` argument)

**Interfaces:**
- Consumes: Task 1 `inventory_step`, Task 3 `inventory_rows`, Task 4 `inventory`.
- Produces: `pub(crate) const INVENTORY_LIMIT: usize = 500_000;` and `pub(crate) struct InventoryReconcile(Deps)` with `execute(&self, account: &Account, provider: &dyn MailProvider, stop: &dyn StopSignal) -> Result<InventoryOutcome, RepositoryError>`; `pub(crate) enum InventoryOutcome { Done(InventoryCounts), Ended(MailProviderError, InventoryCounts), Cut(InventoryCounts) }`; `InventoryCounts { reconciled: ReconcileCounts, cut: bool, failed: bool }`.
- Produces: `Reconcile::execute(…, locate: bool)`: with `false`, a `Locate` step does nothing (no call, no counter).

- [ ] **Step 1: Write the failing tests** (`InMemoryMails`, `FakeMailProvider`, `FixedClock`, `InMemoryAudit`):
  - `old_archived_row_moves_with_a_mailbox_entry` — stored inbox 30 days ago, fake says archive → location archive, one `moved` entry, actor `mailbox`, `location: inbox → archive`;
  - `folder_to_folder_move_is_seen` (#117) — `Folder("a")` → `Folder("b")`;
  - `trashed_then_deleted_row_is_marked_gone` — stored trash, absent → `gone_since` set, no audit entry; next run with the mail back → cleared, counter `back`;
  - `cut_presence_marks_nothing_gone` and `cut_locations_writes_read_only`;
  - `empty_inventory_over_stored_rows_concludes_nothing` — fake empty, flags all `true`, two stored rows → no `gone_since`, `counts.cut == true`, warn `inventory_empty`;
  - `touched_row_is_not_overwritten` — the row's `touched_at` equals the clock's `now()`, which is `reconcile_from` (`FixedClock` does not move; the guard is strict `touched_at < reconcile_from`) → unchanged, no counter;
  - `pending_row_is_untouched`;
  - `inventory_unavailable_ends_the_run` and `inventory_rejected_is_failed` (`counts.failed`, warn `inventory_failed`);
  - `stop_during_rows_cuts`;
  - `dry_run_applies_the_same`;
  - `reconcile_without_locate_calls_no_locate` (in `reconcile.rs` tests).
- [ ] **Step 2: Run** `cargo test -p application sync::inventory` — FAIL.
- [ ] **Step 3: Implement.** `reconcile_from = clock.now()` just before `provider.inventory(INVENTORY_LIMIT)`. Empty `mails` with a non-empty first page of `inventory_rows` → treat `present` and `locations` as `false`, `cut = true`. Index the inventory once (`HashMap` by id and by key); page `inventory_rows` by 1,000; per row, id match first, else key match unless that inventory id is stored for another row (`mails.known` once per page for the key-matched ids); `inventory_step`; write through the shared `write` (counters `moved`, `read`, `gone`, `back`). Any cut flag → warn `inventory_cut`, `cut = true`. `Rejected`/`Failed`/`NotFound` from `inventory` → `Done` with `failed = true`.
- [ ] **Step 4: Run** `mise run ci` — green.
- [ ] **Step 5: Commit** `feat(app): reconcile every stored mail with the mailbox inventory`.

### Task 6: Full pass and scheduling (hard: opus)

**Files:**
- Modify: `server/crates/application/src/sync/account.rs` (`PassKind`, full listing, inventory, resync writes, `PassReport.resync`)
- Modify: `server/crates/application/src/sync/all.rs` (phase per account)

**Interfaces:**
- Consumes: Tasks 1, 3, 5.
- Produces: `pub enum PassKind { Incremental, Full { started_at: Option<DateTime<Utc>> } }` (`None`: the run is due and starts in this pass; `Some(t)`: a run started at `t` resumes); `SyncAccount::execute(&self, account, kind: PassKind, progress, stop)`.
- Produces: `PassReport.resync: Option<ResyncReport>`; `pub struct ResyncReport { pub started_at: DateTime<Utc>, pub status: ResyncStatus, pub counts: ResyncCounts }`; `pub enum ResyncStatus { Done, Pending, Abandoned }` (`Pending`: cut or `Unavailable`; `Abandoned`: no credentials, provider not configured, `Reconnect`, account gone); `ResyncCounts { new: u64, reconciled: ReconcileCounts, inventory_cut: bool, inventory_failed: bool }`: `new` is the pass's `processed`, `reconciled` the sum of the window `Reconcile` and the inventory counts (`PassReport.reconciled` keeps only the window's). `ResyncReport.started_at` is the run's start; a pass that did not reach the start (open failed) reports the clock's `now`.

Full pass, in `SyncAccount` (incremental pass unchanged):

1. Open (no credentials or unconfigured provider → `Abandoned`, no `started_at` write); resume pending.
2. `Full { started_at: None }` → `resync.start(now)`, `started_at = now`; `Some(t)` → `started_at = t`, no write.
3. Both folders listed with `since = now - max(window(Inbox), window(Junk))`, then `min(since, retry_from)`, limit `FULL_LIMIT`; a cut listing warns `sync_listing_cut` and never resets `days`.
4. `Reconcile` with `locate: false`; index as today (same `set_days` and `retry_from` rules).
5. `InventoryReconcile`; `Done` (cut or failed included) → `resync.done(started_at)`, `Done`; `Ended` → pass ends as today: `Pending` on `Unavailable`, `Abandoned` on `Reconnect` or account gone; `Cut` → `Pending`.
6. Lock mirror, finish.

`SyncAll`: per listed account, `resync.get` then `phase(now, policy.resync_interval)`: `Idle` → `Incremental`; `Due` → `Full { started_at: None }`; `Inventory { started_at }` → `Full { started_at: Some(started_at) }`. A storage error reading the state → incremental pass, warn `storage`.

- [ ] **Step 1: Write the failing tests** (through `SyncAll` or `SyncAccount`):
  - `never_resynced_account_gets_a_full_pass` — `calls()` holds `"list Inbox {since} 20000"` and `"list Junk {since} 20000"` with `since = now - max(window(Inbox), window(Junk))` of `testing::sync_policy()`, and `"inventory 500000"`; state `last_done_at == started_at`, `started_at == None`;
  - `idle_account_gets_the_incremental_pass` — no `inventory` call;
  - `full_pass_keeps_initial_indexing_rules` — `days = 0`, 250 unknown mails with `index_per_cycle = 200`: backlog reported, `days` still 0;
  - `full_pass_calls_no_locate`;
  - `cut_full_pass_stays_inventory_and_reruns` — stop raised during the inventory rows → `started_at` kept; next cycle full again with the same `started_at`;
  - `unavailable_during_inventory_keeps_the_run`;
  - `request_during_run_runs_again` — `start(t1)`, `request(t2)`, pass done → next cycle is full again;
  - `interval_zero_runs_only_on_request`;
  - `account_without_credentials_reports_abandoned`.
- [ ] **Step 2: Run** `cargo test -p application sync::` — FAIL.
- [ ] **Step 3: Implement** as above. Update every `execute` call site (tests, `app`) with `PassKind`.
- [ ] **Step 4: Run** `mise run ci` — green.
- [ ] **Step 5: Commit** `feat(app): run a full resync pass when an account is due`.

### Task 7: `RequestResync`, resync jobs and the route (hard: opus)

**Files:**
- Modify: `server/crates/application/src/sync/runtime.rs` (`resync_jobs`)
- Modify: `server/crates/application/src/sync/control.rs` (`RequestResync`)
- Modify: `server/crates/application/src/sync/all.rs` (report passes to the jobs)
- Modify: `server/crates/http/src/sync.rs` (next to `request_sync`), `api/openapi.json`, client generated code
- Modify: `server/crates/app/src/sync.rs` (paused loop)

**Interfaces:**
- Consumes: Task 2 `RunningJob`, `Progress::count`; Task 6 `ResyncReport`.
- Produces: `pub struct ResyncJob { pub created_at: DateTime<Utc>, pub started: bool, pub pending: HashSet<AccountId>, pub job: RunningJob }`; `SyncRuntime.resync_jobs: Mutex<Vec<ResyncJob>>` (std `Mutex`, never held across an `.await`). `SyncAll` takes the whole list out (`std::mem::take`), updates it with its awaits, then puts the jobs still running back in front of any job pushed meanwhile; a request arriving while the list is out finds no unstarted job and starts a new one, which is correct.
- Produces: `RequestResync::execute(&self) -> Result<JobId, RepositoryError>`; route `POST /api/v1/sync/resync` → 202 `JobStartedDto`.

Rules:

- `RequestResync`, under `SyncRuntime.request`: `accounts.list()`; `resync.request(id, now, true)` for each. When the last `ResyncJob` has `started == false`, add the listed accounts to its `pending`, update its total, return its id. Otherwise `StartJob(resync, total = accounts)`, `start()`, push with `created_at = now`. `waker.wake()`. Works while paused (like `RequestSync`); no audit.
- `SyncAll`, at cycle start: every `ResyncJob` gets `started = true`. After the passes, for each job and each pending account:
  - `Done` with `started_at >= created_at` → counters (`new`, `moved`, `read`, `gone`, `back`, `inventory_cut`, `inventory_failed` as 0/1) then `step(true)`, removed from `pending`;
  - `Pending`, or `Done` from an older run → counters only when `started_at >= created_at`, stays;
  - `Abandoned`, or the account no longer listed and not waiting on `retry_at` → `step(false)`, removed;
  - `pending` empty → `finish(Ok(()))`, removed from `resync_jobs`.
- A paused loop runs a cycle when a resync job is waiting with `started == false` (as for a requested sync). A job its first cycle did not finish (backlog, cut, provider waiting) waits for the resume: the pause wins, as in the sync loop spec.

- [ ] **Step 1: Write the failing tests:**
  - `request_creates_one_job_shared_until_a_cycle_starts` — two requests → same id; a request after a cycle started → new id;
  - `job_ends_when_every_account_finished_a_run` — two accounts, one full cycle → `Succeeded`, `done == 2`, counters summed (`moved` from both);
  - `run_started_before_the_request_does_not_end_the_job` — account in `Inventory` since `t0`, request at `t1`: first cycle finishes the old run, job still running; next cycle → `Succeeded`;
  - `removed_account_leaves_the_job_failed` — account removed after the request → `failed == 1`, job `Succeeded` once the others finish;
  - `account_without_credentials_leaves_the_job_failed`;
  - `request_while_paused_runs_a_cycle` (in `app/src/sync.rs` tests, `start_paused`);
  - http: `post_resync_returns_202_with_a_job_id` and `post_resync_needs_a_device_token`.
- [ ] **Step 2: Run** `cargo test -p application -p http -p app` — FAIL.
- [ ] **Step 3: Implement**; regenerate the contract and the client code (`contract-checker`).
- [ ] **Step 4: Run** `mise run ci` — green.
- [ ] **Step 5: Commit** `feat(http): start a full resync as a job`.

### Task 8: Configuration and documentation

**Files:**
- Modify: `server/crates/app/src/config.rs` (`RESYNC_INTERVAL_HOURS`)
- Modify: `README.md` (Configuration table, sync section), `.env.example`, `server/crates/adapters/gmail/README.md`
- Modify: `docs/superpowers/specs/2026-12-09-reconcile-design.md` (Non-goals), `docs/superpowers/specs/2026-12-09-lock-mirror-design.md` (Known limits)

**Interfaces:**
- Produces: `SyncPolicy.resync_interval = None` for `0`, `Some(hours * 3600 s)` otherwise.

- [ ] **Step 1: Write the failing tests** in `config.rs`: `resync_interval_defaults_to_24_hours`, `resync_interval_zero_is_manual_only`, `resync_interval_over_168_is_refused`, `resync_interval_not_a_number_is_refused`.
- [ ] **Step 2: Run** `cargo test -p app config` — FAIL.
- [ ] **Step 3: Implement**, following the other sync variables (bounds checked at startup).
- [ ] **Step 4: Write the docs**:
  - README: the full resync (daily, `POST /api/v1/sync/resync`, what it fixes: mails moved, read or deleted anywhere; `gone_since`; cost about 3,200 Gmail units for 100,000 mails; same in dry-run); the variable in the table; `.env.example` line;
  - Gmail README: `inventory`;
  - reconcile spec: a mail moved outside inbox and junk is now seen by the daily resync (this spec);
  - lock mirror spec: the remaining limit closes with #32 (PR C).
- [ ] **Step 5: Run** `mise run ci` — green.
- [ ] **Step 6: Commit** `feat(app): configure the resync interval` with footer `Closes: #117`.
