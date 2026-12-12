# Label check stop per row and stall re-read Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The label check stops at the next row (and before the next
classifier call) on shutdown (#147), and never takes a `Stalled`
abandon from a stall cleared by lifting the sync pause (#146).

**Architecture:** Both changes stay inside `Run` in
`server/crates/application/src/sync/label_check.rs`: two reads of the
existing `StopSignal` and a new `Step::Cut`, then a re-read of the
stored run state (`ResyncRepository::get`) on the rare path where a
`Stalled` abandon is about to be taken. No port, schema, API or
contract change.

**Tech Stack:** Rust, tokio, the in-memory fakes of
`application::testing` and the label check's test fixture.

**Spec:** `docs/superpowers/specs/2026-12-12-label-check-stop-and-stall-design.md`

## Global Constraints

- No change to ports, the SQLite adapter, migrations, the HTTP API or
  `api/openapi.json`.
- No new checkpoint write for a stop: the end-of-pass `save` in
  `Run::finish` stores it.
- The stall is re-read only when `give_up` returns
  `AbandonCause::Stalled`, never for `Permanent`, never per row.
- A row stopped on is not passed: `self.after` is not moved, nothing is
  counted for it.
- Test data is invented; no network. Each new test fails when the code
  it covers is removed.
- Commits follow Conventional Commits, scope `app` (the label check
  lives in `application`; recent commits use `fix(app)`), with the
  session's `Co-Authored-By` and `Claude-Session` trailers.
- Run `mise run ci` from the repository root before each commit's
  final step; it must be green.

## Review Focus

1. A stop raised while a row waits for a sync slot or fetches: no
   classifier request, the cursor on the previous row. Pinned in Task 1
   (`stop_before_the_classifier_call`).
2. A stop raised during a page of relabels only: the rest of the page
   is not written. Pinned in Task 1 (`stop_between_relabels`).
3. A `pending` abandon taken on a row followed by a stop: the abandon
   is stored with the cursor on that row. Pinned in Task 1
   (`stop_after_a_taken_abandon_stores_it`).
4. The pause lifted mid-walk, the classifier still down: the wait
   restarts at `now` instead of ending the check. Pinned in Task 2
   (`lift_mid_walk_prevents_a_stalled_abandon`,
   `lift_before_a_pending_abandon_is_taken`).
5. A permanent failure after a lift still gives up at once (the re-read
   must not touch `Permanent`). Pinned by the existing
   `permanent_error_gives_up_at_once` and
   `permanent_pause_at_start_gives_up`, which must stay green.

---

### Task 1: Read the stop signal per row and before the classifier call (#147)

Model: opus (shutdown).

**Files:**

- Modify: `server/crates/application/src/sync/label_check.rs`
  (`enum Step` ~line 97, `Run::walk` ~454, `Run::step` ~507,
  `Run::classify` ~618, their doc comments; tests module)
- Modify: `README.md` (Sync, the bullet "The sync and the resync stop
  cleanly with the server", ~line 440)
- Modify: `docs/superpowers/specs/2026-12-11-label-check-checkpoint-design.md`
  (Non-goals, the "Reading the stop signal per row" bullet: add
  "Done in `2026-12-12-label-check-stop-and-stall-design.md` (#147).")

**Interfaces:**

- Produces: `Step::Cut` (a variant of the private `enum Step`), mapped
  by `walk` to `LabelOutcome::Cut(self.counts)`.
- `Run::step` and `Run::classify` gain a `stop: &dyn StopSignal`
  parameter (or `Run` stores it: builder's call, but keep one way).

- [ ] **Step 1: Write the failing tests** in the tests module of
  `label_check.rs`, using `checking()`, `stored`, `answer`, `run_with`,
  `StopFlag`, `f.hooked.on_fetch`, `f.classifier`, `started`/`resume`
  when the stored cursor is asserted.

  - `stop_before_the_classifier_call`: two mails to classify (`m1`,
    `m2`, no category, no label), `answer("work")` pushed twice;
    `started(&f)`; an `on_fetch` hook that counts fetches and calls
    `stop.stop()` on the second fetch (clone an `Arc<StopFlag>` into
    the hook; `StopFlag` is `Send + Sync`). Run with `resume`-style
    stored state but passing that stop (add a `resume_with(f, classify,
    stop)` helper next to `resume` if needed). Assert: outcome
    `LabelOutcome::Cut(..)`; `f.classifier.requests().len() == 1`;
    `f.resync.state(f.id()).label_after == Some(m1)`;
    `category(&f, m2) == None`.
  - `stop_at_the_top_of_a_row`: `m1` to classify, then `m2` stored with
    category `work` and no label (a relabel), then `m3` to classify; a
    `StopSignal` that turns true once `f.classifier.requests()` is non
    empty (a local struct like `StopOnAsked` in `resync_all.rs`).
    Assert: `Cut`; one classifier request; no `set_tag` call for `m2`
    (`m1`'s own label write may be there); no `fetch` call for `m3` in
    `f.calls()`; stored `label_after ==
    Some(m1)`.
  - `stop_between_relabels`: `m1`, `m2`, `m3` stored with a category
    and no label (relabels only, `classify = false`); a hook on the
    label write that calls `stop.stop()` (use the provider hook that
    fires on `set_tag`, or a `StopSignal` that turns true once
    `set_tags(&f)` is non empty). Assert: `Cut`; exactly one
    `set_tag` call; stored `label_after == Some(m1)`.
  - `stop_after_a_taken_abandon_stores_it`: run stored with a stall at
    the bound (`stored_checkpoint` with `stalled_since:
    Some(Some(t0() - TimeDelta::hours(7)))` after `started`), the
    classifier paused at the start (`f.pause_classifier().await`), `m1`
    and `m2` to classify, and a `StopSignal` that turns true from its
    third read (page head, top of `m1`, top of `m2`): the abandon is
    taken on `m1` without a fetch, and the stop comes before `m2`.
    Assert: `Cut`; stored `label_abandoned` is `Stalled`; stored
    `label_after == Some(m1)`; no classifier request.

- [ ] **Step 2: Run them and see them fail**

  Run: `cd server && cargo test -p application label_check::tests::stop_`
  Expected: the four new tests FAIL (the pass runs to the end of the
  page); `stop_cuts` passes.

- [ ] **Step 3: Implement**

  - `walk`: at the top of `for row in &rows`, `if stop.stopped() {
    return Ok(LabelOutcome::Cut(self.counts)); }`. Keep the top-of-page
    read.
  - `Step::Cut` with a doc line ("Not handled: the server is stopping.
    The walk ends as `Cut`."); `walk` maps it to
    `LabelOutcome::Cut(self.counts)` without moving `self.after`.
  - `classify`: after the fetch succeeds and before `judge`, `if
    stop.stopped() { return Ok(Step::Cut); }` (the slot is released on
    return; nothing counted).
  - Update the doc comments of `walk` (reads the stop before each row),
    `classify` (and before asking the classifier) and `Step`.

- [ ] **Step 4: Run the tests**

  Run: `cd server && cargo test -p application label_check`
  Expected: all PASS, including `stop_cuts` and the checkpoint tests.

- [ ] **Step 5: Documentation**

  `README.md` stop bullet: add that the label check of a resync stops
  before its next mail, and does not ask Claude about a mail it fetched
  once the stop is raised. Checkpoint spec: the pointer above.

- [ ] **Step 6: `mise run ci`**, green.

- [ ] **Step 7: Commit**

  `fix(app): stop the label check before each row and classifier call`,
  body explaining why (shutdown within `STOP_GRACE`), footer
  `Refs: #147`.

### Task 2: Re-read the stored stall before a stalled abandon (#146)

Model: opus (concurrency with `SetSyncPaused`).

**Files:**

- Modify: `server/crates/application/src/sync/label_check.rs`
  (`give_up` doc ~240, `Run::classify` start and the
  `Defer(Paused | Unavailable)` arm, a new `Run` helper; tests module,
  `run_stalled_with` ~916)
- Modify: `README.md` (the label check paragraph, "lifting the pause
  restarts the wait", ~line 432)
- Modify: `docs/superpowers/specs/2026-12-11-resync-classifier-stall-design.md`
  (Decisions, "The user's pause": add "A check under way re-reads the
  stall before giving up, so the lift restarts its wait too
  (`2026-12-12-label-check-stop-and-stall-design.md`, #146).")

**Interfaces:**

- Consumes: `ResyncRepository::get(account) -> Result<ResyncState,
  RepositoryError>` (`label_stalled_since: Option<DateTime<Utc>>`);
  `give_up(deps, pause, since, classified) -> Option<LabelAbandon>`.
- Produces (suggested): `async fn Run::confirm(&mut self, abandon:
  LabelAbandon, pause: Option<Pause>) -> Result<Option<LabelAbandon>,
  RepositoryError>`: returns `abandon` unchanged unless its cause is
  `Stalled`; then re-reads the stored stall, sets `self.stall.since`
  and `self.read_since` to it, and returns `give_up(deps, pause,
  re-read, self.counts.classified)`. The `pending` abandon has no
  `Pause` at hand: pass `self.deps.classifier.pause()`.

- [ ] **Step 1: Seed the stored state in the stall helpers.**
  `run_stalled_with` passes a `LabelStall` the store does not hold;
  with the re-read, a `Stalled` decision would see no stall. Make it
  start the run (if not started) and store the given `since` and
  `abandon` with `label_checkpoint` before `execute`, as the full pass
  guarantees (it reads the state just before calling). Run `cargo test
  -p application label_check`: all still PASS.

- [ ] **Step 2: Write the failing tests**

  - `lift_mid_walk_prevents_a_stalled_abandon`: `started`, stall stored
    at `t0() - 7h`; `m1`, `m2` to classify; `f.classifier.push(transient())`;
    an `on_fetch` hook calling `clear_label_stalls()` (as in
    `cleared_stall_survives_the_walk`). Run with `resume`. Assert:
    `LabelOutcome::Continue(..)`; returned `stall.abandon == None`;
    stored `label_abandoned == None`; stored `label_stalled_since ==
    Some(t0())`; one classifier request; `category(&f, m2) == None`.
  - `lift_before_a_pending_abandon_is_taken`: `started`, stall stored at
    `t0() - 7h`; `f.pause_classifier().await`; `m1` to classify; an
    `after_tagged` hook calling `clear_label_stalls()`. Run with
    `resume`. Assert: `Continue`; no abandon returned or stored; stored
    `label_stalled_since == Some(t0())`; `m1` was fetched (the mail
    went on to the classifier path) and has no category.
  - `stall_still_at_the_bound_is_abandoned_after_the_re_read`: same as
    the first without the hook. Assert: abandon `Stalled` returned and
    stored (guards against a re-read that always cancels).
  - `failing_stall_re_read_fails_the_pass`: as the first, the hook
    instead arming `f.resync`'s failure for the next `get`
    (`fail_next`, add a public setter if there is none). Assert:
    `resume` returns `Err`; stored `label_abandoned == None`.

- [ ] **Step 3: Run them and see the right ones fail**

  Run: `cd server && cargo test -p application label_check::tests::lift_ label_check::tests::failing_stall`
  Expected: `lift_*` and `failing_stall_re_read_fails_the_pass` FAIL;
  `stall_still_at_the_bound_*` passes already.

- [ ] **Step 4: Implement** the helper above and call it in
  `classify`:
  - at the start, when `self.pending.take()` yields an abandon: take
    it only if `confirm` returns `Some`; otherwise drop it and go on
    (the mail goes to the slot, fetch and `judge`);
  - in the `Defer(Paused | Unavailable)` arm, when `give_up` returns
    `Some`: take what `confirm` returns; on `None`, `self.blocked =
    true` and `Step::Stop`.
  Update the doc comments of `give_up` and `classify` (the stall is
  re-read before a stalled abandon, so a lift of the sync pause
  restarts the wait).

- [ ] **Step 5: Run the tests**

  Run: `cd server && cargo test -p application`
  Expected: all PASS, including the existing stall, permanent and
  checkpoint tests and `resync_all.rs`'s
  `given_up_run_counts_the_abandon_once` and
  `abandon_stored_by_a_failed_pass_ends_the_run_on_a_later_one`.

- [ ] **Step 6: Documentation**

  `README.md` label check paragraph: "lifting the pause restarts the
  wait, also for a check under way". Stall spec: the pointer above.

- [ ] **Step 7: `mise run ci`**, green.

- [ ] **Step 8: Commit**

  `fix(app): re-read the stall before a stalled label abandon`, body on
  the lift during a walk, footer `Refs: #146`.
