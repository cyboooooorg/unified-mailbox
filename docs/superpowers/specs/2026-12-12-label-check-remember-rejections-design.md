# Label check: remember rejected classifications between resyncs

Issue #127 (roadmap #60, phase #4). Builds on the full resync (#111,
`2026-12-10-full-resync-design.md`, Full pass step 4), the label check's
checkpoint (#129, `2026-12-11-label-check-checkpoint-design.md`) and its
stop per row and stall re-read (#146, #147,
`2026-12-12-label-check-stop-and-stall-design.md`).

## Intent

The label check of a requested resync (`Run::classify`,
`server/crates/application/src/sync/label_check.rs`) asks Claude about
every mail of the window with no category and no live label. When the
answer is **rejected** (unreadable, or a category outside the tags) or
the call is **given up** (three mail-level failures, `MailFailures`),
the check counts `label_failed` and writes nothing: the row keeps
`category` NULL and its `ai_outcome`. The run cursor spares it for the
rest of the run, but every later resync asks Claude again, and pays
again, indefinitely. A refusal is not concerned: it is stored as
`Unknown` and never asked again.

The goal is to stop paying for the same rejection at every resync,
without locking a mail out of classification for good while no user
action can bring it back.

A second, minor gap of the issue goes with it: with the monthly budget
spent, the check still fetches the first mail to classify before the
gate refuses (`over_budget_counts_unclassified_and_ends` pins one
fetch).

## Goals

- A mail whose classification was rejected or given up is not asked
  again by a label check for `LABEL_RETRY_DAYS` (default 30) after that
  attempt, across resyncs.
- After that delay it is asked again once, and remembered again if it
  is rejected again.
- A label check with the budget already spent fetches no mail for the
  classifier.

## Non-goals

- A user action to retry a mail ("Reclassify" in Mailbot). It does not
  exist yet; filed as an issue (see Issues). It would clear the
  memory.
- Persisting `MailFailures` (#22). The three tries stay in memory.
- Remembering anything else: `over_budget` and `not_asked` rows stay
  askable (the budget comes back, the window moves); refusals are
  already stored as `Unknown`.
- Telling a rejection that a later model or new tags might fix from
  one that will never be fixed: the delay covers both.
- Any change to the HTTP API or `api/openapi.json`.

## Anti-goals

- A mail with a live label skipped by the memory: adoption and relabel
  do not depend on it.
- A mail remembered because of a transient failure (pause, outage,
  storage, a try below the third): those are deferred (`Defer`) and
  never reach the memory.
- A rejection that overwrites a classification stored meanwhile.

## Mailbot's behavior (reference)

From `legacy-reader` (`~/Developer/Cyboooooorg/mailbot/app/worker.py`):

- `label_missing` (991-1059) counts `label_failed` when
  `classify_stored` (943-989) returns `None` or raises, and writes
  nothing. A NULL mail is asked, and billed, again at every 90-day
  check. Only a mail stored `inconnu` (a refusal at arrival) is skipped
  (1020-1021: "not sent again (nor billed again) at each check;
  Reclassify stays possible").
- `process` (469-): after a mail-specific error or `MAX_MAIL_TRIES = 3`
  unexpected errors (`mail_failures`, in memory), the mail is stored
  with category NULL and the reason "indexed without AI". Nothing
  remembers it; `label_missing` and the user's "Reclassify"
  (`reclassify`, 1061-1113) ask it again.
- No per-mail cooldown; no column records a failed attempt.

No Mailbot test pins the `label_failed` path. This spec deviates on
purpose: Mailbot re-billed rejections at every check, which is what
#127 removes.

## Approaches

**Where to keep the memory:**

- **A. On the mail** (chosen): the existing `mails.ai_outcome`
  (`rejected`, `failed`) plus a new `ai_tried_at` column. The check
  already reads the row; the rule stays a pure domain function.
- **B. A table of its own** (mail, outcome, tries, last attempt).
  Only worth it to persist `MailFailures` as well (#22), which is out
  of scope; one more join or lookup per row.
- **C. In the resync run state.** Cleared by every fresh `start`: it
  cannot outlive a run, which is the problem.

**When to forget:**

- **A. Never** (Mailbot's `inconnu`). With no "Reclassify" action yet,
  a rejected mail would stay without a category forever, even after a
  model or tag change that would fix it.
- **B. At each new resync**: today's behavior, the bug.
- **C. When the mail changes**: nothing in the index detects a change
  of a stored mail.
- **D. After a delay, `LABEL_RETRY_DAYS`, default 30** (chosen); a
  future user action clears it too.

**Rejected vs given up:** treated alike (chosen). The split between
transient and definitive is already made upstream: `judge` defers
pauses, outages, storage errors and tries below the third; `Rejected`
and `Failed` reach the check only as verdicts on this mail with the
current setup.

The user agreed to A, D and the same treatment, and to fixing the
budget gap in the same change.

## Decisions

### Domain

- `mails.ai_outcome` already carries the outcome; a new
  `ai_tried_at: Option<DateTime<Utc>>` carries when a classification of
  the mail was last rejected or given up.
- A pure function decides whether the memory holds, for example
  `rejection_remembered(outcome: Option<AiOutcome>, tried_at:
  Option<DateTime<Utc>>, now, retry: TimeDelta) -> bool`: true only
  for `Rejected` or `Failed` with `tried_at` set and `now - tried_at <
  retry`. Any other outcome, or no `tried_at`, gives false.
- `label_check_step` takes it as a fourth input (`remembered: bool`).
  It changes only the `(Untagged, None) if classify` arm: remembered
  gives `LabelStep::Unclassified`, else `Classify`. Every other arm
  ignores it (a live label is adopted, a stored tag relabelled, as
  today).
- `SyncPolicy` gains `label_retry: Duration` (the delay), next to
  `label_stall`.

### Configuration

- `LABEL_RETRY_DAYS`, default `30`, bounded `1..=365`, read in
  `app/src/config.rs` like `LABEL_STALL_HOURS` and passed down in
  `SyncPolicy`.

### Storage

- Migration `0017_ai_tried_at.sql`: `ALTER TABLE mails ADD COLUMN
  ai_tried_at TEXT`. No backfill: rows already stored as `rejected` or
  `failed` have no date, so the next label check asks them once more,
  then remembers them. Paid once, accepted.
- `LabelRow` gains `ai_outcome: Option<AiOutcome>` and `ai_tried_at`;
  `label_rows` selects them. The filter of `label_rows` does not change
  (the memory is decided in the domain, so the cursor still moves past
  remembered rows and they are counted).
- New port method on the mails repository, for example
  `remember_rejection(id: MailId, outcome: AiOutcome, at:
  DateTime<Utc>, usage: Option<StoredUsage>) -> Result<bool,
  RepositoryError>`: `UPDATE mails SET ai_outcome = ?, ai_tried_at = ?,
  input_tokens = input_tokens + ?, output_tokens = output_tokens + ?
  WHERE id = ? AND category IS NULL`; returns whether a row changed. It
  accepts only `Rejected` and `Failed` (any other outcome is a
  programming error: the builder picks a debug assertion or a typed
  argument). No audit entry: the category does not change. The tokens
  are added as `store_classification` adds them, so a rejected answer's
  cost shows on the mail as it does for one rejected at arrival (my
  call).
- `NewMail` (the incremental pass, `ProcessMail`) sets `ai_tried_at`
  to `now` when its outcome is `Rejected` or `Failed`, so a mail
  rejected at arrival is remembered from the start (my call: it makes
  the arrival and the check agree, and saves a call per such mail).
- The in-memory fake (`InMemoryMails`) follows the same rules.

### Label check

- `Run::step` passes `remembered` (from the row, the clock and
  `sync_policy.label_retry`) to `label_check_step`. A remembered row
  counts `unclassified`, is not fetched, makes no classifier call and
  no checkpoint (it is a `Step::Next` with no classification).
- `Run::classify`, on `Done(Rejected | Failed)`: calls
  `remember_rejection` with the outcome, `now` and the judgment's
  usage, then counts `label_failed` as today. `classifications` still
  goes up (the checkpoint of #129 follows it). A `false` return (the
  mail got a category meanwhile) is not an error. A `RepositoryError`
  fails the pass, as any other write of the walk.
- The re-read in `Run::classify` (`label_target`) needs no new field:
  the memory is decided from the page's row, and a row rejected in the
  same run is behind the cursor.
- Counters: no new counter. A remembered row is `unclassified` ("mails
  left without a classification"), which is what it is (my call: no
  contract change).

### Budget spent before the first fetch

- `ClassifierGate` gains a public query, for example
  `budget_spent(&self) -> Result<bool, GateError>` (or `Result<bool,
  RepositoryError>`), reading the month's spend as `check_budget` does,
  without publishing an alert. No limit: `Ok(false)` with no read.
- `LabelCheck::execute`, when `classify` and the classifier is not
  paused, asks it before the walk; `true` sets the pass's `spent`
  flag from the start, so every mail that needs the classifier counts
  `unclassified` with no fetch, as after an `OverBudget` answer today.
  A storage error reading it is logged and treated as not spent: the
  gate's own check on the first call still applies (my call: a read
  error must not fail a pass that may have nothing to classify).
- `over_budget_counts_unclassified_and_ends` then expects no fetch.

### Unchanged

The checkpoint, the stop, the stall and abandon rules, caps and steps;
the resync loop and the incremental pass's flow; refusals; the API and
`api/openapi.json`.

## Tests

Expected behavior comes from this spec and #127; Mailbot has none to
port for this path.

- **Domain** (`label_check.rs`, `processing` or a new module):
  `rejection_remembered` true for `Rejected` and `Failed` within the
  delay; false at exactly the delay and after; false with no
  `tried_at`; false for `NotAsked`, `OverBudget`, `Classified`, `None`.
  `label_check_step` with `remembered`: `Unclassified` instead of
  `Classify` when untagged with no category; unchanged for a live label
  (`Adopt`), a stored tag (`Relabel`), `Unknown` and a cut listing.
- **Label check**:
  - A mail rejected in one run is not fetched nor asked in the next
    run (a fresh `start`), counts `unclassified`; the stored row has
    `ai_outcome = rejected` and `ai_tried_at = now`.
  - Same for a mail given up after three failures.
  - Past the delay (clock moved by `label_retry`), it is asked again.
  - A remembered mail with a live label in the mailbox is adopted.
  - A row stored `rejected` with no `ai_tried_at` (arrival before the
    migration) is asked once.
  - `over_budget`, `not_asked` rows are asked as today.
  - A failing `remember_rejection` fails the pass and keeps the
    previous checkpoint.
  - Budget spent before the pass: no fetch, mails count `unclassified`
    (the existing test, updated); a failing spend read: the pass goes
    on and the first call's `OverBudget` ends it as today.
- **ProcessMail**: a mail rejected or given up at arrival is stored
  with `ai_tried_at = now`; a classified, refused or not-asked one
  with none.
- **SQLite and the fake**: `remember_rejection` writes outcome, date
  and tokens when `category IS NULL`, nothing otherwise, and returns
  which; `label_rows` returns the two fields; `insert` stores
  `ai_tried_at`; the migration applies on a populated database.
- **Gate**: `budget_spent` false with no limit (no read), false below,
  true at the limit, publishes nothing, returns a storage error.
- **Config**: `LABEL_RETRY_DAYS` default and bounds.

## Documentation

- `README.md`, configuration table: `LABEL_RETRY_DAYS`. Sync, the
  label check paragraph: a mail whose classification Claude rejected
  or failed is not asked again for `LABEL_RETRY_DAYS`, and the check
  does not fetch when the month's budget is spent.
- `.env.example`: `LABEL_RETRY_DAYS`.
- `server/crates/adapters/sqlite/README.md`: migration 0017 in the
  list; Processed mails: `ai_tried_at`, `remember_rejection`.
- `2026-12-10-full-resync-design.md`, Full pass step 4: a line
  pointing here.
- Doc comments of `label_check_step`, `LabelRow`, `remember_rejection`,
  `budget_spent`, `Run::classify`.

## Issues

- File: a user action to retry a mail's classification (Mailbot's
  "Reclassify"), which clears `ai_tried_at` (phase of the client
  actions, or `## Later` in #60).
- PR: `Closes #127`.

## Left to the builder

- Names and placement of `rejection_remembered` and
  `remember_rejection`, and how the latter restricts the outcome.
- Whether `budget_spent` returns `GateError` or `RepositoryError`.
- How `Run` gets `now` for the memory (the clock already in `Deps`).
