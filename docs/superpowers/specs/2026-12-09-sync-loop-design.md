# Sync loop: poll, new mails, pause, manual sync, pending resume

Issue: #18 (phase #3, roadmap #60). Related: #22 (`ProcessMail`, the
per-mail use case this loop calls), #23 (dry-run, `EffectiveMode`,
`ActionOrigin`), #21 (classifier gate, deferred mails), #17 (accounts,
`removing_at`, `MarkForReconnect`), #16 (Gmail adapter, `list`,
`Listing::complete`), #12 (configuration), #26 (audit), #11 (`mails`,
`sync_state`), #50 (history backfill). Follow-ups: #29
(reconciliation), #32 (prune), #111 (full resync and 90-day check), the
lock mirror (#112), the Sent folder (#30), push (#113).

## Intent

`ProcessMail` sorts one mail, but nothing calls it: no mail ever
reaches the server. This step adds the background loop that, every
poll interval, lists each connected account's Inbox and Junk, picks
the mails the server does not know yet, and hands them to
`ProcessMail`, a bounded number per cycle and a few at a time. It
resumes the actions a crash (or a transient failure, #182) left `pending`, retries the mails the
classifier deferred, marks an account for reconnection when the
provider refuses its credentials, and records how the last pass went
on the account. The user can pause the automatic sync (the pause
survives a restart) and ask for a sync now, followed as a job.

There is no client screen in this step (#77 comes first): the server
and the API only.

## Goals

- A loop that syncs every connected account every `POLL_INTERVAL`,
  with a per-cycle cap, concurrency across accounts and a bounded
  concurrency per mailbox, a graceful stop, and accounts being removed
  left alone.
- New mails chosen by date window and diff against the database, with
  the "recent" window deciding whether Claude is asked.
- Deferred mails retried on a later cycle, including after a long
  classifier pause.
- `pending` actions resumed, the mode re-read before applying.
- A persistent pause and a manual sync (routes, job, SSE, audit).
- `MarkForReconnect` on a refused credential; `accounts.last_error`
  and `accounts.last_sync_at` written by the sync.
- The five sync variables in the configuration.

## Non-goals

- Reconciling what changed in the webmail (moved, read, gone): #29.
- Pruning mails gone from the mailbox (`gone_since`): #32.
- The full resync and the 90-day label check (`LabelCheck`,
  `Reclassify`): #111 (done, see the full resync spec).
- The lock mirror (`LockMirror`, `locked_remote`): #112.
- Indexing the Sent folder: #30.
- Push (Gmail watch, Graph subscriptions, IMAP IDLE): #113, under
  `## Later` in #60. This step polls.
- Rules, muted threads, the spam purge, the "important" alert: their
  own issues (#44, #42, #48, ntfy).
- Replaying `over_budget` mails: the backfill (#50).
- Any client screen.

## Anti-goals

- Two passes on the same account at once: `pending` rows are written
  only by the loop, and the resume relies on it.
- A manual sync that runs beside the loop instead of through it.
- A mail declared done (`sync_state.days`) while one of its window's
  mails was deferred or failed.
- A deferred mail that silently falls out of the listed window.
- A provider write in dry-run for an action of origin
  `ClaudeDecision`, including a resumed one.
- An account sync that stops the other accounts when it fails.

## Mailbot's behavior (reference)

From `legacy-reader` (Mailbot `app/worker.py`, `W:`; `app/main.py`,
`M:`; `app/config.py`, `C:`):

- `run` (W:339-359): `sync_all`, then wait 2 s if a backlog remains,
  else `POLL_INTERVAL` (C:46, default 60). The wait is
  `wait_for(_wake.wait(), timeout)`; paused, the timeout is `None`.
  A `schedule` event carries `next_sync`, `interval`, `paused`.
- `sync_all` (W:361-369): accounts one after the other, re-read each
  cycle.
- `sync_account` (W:371-467): one `api_lock` per account (provider
  clients not thread-safe); folders `inbox`, `junk`. Window
  `index_days(folder)`: `max(INDEX_DAYS, BACKFILL_DAYS)` for the
  inbox (C:47, C:49: 3 and 90), `JUNK_DAYS` for junk (C:48: 30).
  `complete = sync_days >= window`: complete → last 2 days, limit 500
  (W:26-28); else the whole window, limit 20,000. Unknown ids =
  listed minus `known_ids`; `batch = new_ids[:INDEX_PER_CYCLE]` (C:51,
  200) under `Semaphore(CONCURRENCY)` (C:53, 4). A remainder sets
  `backlog`: the next cycle relists. `set_sync_days` only when the
  folder was incomplete, nothing is left over and no mail failed or
  was deferred.
- `process` (W:469-605): `recent = now - received_at <=
  ai_days(folder)` (`BACKFILL_DAYS` inbox, `JUNK_DAYS` junk). Claude
  is asked only for a recent mail with no rule and no Mailbot label.
  `ClaudeUnavailable` → not inserted, counted deferred; budget →
  indexed without AI, never replayed automatically. Insert is
  `INSERT OR IGNORE` on `(account_id, provider_id)`.
- Errors per account: `AuthError` → `last_error`, account shown
  disconnected, one alert per outage; any other error →
  `last_error = repr(e)`. A good pass clears `last_error`.
  `last_error` text: "N mail(s) en échec : …" or "Claude indisponible
  : N mail(s) en attente, nouvel essai vers HH:MM".
- Pause: `POST /api/autosync {paused}` (M:380), pref
  `autosync_paused`, resume wakes the loop; no audit.
- Manual sync: `POST /api/sync` (M:370) wakes the loop, works while
  paused, all accounts, not a job.
- No `pending` state: Mailbot applied, then inserted. A crash between
  them relisted the mail, adopted its label, and lost the audit row.
- Shutdown: `task.cancel()`, no draining.
- `max_per_cycle` (C:52) is never read (already in #60's "Dropped").
- No test covers `run`, `sync_all`, `sync_account`, the routes, the
  cap or `sync_days`; `tests/test_claude_resilience.py:48-81` covers
  deferral, failures and the budget.

## Approaches

- **A. Use cases in `application`, scheduler in `app` (chosen).**
  `SyncAccount` (one pass on one account) and `SyncAll` (one cycle)
  are plain async use cases, tested with the in-memory fakes and
  `FixedClock`. `app` owns the timing: interval, wake, pause, stop,
  with `tokio::select!`, tested with `start_paused` like the existing
  periodic tasks. `application` gains no runtime.
- B. The whole loop in `application`, over `Sleeper` and a wake port.
  Rejected: `FakeSleeper` cannot drive an interval, and racing a
  sleep against a wake without a runtime needs a select port that
  only re-implements `tokio::select!`.
- C. Everything in `app`. Rejected: the per-mail rules (window,
  deferral, reconnect, resume) would be tested only through the
  binary.

## Decisions

### Kept from Mailbot

- Date window plus diff against the database; no sync token.
  `sync_state.days` records the window already fully indexed.
- Windows and limits: incremental 2 days / 500, full window / 20,000;
  defaults 60 s, 3, 30, 90 and 200 days or mails; 4 mails in flight
  per mailbox; 2 s between cycles while a backlog remains.
- The "recent" window: `BACKFILL_DAYS` (inbox), `JUNK_DAYS` (junk).
- A remainder over the cap is not queued: the next cycle relists.
- `over_budget` mails are not replayed automatically.
- A manual sync works while paused and covers every account.
- The pause is stored and survives a restart; resuming wakes the loop.
- An account failure never stops the others.

### Changed from Mailbot

- **Accounts run concurrently** (Mailbot: one after the other): one
  slow mailbox (Proton Mail Bridge, a provider throttling) does not
  delay the others. Folders of one account stay sequential. At most 4
  mails in flight per account and 8 across all accounts (a shared
  runtime-agnostic semaphore, `async-lock`), so the classifier (an API
  call or a spawned Claude Code process) sees at most 8 calls at once.
- **Deferred mails keep their window** (`sync_state.retry_from`, see
  Design). Mailbot relied on an incomplete folder to keep relisting;
  a mail deferred in an already complete folder fell out of the
  2-day window after 2 days, which a Claude Code subscription limit
  (several days) makes real.
- **Crash resume**: `ProcessMail` stores `pending` before applying
  (#22); the loop resumes those rows, re-reading the mode first.
- **Manual sync is a job** (`sync`), followed with `GET
  /api/v1/jobs/{id}` and SSE. Requests made while one is waiting share
  its job.
- **The pause is audited** (`setting` entry, as the mode switch).
- **`last_error` is a code**, never server-written French text (audit
  and accounts specs).
- **Graceful stop**: the loop stops taking mails and lets those in
  flight finish, within a grace period.
- **The wake is a `tokio::sync::Notify`**: a wake during a cycle
  stores a permit, so it is never lost (Mailbot's `Event.clear()`
  after the wait could lose one).
- **A new account syncs at once**: the loop wakes on
  `AccountsChanged` when a connected account was never synced
  (Mailbot's `worker.wake()` after a connect, not ported by #17).

### Dropped

- `backfill_threads`: `thread_id` is stored at insert since #22.
- `max_per_cycle`: never read.
- The per-account `api_lock`: the Gmail adapter has no shared state
  (#16), and the per-mailbox concurrency is the bound.
- The `schedule` and `resync` events: replaced by `sync_changed` and
  the job events.

## Design

### Configuration (`app`)

In `server/crates/app/src/config.rs`, checked at startup with bounds
(Mailbot had none):

| Variable | Default | Bounds |
| --- | --- | --- |
| `POLL_INTERVAL` | 60 (seconds) | 15..=3600 (#12) |
| `BACKFILL_DAYS` | 3 | 0..=90 |
| `JUNK_DAYS` | 30 | 1..=90 |
| `INDEX_DAYS` | 90 | 1..=3650 |
| `INDEX_PER_CYCLE` | 200 | 1..=5000 |

`BACKFILL_DAYS = 0` means Claude is never asked by the sync (every new
mail is `not_asked` unless it carries a live tag). Passed down as a
value, `SyncPolicy { poll_interval, backfill_days, junk_days,
index_days, index_per_cycle }`, in `Deps`. `history_enabled` (#17)
does not change these windows: the last `INDEX_DAYS` are always
indexed, and the flag only opts an account into the older history
(#31), as in Mailbot. The concurrency (4 per account, 8 in all), the
incremental window (2 days), the limits (500, 20,000), the backlog
delay (2 s) and the stop grace (10 s) are constants.

README Configuration table and `.env.example` gain the five lines.

### `domain`

- `SyncPolicy` as above, with `window(folder)` (`max(index_days,
  backfill_days)` for the inbox, `junk_days` for junk) and
  `ask_window(folder)` (`backfill_days`, `junk_days`). `SyncFolder {
  Inbox, Junk }` maps to `Location` and `ListScope`.
- `SyncError` codes for `accounts.last_error`, a `coded_enum!`:
  `provider_unavailable`, `mails_failed`, `classifier_paused`. The
  reconnect codes stay the provider's (`gmail_invalid_grant`…) and
  `secret_undecryptable`.
- `Event::SyncChanged`: a hint, no payload, like `TagsChanged`.
- `JobKind` constant `sync`.

### `ports`

- `MailRepository` gains:
  - `known(account, &[ProviderMailId]) -> HashSet<ProviderMailId>`:
    which of these ids are stored (one query per chunk of 500, over
    the `UNIQUE (account_id, provider_id)` index).
  - `pending(account, now) -> Vec<PendingMail>`: rows with
    `action_status = 'pending'` (partial index of `0009`) whose retry
    is due (#182, process-mail spec), with `MailId`,
    `provider_id`, `location`, `folder_path`, `category`, `action`,
    `subject`.
- `AccountRepository` gains `record_sync(id, at: Option<DateTime>,
  last_error: Option<&str>) -> bool`: sets `last_sync_at` when `at` is
  given, and `last_error`, only when `credentials IS NOT NULL AND
  removing_at IS NULL` (a reconnect code is never overwritten);
  returns whether `last_error` changed.
- `SyncStateRepository` (on `Store`): `get(account, location) ->
  Option<SyncState { days, retry_from }>`, `set_days(account,
  location, days)`, `set_retry_from(account, location,
  Option<DateTime>)`. Upserts on the primary key.
- `SettingsRepository` gains `sync_paused() -> bool` (absent row:
  false) and `set_sync_paused(paused, at, audit: Option<AuditEntry>)`.
- `SyncWaker` (`fn wake(&self)`), implemented in `app` over `Notify`;
  `StopSignal` (`fn stopped(&self) -> bool`), implemented in `app`
  over the shutdown `watch`.

### `sqlite`: migration `0010_sync`

- `ALTER TABLE sync_state ADD COLUMN retry_from TEXT` (NULL: nothing
  deferred).
- No audit rebuild: the pause entry uses existing codes (`setting`,
  `updated`).

### `application`

#### `SyncAccount` (one pass on one account)

Input: `Account`, `&Progress` (or none), `&dyn StopSignal`.
Output: `PassReport { processed, failed, deferred, backlog: bool }`.

1. **Open**: `accounts.credentials(id)`. `None` → skipped (needs a
   reconnect). `Undecryptable` → `MarkForReconnect(id,
   "secret_undecryptable")`, end. `mail.get(provider)` missing (not
   configured) → skipped silently here; `SyncAll` logs it, once per
   provider kind per cycle. `connector.open` → `Reconnect` →
   `MarkForReconnect(id, detail)`, end. Any other error (`Unavailable`,
   `Failed`, `Rejected`, `NotFound`) at open or list ends the pass
   like `Unavailable`; only `Unavailable` can carry a `retry_at`.
2. **Resume `pending`** (`ResumePendingAction`, below), each row in
   turn. A `Reconnect` ends the pass as in 1, and so does a read that is
   `Unavailable`, or a write that is with a `retry_at`; the row stays
   `pending` until its last try (#182). A write that is `Unavailable`
   without a time counts failed and the pass goes on.
3. **Each folder, Inbox then Junk**:
   1. `state = sync_state.get`; `complete = state.days >=
      window(folder)`; `since = complete ? now - 2 days :
      now - window`, then `min(since, retry_from)`; limit `complete ?
      500 : 20,000`.
   2. `provider.list(scope, since, limit)`. An error ends the pass
      (handling below). `last_sync_at` is now due. An incomplete
      incremental listing (more than 500 mails in the window) resets
      `days` to 0, so the next cycles list the whole window; an
      incomplete full listing (over 20,000) is accepted as Mailbot
      did, warn `sync_listing_cut`: the older mails cannot be listed
      by date and are left to #31.
   3. `unknown = listed - mails.known(…)`, kept in listing order
      (newest first); `batch = first INDEX_PER_CYCLE`; `backlog =
      unknown.len() > batch.len()`. Mails deferred earlier take a
      slot like any unknown mail.
   4. **Classifier paused** (`classifier.paused_until()` is set at
      the start of the folder): the batch is not fetched at all and
      every unknown mail counts deferred, old ones and those carrying a
      live tag included. A listing gives no `received_at` (Gmail lists
      ids only), so the loop cannot tell recent from old without a
      fetch, and fetching only for `ProcessMail` to defer would repeat
      up to `INDEX_PER_CYCLE` fetches every cycle of the pause.
      Indexing resumes with the classifier; the pause lasts minutes
      (backoff capped at 30 min) or until a subscription limit ends.
      A folder whose `ask_window` is zero (`BACKFILL_DAYS=0` for the
      inbox) asks about no mail: it is processed as usual, with
      `ask_since = now`, and nothing of it is deferred.
   5. Process the batch, 4 at a time (`futures::stream::iter(…)
      .buffer_unordered(4)`), checking `stop.stopped()` before taking
      each mail. The loop does not know `received_at` before the fetch,
      so `MailToProcess.ask_classifier: bool` becomes `ask_since:
      DateTime<Utc>` (`now - ask_window(folder)`), and `ProcessMail`
      asks the classifier when `received_at >= ask_since`; its tests
      move to the new field.
   6. Per result:

      | Result | Effect |
      | --- | --- |
      | `AlreadyKnown` | none (a concurrent insert won) |
      | `AccountGone` | end the pass, no `record_sync` |
      | `Deferred(_)` | deferred += 1; `retry_from = min(retry_from, since)` |
      | `Stored`, no `apply_error` | processed += 1 |
      | `Stored`, `apply_error = Reconnect` | `MarkForReconnect`, end the pass |
      | `Stored`, `apply_error = Unavailable` with a `retry_at` | keep it, end the pass (#182) |
      | `Stored`, other `apply_error` | processed += 1, failed += 1 (logged by `ProcessMail`) |
      | `Err(Provider(NotFound))` | none (gone between list and fetch) |
      | `Err(Provider(Reconnect))` | `MarkForReconnect`, end the pass |
      | `Err(Provider(Unavailable { retry_at }))` | end the pass; the account is skipped until `retry_at` (none: next cycle; in memory, lost on restart) |
      | `Err(Provider(_))`, `Err(Storage(_))` | failed += 1, logged as a code; relisted next cycle |

      `progress.step(ok)` per mail when a job follows the cycle.
   7. A folder with deferred mails reports no backlog: they are
      retried at the next normal cycle, never in the 2 s backlog loop
      (a `FailedRetry` would otherwise spend one of its three tries
      every 2 s).
   8. End of folder: deferral → `set_retry_from(min)`. `retry_from` is
      cleared only after a pass on that folder with no deferral, no
      backlog and no mail skipped because of a stop (`stop` raised, or
      an earlier mail ended the pass), so mails left over the cap or
      not taken stay reachable. A pass that ended early reports no
      backlog; when mails in flight end a pass differently, the account
      gone wins over a reconnect, which wins over unavailable. Not
      complete, no backlog, no failure, no deferral →
      `set_days(window)`.
4. **Record**: `record_sync(id, at, code)` where `at` is the time of
   the first successful listing (none if no listing succeeded) and
   `code` the first that applies: `provider_unavailable` (the pass
   ended on `Unavailable`), `mails_failed` (failed > 0),
   `classifier_paused` (deferred > 0), else `None`. When it returns
   `true`, publish `AccountsChanged`. Not called after
   `MarkForReconnect` or `AccountGone`, nor after a pass the stop cut
   short (a pending row, a folder or a mail left untaken): the stored
   code stays until a pass ends.

`Deferred` stores nothing and the loop does not know its
`received_at`: `retry_from` takes the folder's `since` of this cycle
(never later than the mail). A tighter bound is not worth widening
`Processed::Deferred`.

#### `SyncAll` (one cycle)

`accounts.list()` (hides the accounts being removed), drops those
whose `retry_at` is in the future (an in-memory map in `SyncAll`,
shared through `Deps`), runs `SyncAccount` for each concurrently
(`join_all`), and returns `CycleReport { backlog }` (any account's
backlog). Publishes `SyncChanged` at its start and end (`running`
flips). A storage error listing the accounts fails the cycle (logged;
a following job fails with it).

#### `ResumePendingAction` (one `pending` row)

1. Mode through `EffectiveMode`. `!mode.applies(ClaudeDecision)` →
   `record_action(id, simulated, location and id unchanged, no
   entry)` (the repository test covers `pending` → `simulated`).
   Done. After a failed try the mail is read first, in case the move
   was done (#182).
2. `provider.fetch(provider_id)` for the current location and lock.
   `NotFound` → `failed`, warn `pending_not_found` (on Outlook/IMAP a
   stale id; #29 resolves it through `message_key` before this step
   once those providers exist). Any other error is returned to
   `SyncAccount`, row left `pending`; all but `Reconnect` count towards
   the limit of the process-mail spec ("Retrying a transient failure"),
   whose last failure records `failed`.
3. `set_tag(id, Some(category))`.
4. The mail is now locked → no move, `failed`, warn `pending_locked`
   (the user's lock came after Claude's decision and wins). The
   current location is the move's target → no call (the crash came
   after the move; a junk-to-inbox move still records review
   `rescued`). The current location differs from both the
   stored one and the target → the user moved it in the webmail
   since: no move, `failed`, warn `pending_moved` (same rule as the
   lock). Otherwise `move_to(id, &current, &move)`. Since #182 the
   target is checked first (a move already done is `applied` even on a
   locked mail), a lock does not matter when no move is owed, and a tag
   the user changed or deleted stops the action (process-mail spec).
5. `record_action` as `ProcessMail` step 9 (shared helper): `applied`
   with the new location and id; entry `moved` or `rescued` (actor
   `Actor::claude`, the decision is Claude's; detail from the stored
   `model`) only when the location changed from the stored one; a
   failure → `pending` or `failed` as in `ProcessMail` (#182), no
   entry. A failure keeps the stored location (#182):
   reconciliation takes the user's move and audits it as theirs.

#### Pause and manual sync

- `GetSyncStatus` → `SyncStatus { paused, running, next_sync_at:
  Option<DateTime> }`, from `settings.sync_paused()` and an in-memory
  `SyncRuntime` (running, next sync, the waiting manual job) shared
  through `Deps` and written by the scheduler.
- `SetSyncPaused { paused, actor }`: on change only, `set_sync_paused`
  with `AuditEntry::new(now, actor, Resource::Setting,
  AuditAction::Updated).resource_id("autosync_paused")`, changes
  `{"autosync_paused": [before, after]}`; publish `SyncChanged`; on
  resume, `waker.wake()`; on pause, `next_sync_at = None`. Returns the
  status.
- `RequestSync`: serialized by an async mutex held from the check to
  the store, so concurrent requests share one job. When `SyncRuntime`
  already holds a waiting manual job, returns its id; otherwise
  `StartJob(sync, total: None)`, stores the handle in `SyncRuntime`,
  `waker.wake()`, returns the id.
  No audit entry (the job is the trace). Works while paused.
- The scheduler takes the waiting job at the start of the next cycle
  and runs that cycle inside `JobHandle::run` (one `step` per mail);
  the job fails only when the cycle failed (accounts unreadable).
  A request arriving during a cycle waits for the next one.

### `app`: the scheduler

`spawn_sync(deps, policy, shutdown_rx)`, started after `SeedTags` and
`ResumeRemovals`:

```text
loop:
  paused = read the pause again (it may have changed during the cycle)
  wait = if paused { forever } else if backlog { 2 s } else { poll_interval }
  next_sync_at = now + wait (None when paused); publish SyncChanged
  select! { biased;
    shutdown_rx.changed()  => break,
    sleep(wait)            => {},
    notify.notified()      => {},
  }
  if shutdown { break }    (a pending wake starts no cycle at shutdown)
  paused = read the pause again; if paused and no manual job is
    waiting (or the wake was the timer) { continue }
  job = runtime.take_waiting_job()
  run SyncAll (inside job.run when job is some), within select! on shutdown:
    on shutdown: stop flag set, await the cycle up to 10 s, then drop it
```

- The pause always wins: a manual sync runs one cycle; a backlog it
  leaves is taken by the automatic cycles once resumed.
- A first cycle runs right after startup (unless paused).
- An `AccountsChanged` subscriber wakes the loop when `accounts.list()`
  holds a connected account with `last_sync_at = None` and
  `last_error = None` whose provider is configured (a new account the
  cycle will sync, not one whose first pass failed nor one it skips). A lagged event bus wakes the loop for the same check, as an
  `AccountsChanged` may have been lost.
- The waiting manual job lives in memory: a stop before its cycle
  starts leaves the row `running`, and `RecoverJobs` marks it
  `interrupted` at the next start (jobs spec). A request made during a
  cycle waits for the next one, which starts right after (the wake
  permit). Its `total` stays unknown.
- After `axum::serve` returns, the sync task is awaited (its own grace)
  instead of `abort()`. A mail cut by the grace stays `pending` or
  unknown and is handled by the next start.

### `http`

- `GET /api/v1/sync` → `SyncStatusDto { paused, running,
  next_sync_at }`.
- `PUT /api/v1/sync/paused` body `{ paused }` → `SyncStatusDto`.
- `POST /api/v1/sync` → 202 `JobStartedDto { job_id }`.
- SSE `sync_changed` (`EventDto`, `forward()`).
- Same bearer auth as the other routes; the actor is the device.
  `api/openapi.json` and the client's generated code regenerated in
  the same commit.

### Logs

`info` per cycle end (accounts, processed, deferred, failed, backlog,
duration); `warn` per account error as a code; never a mail subject,
address or body.

## Tests

No network, no real clock: `FakeMailProvider`, `FakeMailConnector`,
`InMemoryMails` (extended: `known`, `pending`), `InMemoryAccounts`
(extended: `record_sync`), an `InMemorySyncState`, `InMemorySettings`
(extended: pause), `ScriptedClassifier` behind a gate, `FixedClock`
advanced by the tests, a recording `SyncWaker`, a flag `StopSignal`.

- `SyncPolicy`: windows per folder; `BACKFILL_DAYS = 0`.
- Config: defaults, each bound accepted and refused (below and above).
- `SyncAccount`, one test per row of the table above, plus:
  incomplete folder lists the whole window with limit 20,000, complete
  folder the last 2 days with 500; `set_days` only when complete, no
  backlog, no failure, no deferral (one test per blocker); the cap
  takes the newest `INDEX_PER_CYCLE` and reports a backlog; the
  remainder is processed on the next pass; the classifier asked at
  the window edge and not just past it, per folder; paused
  classifier → recent mails not fetched, deferred, `retry_from` set,
  and listed again from `retry_from` once the folder is complete and
  the 2-day window has moved past them; `retry_from` cleared after a
  clean pass; no credentials → skipped, no `open`; undecryptable and
  `Reconnect` at open, list, fetch and apply → one `MarkForReconnect`
  each and the pass ends; `AccountGone` ends the pass without
  `record_sync`; `record_sync` code priority and `AccountsChanged`
  only on change; a stop between mails takes no new mail; at most 4
  mails in flight per account and 8 across accounts (a provider that
  counts concurrent fetches); paused classifier → no fetch at all;
  deferred mails → no backlog; an incomplete incremental listing
  resets `days`.
- `ResumePendingAction`: dry-run → `simulated`, no provider call;
  active → tag and move, `applied`, entry `moved`; already at the
  target → tag only, `applied`, no entry; junk → inbox → `rescued`
  with `review`; locked since → tag, no move, `failed`; `NotFound` →
  `failed`; moved by the user since → no move, `failed`; `Reconnect`
and `Unavailable` → row left `pending`.
- `SyncAll`: accounts run concurrently (one blocked account does not
  block another's pass); an account in its `retry_at` is skipped, then
  synced once it passed (none: the next cycle); an account being
  removed is not synced.
- Pause and manual sync: pause stored, audited once, no entry for a
  no-op, `SyncChanged` published, resume wakes; `RequestSync` twice
  before the cycle → same job id; the job ends `succeeded` with the
  cycle's counters; a cycle failure fails it.
- Scheduler (`start_paused`): first cycle at start; next after
  `POLL_INTERVAL`; 2 s when a backlog remains; paused → no cycle until
  a wake, even with a backlog; a wake during a cycle runs one more
  cycle right after;
  `AccountsChanged` with a never-synced account wakes it; shutdown
  waits for the mail in flight, and drops it after 10 s.
- SQLite: `known` over more than 500 ids; `pending`; `record_sync`
  does not overwrite a reconnect code nor touch a removing account;
  `sync_state` upserts and `retry_from` round trip; migration over a
  database holding `sync_state` rows.
- HTTP: the three routes (auth, DTOs, 202 and job id), `sync_changed`
  on the stream.

Mailbot's cases that carry over: `tests/test_claude_resilience.py:
48-81` (deferral not counted against the mail, third failure stored,
budget not deferred) are already pinned by `ProcessMail`'s tests; the
loop tests add the retry on a later cycle.

## Documentation

- README: the sync in a few lines (poll, windows, cap, pause, manual
  sync, what is left to #29/#32/#111), the Configuration table, the
  API list.
- `.env.example`: the five variables.
- Doc comments of the new public types and use cases.

## Left to other issues

- #29 reconciliation (webmail moves and read state, the `mailbox`
  actor, stale ids through `message_key`) and #32 prune: phase #4,
  where they were already planned; both have a comment from this
  spec.
- #111 full resync and the 90-day check (`LabelCheck`, `Reclassify`),
  #112 lock mirror (`LockMirror`): phase #3.
- #30 Sent folder: phase #4, commented from this spec.
- #113 push instead of polling: `## Later` in #60.

## Left to the builder

- Module names; whether `SyncRuntime` lives in `application` or `app`.
- The exact log fields.
