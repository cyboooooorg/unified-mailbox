# Label check counters Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Count a failed label write once per run (#158), document that
Gmail's `batchModify` ignores missing ids (#158), and count a cut tag
listing once per account and job (#161).

**Architecture:** A persisted failure mark (`resync_label_failed`)
travels with the walked mark in `LabelCheckpoint`; the label check adds
failed writes to it and a replayed row carrying it does nothing. The
resync job, in memory, remembers which accounts it already counted as
cut.

**Tech Stack:** Rust workspace in `server/` (domain, ports, application,
sqlite with sqlx migrations, gmail, http), OpenAPI contract in
`api/openapi.json`, client types generated from it.

**Spec:** `docs/superpowers/specs/2026-12-18-label-counters-design.md`

## Global Constraints

- Work in `~/Developer/Cyboooooorg/um-fix-label-counters`, branch
  `fix/label-counters`.
- Layering: `domain` has no I/O; `application` depends only on
  `domain` and `ports`.
- Test data is invented (`example.test` addresses, ids like `m1`).
- Commits follow Conventional Commits with the scopes of `CLAUDE.md`,
  and end with the session's attribution lines.
- No counter is renamed; only descriptions change.
- Run `mise run ci` at the end of every task; it must pass.

## Review Focus

1. A row whose first write attempt happens on the replay (it stayed
   buffered when the pass ended) and fails is still counted once: the
   mark must not swallow it (Task 2, test
   `buffered_row_failing_on_replay_is_counted`).
2. A crash after a checkpoint that stored a failure: the next pass
   reads the mark from storage, not from memory (Task 2, test
   `failure_mark_is_stored_with_the_walked_mark`).
3. Rows left in `resync_label_failed` for an account with no run in
   progress (a failed `done`, a manual edit): a new run starts with an
   empty mark, so nothing is skipped (Task 1, test
   `start_of_a_new_run_clears_the_failure_mark`).
4. A deleted account leaves no `resync_label_failed` rows (Task 1, test
   `deleting_the_account_deletes_its_failure_mark`).
5. A job created after an account's first cut pass counts that account
   again (Task 4, test `new_job_counts_a_cut_account_again`).

---

### Task 1: Store the failure mark

**Files:**

- Create: `server/crates/adapters/sqlite/migrations/0020_label_failed.sql`
- Modify: `server/crates/domain/src/mail.rs:10` (derives of `MailId`)
- Modify: `server/crates/domain/src/resync.rs` (`ResyncState`,
  `LabelCheckpoint`, `is_empty`)
- Modify: `server/crates/ports/src/resync.rs:40-49` (doc of
  `label_checkpoint`, `get`, `start`, `done`)
- Modify: `server/crates/adapters/sqlite/src/resync.rs` (`get`,
  `start`, `label_checkpoint`, `done`; tests near `:709`)
- Modify: `server/crates/adapters/sqlite/src/schema_tests.rs` (near
  `:1212`)
- Modify: `server/crates/application/src/testing.rs:4209-4290` (fake
  `start`, `label_checkpoint`, `done`)
- Modify, to compile: every full `LabelCheckpoint { .. }` literal gains
  `failed: None`: `application/src/sync/label_check.rs:263`, `:605`
  (`save`; Task 2 fills it) and its tests (`:2156`, `:2332`,
  `:4029-4683`), `application/src/testing.rs:1556-1830`,
  `adapters/sqlite/src/resync.rs:423`

**Interfaces:**

- Produces:
  - `MailId` derives `PartialOrd, Ord` too (rows are walked in ascending
    id; the mark is kept sorted).
  - `ResyncState.label_failed: Vec<MailId>`: ascending, no duplicates;
    empty when no run is in progress or nothing is marked.
  - `LabelCheckpoint.failed: Option<Vec<MailId>>`: `None` keeps the
    stored set, `Some(ids)` replaces it, `Some(vec![])` clears it.
    `is_empty()` is false when it is `Some`.

- [ ] **Step 1: Write the failing sqlite tests** in
  `adapters/sqlite/src/resync.rs` tests, next to
  `walked_mark_is_written_kept_and_cleared`:
  - `failure_mark_is_written_replaced_kept_and_cleared`: after
    `start`, checkpoint `failed: Some(vec![5, 9])` gives
    `get().label_failed == [5, 9]` (as `MailId`); a checkpoint with
    `failed: None` and `after: Some(3)` keeps `[5, 9]`;
    `Some(vec![7])` gives `[7]`; `Some(vec![])` gives `[]`; `done`
    after `Some(vec![4])` gives `[]`.
  - `failure_mark_needs_a_run_in_progress`: without `start`, a
    checkpoint `failed: Some(vec![5])` leaves `get().label_failed`
    empty and no row in `resync_label_failed`.
  - `start_of_a_new_run_clears_the_failure_mark`: `start`, checkpoint
    `[5]`, `start` again (resume) keeps `[5]`; then `done`, a new
    `start` gives `[]`. Also: rows inserted for an account whose
    `resync.started_at` is NULL (write them directly with SQL) are gone
    after `start`.
  - `deleting_the_account_deletes_its_failure_mark`: delete the account
    through the accounts repository, `SELECT COUNT(*) FROM
    resync_label_failed` is 0.
  - In `schema_tests.rs`, built like
    `migration_0019_keeps_resync_rows_without_a_walked_mark` (`:1212`):
    `migration_0020_adds_an_empty_failure_mark`: a database migrated to
    0019 with a `resync` row, migrated to 0020, keeps the row and has an
    empty `resync_label_failed`.

- [ ] **Step 2: Run them, see them fail**

  Run: `cd server && cargo test -p sqlite -- failure_mark migration_0020`
  Expected: compile errors on `label_failed` / `failed`.

- [ ] **Step 3: Implement**
  - Migration `0020_label_failed.sql`, with a header comment in the
    style of `0019_label_walked.sql`:
    `CREATE TABLE resync_label_failed (account_id INTEGER NOT NULL
    REFERENCES accounts(id) ON DELETE CASCADE, mail_id INTEGER NOT
    NULL, PRIMARY KEY (account_id, mail_id)) WITHOUT ROWID;`
    (`mail_id` without a foreign key, like `label_after`; the same
    reference form as `resync.account_id` in `0013_resync.sql`).
  - `get`: read the ids ordered by `mail_id`.
  - `start`: in one transaction, delete the account's rows when its
    `resync` row has no `started_at` (or does not exist), then run the
    existing upsert.
  - `label_checkpoint`: in one transaction, run the existing `UPDATE`;
    when `failed` is `Some` and the update touched a row
    (`rows_affected() == 1`), delete the account's rows and insert the
    new ones.
  - `done`: delete the account's rows in its existing transaction.
  - Fake (`testing.rs`): `start` clears `label_failed` on a new run,
    `label_checkpoint` replaces it when `Some` and a run is in
    progress, `done` clears it.
  - Docs: `ResyncState::label_failed` and `LabelCheckpoint::failed` doc
    comments state the meaning above; the port's `label_checkpoint`,
    `start` and `done` docs mention the mark with the walked mark.

- [ ] **Step 4: Run the tests, see them pass**

  Run: `cd server && cargo test -p sqlite && cargo test -p application`
  Expected: PASS.

- [ ] **Step 5: Run `mise run ci`, then commit**

  ```bash
  git add server/crates/domain server/crates/ports server/crates/adapters/sqlite server/crates/application/src/testing.rs
  git commit -m "feat(sqlite): store the label check's failure mark with the walked mark"
  ```

### Task 2: Count a failed label write once per run

**Files:**

- Modify: `server/crates/application/src/sync/label_check.rs`
  (`execute` `:236`, `Run` `:395-425`, `Run::start` `:430`, `walk`
  `:744-754`, `flush_tag` `:962`, `label` `:1000`, `save` `:603`, doc of
  `LabelCheck` `:160-171`, `LabelCounts::label_failed` `:55`)
- Modify: `server/crates/application/src/sync/account.rs:699-708`
  (pass `&state.label_failed`), and the test helpers calling `execute`
  in `label_check.rs` (`:1413`, `resume_mode` `:3895`, which passes
  `&state.label_failed` read from the fake)
- Modify: `README.md:494-508` (counters paragraph)
- Modify: `docs/superpowers/specs/2026-12-17-label-batch-modify-design.md:286-288`
  (the known limit points to the new spec)

**Interfaces:**

- Consumes: `ResyncState.label_failed`, `LabelCheckpoint.failed`,
  `MailId: Ord` (Task 1).
- Produces: `LabelCheck::execute(&self, account, provider, classify,
  sync, after, walked, failed: &[MailId], stall, stop)`: the new
  parameter after `walked`. `Run::start` takes it the same way.

- [ ] **Step 1: Write the failing tests** in the `label_check.rs`
  tests, built like `rewound_pass_counts_unclassified_once` (`:4530`),
  `failed_group_retries_each_mail` (`:3337`) and
  `end_flush_unavailable_on_second_tag_keeps_the_first` (`:3460`):
  `started(&f)`, `stored(&f, "m1", tagged("work"), None)` (category
  `work`, no label in the box), `resume(..)` per pass. `fail_on(prefix,
  error)` fails the first call starting with `prefix`, once: a
  non-ending error is `failed()`, an ending one `unavailable(None)`.
  The end flush writes tags in key order, so `news` settles before
  `work` ends the pass.
  - `replayed_failed_write_is_not_counted_again`: `m1` category `work`,
    `m2` category `news`. First pass: `fail_on("set_tag_many news",
    failed())`, `fail_on("set_tag m2", failed())`,
    `fail_on("set_tag_many work", unavailable(None))`: `Ended` with
    `label_failed: 1`; stored `label_failed == [m2]`. Second pass, the
    same two `news` failures armed again: `Done` with `labeled: 1` only
    (`label_failed: 0`).
  - `replayed_failed_write_is_not_written_again`: same first pass;
    second pass with nothing armed: `Done` with `labeled: 1`;
    `box_label(m2) == None`; no `set_tag_many news` or `set_tag m2`
    call in the second pass.
  - `replayed_failed_label_after_classification_is_skipped`: `m1`
    category `work`, `m2` unclassified (`stored(&f, "m2", None, None)`),
    classifier answers `news` (`f.classifier.push(answer("news"))`),
    `fail_on("set_tag m2", failed())`, `fail_on("set_tag_many work",
    unavailable(None))`, first pass `resume(&f, true)`: `classified: 1,
    label_failed: 1`. Second pass: `labeled: 1`, no call for `m2`, one
    classifier request in total.
  - `retry_ended_midway_skips_only_the_failed_rows`: `m1`, `m2`, `m3`
    category `news`. `fail_on("set_tag_many", failed())`,
    `fail_on("set_tag m1", failed())`, `fail_on("set_tag m2",
    unavailable(None))`. First pass: `Ended`, `label_failed: 1`; stored
    mark `[m1]`. Second pass: `batches` shows `set_tag_many news m2,m3`,
    counts `labeled: 2`; `box_label(m1) == None`.
  - `buffered_row_failing_on_replay_is_counted`: `m1` category `news`,
    `fail_on("set_tag_many", unavailable(None))`: first pass `Ended`,
    nothing counted, stored mark empty. Second pass:
    `fail_on("set_tag_many", failed())`, `fail_on("set_tag m1",
    failed())`: `label_failed: 1`.
  - `failure_mark_is_stored_with_the_walked_mark`: after the first pass
    of `replayed_failed_write_is_not_counted_again`, the last checkpoint
    recorded by `f.resync` carries `walked: Some(Some(m2))` and
    `failed: Some(vec![m2])`.
  - `failure_mark_is_cleared_with_the_walked_mark`, built like
    `walked_mark_is_cleared_once_the_cursor_reaches_it` (`:4641`,
    `index_per_cycle = 1` so the second pass ends `Continue` and
    checkpoints; a `Done` pass writes nothing, `done()` clears the state
    in `account.rs`): first pass leaves a mark (`m2` failed, `work`
    unavailable, as above); then `m3` and `m4` unclassified are stored,
    the classifier answers once, and the second pass
    (`resume(&f, true)`) classifies `m3` and stops before `m4`
    (`Continue`). After it, `label_walked == None` and `label_failed` is
    empty.
  - `settled_failure_without_rewind_stores_no_mark`: `m1` category
    `work`, `fail_on("set_tag_many", failed())`, `fail_on("set_tag m1",
    failed())`, then `m2` and `m3` unclassified, one classifier answer,
    `index_per_cycle = 1`, `resume(&f, true)`: the pass classifies `m2`
    and ends `Continue` with nothing buffered: `label_failed: 1`, every checkpoint has `failed: None`,
    stored mark empty.

- [ ] **Step 2: Run them, see them fail**

  Run: `cd server && cargo test -p application -- replayed_failed retry_ended_midway buffered_row_failing failure_mark settled_failure`
  Expected: compile errors, then the counts assertions fail.

- [ ] **Step 3: Implement**
  - `Run` gains `failed: BTreeSet<MailId>` (loaded from the argument)
    and `stored_failed: BTreeSet<MailId>` (same start value).
  - On a non-ending write error in `flush_tag`'s retry and in `label`:
    `label_failed += 1` and `self.failed.insert(id)`.
  - In `walk`, before the existing match: a `replaying` row in
    `self.failed` becomes `LabelStep::Nothing`, whatever its step.
  - In `save`: `kept` = the ids of `self.failed` greater than
    `self.cursor()` (no lower bound when the cursor is `None`) and not
    greater than `walked_mark()`, empty when `walked_mark()` is `None`. `checkpoint.failed = (kept !=
    self.stored_failed).then(|| kept as Vec)`. After the write, set
    `stored_failed = kept`.
  - `account.rs`: pass `&state.label_failed`.
  - Docs: the `LabelCheck` doc replaces the known limit ("A replayed
    row whose write failed … again if it fails again") with the rule: a
    write that fails is counted once and marked; a replayed row carrying
    the mark is not written again in the run. `LabelCounts::label_failed`
    says a mail's failed write counts once per run. README counters
    paragraph says the same. The batched writes spec's known limit
    paragraph gets "Fixed by `2026-12-18-label-counters-design.md`
    (#158)."

- [ ] **Step 4: Run the tests, see them pass**

  Run: `cd server && cargo test -p application`
  Expected: PASS, the existing replay tests included.

- [ ] **Step 5: Run `mise run ci`, then commit**

  ```bash
  git add server/crates/application README.md docs/superpowers/specs/2026-12-17-label-batch-modify-design.md
  git commit -m "fix(app): count a failed label write once per run"
  ```

  Footer: `Refs: #158`.

### Task 3: Document `batchModify` ignoring missing ids

No new test: `set_tag_many_sends_one_batch_modify`
(`adapters/gmail/tests/write.rs:718`) already pins `Ok(())` on Gmail's
204 (`expect_batch_modify` answers 204, `:696`), and a mock cannot tell
an existing id from a missing one. The spec's Tests section is updated
to say so.

**Files:**

- Modify: `server/crates/adapters/gmail/src/provider.rs:387-417` (doc
  of `set_tag_many`)
- Modify: `server/crates/ports/src/mail_provider.rs:243-252` (doc of
  `set_tag_many`)
- Modify: `server/crates/adapters/gmail/README.md` (the label writes
  paragraph)
- Modify: `README.md:416-425` (failed writes) when it describes what a
  write failure covers
- Modify: `docs/superpowers/specs/2026-12-17-label-batch-modify-design.md:359-362`

- [ ] **Step 1: Write the docs.** Every place states the fact: Gmail
  answers 204 and ignores an id that no longer exists (a mail deleted
  for good; a mail in the trash still exists), while `modify` on that
  id answers 404 (observed on 2026-12-18). The mail is counted as
  written for that pass; the next sync marks it gone. The port doc says
  an implementation may not report ids the provider ignored. The
  batched writes spec's known limit becomes "Observed on 2026-12-18;
  accepted, see `2026-12-18-label-counters-design.md`."

- [ ] **Step 2: Run `mise run ci`, then commit**

  ```bash
  git add server/crates/adapters/gmail server/crates/ports/src/mail_provider.rs README.md docs/superpowers/specs
  git commit -m "docs(gmail): state that batchModify ignores missing ids"
  ```

  Footer: `Closes: #158`.

### Task 4: Count a cut tag listing once per account and job

**Files:**

- Modify: `server/crates/application/src/sync/runtime.rs:61-72`
  (`ResyncJob`)
- Modify: `server/crates/application/src/sync/control.rs:296` and the
  test builders at `resync_all.rs:1426`, `:2091` (new field)
- Modify: `server/crates/application/src/sync/resync_all.rs:157-210`
  (`follow_resync_jobs`) and its tests near `:1274`
- Modify: `server/crates/http/src/sync.rs:121-135`,
  `server/crates/http/src/jobs.rs:54-71`
- Modify: `api/openapi.json` and the client's generated types (task
  `mise run openapi`, or the `contract-checker` agent)
- Modify: `README.md:496-498`
- Modify: `docs/superpowers/specs/2026-12-17-label-listing-limits-design.md:236`
  area (note: counted per account and job since #161)

**Interfaces:**

- Produces: `ResyncJob.listing_cut: HashSet<AccountId>`: the accounts
  this job already counted in `label_listing_cut`.

- [ ] **Step 1: Write the failing tests** in `resync_all.rs`, next to
  `cut_tag_listing_counts_one_per_account`:
  - `cut_listing_over_two_passes_counts_one_account`: one account,
    `f.provider.cut_tagged()` before each of two rounds; the first
    round's pass ends without finishing the run (a buffered row with
    `set_tag_many` unavailable, as in
    `label_write_reconnect_keeps_the_run_and_its_cursor`), the second
    finishes. Job counter `label_listing_cut == 1`. `cut_tagged()` is
    one-shot, like `fail_on`.
  - `cut_listings_of_two_accounts_count_two`: both providers cut;
    counter `== 2`.
  - `new_job_counts_a_cut_account_again`: a first job ends with the
    account counted 1; a second job, requested after, whose run's
    listing is cut again counts 1.

- [ ] **Step 2: Run them, see the first fail**

  Run: `cd server && cargo test -p application -- cut_listing new_job_counts`
  Expected: `label_listing_cut` is 2, not 1.

- [ ] **Step 3: Implement.** In `follow_resync_jobs`, for a fresh
  report whose `counts.labels.label_listing_cut` is true, copy the
  counts with the flag set to false when
  `!job.listing_cut.insert(*account)`; push that copy as
  `JobNote::Count`. `ResyncJob`'s doc: the new field. Every
  `ResyncJob { .. }` literal starts it empty.

- [ ] **Step 4: Update the descriptions.** `jobs.rs` and `sync.rs`:
  `label_listing_cut` = "accounts whose label listing was cut at least
  once during the job, so the mails absent from it were left until a
  complete listing"; `jobs.rs` gives `label_failed` its README
  description ("failed writes, fetches or label listings, and mails the
  classifier rejected or gave up on; a mail's failed write counts once
  per run"). Same in `README.md`. Regenerate the contract
  (`mise run openapi`) and the client types (`npm run generate` in
  `client/`).

- [ ] **Step 5: Run `mise run ci`, then commit**

  ```bash
  git add server/crates/application server/crates/http api/openapi.json client/src/lib/api/schema.d.ts README.md docs/superpowers/specs/2026-12-17-label-listing-limits-design.md
  git commit -m "fix(app): count a cut tag listing once per account and job"
  ```

  Footer: `Closes: #161`.

### Task 5: End of branch

- [ ] Run `npm ci` in `client/` if needed, then `mise run ci`.
  Expected: all green.
- [ ] Run `branch-reviewer`, `test-reviewer`, then `issue-auditor`
  (CLAUDE.md, Branches and pull requests), each given the branch, the
  spec and this plan.
- [ ] Fix the findings on the branch, re-run `mise run ci`, open the PR
  with `pr-shepherd` (`Closes #158`, `Closes #161`).
- [ ] Rebuild `develop` with the branch and test on the real account
  with `~/Developer/Cyboooooorg/um-test-tools`; post the report on the
  PR.
