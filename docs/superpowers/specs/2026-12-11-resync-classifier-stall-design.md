# Ending a resync whose classifier stays unavailable

Issue #128, phase #4, roadmap #60. Builds on the full resync (#111,
#117, spec `2026-12-10-full-resync-design.md`), the resync loop (#124,
PR #141, spec `2026-12-11-resync-outside-cycle-design.md`) and the
classifier resilience (spec `2026-12-04-classifier-resilience-design.md`).
Related: #140 (the label check holds the account's lock while it
classifies), kept apart.

## Intent

A resync the user requested (`classify = true`) ends with a label check
that classifies the mails stored without a category. When the classifier
is paused or unavailable, the check stops and the run stays in its
`LabelCheck` phase until a later round can classify
(`label_check.rs`: `Continue` before the listing when
`paused_until()` is set; `Judged::Defer` → `Step::Stop` mid-walk). The
full resync spec decided it (Full pass, step 4: "Paused or unavailable
→ the phase continues next cycle").

That rule has no end. A wrong or revoked API key, or an exhausted credit
balance, keeps the run open for good: its job stays `running`, the
account's daily resync never becomes `Due` again (a started run wins in
`ResyncState::phase`), and every round of the resync loop (each
`POLL_INTERVAL`, 60 s by default) retries the check for nothing. The
user is not told.

This change bounds the wait: a check whose classifier stays blocked
ends like a spent budget, with the rest counted `unclassified`, and
leaves a trace the user can find.

## Goals

- A requested run whose classifier stays paused or unavailable reaches
  `done`, its job ends, and the next daily resync starts normally.
- A permanent classifier error (refused key, exhausted credit, missing
  key or token) ends the check at once; a transient one (429, 503, 529,
  network, timeout) gets a bounded wait.
- A long check that makes progress is never cut: the bound measures how
  long the classifier has been blocked, not how long the phase lasts.
- Lifting a sync pause restarts the wait: a long pause never ends a
  check by itself.
- The user can see that a check ended without the classifier: in the
  job's counters and in the audit log.

## Non-goals

- #140 (the label check holds the account's lock during its
  classifications): a different problem, with the classifier available;
  its fix is about the lock and stays apart.
- Push notifications (ntfy): there is no `Notifier` port nor ntfy
  adapter yet (classifier resilience spec: "the notifier comes later").
  An issue is filed for a notification when a label check ends this way.
- Incremental passes and `ProcessMail`: a mail deferred there keeps
  being retried each cycle, as today, permanent error or not.
- Showing the cause of the classifier's pause in
  `GET /api/v1/classifier` (`ClassifierStatusView`).
- Persisting the gate's pause: it stays in memory.
- The daily resync (`classify = false`): its check never calls the
  classifier and cannot stall.

## Anti-goals

- Cutting a healthy check on a large backlog because it is long.
- Ending a check because the user paused the sync.
- Deleting or moving a mail because the classifier is unavailable: an
  abandoned check only stops classifying; adoptions and relabels of the
  rest of the window still apply.
- Treating a transient outage as permanent: a 429 or a 529 must never
  end the check at once.

## Mailbot's behavior (reference)

From `legacy-reader` on `app/classifier.py`, `app/worker.py`:

- No distinction between permanent and transient errors: 401, 403, the
  400 "credit" message, 429, 503 and 529 are all "service errors". The
  worker pauses Claude (1, 2, 4… up to 30 min), in memory, and retries
  forever.
- The label check of a full resync (`label_missing`) never waits: each
  mail it cannot classify, paused classifier included, is logged and
  counted `label_failed`, and the pass ends.
- No ntfy, no audit entry for a classifier outage; only a log line, an
  orange pill (`claude_paused_until`) and the account's `last_error`.

## Approaches

The bound:

1. **Time since the classifier blocked** (chosen). A timestamp set by
   the first round that stops on a blocked classifier, cleared by a
   round that classifies. Measures what matters (how long the
   classifier has been out), independent of `POLL_INTERVAL` (15 s to
   1 h) and of wakes.
2. Consecutive blocked rounds. Rejected: the same count means 15
   minutes or several days depending on `POLL_INTERVAL` and wakes.
3. Time since the phase started. Rejected: cuts a long healthy check on
   a large backlog.

Permanent errors:

1. **A `permanent` flag on `ClassifierError::Unavailable`** (chosen),
   set by the adapters, remembered by the gate with its pause. The
   check ends at once on it.
2. Wait for the bound in every case. Rejected: a wrong key would hold
   the run and its job for hours for nothing.
3. A new `ClassifierError` variant. Rejected: every match on
   `Unavailable` (gate, judge) would need a second arm with the same
   behavior; the pause and backoff stay the same, only the label check
   reads the difference.

Telling the user: job counters plus an audit entry (chosen); ntfy does
not exist yet.

## Decisions

- **Deliberate deviation from the full resync spec** (Full pass, step
  4): "Paused or unavailable → the phase continues next cycle" becomes
  "… continues next cycle, until the classifier has been blocked for
  `LABEL_STALL_HOURS`, or at once on a permanent error; the phase then
  ends as for a spent budget". That spec's step 4 gets a line pointing
  here.
- **The bound:** `LABEL_STALL_HOURS`, default `6`, range `1..=168`,
  read in `app` and passed down in `SyncPolicy` as `label_stall:
  Duration`. No constraint against `RESYNC_INTERVAL_HOURS`: the bound
  ends a run, the interval starts the next one.
- **Where it is kept:** a column `label_stalled_since` on `resync`
  (migration `0016_label_stall`), in `ResyncState`. Cleared by `done`
  and by a fresh `start`.
- **Giving up is sticky for the run** (call made while writing the
  spec): a pass that gives up can still stop before the end of the
  window (the relabel cap, a cut, a provider error). The decision is
  stored (columns `label_abandon_cause` and `label_abandon_detail`,
  same migration) so
  the next passes of the run go on without the classifier, even if it
  came back, and the abandon is counted once, when the run is done.
- **A permanent error** ends the check at once, with no bound.
- **The user's pause** (`settings.sync_paused`, the only user pause;
  there is no user pause of the classifier): the resync loop runs no
  automatic round while it is set, and lifting it clears every
  account's `label_stalled_since`, so the first round after a long
  pause does not end a check that had just started waiting. A round a
  new request starts during the pause (the loop runs one for an
  unstarted job) is a normal round: two requests made more than the
  bound apart, during one pause, with the classifier down, end the
  check (call made at the branch review: the user asked again). A
  failure to clear the stalls is logged and does not stop the wakes.
  A check under way re-reads the stall before giving up, so the lift
  restarts its wait too
  (`2026-12-12-label-check-stop-and-stall-design.md`, #146).
- **The end:** the walk goes on in "no classifier" mode, the way it
  does after a spent budget: adoptions and relabels apply, every mail
  that needed the classifier counts `unclassified`, the run reaches
  `done` and its job step is taken.
- **The trace:** a counter `label_abandoned` (1 per account whose check
  ended this way) in the run's counts and the job's counters, an audit
  entry written with `done`, and a `warn` log.

## Design

### `ports`

- `ClassifierError::Unavailable { detail, retry_at, permanent: bool }`.
  Doc: `permanent` means the condition will not pass by itself (the
  account, the key or the credit must change); the gate pauses either
  way.

### `claude-api`

`permanent: true` for: 401, 403, 400 with a credit balance message,
missing API key (`anthropic_api_key_missing`). `false` for 429, 503,
529 and the network errors (`claude_api_unreachable`).

### `claude-code`

`permanent: true` for: missing token (`claude_code_token_missing`), an
API key source other than `none` (`claude_code_api_key_source`), the
assistant errors `authentication_failed` and `billing_error`, and
`api_error_status` 401 and 403. `false` for the usage limit
(`claude_code_usage_limit`), spawn failure, timeout, missing result
line, other assistant errors and other statuses.

### `application`: the gate

- `PauseState` remembers, with `paused_until`, the cause of the last
  failure: `permanent: bool` and its `detail` code, set by `on_failure`
  from the error (`Failed` is transient), cleared by `on_success` only
  with a pause that is over (a running pause keeps its cause). A
  transient failure after a permanent one makes the pause transient
  (the latest error wins).
- `pub fn pause(&self) -> Option<Pause>` with `Pause { until, permanent,
  detail }`, only while `until` is in the future; `paused_until()`
  stays, built on it.
- `GateError`, `judge` and `DeferReason` are unchanged (call made while
  writing the spec): the gate has recorded the failure before `judge`
  returns `Defer`, so the label check reads the cause from
  `classifier.pause()` at a blocked stop, at the start of a pass or
  mid-walk. `ProcessMail` is untouched.

### `application`: the label check

`LabelCheck::execute` gains the run's `stalled_since: Option<DateTime>`
and returns, with each outcome, what to store. Rules, for a check that
classifies (`classify = true`):

- A **blocked** stop is one that happens because of the classifier:
  paused at the start of the pass, or `Defer(Paused | Unavailable)`
  mid-walk. `Defer(Storage)` and `Defer(FailedRetry)` are not blocked
  stops: they keep today's behavior and leave `stalled_since` as it is.
- A run already given up (`label_abandoned` stored) never calls the
  classifier: every mail that needs it counts `unclassified`, as after a
  spent budget, and the check is not a blocked stop.
- On a blocked stop, the check **gives up** when `classifier.pause()`
  says permanent, or when `stalled_since` is set and `now - stalled_since >=
  label_stall`. Otherwise it returns `Continue` as today and
  `stalled_since` becomes:
  - `now` when this pass classified at least one mail (progress resets
    the wait), or when it was `None`;
  - unchanged otherwise.
- A pass that ends without a blocked stop (done, a cap reached, a cut,
  a provider end) clears `stalled_since` when it classified at least
  one mail, else leaves it.
- **Giving up** at the start of a pass: the check lists the labels and
  walks the window as usual, without calling the classifier; the
  abandon is decided only when a mail needs the classifier (a window
  with nothing to classify ends `Done` with no abandon, no audit
  entry). Mid-walk:
  the mail that was deferred and every later mail that needs the
  classifier take the spent-budget branch (`unclassified += 1`,
  `Step::Next`). The check returns the cause (`Permanent` or
  `Stalled`) with its outcome; the full pass stores it with
  `resync.label_abandoned` when the run is not done (the label check
  itself writes nothing to the run state).
  The pass then ends as any other: `Done` at the end of the window, or
  `Continue`, `Cut`, `Ended` before it, the next pass resuming in the
  given-up mode.
- The run's report counts `label_abandoned` (0 or 1 per account) only
  on the pass that reaches `done` with a stored cause.

### `application`: the full pass (`SyncAccount`)

- Passes `state.label_stalled_since` and `state.label_abandoned` to the
  check, stores the new `stalled_since` through
  `resync.label_stalled(account, since)` when it changed, and a newly
  decided cause with `resync.label_abandoned` when the pass did not
  reach `done`, before `label_progress`.
  Since #129 the label check stores the cursor, stall and abandon
  itself, in one checkpoint (see
  `2026-12-11-label-check-checkpoint-design.md`).
- On `Done` with an abandon cause (stored or decided in this pass): `resync.done(account, started_at,
  Some(audit))`, the audit entry built as below, then a `warn`
  (`label_check_abandoned`, account id, cause). Without one:
  `done(account, started_at, None)`.
- `ResyncReport` and `count()` (`resync_all.rs`) carry
  `label_abandoned`.

Audit entry: actor `system:sync`, resource `Account` (id and label of
the account), new action `ClassificationAbandoned` (code
`classification_abandoned`), details `cause` (`permanent` or `stalled`),
`unclassified` (this pass's count) and `classifier` (the `detail` code
of the pause that decided it, stored with the cause; never a key or a
message body).

### `application`: `SetSyncPaused`

Lifting the pause (paused → not paused) calls
`resync.clear_label_stalls()` before waking the loops.

### `ports`: `ResyncRepository`

- `label_stalled(account, since: Option<DateTime<Utc>>)`.
- `label_abandoned(account, abandon: &LabelAbandon)`.
- `clear_label_stalls()`: every account.
- `done(account, started_at, audit: Option<AuditEntry>)`: the entry is
  written in the same transaction.

### `domain`

- `ResyncState.label_stalled_since: Option<DateTime<Utc>>` and
  `label_abandoned: Option<LabelAbandon { cause: AbandonCause, detail }>`;
  `AbandonCause { Permanent, Stalled }` with codes.
- `AuditAction::ClassificationAbandoned`.

### `sqlite`

- Migration `0016_label_stall.sql`: columns `label_stalled_since`
  (same encoding as the other timestamps), `label_abandon_cause` and
  `label_abandon_detail` on `resync`; the `audit` table is rebuilt (as
  in 0015) so its action check accepts `classification_abandoned`,
  which also adds the value to the API's `AuditActionDto`.
- `get` reads them; `start` of a fresh run and `done` clear them;
  `label_abandoned` writes the cause;
  `label_stalled` writes it; `clear_label_stalls` clears every row;
  `done` writes the audit entry in its transaction.

### `app`

`LABEL_STALL_HOURS` in `config.rs` (default 6, `1..=168`), into
`SyncPolicy.label_stall`.

### `http` and the contract

No new route or DTO: job counters are a map. The descriptions of the
resync counters (`RequestResync` route, `JobDto.counters`, `http/src/
sync.rs`, `http/src/jobs.rs`) list `label_abandoned`; `api/openapi.json`
and the client's generated types are regenerated.

## Tests

Expected behavior comes from this spec (a deliberate deviation from the
full resync spec and from Mailbot, which never waits).

- Adapters: each status and condition above maps to the right
  `permanent` (claude-api: 401, 403, credit 400 permanent; 429, 503, 529
  transient; missing key permanent. claude-code: token missing,
  `authentication_failed`, `billing_error`, API key source permanent;
  usage limit, timeout transient).
- Gate: a permanent error pauses with `permanent`; a later transient
  error makes it transient; success after the pause clears it, success
  during a running pause keeps it; `pause()` exposes it.
- Label check:
  - blocked at the start, `stalled_since = None` → `Continue`, stored
    `now`;
  - blocked, below the bound → `Continue`, `stalled_since` unchanged;
  - blocked, at the bound (start of pass) → walks without calling the
    classifier, adoptions and relabels apply, rest `unclassified`,
    `Done`, cause `Stalled`;
  - blocked mid-walk at the bound → the deferred mail and the rest
    `unclassified`, `Done`;
  - permanent error mid-walk, no `stalled_since` → `Done` at once,
    cause `Permanent`; permanent pause at the start → same;
  - a pass that classified some mails then stops blocked → stored
    `now` (reset), not given up even if the old value was past the
    bound;
  - `Defer(FailedRetry)` and `Defer(Storage)` → no change to
    `stalled_since`, never given up;
  - `classify = false` → never touched;
  - a pass that gives up then stops at the relabel cap → `Continue`,
    cause stored; the next pass, classifier back, never calls it,
    counts the rest `unclassified`, ends `Done` with
    `label_abandoned` counted once.
- `ResyncAll` end to end (fakes): a requested run with a classifier
  always unavailable (transient) keeps its job below the bound, then,
  with the clock past it, ends: job finished, `unclassified` and
  `label_abandoned` counted, audit entry written, `last_done_at` set,
  `label_stalled_since` cleared; a refused key ends the run in the first
  round.
- `SetSyncPaused`: lifting clears `label_stalled_since`; setting does
  not.
- SQLite: migration, `label_stalled`, `clear_label_stalls`, `done`
  clears the column and writes the audit entry atomically, a fresh
  `start` clears it.
- Config: default, range, out-of-range rejected.

## Documentation

- README: `LABEL_STALL_HOURS` in the configuration table, `.env.example`,
  and the Sync section: how a requested resync ends when the
  classifier stays unavailable, and the `label_abandoned` counter.
- The full resync spec, step 4: a line pointing to this spec.
- Route and DTO doc comments above, then `api/openapi.json`.

## Issues

- File: a push notification when a label check is abandoned, waiting
  for the `Notifier` port (phase of ntfy in #60).
- #128: closed by this change. #140: comment that it stays apart.

## Left to the builder

- How the check returns the new `stalled_since` and the cause to the
  full pass.
- Whether `clear_label_stalls` is a separate method or part of an
  existing settings write.
- Names of the warn code and of the private helpers.
