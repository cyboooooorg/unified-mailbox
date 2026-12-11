# Running the full resync outside the sync cycle

Issue #124, phase #4, roadmap #60. Builds on the sync loop (#18, spec
`2026-12-09-sync-loop-design.md`), the full resync (#111, #117, spec
`2026-12-10-full-resync-design.md`) and the prune of gone mails (#32,
spec `2026-12-10-prune-gone-design.md`). Related: #128 (a resync whose
classifier stays unavailable), #28 (Proton Mail Bridge, a slow
provider).

## Intent

A full pass (window listing over 90 days, inventory and prune, label
check) runs today as the account's pass inside `SyncAll`, which waits
for every account's pass with `join_all` before the cycle ends. The
inventory alone takes one to two minutes for a 100,000-mail Gmail box,
longer on a larger one or a slow provider. Once a day per account, and
on every requested resync, the next cycle of every other account and a
manual sync (`POST /api/v1/sync`) wait for the slowest full pass: new
mails of the other accounts arrive minutes late.

This change gives the full passes a loop of their own, so that the sync
cycle only ever runs incremental passes and never waits for a resync.

## Goals

- A full pass of one account never delays the incremental pass of
  another account, nor a manual sync.
- The full pass and the incremental pass of one account never run at
  the same time.
- A resync job follows its runs across as many rounds as they take, and
  ends when each account it covers finished its run or failed.
- A resync job whose account's pass fails on storage every round ends
  (finding M2 of `feat/full-resync`) instead of staying `running`.
- No change to the API, the persisted resync state, the phases of a
  full pass or its counters.

## Non-goals

- #128: a run whose classifier stays paused or unavailable keeps its
  `LabelCheck` phase and its job open, as today.
- A run whose provider stays unavailable (`Pending`) keeps its job open,
  as today.
- Showing a running resync in `GET /api/v1/sync` (`SyncStatusDto`): the
  requested resync has its job and its SSE events; the daily one has
  none (unchanged).
- Splitting the full pass (inventory apart from the window listing or
  the label check).
- Ending the resync jobs at shutdown: the restart marks them
  `interrupted` (`RecoverJobs`), as today.

## Anti-goals

- A full pass running beside the same account's incremental pass: both
  write the account's rows, cursors and pass record.
- A sync cycle that waits, even briefly, for a full pass to finish.
- `application` spawning tasks: the runtime belongs to `app`.
- A requested resync lost, or one due when the server restarts.

## Mailbot's behavior (reference)

From Mailbot's `app/worker.py` (W:) and `app/main.py` (M:):

- The "Vérifier les 90 derniers jours" resync runs inside the main loop:
  `run` (W:339-359) passes `full` to `sync_all` (W:361-369), which syncs
  the accounts one after the other. Every account waits for it.
- The long pass, the history indexing with `prune_gone`, is a
  background task of its own: `history()` (W:1559-1573), started beside
  the loop (M:83-85), walks the due accounts one at a time and wakes on
  `HISTORY_TICK` or a change. No lock keeps it apart from the account's
  sync.

This design keeps Mailbot's split of a long pass into a task of its
own, and adds the per-account lock Mailbot lacked.

## Approaches

1. **A `Spawner` port.** `SyncAll` hands an account's full pass, holding
   the account's lock, to a port `app` implements with `tokio::spawn`.
   One place decides the pass, but the detached tasks are hard to stop
   within the shutdown grace, and the job must be followed from the end
   of each task.
2. **A resync loop in `app` (chosen).** `app` runs a second loop, built
   like the sync loop (wake, pause, graceful stop). Each round calls a
   new use case `ResyncAll`, which runs the full passes of the accounts
   that need one, concurrently with each other, each holding the
   account's lock. `SyncAll` runs incremental passes only and skips an
   account whose lock is held.
3. **One task per account in `app`.** As 2, but a slow resync never
   holds back another's next round. More code for little: full passes
   run about once a day, and a round's slowest pass delays only the
   other full passes.

The user chose 2, moving the whole full pass.

## Decisions

- **The whole full pass moves**, unchanged: `SyncAccount::execute` with
  `PassKind::Full` (window listing, indexing, inventory and prune, label
  check, lock mirror). While its full pass runs, the account gets no
  incremental pass. The full pass lists the window at its start, so a
  mail that arrives during the inventory or the label check waits for
  the account's next pass (one to two minutes late, once a day, for
  that account only, when there is nothing to classify). A requested
  resync's label check classifies up to `INDEX_PER_CYCLE` mails per
  pass under the account's lock: it can hold the account's sync for
  much longer than the inventory (tens of minutes on a large backlog
  of unclassified mails), round after round until the check is done.
  Accepted as is. Superseded by #140
  (`2026-12-11-label-check-outside-lock-design.md`): the label check
  now runs after the pass record, without the lock.
- **One lock per account** in `SyncRuntime`, held for the whole pass,
  incremental or full. The sync cycle skips an account whose lock is
  held; the resync round waits for it (an incremental pass takes
  seconds). Since #140 a full pass holds it up to its pass record only
  (`2026-12-11-label-check-outside-lock-design.md`).
- **An account due or running a resync keeps its incremental passes**
  whenever its lock is free: a run waiting in `LabelCheck` (backlog,
  paused classifier) may last days.
- **The resync job is followed by the resync round**, at the end of
  each round, with today's rules, plus: an account whose pass, or whose
  resync state read, fails on storage, in a job started before the
  round, takes a failed step. Its persisted run is untouched and resumes
  next round.
- **`POST /api/v1/sync/resync` is unchanged**: 202 with a new job, or
  the job no round has started yet. A request during a run stays
  persisted (`done` keeps a later `requested_at`) and another run
  follows.
- **`POST /api/v1/sync` is unchanged**: its job ends with its cycle,
  without the accounts busy with a full pass.
- **#128 stays apart.**

## Design

### `application`

#### `SyncRuntime`

- Gains the per-account locks: a map from `AccountId` to an
  `Arc<async_lock::Mutex<()>>`, created on first use. Two methods:
  `try_account(id) -> Option<guard>` for the sync cycle, `account(id)
  -> guard` (awaits) for the resync round. The guard is owned (it can
  be held across `.await` inside a `join_all`).
- `running`, `next_sync_at`, `waiting` stay the sync cycle's.
- `ResyncJob::started` now means "a resync round started since the job
  was created". Its doc and `resync_jobs`' doc say so.

#### `SyncAll` (incremental only)

- Every listed account not waiting on `retry_at` gets
  `PassKind::Incremental` when `try_account` gives its guard; a busy
  account is skipped for this cycle (debug log, no warn).
- `kind`, `follow_resync_jobs` and the marking of `started` leave
  `SyncAll`. `CycleReport` is unchanged.

#### `ResyncAll` (new, `application/src/sync/resync_all.rs`)

`ResyncAll::execute(stop) -> Result<RoundReport, RepositoryError>`, one
round:

1. Marks every `resync_jobs` entry `started`.
2. `accounts.list()`; an error fails the round (logged
   `code="storage"`), the jobs are untouched.
3. Leaves the accounts waiting on `retry_at`, as `SyncAll` does.
4. The other accounts run concurrently (`join_all`): each awaits its
   lock, then, holding it, checks `stop` (raised → no pass), and reads
   its `ResyncState` at the current time: `Idle` → no pass; a read
   error → no pass, warn `code="storage"`, and counted as a storage
   failure for the jobs (below). Reading the state only once the lock
   is held takes a request made while the pass waited for an
   incremental pass, its `classify` included.
5. Otherwise `SyncAccount::execute(account, PassKind::Full { .. }, None,
   stop)`. The `PassKind` mapping is today's `SyncAll::kind`, moved.
6. `follow_resync_jobs(present, reports, failed)`: today's rules, plus
   a failed step for an account in `failed` (pass `Err`, or state read
   error) when the job is `started`.
7. One info line per round with passes (accounts, durations); no line
   for an empty round.

`RoundReport { backlog: bool }`: a full pass that left an indexing
backlog. The progress of a full pass is not reported to a sync job: a
full pass has none.

#### Wakes

- `Deps` gains `resync_waker: Arc<dyn SyncWaker>`.
- `RequestResync` wakes `resync_waker` (no longer `waker`).
- `SetSyncPaused` lifting the pause wakes both.
- `RequestSync` wakes `waker` only.

### `app`

#### The resync loop (`app/src/resync.rs`, new)

`spawn_resync(deps, notify, shutdown) -> JoinHandle<()>`, the same
shape as `spawn_sync`:

- The first round runs at once unless paused.
- Then it waits `BACKLOG_DELAY` when the round left a backlog, the poll
  interval otherwise, forever while paused; a wake on its `Notify` cuts
  the wait short. The poll interval is the label check's "next cycle"
  of the full resync spec.
- Pause: the same stored pause as the sync loop
  (`settings.sync_paused`). While paused, only a wake with a resync job no round has
  started (`!started`) runs a round, as the sync loop does today for
  resyncs. A started job waits for the resume.
- Shutdown: no new round; the round under way gets `STOP_GRACE`, then
  is dropped (warn `resync_cut`). A cut pass keeps its phase; the
  restart marks the job `interrupted`.
- `next_sync_at` and `SyncChanged` stay the sync loop's.

#### The sync loop

- The pause check drops its `resync_jobs` condition: only a requested
  sync runs while paused.
- Docs updated: the cycle runs incremental passes only.

#### Wiring (`main.rs`)

- A second `Notify` for the resync loop, behind `resync_waker`.
- `wake_on_new_accounts` wakes both loops: a new account is due for its
  first full pass. Whichever loop takes the account's lock first runs
  first: an incremental pass then the full pass, or the full pass alone
  (it lists and indexes the window itself, as a new account's first
  pass does today).
- `main` awaits both loops' handles before the last flush of the job
  ends.

### Unchanged

`SyncAccount`, `PassKind`, `ResyncReport`, the counters, the domain,
the ports, SQLite, the HTTP routes and `api/openapi.json`.

## Tests

No network, invented data; `FakeMailProvider` with a gate on
`inventory` (the existing `HookedProvider`), `FixedClock`,
`start_paused` tokio tests for the loops.

- `SyncAll`:
  - a due account (never resynced) gets an incremental pass, never
    `inventory`;
  - an account whose lock is held is skipped, the others synced;
  - the existing cycle tests keep passing.
- `ResyncAll`:
  - the full-pass tests of `all.rs` move here (kind, phases, label
    check, jobs), unchanged in what they expect;
  - an `Idle` account gets no pass;
  - a full pass waits for the lock held by an incremental pass, then
    runs; a resync requested while it waits classifies; a stop raised
    while it waits leaves the account without a pass;
  - a pass failing on storage in a started job → failed step, job ends;
    the run stays persisted; in a job not yet started → no step;
  - a resync state read failure → same failed step.
- Isolation (the point of #124): with account A's `inventory` gated,
  `SyncAll::execute` ends with account B synced and A skipped, while
  `ResyncAll::execute` is still waiting on A.
- Resync loop (`app/src/resync.rs`, `start_paused`): first round at
  start; next round after the poll interval; backlog → 2 s; paused runs
  nothing; a request while paused runs one round; a started job waits
  for the resume; shutdown while waiting ends at once; a round under
  way is dropped after `STOP_GRACE`.
- Sync loop: a requested resync while paused no longer runs a sync
  cycle (the existing `request_while_paused_runs_a_cycle` and
  `started_resync_job_waits_for_the_resume` move to the resync loop).
- End to end over SQLite (`app/tests/prune.rs`): the tests drive
  `ResyncAll` for the full passes.

## Documentation

- README: the sync and resync sections say the resync runs in its own
  loop, does not delay the sync of other accounts, and that the account
  gets no incremental pass during its own full pass.
- Full resync spec, "Scheduling": points to this spec instead of #124.
- Doc comments of `SyncAll`, `SyncRuntime`, `spawn_sync`,
  `RequestResync`.

## Left to other issues

- #128: comment that the full pass now runs in the resync loop; its
  bound applies there.

## Left to the builder

- The lock map's exact type and whether entries of removed accounts are
  dropped.
- Module and test names.
