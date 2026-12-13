# Label check: remember rejected classifications — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The label check stops asking Claude, at every resync, about
mails whose classification was rejected or given up, for
`LABEL_RETRY_DAYS`; and it fetches nothing when the month's budget is
already spent.

**Architecture:** A pure domain rule decides from the row's
`ai_outcome` and a new `ai_tried_at` column; the label check passes it
to `label_check_step` and writes the memory with a new compare-and-set
repository method. `ClassifierGate` gains a read-only budget query used
before the walk.

**Tech Stack:** Rust, sqlx (SQLite), tokio, chrono.

**Spec:** `docs/superpowers/specs/2026-12-12-label-check-remember-rejections-design.md`

Issue: #127. Branch: `fix/label-check-remember-rejections`.

## Global Constraints

- `LABEL_RETRY_DAYS`: default `30`, bounds `1..=365`.
- Only `AiOutcome::Rejected` and `AiOutcome::Failed` are remembered;
  `OverBudget`, `NotAsked`, `Refused`, `Truncated` never are.
- The memory applies only to `(BoxTag::Untagged, None) if classify`;
  adoption and relabel ignore it.
- `remember_rejection` writes only `WHERE category IS NULL`; no audit
  entry.
- No change to the HTTP API or `api/openapi.json`; no new counter (a
  remembered row counts `unclassified`).
- `domain` stays free of I/O; config is read only in `app`.
- Test data is invented; no network.
- Every task ends with `mise run ci:server` green, then a commit
  (Conventional Commits, scope from CLAUDE.md, the session's
  attribution lines).

## Review Focus

- A remembered mail that the user labelled in the mailbox meanwhile:
  must be adopted, not skipped (Task 3 test
  `remembered_mail_with_a_label_is_adopted`).
- A row rejected at arrival before the migration (`ai_tried_at` NULL):
  asked once, then remembered (Task 3 test
  `rejected_without_date_is_asked_once`).
- A mail classified by another path between the rejection and the
  write: the rejection must not overwrite it (Task 2 sqlite test
  `remember_rejection_leaves_a_categorised_mail`).
- Exactly at the delay boundary: asked again (Task 1 test
  `rejection_forgotten_at_the_delay`).
- Budget spend unreadable at the start of a pass: the pass goes on and
  ends on the gate's own `OverBudget` (Task 4 test
  `budget_read_error_walks_as_before`).

---

### Task 1: Domain rule, policy and configuration

**Files:**

- Modify: `server/crates/domain/src/label_check.rs` (rule, step, tests)
- Modify: `server/crates/domain/src/sync.rs` (`SyncPolicy.label_retry`
  and the test helper `policy`)
- Modify: `server/crates/app/src/config.rs` (`LABEL_RETRY_DAYS` in the
  variable list near line 67, parsed next to `LABEL_STALL_HOURS` near
  line 185, tests next to `label_stall_bounds`)
- Modify: every other `SyncPolicy { .. }` literal (`grep -rn
  "label_stall:" server/crates`), adding `label_retry: Duration::from_secs(30 * 86_400)`
- Modify: `README.md` configuration table (row after
  `LABEL_STALL_HOURS`), `.env.example`

**Interfaces:**

- Produces:
  - `pub fn rejection_remembered(outcome: Option<AiOutcome>, tried_at: Option<DateTime<Utc>>, now: DateTime<Utc>, retry: TimeDelta) -> bool`
    in `domain::label_check`, re-exported from `domain` like
    `label_check_step`.
  - `pub fn label_check_step(category: Option<&Category>, box_tag: &BoxTag, classify: bool, remembered: bool) -> LabelStep`
  - `SyncPolicy::label_retry: Duration`.

- [ ] **Step 1: Write the failing domain tests** in
  `domain/src/label_check.rs` `mod tests`:
  - `rejection_remembered_within_the_delay`: `Rejected` and `Failed`
    with `tried_at = now - 29 days`, `retry = 30 days` → `true`.
  - `rejection_forgotten_at_the_delay`: `tried_at = now - 30 days` →
    `false`; `now - 31 days` → `false`.
  - `rejection_needs_a_date`: `Rejected`, `tried_at = None` → `false`.
  - `other_outcomes_are_not_remembered`: `NotAsked`, `OverBudget`,
    `Classified`, `Refused`, `Truncated`, `Adopted` and `None` with a
    recent `tried_at` → `false`.
  - `remembered_untagged_mail_is_unclassified`:
    `label_check_step(None, &Untagged, true, true) == Unclassified`;
    with `remembered = false` → `Classify`.
  - `remembered_ignored_elsewhere`: with `remembered = true`,
    `Tagged(k)` + `None` → `Adopt(k)`; `Untagged` + `Some(Tag(k))` →
    `Relabel(k)`; `Untagged` + `Some(Unknown)` → `Nothing`; `Unknown`
    → `Nothing`.
  - Update the existing `label_check_step` calls in the tests to pass
    `false`.
- [ ] **Step 2: Run** `cargo test -p domain label_check` → fails to
  compile (missing function, wrong arity).
- [ ] **Step 3: Implement** `rejection_remembered`
  (`matches!(outcome, Some(Rejected | Failed))` and
  `tried_at.is_some_and(|at| now - at < retry)`), the fourth parameter
  (only the `(Untagged, None) if classify` arm changes:
  `remembered` → `Unclassified`), and the doc comments. Update the
  single non-test caller (`application/src/sync/label_check.rs:534`)
  to pass `false` for now.
- [ ] **Step 4: Write the failing config tests** in `config.rs`:
  `label_retry_defaults_to_30_days` and `label_retry_bounds`
  (`1` and `365` accepted, `0` and `366` rejected with the variable
  `LABEL_RETRY_DAYS`), modelled on `label_stall_bounds`.
- [ ] **Step 5: Implement** `label_retry: Duration::from_secs(u64::from(parser.bounded("LABEL_RETRY_DAYS", 30, 1..=365)) * 86_400)`
  and add the field to every `SyncPolicy` literal.
- [ ] **Step 6: Document**: README table row: `` | `LABEL_RETRY_DAYS` | `30` | Days a requested resync leaves a mail whose classification Claude rejected or failed before asking again (1 to 365). See [Sync](#sync). | ``;
  `.env.example` entry in the same style as `LABEL_STALL_HOURS`.
- [ ] **Step 7: Run** `mise run ci:server` → green.
- [ ] **Step 8: Commit** `feat(domain): add the rejection memory rule and LABEL_RETRY_DAYS`.

### Task 2: Storage — `ai_tried_at` and `remember_rejection` (opus)

**Files:**

- Create: `server/crates/adapters/sqlite/migrations/0017_ai_tried_at.sql`
  (`ALTER TABLE mails ADD COLUMN ai_tried_at TEXT;`)
- Modify: `server/crates/ports/src/mails.rs` (`NewMail`, `LabelRow`,
  new method)
- Modify: `server/crates/adapters/sqlite/src/mails.rs` (`insert`
  ~:215, `label_rows` ~:446, new method next to
  `store_classification` ~:573, tests)
- Modify: `server/crates/adapters/sqlite/src/store.rs` (the test that
  re-runs the last migration, ~:290-320: drop `mails.ai_tried_at`
  instead of the three 0016 resync columns)
- Modify: `server/crates/application/src/testing.rs`
  (`InMemoryMails`: same rules, keep `ai_outcome`/`ai_tried_at` per row
  and expose them to tests)
- Modify: `server/crates/application/src/mails/process_mail.rs`
  (`NewMail` built near :195)
- Modify: every other `NewMail { .. }` and `LabelRow { .. }` literal
  (`grep -rn "NewMail {\|LabelRow {" server/crates`)
- Modify: `server/crates/adapters/sqlite/README.md` (migrations list
  after 0016 ~:72; Processed mails ~:169-221)

**Interfaces:**

- Produces:
  - `NewMail::ai_tried_at: Option<DateTime<Utc>>` — set by `ProcessMail`
    to `now` when `ai_outcome` is `Rejected` or `Failed`, else `None`.
  - `LabelRow::ai_outcome: Option<AiOutcome>`,
    `LabelRow::ai_tried_at: Option<DateTime<Utc>>`.
  - `MailRepository::remember_rejection(&self, id: MailId, outcome: AiOutcome, at: DateTime<Utc>, usage: Option<StoredUsage>) -> Result<bool, RepositoryError>`:
    `UPDATE mails SET ai_outcome = ?, ai_tried_at = ?, input_tokens =
    input_tokens + ?, output_tokens = output_tokens + ? WHERE id = ?
    AND category IS NULL`, returning whether a row changed. Other
    columns touched by `store_classification` (model, billing) are not
    written. `debug_assert!(matches!(outcome, Rejected | Failed))` in
    both implementations; doc comment says only those two are valid.

- [ ] **Step 1: Write the failing SQLite tests** in
  `adapters/sqlite/src/mails.rs`:
  - `remember_rejection_marks_an_uncategorised_mail`: insert a mail
    with `category: None`, `ai_outcome: NotAsked`; call with
    `Rejected`, `at`, usage of 10/5 tokens → `true`; reading the row
    gives `ai_outcome = rejected`, `ai_tried_at = at`, tokens +10/+5.
  - `remember_rejection_leaves_a_categorised_mail`: a mail with
    `Some(Tag)` → `false`, row unchanged.
  - `remember_rejection_unknown_id` → `false`.
  - `label_rows_carries_the_outcome_and_date`: a row after
    `remember_rejection` is returned with both fields; a fresh row with
    `None` date.
  - `insert_stores_ai_tried_at`: `NewMail` with `ai_tried_at: Some(t)`
    reads back `t`.
  - Migration: the existing `store.rs` re-run test, adapted, still
    passes on a populated database.
- [ ] **Step 2: Write the failing fake and `ProcessMail` tests**:
  - `testing.rs` (or where `InMemoryMails` is tested): same three
    `remember_rejection` cases.
  - `process_mail.rs`: `rejected_at_arrival_is_remembered` (scripted
    classifier `Rejected` → stored row `ai_tried_at == Some(now)`),
    `given_up_at_arrival_is_remembered` (three `Failed`), and
    `classified_at_arrival_has_no_try_date` (`Classified`, `Refused`,
    `NotAsked` → `None`).
- [ ] **Step 3: Run** `cargo test -p sqlite -p application` → fail.
- [ ] **Step 4: Implement** the migration, port fields and method,
  SQLite and fake implementations, the `ProcessMail` field, and the
  other literals.
- [ ] **Step 5: Document** `sqlite/README.md`: `0017_ai_tried_at`
  in the list ("when a classification of the mail was last rejected or
  given up"); Processed mails: `ai_tried_at`, `remember_rejection`
  (compare-and-set on `category IS NULL`, adds tokens, no audit).
- [ ] **Step 6: Run** `mise run ci:server` → green.
- [ ] **Step 7: Commit** `feat(sqlite): store when a classification was rejected`.

### Task 3: Label check remembers and skips

**Files:**

- Modify: `server/crates/application/src/sync/label_check.rs`
  (`step` call at ~:534, the `(outcome, _)` arm at ~:786, tests,
  doc comments of `Run::classify`)
- Modify: `README.md` (Sync, the label check paragraph ~:420-435)
- Modify: `docs/superpowers/specs/2026-12-10-full-resync-design.md`
  (Full pass step 4: one line pointing to the new spec)

**Interfaces:**

- Consumes: `rejection_remembered`, the 4-argument
  `label_check_step`, `SyncPolicy::label_retry` (Task 1);
  `LabelRow::{ai_outcome, ai_tried_at}`, `remember_rejection`
  (Task 2).

- [ ] **Step 1: Write the failing tests** in `label_check.rs`, with
  the existing fixture (`checking`, `stored`, `done`,
  `ScriptedClassifier`, `f.calls()`, `f.clock`):
  - `rejected_mail_is_not_asked_next_run`: run 1, classifier
    `Rejected` → `label_failed: 1`; row has `ai_outcome = rejected`,
    `ai_tried_at = t0()`. New run (fresh `start`), classifier
    untouched → `unclassified: 1`, no new request, no `fetch` call.
  - `given_up_mail_is_not_asked_next_run`: same with three `Failed`
    across passes until `GiveUp`.
  - `rejected_mail_is_asked_after_the_delay`: as above, then
    `f.clock.set(t0() + 30 days)`, next run → one request.
  - `remembered_mail_with_a_label_is_adopted`: row remembered, the
    mailbox carries a live tag → `adopted: 1`, no request.
  - `rejected_without_date_is_asked_once`: row stored with
    `ai_outcome = rejected`, `ai_tried_at = None`, classifier
    `Rejected` → one request; next run → none.
  - `over_budget_and_not_asked_rows_are_asked`: rows stored with
    `OverBudget` / `NotAsked` and a recent date set through the fake
    → asked.
  - `failing_remember_rejection_fails_the_pass`: the fake fails the
    write → `execute` returns the error; the stored checkpoint is the
    previous one.
- [ ] **Step 2: Run** `cargo test -p application label_check` → fail.
- [ ] **Step 3: Implement**: compute `remembered` in the row loop
  from `row.ai_outcome`, `row.ai_tried_at`, `deps.clock.now()` and
  `TimeDelta::from_std(sync_policy.label_retry)`; pass it to
  `label_check_step`. In `classify`, for `Rejected | Failed`: call
  `remember_rejection(row.id, outcome, now, stored usage)` with `?`
  before counting `label_failed` (a `false` return is ignored).
- [ ] **Step 4: Document**: README label check paragraph: "A mail
  whose classification Claude rejected (unreadable answer, category
  outside the tags) or failed three times is not asked again for
  `LABEL_RETRY_DAYS` (30 days by default); it counts `unclassified`
  meanwhile."; the full-resync spec pointer.
- [ ] **Step 5: Run** `mise run ci:server` → green.
- [ ] **Step 6: Commit** `fix(app): remember rejected classifications between resyncs`.

### Task 4: No fetch when the budget is spent

**Files:**

- Modify: `server/crates/application/src/classifier/gate.rs`
  (new method near `budget()` :158, tests)
- Modify: `server/crates/application/src/sync/label_check.rs`
  (`execute` ~:193 or `Run::start` ~:341 sets `spent`; test
  `over_budget_counts_unclassified_and_ends` ~:1280)
- Modify: `README.md` (label check paragraph)

**Interfaces:**

- Produces: `pub async fn budget_spent(&self) -> Result<bool, RepositoryError>`
  on `ClassifierGate`: `Ok(false)` without reading when
  `budget.limit()` is `None`; else reads `spend.spend(Month::of(now))`
  and returns `budget.level(spent) == BudgetLevel::Reached`. Publishes
  nothing, marks nothing.

- [ ] **Step 1: Write the failing gate tests**:
  `budget_spent_without_limit_reads_nothing` (a spend fake that fails
  on read → still `Ok(false)`), `budget_spent_below_the_limit`,
  `budget_spent_at_the_limit` (and no event on the bus, no mark),
  `budget_spent_storage_error`.
- [ ] **Step 2: Write the failing label check tests**: change
  `over_budget_counts_unclassified_and_ends` to expect `0` fetches;
  add `budget_read_error_walks_as_before` (spend read fails once at
  the pre-check, then the gate refuses: one fetch, `unclassified` for
  every mail, ends `Done`).
- [ ] **Step 3: Run** `cargo test -p application gate label_check` → fail.
- [ ] **Step 4: Implement** `budget_spent`, and in the label check,
  when `classify` and no pending abandon and the classifier is not
  paused, call it before the walk: `Ok(true)` → `run.spent = true`;
  `Err(e)` → `warn!(%e, "classifier budget not read")` and go on.
- [ ] **Step 5: Document**: README label check paragraph: with the
  month's budget spent, the check fetches no mail for the classifier
  and counts them `unclassified`.
- [ ] **Step 6: Run** `mise run ci:server` → green.
- [ ] **Step 7: Commit** `fix(app): check the classifier budget before the label check walks`.

### Task 5: Close out (main session)

- [ ] File the issue "Let the user retry a mail's classification
  (Reclassify)" with `issue-writer`, label `backlog` + theme, planned
  in #60 (phase or `## Later`).
- [ ] `mise run ci` (client included), then the end-of-branch agents,
  then the PR with `Closes #127`.
