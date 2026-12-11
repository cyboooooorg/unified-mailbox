# Ending a resync whose classifier stays unavailable: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** a requested resync whose classifier stays paused or
unavailable ends its label check (at once on a permanent error, after
`LABEL_STALL_HOURS` of blocked classifier otherwise), counts the rest
`unclassified`, finishes its job and leaves an audit entry.

**Architecture:** the adapters flag permanent errors; the gate keeps
the cause of its pause; the run state stores when the classifier
blocked and whether the run gave up; the label check decides from
those, the full pass persists them and writes the audit entry with
`done`.

**Tech Stack:** Rust workspace in `server/` (tokio, sqlx/SQLite,
axum, utoipa), fakes in `application/src/testing.rs`.

**Spec:** `docs/superpowers/specs/2026-12-11-resync-classifier-stall-design.md`

**Branch:** `fix/resync-classifier-stall` (spec already committed).
PR closes #128.

## Global Constraints

- `LABEL_STALL_HOURS`: default `6`, range `1..=168`, into
  `SyncPolicy.label_stall: Duration`.
- Migration `0016_label_stall.sql`; columns `label_stalled_since`,
  `label_abandoned`, `label_abandoned_detail` on `resync`.
- Audit: actor `Actor::system(SystemTask::Sync)`, `Resource::Account`,
  `AuditAction::ClassificationAbandoned` (code
  `classification_abandoned`), details `cause` (`permanent` |
  `stalled`), `unclassified`, `classifier` (a detail code only, never a
  key or mail content).
- Job counter name: `label_abandoned`.
- `domain` stays free of I/O; `application` depends only on `domain`
  and `ports`.
- Test data invented; no network.
- Each task ends with `mise run ci:server` green (task 4 runs
  `mise run ci`). Commits follow Conventional Commits with the session
  trailers.

## Review Focus

1. A run given up whose pass stops early (relabel cap, cut, provider
   error): the next pass, classifier back, must not call it and must
   count the abandon once. Test in task 3.
2. A request made during a given-up run: `done` keeps it, the next run
   starts fresh and must not inherit `label_abandoned` or
   `label_stalled_since`. Test in task 1 (SQLite).
3. A restart while stalled: the gate's pause is lost but
   `label_stalled_since` is stored; the first blocked stop after it
   gives up when past the bound. Covered by task 3's "at the bound"
   tests (state set, fresh gate failing).
4. A success that happens while a pause set by a concurrent failure is
   still running keeps the pause (`on_success`): its cause must stay
   with it. Test in task 2.
5. The sync pause lifted: stalls cleared, so the next blocked stop
   restarts the wait instead of giving up. Test in task 3.

---

### Task 1: Run state, repository, migration and configuration

Model: sonnet.

**Files:**

- Modify: `server/crates/domain/src/resync.rs`, `domain/src/audit.rs`,
  `domain/src/sync.rs` (`SyncPolicy`), `domain/src/lib.rs` (exports)
- Modify: `server/crates/ports/src/resync.rs`
- Create: `server/crates/adapters/sqlite/migrations/0016_label_stall.sql`
- Modify: `server/crates/adapters/sqlite/src/resync.rs` (+ its tests),
  `adapters/sqlite/README.md` (resync table section)
- Modify: `server/crates/application/src/testing.rs`
  (`InMemoryResync`, the `SyncPolicy` fixture at ~3577)
- Modify: every caller of `ResyncRepository::done` (one in
  `application/src/sync/account.rs:633`, pass `None`)
- Modify: `server/crates/app/src/config.rs`, `README.md`
  (configuration table), `.env.example`

**Interfaces (produces):**

```rust
// domain::resync
pub enum AbandonCause { Permanent, Stalled }       // codes "permanent", "stalled"
impl AbandonCause { pub fn code(self) -> &'static str; pub fn from_code(&str) -> Option<Self> }
pub struct LabelAbandon { pub cause: AbandonCause, pub detail: Option<String> }
// Not to be confused with ResyncStatus::Abandoned (an account that cannot be read).
// ResyncState gains:
pub label_stalled_since: Option<DateTime<Utc>>,
pub label_abandoned: Option<LabelAbandon>,
// domain::audit: AuditAction::ClassificationAbandoned => "classification_abandoned"
// domain::sync::SyncPolicy gains: pub label_stall: Duration

// ports::ResyncRepository
async fn label_stalled(&self, account: AccountId, since: Option<DateTime<Utc>>) -> Result<(), RepositoryError>;
async fn label_abandoned(&self, account: AccountId, abandon: &LabelAbandon) -> Result<(), RepositoryError>;
async fn clear_label_stalls(&self) -> Result<(), RepositoryError>;
async fn done(&self, account: AccountId, started_at: DateTime<Utc>, audit: Option<AuditEntry>) -> Result<(), RepositoryError>;
```

`label_stalled` and `label_abandoned` write only while a run is in
progress (`started_at` set), like `label_progress`. A fresh `start` and
`done` clear both. `clear_label_stalls` clears `label_stalled_since` on
every row, never `label_abandoned`. `done` writes its audit entry in
the same transaction (as `accept_prune` does). `InMemoryResync`
follows the same rules and pushes the entry to its `audit` vector.

- [ ] **Step 1: Failing tests**
  - domain: `AbandonCause` code round trip; `AuditAction::
    ClassificationAbandoned.code() == "classification_abandoned"`
    (add to the existing round-trip lists in `audit.rs`).
  - sqlite (`adapters/sqlite/src/resync.rs` tests):
    `label_stall_and_abandon_round_trip` (start, `label_stalled(Some(t))`,
    `label_abandoned(&LabelAbandon { cause: Permanent, detail:
    Some("http 401 authentication_error".into()) })`, `get` returns
    both); `label_stall_writes_nothing_without_a_run`;
    `done_clears_stall_and_abandon_and_writes_the_audit` (entry listed
    by `AuditLog::list`, action `classification_abandoned`);
    `request_during_a_given_up_run_starts_a_clean_run` (run started,
    stall and abandon stored, `request` after `started_at`, `done`,
    then `start` → the request is kept, both fields `None`);
    `clear_label_stalls_keeps_abandon` (two accounts).
  - same cases for `InMemoryResync` only where application tests rely
    on them (one test: `done` with `Some(audit)` records it).
  - config: `label_stall_defaults_to_6_hours`, bounds `1` and `168`
    accepted, `0` and `169` rejected (follow the
    `RESYNC_INTERVAL_HOURS` tests, `config.rs:1080-1120`).
- [ ] **Step 2:** `cargo test -p sqlite -p domain -p app` (run from `server/`) → the new
  tests fail to compile or fail.
- [ ] **Step 3: Implement.** Migration adds three nullable `TEXT`
  columns (timestamps encoded as the other `resync` timestamps). Add
  `LABEL_STALL_HOURS` to the known variables list (`config.rs:~66`) and
  parse it as `RESYNC_INTERVAL_HOURS` is. README configuration table
  row: ``| `LABEL_STALL_HOURS` | `6` | Hours a requested resync waits
  for an unavailable classifier before ending its label check without
  it (1 to 168). See [Sync](#sync). |``; same line in `.env.example`.
- [ ] **Step 4:** `mise run ci:server` → green.
- [ ] **Step 5: Commit** `feat(sqlite): store a resync's classifier
  stall and abandon` (body: why, `Refs: #128`).

### Task 2: Permanent classifier errors and the gate's pause cause

Model: sonnet.

**Files:**

- Modify: `server/crates/ports/src/classifier.rs:97-118`
- Modify: `server/crates/adapters/claude-api/src/classifier.rs`
  (`error_for_status` 56-82, missing key ~164, network ~181/190),
  tests in `adapters/claude-api/tests/http.rs`
- Modify: `server/crates/adapters/claude-code/src/{classifier,process,
  mapping}.rs`, tests in `mapping.rs` and `tests/cli.rs`
- Modify: `server/crates/application/src/classifier/gate.rs` (+ tests)
- Modify: every other construction of `ClassifierError::Unavailable`
  (fakes in `application/src/testing.rs`, tests): add
  `permanent: false` unless the test is about it.

**Interfaces (produces):**

```rust
// ports
ClassifierError::Unavailable { detail: String, retry_at: Option<DateTime<Utc>>, permanent: bool }
// application::classifier::gate
pub struct Pause { pub until: DateTime<Utc>, pub permanent: bool, pub detail: Option<String> }
impl ClassifierGate { pub fn pause(&self) -> Option<Pause> }  // only while until > now
```

`paused_until()` stays (built on `pause()`). `GateError` unchanged.
`PauseState` gains `permanent: bool`, `detail: Option<String>`:
`on_failure` takes them from the error (`Failed`: `permanent: false`,
its detail); `on_success` clears them only when it clears
`paused_until` (a running pause keeps its cause). Concurrent failures
of several accounts share the gate: the latest error sets the cause.

Permanent: claude-api 401, 403, 400 credit balance,
`anthropic_api_key_missing`. claude-code `claude_code_token_missing`,
`claude_code_api_key_source`, assistant errors
`authentication_failed` and `billing_error`, `api_error_status` 401
and 403. Everything else that maps to `Unavailable` is transient.

- [ ] **Step 1: Failing tests**
  - claude-api: one test per status asserting `permanent`: 401, 403,
    credit 400 → `true`; 429, 503, 529 → `false`; missing key → `true`;
    unreachable → `false`.
  - claude-code (mapping unit tests): token missing, API key source,
    `authentication_failed`, `billing_error`, statuses 401 and 403 →
    `true`;
    usage limit, timeout, status 529 → `false`.
  - gate: `permanent_error_pauses_with_its_cause` (`pause()` →
    `permanent: true`, detail equals the error's detail);
    `later_transient_failure_makes_the_pause_transient`;
    `success_after_the_pause_clears_the_cause`;
    `success_during_a_running_pause_keeps_its_cause`;
    `failed_pause_is_transient`.
- [ ] **Step 2:** `cargo test -p claude-api -p claude-code -p
  application classifier` → fail.
- [ ] **Step 3: Implement** as above; doc comment on `permanent`: "the
  condition will not pass by itself (the key, the account or the credit
  must change); the gate pauses either way".
- [ ] **Step 4:** `mise run ci:server` → green.
- [ ] **Step 5: Commit** `feat(claude): tell permanent classifier
  errors from transient ones`.

### Task 3: The label check gives up; the full pass records it

Model: opus (sync state machine across passes).

**Files:**

- Modify: `server/crates/application/src/sync/label_check.rs`
- Modify: `server/crates/application/src/sync/account.rs`
  (`label_check` 590-638, `ResyncReport`/`FullRun` counts ~119, 199-216)
- Modify: `server/crates/application/src/sync/resync_all.rs`
  (`count()` ~253: add `("label_abandoned", …)`)
- Modify: `server/crates/application/src/sync/control.rs`
  (`SetSyncPaused`)
- Tests in those files' test modules.

**Interfaces:**

- Consumes: task 1 (`ResyncState.label_stalled_since`,
  `label_abandoned`, repository methods, `SyncPolicy.label_stall`,
  `AuditAction::ClassificationAbandoned`), task 2
  (`ClassifierGate::pause()`).
- Produces: `pub(crate) struct LabelStall { since: Option<DateTime<Utc>>,
  abandon: Option<LabelAbandon> }` (in `label_check.rs`, `Clone,
  Debug, Default, PartialEq, Eq`) and `LabelCheck::execute(&self,
  account, provider, classify, after, stall: LabelStall, stop) ->
  Result<(LabelOutcome, LabelStall), RepositoryError>`: the stall as it
  stands after the pass. `LabelOutcome` and `LabelCounts` are
  unchanged. The label check writes nothing to `ResyncRepository`; the
  full pass stores what changed.

Rules (spec, "the label check"), for `classify = true`:

- Given up (`abandon` set on entry or decided in this pass): never
  call the classifier; mails needing it take the spent-budget branch
  (`unclassified += 1`, `Step::Next`). A paused classifier at the start
  does not skip the check when given up.
- Blocked stop = paused at the start of the pass, or
  `Judged::Defer(DeferReason::Paused { .. } | DeferReason::Unavailable)`.
  `Storage` and `FailedRetry` are not blocked stops.
- On a blocked stop, read `deps.classifier.pause()` (`None`, a pause
  already over, counts as transient with no detail): give up with
  `Permanent` when `permanent`; with `Stalled` when `since` is set,
  this pass classified no mail, and `now - since >= label_stall`.
  Giving up sets `stall.abandon` (with the pause's `detail`), then: at
  the start, runs the walk; mid-walk, the deferred mail takes the
  spent branch and the walk goes on.
- Otherwise `Continue` as today, with `since` = `now` if this pass
  classified a mail or `since` was `None`, else unchanged.
- A pass with no blocked stop: `since` cleared if it classified a mail,
  else unchanged.

Full pass (`SyncAccount::label_check`): read `deps.resync.get(id)` for
the `LabelStall` given to the check. After it, when the run is not
done: store a changed `since` with `label_stalled`, and a newly decided
`abandon` with `label_abandoned` (before `label_progress`, so a pass
cut or ended after giving up resumes given up). On `Done` with an
`abandon` (stored or new): build the audit entry
(global constraints; `resource_id`/`resource_label`/`account_id` as in
`mark_for_reconnect.rs:27-43`; `unclassified` = this pass's count),
`done(id, started_at, Some(entry))`, a `warn!` in the existing style
(`account = id.get(), cause, code = "label_check_abandoned",
"sync: label check abandoned"`), and `ResyncCounts.label_abandoned =
true` (a `bool`, like `inventory_cut`). Else `done(id, started_at,
None)`.

`SetSyncPaused`: in the existing branch where
`settings.set_sync_paused` reports a change and `paused` is false,
call `resync.clear_label_stalls()` before the wakes.

- [ ] **Step 1: Failing tests** (`label_check.rs`, using `FixedClock`
  and the classifier fakes; bound = `SyncPolicy.label_stall`, set to
  6 h in the fixture):
  - `blocked_at_start_starts_the_wait`: paused, `since None` →
    `Continue`, new `since == now`, no `tagged` call.
  - `blocked_below_the_bound_keeps_waiting`: `since = now - 5h` →
    `Continue`, `since` unchanged.
  - `blocked_at_the_bound_walks_without_the_classifier`: paused,
    `since = now - 6h`, window with one row to adopt, one to relabel,
    two to classify → `Done`, `adopted 1`, `labeled 1`,
    `unclassified 2`, zero classifier requests, `LabelAbandon { Stalled,
    detail }`.
  - `unavailable_mid_walk_at_the_bound_counts_the_rest`: paused
    classifier not set, `since = now - 7h`, first call `Unavailable`
    transient → the deferred mail and the next one `unclassified`,
    `Done`, one classifier call.
  - `permanent_error_gives_up_at_once`: `since None`, first call
    `Unavailable { permanent: true }` → `Done`, `Permanent`,
    `unclassified` = mails to classify.
  - `permanent_pause_at_start_gives_up`.
  - `progress_resets_the_wait`: `since = now - 7h`, first mail
    classified, second `Unavailable` → `Continue`, `since == now`, not
    given up.
  - `failed_retry_does_not_count` and `spend_storage_error_does_not_count`:
    `Defer(FailedRetry)` (a `Failed` with tries left), then
    `Defer(Storage)` (the spend repository failing), each with
    `since = now - 7h` → `Continue`, `since` unchanged, not given up.
  - `given_up_run_never_calls_the_classifier`: `abandon` set on
    entry, classifier healthy → zero requests, rest `unclassified`.
  - `given_up_pass_stopped_at_the_relabel_cap_resumes_given_up`:
    permanent error on the first mail, then `RELABEL_PER_PASS + 1`
    rows to relabel (as in `stop_at_a_cap_leaves_the_rest_unvisited`)
    → `Continue` with `stall.abandon` set; next pass with that stall,
    classifier healthy → `Done`, zero requests.
  - `daily_check_ignores_the_stall`: `classify = false`, `since` past
    the bound → unchanged behavior, `since` untouched.
- [ ] **Step 2: Failing tests** (`resync_all.rs`, end to end with
  `InMemoryResync`):
  - `stalled_requested_run_ends_after_the_bound`: requested resync,
    classifier always transient `Unavailable`; round 1 → job open,
    `label_stalled_since` set; clock +5h, round → still open; clock
    +1h, round → job finished, counters `unclassified > 0`,
    `label_abandoned 1`, one audit entry `classification_abandoned`
    with `cause stalled`, `last_done_at` set, stall and abandon
    cleared.
  - `refused_key_ends_the_run_in_its_first_round`: permanent
    `Unavailable` → job finished in round 1, `cause permanent`.
  - `given_up_run_counts_the_abandon_once`: the pass that gives up is
    cut (stop signal) before the end of the window → job open,
    `label_abandoned` stored, counter 0; next round → `Done`, counter
    `label_abandoned 1`, one audit entry.
- [ ] **Step 3: Failing tests** (`control.rs`):
  `lifting_the_pause_clears_the_stalls`; `pausing_keeps_the_stalls`;
  `lifting_an_absent_pause_keeps_the_stalls` (no change reported).
- [ ] **Step 4:** `cargo test -p application sync` → fail.
- [ ] **Step 5: Implement** per the rules above. Update the doc
  comments of `LabelOutcome::Continue`, `LabelCheck::execute` and
  `SyncAccount::label_check`.
- [ ] **Step 6:** `mise run ci:server` → green.
- [ ] **Step 7: Commit** `fix(app): end a resync's label check when
  its classifier stays unavailable` (body: rules, `Refs: #128`).

### Task 4: Contract, README and spec pointer

Model: sonnet (`contract-checker` for the regeneration).

**Files:**

- Modify: `server/crates/http/src/sync.rs:~121`,
  `server/crates/http/src/jobs.rs:~57`: list `label_abandoned`
  ("accounts whose label check ended without the classifier") after
  `label_failed`.
- Regenerate: `api/openapi.json`, `client/src/lib/api/schema.d.ts`.
- Modify: `README.md` Sync section (around lines 300-320 and 478): how
  a requested resync ends when the classifier stays unavailable
  (`LABEL_STALL_HOURS`, at once on a refused key or exhausted credit,
  the sync pause does not count), the `label_abandoned` counter and the
  audit entry.
- Modify: `docs/superpowers/specs/2026-12-10-full-resync-design.md`
  step 4: after "Paused or unavailable → the phase continues next
  cycle." add "(bounded since #128: see
  `2026-12-11-resync-classifier-stall-design.md`)".

- [ ] **Step 1:** edit the doc comments, regenerate the contract
  (`contract-checker`), check the diff only touches descriptions.
- [ ] **Step 2:** README and spec pointer.
- [ ] **Step 3:** `npm ci` in `client/` if needed, then `mise run ci` →
  green.
- [ ] **Step 4: Commit** `docs(api): describe the label_abandoned
  resync counter`.

### After the tasks (main session)

- End-of-branch agents (`branch-reviewer`, `test-reviewer`,
  `issue-auditor`), fixes, `mise run ci`.
- Issues: file the ntfy notification for an abandoned label check
  (waits for the `Notifier` port, planned in #60); comment on #140 that
  it stays apart. PR text: `Closes #128`.
