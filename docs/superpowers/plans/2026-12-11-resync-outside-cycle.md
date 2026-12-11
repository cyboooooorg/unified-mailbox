# Resync outside the sync cycle Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Full resync passes run in a loop of their own, so the sync
cycle never waits for them (#124).

**Architecture:** A per-account lock in `SyncRuntime` keeps an account's
incremental and full passes apart. `SyncAll` runs incremental passes
only and skips a locked account; a new use case `ResyncAll` runs the
full passes and follows the resync jobs; `app` drives it from a second
loop shaped like the sync loop.

**Tech Stack:** Rust, tokio (in `app` only), `async_lock`, `futures_util`.

**Spec:** `docs/superpowers/specs/2026-12-11-resync-outside-cycle-design.md`
(read it first; also `docs/superpowers/specs/2026-12-10-full-resync-design.md`,
section "Scheduling").

Branch `fix/resync-outside-cycle` (exists, spec committed). The PR
closes #124.

## Global Constraints

- `application` spawns nothing and imports no tokio; only `app` does.
- No change to `SyncAccount`, `PassKind`, `ResyncReport`, the counters,
  `domain`, `ports`, SQLite, HTTP routes or `api/openapi.json`.
- The full pass and the incremental pass of one account never run at
  the same time.
- Expected behavior comes from the spec and the existing tests; moved
  tests keep their assertions.
- Test data invented; no network.
- Commits: Conventional Commits, scope `app`, no emoji, ending with the
  attribution lines of the session.
- `mise run ci` passes at the end of each task (run `npm ci` in
  `client/` once first if `node_modules` is missing).

## Review Focus

1. A resync requested while the sync is paused: the resync loop runs
   one round, the sync loop runs nothing (Task 2 tests).
2. A full pass blocked in its inventory while the other accounts sync
   and a manual sync job ends (Task 1 isolation test).
3. A pass failing on storage every round: its started job ends with a
   failed step, the persisted run stays (Task 1).
4. Shutdown during a long full pass: the resync round gets `STOP_GRACE`
   and is dropped, `main` still awaits both loops (Task 2).
5. An account removed while its full pass waits for the lock: the job
   takes a failed step as today (`removed_account_leaves_the_job_failed`,
   moved in Task 1).

---

### Task 1: Per-account lock, `SyncAll` incremental only, `ResyncAll`

Model: opus (concurrency).

**Files:**

- Modify: `server/crates/application/src/sync/runtime.rs`
- Modify: `server/crates/application/src/sync/all.rs`
- Create: `server/crates/application/src/sync/resync_all.rs`
- Modify: `server/crates/application/src/sync/mod.rs` (module, re-export,
  module doc list)
- Modify: `server/crates/application/src/sync/account.rs` (test
  `HookedProvider` gains an inventory gate)
- Modify: `server/crates/app/tests/prune.rs` (full passes through
  `ResyncAll`)

**Interfaces:**

- Produces:
  - `SyncRuntime::try_account(&self, id: AccountId) -> Option<AccountGuard>`
  - `SyncRuntime::account(&self, id: AccountId) -> impl Future<Output = AccountGuard>`
    (awaits the lock)
  - `pub struct AccountGuard` (owned: `async_lock::MutexGuardArc<()>`
    or a newtype over it; `Send`, holdable across `.await`)
  - `pub struct ResyncAll(Deps)`, `ResyncAll::new(deps: Deps)`,
    `ResyncAll::execute(&self, stop: &dyn StopSignal) -> Result<RoundReport, RepositoryError>`
  - `pub struct RoundReport { pub backlog: bool }`
  - re-exported from `application::sync`: `ResyncAll`, `RoundReport`
  - `ResyncJob::started` doc: "a resync round started since the job was
    created".

- [ ] **Step 1: Add the inventory gate to the test `HookedProvider`**

  In `account.rs` tests, `HookedProvider` gains
  `inventory_gate: Mutex<Option<Box<dyn Fn() -> bool + Send>>>` and
  `inventory_released: AtomicBool`, used in its `inventory` exactly as
  `list_gate` is in `list` (yield until true, at most 200 yields, record
  release).

- [ ] **Step 2: Write the failing tests**

  In `resync_all.rs` tests (reuse `crate::sync::account::tests::{Fixture,
  HookedProvider, connect, fixture, ...}` and the `wire`/`PerAccount`
  helpers, moved or shared from `all.rs` tests as `pub(crate)`):

  - Move from `all.rs` to `resync_all.rs` every full-pass test
    (`never_resynced_account_gets_a_full_pass` through
    `requested_run_classifies_from_its_first_pass`, the label check
    tests, and the job tests from `request_creates_one_job_shared_until_a_cycle_starts`
    to the end), replacing `SyncAll::new(..).execute(None, stop)` by
    `ResyncAll::new(..).execute(stop)`. Assertions unchanged, except:
    a test that relied on one call doing both an incremental and a full
    pass of the same account calls `SyncAll` then `ResyncAll`, and says
    why in a comment.
  - `idle_account_gets_no_full_pass`: an account with `last_done_at =
    t0()` and interval 24 h → `ResyncAll` makes no provider call
    (`list` and `inventory` not called), the pass record unchanged.
  - `full_pass_waits_for_the_incremental_pass`: hold
    `deps.sync.try_account(id)` in the test, start `ResyncAll::execute`
    with `futures_util::future::select` against a few yields: it has not
    called `inventory`; drop the guard; it ends with the run `done`.
  - `storage_failure_fails_the_account_in_a_started_job`: request a
    resync, run a round where the resync repository's `start` (or the
    pass) fails on storage for the account (`InMemoryResync` failure
    switch, add one if missing) → job `Succeeded` with `failed == 1`,
    `done == 0`; `f.resync.state(id).requested_at` still set.
  - `storage_failure_in_an_unstarted_job_takes_no_step`: the job created
    during the round (`started == false`) keeps the account pending.
  - `unreadable_resync_state_fails_the_account`: `resync.get` fails →
    no pass, failed step in a started job.
  - `full_pass_does_not_hold_up_the_sync_cycle` (isolation): accounts A
    and B, A never resynced, B with `last_done_at = t0()`. A's
    `inventory_gate` waits for `accounts.synced(B)`. Run
    `join(ResyncAll.execute, SyncAll.execute)`: assert
    `inventory_released` (B synced while A's inventory waited) and that
    `SyncAll` never called A's `list` during the round (A's `list`
    count equals the full pass's listing count only).

  In `all.rs` tests:

  - `due_account_gets_the_incremental_pass`: an account never resynced →
    `SyncAll` does not call `inventory`, `f.resync.state(id).started_at`
    stays `None`.
  - `locked_account_is_skipped`: hold `try_account(A)`; `SyncAll` syncs
    B (`accounts.synced(B)` set) and calls no provider method of A.

- [ ] **Step 3: Run the tests to verify they fail**

  Run: `cd server && cargo test -p application sync::`
  Expected: compile errors on `ResyncAll`, `try_account`.

- [ ] **Step 4: Implement**

  - `runtime.rs`: field `accounts: Mutex<HashMap<AccountId,
    Arc<async_lock::Mutex<()>>>>` (std mutex, never held across
    `.await`), entries created on first use; `try_account` uses
    `try_lock_arc`, `account` uses `lock_arc().await`.
  - `all.rs`: per listed, non-waiting account, `try_account`; `None` →
    skip with `debug!(account, "sync: account busy with its resync")`;
    `Some(guard)` → `SyncAccount::execute(account, PassKind::Incremental,
    progress, stop)` with the guard held for the pass. Remove `kind`,
    `follow_resync_jobs`, `JobNote`, `count` and the `started` marking
    (they move). Update the module and struct docs.
  - `resync_all.rs`: the round of the spec, steps 1 to 7. `kind` moved
    from `all.rs` returns `Result<Option<PassKind>, RepositoryError>`
    (`Ok(None)` for `Idle`). `follow_resync_jobs(present, reports,
    failed: &HashSet<AccountId>)`: today's rules, plus `Step(false)` for
    an account in `failed` when `job.started`. A pass's `Err` and a
    state read `Err` put the account in `failed` (warn `code="storage"`).
    Concurrency between accounts with `join_all`; each future awaits
    `deps.sync.account(id)` before its pass. Info line `"resync: round
    ended"` with `accounts` and `duration_ms`, only when a pass ran.
  - `app/tests/prune.rs`: the helper that ran `SyncAll` for a full pass
    runs `ResyncAll::execute(&stop)`.

- [ ] **Step 5: Run the tests**

  Run: `cd server && cargo test -p application && cargo test -p app --test prune`
  Expected: PASS.

- [ ] **Step 6: Run the checks and commit**

  Run: `mise run ci` → PASS. Commit
  `fix(app): run full resync passes apart from the sync cycle` with body
  explaining the lock and `ResyncAll`, footer `Refs: #124`.

  Note: until Task 2 the server binary runs no full pass (`app` does not
  call `ResyncAll` yet). Task 2 follows in the same PR.

---

### Task 2: Resync loop in `app`, wakes, docs

Model: opus (loop timing, shutdown).

**Files:**

- Modify: `server/crates/application/src/deps.rs` (`resync_waker`)
- Modify: every `Deps { .. }` literal (`grep -rn 'waker: ' server/crates`)
  to add `resync_waker`
- Modify: `server/crates/application/src/sync/control.rs` (wakes)
- Create: `server/crates/app/src/resync.rs`
- Modify: `server/crates/app/src/sync.rs` (pause condition, docs,
  `wake_on_new_accounts` wakes both, loop tests moved)
- Modify: `server/crates/app/src/main.rs` (second `Notify`, spawn,
  await)
- Modify: `README.md`, `docs/superpowers/specs/2026-12-10-full-resync-design.md`
  ("Scheduling")

**Interfaces:**

- Consumes: `ResyncAll::new(deps).execute(stop) -> Result<RoundReport, _>`,
  `ResyncJob::started` (Task 1).
- Produces:
  - `Deps::resync_waker: Arc<dyn SyncWaker>` ("Wakes the resync loop
    out of its wait.")
  - `app::resync::spawn_resync(deps: Deps, notify: Arc<Notify>,
    shutdown: watch::Receiver<bool>) -> JoinHandle<()>`
  - `app::sync::{BACKLOG_DELAY, STOP_GRACE, within_grace,
    sleep_or_forever, shutdown_signaled, read_paused}` made
    `pub(crate)` for reuse (no copy).

- [ ] **Step 1: Write the failing tests**

  `control.rs` tests:

  - `resync_request_wakes_the_resync_loop`: `RequestResync` →
    `resync_waker.wakes() == 1`, `waker.wakes() == 0`.
  - `lifting_the_pause_wakes_both_loops`.

  `app/src/resync.rs` tests (`#[tokio::test(start_paused = true)]`, the
  harness of `app/src/sync.rs` tests):

  - `first_round_runs_at_start`
  - `next_round_after_poll_interval`
  - `backlog_rounds_every_two_seconds`
  - `paused_runs_no_round`
  - `request_while_paused_runs_one_round` (moved from
    `request_while_paused_runs_a_cycle`)
  - `started_job_waits_for_the_resume` (moved from
    `started_resync_job_waits_for_the_resume`)
  - `shutdown_while_waiting_ends_at_once`
  - `shutdown_drops_the_round_after_ten_seconds`: inventory never
    returns, shutdown sent → task ends at `STOP_GRACE` (10 s of paused
    time), warn `resync_cut`.

  `app/src/sync.rs` tests:

  - `requested_resync_while_paused_runs_no_cycle`: paused, a
    `RequestResync` → no `SyncAll` cycle (no pass recorded).
  - `new_account_wakes_both_loops`.

- [ ] **Step 2: Run the tests to verify they fail**

  Run: `cd server && cargo test -p application control && cargo test -p app`
  Expected: compile errors (`resync_waker`, `resync` module).

- [ ] **Step 3: Implement**

  - `Deps::resync_waker`; `RequestResync` wakes it instead of `waker`;
    `SetSyncPaused` lifting the pause wakes both; test literals use
    `RecordingWaker`.
  - `app/src/resync.rs`: `run` mirrors `app/src/sync.rs::run`: same
    stored pause, `BACKLOG_DELAY` when the round left a backlog, poll
    interval otherwise, forever while paused; while paused, only a wake
    with a `resync_jobs` entry `!started` runs a round; does not touch
    `next_sync_at` nor publish `SyncChanged`; rounds through
    `within_grace` (warn code `resync_cut` instead of `sync_cut`:
    give `within_grace` the code as a parameter); logs
    `"resync loop stopped"`.
  - `app/src/sync.rs`: the pause check keeps only
    `sync.waiting.is_some()`; module and `spawn_sync` docs say the cycle
    runs incremental passes only; `wake_on_new_accounts` takes both
    `Notify`s.
  - `main.rs`: `resync_wake = Arc::new(Notify::new())` behind
    `NotifyWaker` as `resync_waker`; `spawn_resync(deps.clone(),
    resync_wake, shutdown_rx.clone())` next to `spawn_sync`; await its
    handle beside the sync loop's (warn `"the resync loop panicked"`),
    before the last flush of the job ends.
  - `README.md`: in the sync and resync sections, the resync runs in its
    own loop, never delays the sync of other accounts nor a manual sync,
    and the account itself gets no incremental pass during its full
    pass (its new mails arrive at the end of it).
  - Full resync spec, "Scheduling": replace "Moving the inventory out of
    the cycle is left to #124." by a pointer to
    `2026-12-11-resync-outside-cycle-design.md`.

- [ ] **Step 4: Run the tests**

  Run: `cd server && cargo test -p application && cargo test -p app`
  Expected: PASS.

- [ ] **Step 5: Run the checks and commit**

  Run: `mise run ci` → PASS. Commit
  `fix(app): drive full resyncs from a loop of their own`, footer
  `Closes: #124`.
