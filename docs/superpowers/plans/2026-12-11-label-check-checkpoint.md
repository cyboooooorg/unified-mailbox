# Label Check Checkpoint Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The label check stores its cursor, stall and abandon together
after each classifier call and each full page, so a pass that fails or
is killed loses at most the row in flight (#129).

**Architecture:** One new `ResyncRepository::label_checkpoint` replaces
`label_progress`, `label_stalled` and `label_abandoned`. `Run` in
`label_check.rs` writes a checkpoint during the walk and at the end of
every pass that is not `Done`; `SyncAccount::label_check` keeps only
`done`.

**Tech Stack:** Rust, tokio, sqlx (SQLite), async-trait.

**Spec:** `docs/superpowers/specs/2026-12-11-label-check-checkpoint-design.md`

## Global Constraints

- No migration, no API change, `api/openapi.json` untouched.
- A checkpoint writes only while a run is started (`started_at IS NOT NULL`).
- A stored abandon is never replaced or cleared by a checkpoint.
- The stall is sent (`Some`) only when the value computed differs from
  the one read at the start of the pass and from the last one written:
  a `clear_label_stalls` made mid-walk must survive.
- A checkpoint equal to what was last stored is not written.
- Test data is invented. `mise run ci` green before each commit.
- Commits: Conventional Commits, scope `sqlite`/`app` or none, trailers
  from the session.

## Review Focus

1. `clear_label_stalls` (user lifts the pause) during a walk: the stall
   stays cleared. Test in Task 2 (`cleared_stall_survives_the_walk`).
2. An abandon decided mid-walk, then a failure: never a cursor past a
   skipped mail without the abandon. Tests in Task 2
   (`abandon_is_stored_with_a_cursor_past_it`,
   `failure_before_a_checkpoint_stores_neither`).
3. A checkpoint write that fails: the pass fails, the previous
   checkpoint stands. Test in Task 2 (`failing_checkpoint_fails_the_pass`).
4. A last, short page reaching `Done`: no checkpoint (`done` clears it).
   Test in Task 2 (`nothing_to_classify_writes_no_checkpoint`).
5. A run already given up (abandon stored) resumed after a crash: the
   stored abandon is kept by every checkpoint. Test in Task 1 (SQLite
   and fake: `checkpoint_never_replaces_an_abandon`).

---

### Task 1: `label_checkpoint` in the port, SQLite and the fake (sonnet)

**Files:**
- Modify: `server/crates/domain/src/resync.rs` (next to `LabelAbandon`, l.66)
- Modify: `server/crates/ports/src/resync.rs:38-63`
- Modify: `server/crates/adapters/sqlite/src/resync.rs:199-248` and its tests
- Modify: `server/crates/application/src/testing.rs` (`InMemoryResync`, l.3478-3660; its tests l.1393-1445)
- Modify: `server/crates/application/src/sync/account.rs:711-721`
- Modify: `server/crates/adapters/sqlite/README.md` (Resync state)

**Interfaces:**
- Produces:

  ```rust
  // domain/src/resync.rs, re-exported like LabelAbandon
  #[derive(Clone, Debug, Default, PartialEq, Eq)]
  pub struct LabelCheckpoint {
      /// `None`: keep the stored cursor.
      pub after: Option<MailId>,
      /// `None`: keep the stored stall; `Some(None)` clears it.
      pub stalled_since: Option<Option<DateTime<Utc>>>,
      /// `None`, or an abandon already stored: keep the stored one.
      pub abandon: Option<LabelAbandon>,
  }
  impl LabelCheckpoint { pub fn is_empty(&self) -> bool } // all three None

  // ports::ResyncRepository
  async fn label_checkpoint(&self, account: AccountId, checkpoint: &LabelCheckpoint)
      -> Result<(), RepositoryError>;

  // testing.rs, InMemoryResync
  pub fn checkpoints(&self) -> usize;                       // writes made
  pub fn fail_next_checkpoint(&self, error: RepositoryError);
  ```

- Removes `label_progress`, `label_stalled`, `label_abandoned` from the
  port, the SQLite store and the fake. `clear_label_stalls` stays.

- [ ] **Step 1: Write the failing tests**, in the SQLite store's tests
  and the fake's tests, same cases in both:
  - `checkpoint_writes_while_the_run_goes_on`: after `start`, a
    checkpoint `{ after: Some(7), stalled_since: Some(Some(at(2))),
    abandon: Some(permanent()) }` → `get` has `label_after == Some(7)`,
    `label_stalled_since == Some(at(2))`, `label_abandoned ==
    Some(permanent())`; without a run (never started, or after `done`)
    the same checkpoint changes nothing.
  - `checkpoint_none_keeps_what_is_stored`: then `{ after: None,
    stalled_since: None, abandon: None }` → state unchanged;
    `{ stalled_since: Some(None), .. }` → stall `None`, cursor kept.
  - `checkpoint_never_replaces_an_abandon`: abandon `permanent()`
    stored, then a checkpoint with a `stalled` abandon → still
    `permanent()` (cause and detail).
  - fake only: `checkpoints()` counts each call; `fail_next_checkpoint`
    fails the next call once and writes nothing.
  - Rewrite the existing tests that set state with `label_progress`,
    `label_stalled`, `label_abandoned` (SQLite l.419-600, fake
    l.1393-1445) on `label_checkpoint`; `start_of_a_new_run_clears_a_stale_cursor`,
    `done` and `clear_label_stalls` tests keep their assertions.

- [ ] **Step 2: Run them, expect compile failure**

  Run: `cd server && cargo test -p sqlite resync && cargo test -p application testing`
  Expected: FAIL (`label_checkpoint` not found).

- [ ] **Step 3: Implement**
  - SQLite: one statement:

    ```sql
    UPDATE resync SET
      label_after = COALESCE(?1, label_after),
      label_stalled_since = CASE WHEN ?2 THEN ?3 ELSE label_stalled_since END,
      label_abandon_detail = CASE WHEN label_abandon_cause IS NULL AND ?4 IS NOT NULL
                                  THEN ?5 ELSE label_abandon_detail END,
      label_abandon_cause = COALESCE(label_abandon_cause, ?4)
    WHERE account_id = ?6 AND started_at IS NOT NULL
    ```

    (detail before cause: SQLite evaluates every right-hand side on the
    old row, but keep it readable; check with the test.)
  - Fake: same rules under the mutex.
  - `account.rs:711-721`: same behavior as today through one call:
    build `LabelCheckpoint { after: after.filter(|&a| Some(a) != given),
    stalled_since: (!done && stall.since != stored.since).then_some(stall.since),
    abandon: (!done && stored.abandon.is_none()).then(|| stall.abandon.clone()).flatten() }`
    and write it when not `is_empty()`. (Task 2 removes this write.)
  - SQLite README, Resync state: `label_checkpoint` writes the cursor,
    the stall and the abandon in one statement, while a run is in
    progress; `None` keeps a field; a stored abandon is never replaced.

- [ ] **Step 4: Run** `mise run ci`. Expected: all green (existing
  `resync_all.rs` and `label_check.rs` tests unchanged and passing).

- [ ] **Step 5: Commit**
  `refactor(sqlite): store the label check's state in one checkpoint`
  (body: replaces the three writes, prepares #129; footer `Refs: #129`).

---

### Task 2: checkpoints during the walk (opus: resume and concurrency)

**Files:**
- Modify: `server/crates/application/src/sync/label_check.rs` (`execute`
  l.170-215, `Run` l.243-335, `finish` l.341, `walk` l.360-404, doc
  comments l.105-160, tests from l.651)
- Modify: `server/crates/application/src/sync/account.rs:660-721` (drop
  the write, update its doc comment l.663)
- Modify: `README.md` (Sync, label check paragraph, around l.415)
- Modify: `docs/superpowers/specs/2026-12-10-full-resync-design.md`
  (Full pass step 4, around l.386) and
  `docs/superpowers/specs/2026-12-11-resync-classifier-stall-design.md`
  (full pass section, l.237-245): one line each pointing to the
  checkpoint spec

**Interfaces:**
- Consumes: `LabelCheckpoint`, `ResyncRepository::label_checkpoint`,
  `InMemoryResync::{checkpoints, fail_next_checkpoint}` (Task 1).
- Produces: `LabelCheck::execute` keeps its signature and return value;
  its doc says it stores the run's progress itself (not `done`).

**Behavior to implement** (spec, Decisions):
- `Run` remembers the stall read at the start (`stall` as passed) and
  what it last wrote (cursor, stall, abandon-written flag). A private
  `async fn save(&mut self, stall_since: Option<DateTime<Utc>>) ->
  Result<(), RepositoryError>` builds the checkpoint:
  - `after`: `self.after` when it differs from the last cursor stored
    (initially the `after` given), else `None`;
  - `stalled_since`: `Some(stall_since)` when it differs from the value
    read at the start and from the last one written, else `None`;
  - `abandon`: `self.stall.abandon` when set and not yet written (and
    none was stored at the start), else `None`; `pending` is never
    written;
  - writes it with `label_checkpoint` when not empty, then records it.
- Mid-walk stall value: `None` when `classify`, no abandon, and
  `counts.classified > 0`; else the value read at the start.
- In `walk`: after a row returns `Step::Next`, `save` when
  `classifications` went up during that row; after the last row of a
  page of `PAGE` rows, `save`. A short page breaks to `Done`: no save.
- In `finish`: after settling the stall, `save(stall.since)` unless the
  outcome is `Done`.
- In `execute`, the paused-start return (l.188-194): write the stall
  (`stalled_since: Some(..)` when it differs from the one given, cursor
  and abandon `None`).
- `SyncAccount::label_check`: remove the checkpoint write added in
  Task 1; keep the outcome mapping, `end_with`, counters, `done`, audit,
  logs.
- The test fixture's run must be started (`started_at` set) for
  checkpoints to land: check `checking()` (l.686) and start one if not.

- [ ] **Step 1: Write the failing tests** in `label_check.rs` tests
  (use `f.hooked.on_fetch` to inject a failure or a clear mid-pass,
  `f.mails.fail_writes(true)` to fail storage, `f.classifier.push` to
  script answers, `f.resync.state(account)` to read what was stored):
  - `failure_mid_page_resumes_after_the_last_classifier_call`: m1, m2
    rejected, m3 classified but `store_classification` fails (writes
    failing from m3's fetch) → `execute` returns `Err`; stored
    `label_after == Some(m2)`. Writes back on, next pass from the
    stored cursor: the classifier is asked about m3 first and never
    about m1 or m2 (count of classifier calls == remaining mails).
  - `page_end_stores_the_cursor`: 1,001+ rows needing adoption, storage
    failing in the second page → `Err`; stored `label_after ==
    Some(id of the 1,000th row)`.
  - `abandon_is_stored_with_a_cursor_past_it`: permanent pause decided
    at a mail in page 1, mails after it skipped `unclassified`, failure
    in page 2 → stored abandon is the decided one and `label_after` is
    the 1,000th row. Next pass, writes back on, reaches the end: `Done`
    with the stall's abandon set (the caller's audit then follows).
  - `failure_before_a_checkpoint_stores_neither`: same abandon in a
    single page, failure later in that page → stored `label_after` and
    `label_abandoned` unchanged (both as before the pass).
  - `progress_clears_a_stale_stall`: stored stall `now - 7h` (stall
    bound 6h), m1 classified, then failure → stored stall `None`; next
    pass with the classifier paused at its start → `Continue`, no
    abandon, stall `Some(now)`.
  - `paused_start_stores_the_stall`: no stored stall, classifier paused
    → stored stall `Some(now)`, `label_after` unchanged, one checkpoint.
  - `cleared_stall_survives_the_walk`: stored stall `Some(t)`, mails
    rejected (no classification), `on_fetch` calls
    `f.resync.clear_label_stalls()`, pass stops at the
    `index_per_cycle` cap → stored stall `None` after the pass.
  - `nothing_to_classify_writes_no_checkpoint`: one short page with
    only `Nothing` rows → `Done`, `f.resync.checkpoints() == 0`.
  - `checkpoints_are_bounded`: `n` classifier calls over `p` full pages
    → `checkpoints() <= n + p + 1`.
  - `failing_checkpoint_fails_the_pass`: one checkpoint written, then
    `fail_next_checkpoint` → `Err`, stored state equals the first
    checkpoint.
  - Existing tests on the returned cursor, stall and abandon, and those
    in `resync_all.rs` and `account.rs`, stay green unchanged.

- [ ] **Step 2: Run them, expect failures**

  Run: `cd server && cargo test -p application label_check`
  Expected: the new tests FAIL (nothing stored mid-pass).

- [ ] **Step 3: Implement** the behavior above. Update the doc comments
  of `LabelCheck` ("so each mail is handled, and counted, once per
  run" → handled once per run, counted once unless its pass failed;
  the check stores its progress after each classifier call and each
  page), `execute` (no longer "writes nothing"), and the doc of
  `SyncAccount::label_check`.

- [ ] **Step 4: Docs.** README label check paragraph: after "it
  remembers the last mail it handled and resumes after it", add that
  it saves that place after each mail it asks Claude about and after
  each page, so a crash or a storage error costs at most the mail in
  flight. The two older specs: one line each, "Since #129 the label
  check stores the cursor, stall and abandon itself, in one checkpoint
  (see `2026-12-11-label-check-checkpoint-design.md`)".

- [ ] **Step 5: Run** `mise run ci`. Expected: all green.

- [ ] **Step 6: Commit**
  `fix(app): save the label check's progress after each classifier call`
  (body: what and why; footer `Closes: #129`).
