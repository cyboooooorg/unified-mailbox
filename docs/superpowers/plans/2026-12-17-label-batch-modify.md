# Batched Label Writes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The label check and the label sync write their re-applied labels
in groups per tag, through `MailProvider::set_tag_many`, one Gmail
`batchModify` per group of up to 1,000 mails.

**Architecture:** A new port method with a default that loops over
`set_tag`; the Gmail adapter overrides it with `batchModify`. The label
check buffers rows to relabel per tag across pages, re-reads each row at
flush time, and stores a settled cursor that never passes a buffered row.

**Tech Stack:** Rust, async-trait, sqlx (SQLite), reqwest, wiremock.

**Spec:** `docs/superpowers/specs/2026-12-17-label-batch-modify-design.md`

## Global Constraints

- Branch `perf/label-batch-modify`, worktree
  `~/Developer/Cyboooooorg/um-perf-label-batch-modify`. PR closes #122.
- `RELABEL_PER_PASS` = 5,000. Gmail `BATCH_LIMIT` = 1,000 ids per call.
- The lock label `Mailbot/Verrouillé` is never added or removed by a tag
  write.
- No API change: `api/openapi.json` and the client stay untouched.
- Counters keep their names and meanings (`labeled`, `relabeled`,
  `label_failed`, `simulated`); only successful writes count toward the
  cap.
- The `classify` path of the label check and `mails/apply.rs` keep the
  single `set_tag`.
- Test data is invented (ids like `m1`, tags like `work`, `news`).
- Every commit follows Conventional Commits and ends with the session's
  attribution lines. Run `mise run ci` before the end of each task.

## Review Focus

1. A mail reclassified or moved by the incremental pass while it sits in
   the buffer: it must not get the stale label (Task 3, guard tests).
2. A server stop or a provider outage with rows in the buffer: no write
   lost, the next pass writes them (Task 3, `Cut` and `Ended` tests).
3. A group whose tag mixes missing labels (`labeled`) and replaced ones
   (`relabeled`): each mail counted in its own counter (Task 3,
   `mixed_group_counts_each_kind`).
4. A tag with exactly 1,000 mails: one Gmail call, not two (Task 2,
   `set_tag_many_sends_exactly_a_thousand_in_one_call`; Task 3,
   `full_group_is_flushed_before_the_end`).
5. A fresh run whose very first row is buffered, then cut: the stored
   cursor stays unset and the next pass starts from the beginning
   (Task 3, `cut_with_first_row_buffered_keeps_no_cursor`).

---

### Task 1: Port method, fake and wrappers

**Files:**
- Modify: `server/crates/ports/src/mail_provider.rs:228-234` (next to `set_tag`)
- Modify: `server/crates/application/src/testing.rs:2147-2157` (`FakeMailProvider`)
- Modify: `server/crates/application/src/sync/account.rs:1349` (`HookedProvider`)
- Modify: `server/crates/app/src/loops_e2e.rs:100` (`Gated`)
- Test: `server/crates/application/src/testing.rs` (its `mod tests`, :1107)

`CountingProvider` (`app/src/sync.rs:275`) is a stub whose `set_tag`
answers `NotFound`: it keeps the default, no change.

**Interfaces:**
- Produces:

  ```rust
  // ports::MailProvider, with this default body
  async fn set_tag_many(&self, ids: &[ProviderMailId], tag: &TagKey)
      -> Result<(), MailProviderError>;
  ```

  The default loops `self.set_tag(id, Some(tag))` over `ids` and returns
  the first error. The doc comment is the one in the spec's `ports`
  section.
- Produces: `FakeMailProvider::set_tag_many` records one call line
  `set_tag_many <tag> <id>,<id>,...` (for example
  `set_tag_many work m1,m2`), goes through `MailState::enter` (so
  `fail_on("set_tag_many", e)` and `fail_next` apply), returns
  `NotFound` if any id is unknown before changing any mail, then sets
  `tag = Some(tag)` on every mail. Empty `ids`: `Ok(())`, no call line.

- [ ] **Step 1: Write the failing tests** in `application/src/testing.rs`:

  ```rust
  #[tokio::test]
  async fn default_set_tag_many_loops_and_stops_at_the_first_error() {
      // LoopOnly wraps a FakeMailProvider and forwards every method but
      // set_tag_many, so the trait default runs.
      let inner = /* the module's FakeMailProvider, with m1, m2, m3 inserted */;
      inner.fail_on("set_tag m2", ports::MailProviderError::Failed { detail: "x".into() });
      let err = LoopOnly(&inner).set_tag_many(&[pid("m1"), pid("m2"), pid("m3")], &key("work")).await;
      assert!(matches!(err, Err(ports::MailProviderError::Failed { .. })));
      assert_eq!(inner.calls(), ["set_tag m1 Some(\"work\")", "set_tag m2 Some(\"work\")"]);
  }

  #[tokio::test]
  async fn fake_set_tag_many_records_one_call_and_tags_all() {
      let provider = /* FakeMailProvider with m1, m2 inserted */;
      provider.set_tag_many(&[pid("m1"), pid("m2")], &key("work")).await.unwrap();
      assert_eq!(provider.calls(), ["set_tag_many work m1,m2"]);
      assert_eq!(provider.mail("m1").unwrap().tag.as_deref(), Some("work"));
      assert_eq!(provider.mail("m2").unwrap().tag.as_deref(), Some("work"));
  }

  #[tokio::test]
  async fn fake_set_tag_many_unknown_id_changes_nothing() {
      let provider = /* FakeMailProvider with m1 inserted, untagged; "zz" unknown */;
      let err = provider.set_tag_many(&[pid("m1"), pid("zz")], &key("work")).await;
      assert_eq!(err, Err(ports::MailProviderError::NotFound));
      assert_eq!(provider.mail("m1").unwrap().tag, None);
  }
  ```

  Use the module's existing helpers for inserting mails and building ids
  and keys; `LoopOnly` is a test-only struct implementing every
  `MailProvider` method by forwarding to the inner fake, except
  `set_tag_many`.

- [ ] **Step 2: Run them to verify they fail**

  Run: `cd server && cargo test -p application set_tag_many`
  Expected: compile error, `set_tag_many` not found.

- [ ] **Step 3: Add the trait method with its default, the fake's override, and the forwarding in `HookedProvider` and `Gated`** (each calls `self.inner.set_tag_many(ids, tag)`, as their `set_tag` forwards).

- [ ] **Step 4: Run the tests to verify they pass**

  Run: `cd server && cargo test -p application set_tag_many`
  Expected: PASS. Then `mise run ci:server`: PASS.

- [ ] **Step 5: Commit**

  ```bash
  git add -A && git commit -m "feat: add a grouped tag write to the mail provider port"
  ```

  (Every commit message ends with the attribution lines; see Global
  Constraints.)

---

### Task 2: Gmail `batchModify`

**Files:**
- Modify: `server/crates/adapters/gmail/src/provider.rs:196-210` (`modify`), `:341-364` (`set_tag`)
- Test: `server/crates/adapters/gmail/tests/write.rs`

**Interfaces:**
- Consumes: `MailProvider::set_tag_many` (Task 1).
- Produces: `GmailProvider::set_tag_many`, overriding the default.

- [ ] **Step 1: Write the failing tests** in `tests/write.rs`, with the
  existing label fixture (`Label_9`, `Label_10`, `Label_13` tag labels,
  `Label_11` the lock) and a helper `expect_batch_modify(server, body)`
  that mounts `POST /gmail/v1/users/me/messages/batchModify` with
  `body_json(body)`, answering 204, `expect(1)`:
  - `set_tag_many_sends_one_batch_modify`: ids `m1`, `m2`, tag of
    `Label_9`; body `{"ids":["m1","m2"],"addLabelIds":["Label_9"],"removeLabelIds":["Label_10","Label_13"]}`;
    no `/modify` call (`expect_no_modify`).
  - `set_tag_many_creates_a_missing_tag_label`: as
    `set_tag_replaces_other_tags_and_keeps_lock` (`Label_40` created),
    one `batchModify` adding `Label_40`.
  - `set_tag_many_without_ids_sends_nothing`: `post_paths(&server)` is
    empty and no labels request is made.
  - `set_tag_many_splits_past_a_thousand`: 1,001 ids `m0`..`m1000`; two
    `batchModify` calls, the first with 1,000 ids, the second with `["m1000"]`.
  - `set_tag_many_sends_exactly_a_thousand_in_one_call`: 1,000 ids, one call.
  - `set_tag_many_bad_id_is_not_found_without_a_request`: ids `m1`,
    `"a/b"`; `Err(NotFound)`, `post_paths` empty.
  - `set_tag_many_retries_a_rate_limit`: first answer 429, then 204;
    `Ok(())`, two calls.
  - `set_tag_many_stops_at_the_first_failed_chunk`: 1,001 ids, first
    call answers 400; `Err(Rejected { .. })`, exactly one
    `batchModify` received.

- [ ] **Step 2: Run them to verify they fail**

  Run: `cd server && cargo test -p gmail --test write set_tag_many`
  Expected: FAIL (the default loops over `/modify`).

- [ ] **Step 3: Implement**
  - Factor the label computation of `set_tag` into
    `async fn tag_change(&self, tag: Option<&TagKey>) -> Result<(Vec<String>, Vec<String>), MailProviderError>`
    (add, remove); `set_tag` uses it unchanged.
  - `set_tag_many`: return `Ok(())` on empty `ids` before anything;
    check every id with `path_id` first; compute `tag_change(Some(tag))`;
    for each chunk of `BATCH_LIMIT` (`const BATCH_LIMIT: usize = 1_000;`)
    send a `RequestSpec::get(format!("{MESSAGES_PATH}/batchModify"))`
    with `method = POST` (idempotent stays true) and body
    `{"ids", "addLabelIds", "removeLabelIds"}`; return the first error.
  - Log each chunk with `tracing::debug!(account = %self.account, tag = tag.as_str(), ids = chunk.len(), "gmail_batch_modify")`,
    never the ids.

- [ ] **Step 4: Run the tests to verify they pass**

  Run: `cd server && cargo test -p gmail`
  Expected: PASS. Then `mise run ci:server`: PASS.

- [ ] **Step 5: Commit**

  ```bash
  git add -A && git commit -m "perf(gmail): write tags in groups with batchModify"
  ```

---

### Task 3: Buffered relabels in the label check (hard: run on opus)

Marked hard: it changes the walk's cursor and resumption.

**Files:**
- Modify: `server/crates/application/src/sync/label_check.rs`
  (`RELABEL_PER_PASS` :25, `Run` :301-350, `save` :465, `walk` :539-616,
  `relabel` :668-699, `label` :717-748, module and `LabelCheck` docs
  :111-140)
- Modify: tests in the same file; `sync/resync_all.rs` (asserts on
  `set_tag` lines through `set_tags`, and `fail_on("set_tag m2", …)` at
  :1903, :1963, :2344, :2367 meant for a relabel); `app/src/loops_e2e.rs:629`
  (the relabel of `a-old-1` is now the line `set_tag_many work a-old-1`)
- Modify: `README.md:413` and `README.md:506` (cap 500 → 5,000, writes
  grouped per tag)

**Interfaces:**
- Consumes: `MailProvider::set_tag_many(&[ProviderMailId], &TagKey)`
  (Task 1); the fake's line `set_tag_many <tag> <id>,...`.
- Produces (internal to `label_check.rs`):
  - `RELABEL_PER_PASS: usize = 5_000`, `GROUP: usize = 1_000`.
  - In `Run`: `buffer: BTreeMap<TagKey, Vec<Buffered>>` (stable flush
    order: tag key order), with
    `struct Buffered { id: MailId, replace: bool, before: Option<MailId> }`,
    `before` being `self.after` when the row was buffered (the cursor
    just before it).
  - `fn cursor(&self) -> Option<MailId>`: the `before` of the buffered
    row with the smallest `id` across all tags (rows are walked in
    ascending id), or `after` when the buffer is empty. `save` stores
    `cursor()` instead of `after`.
  - `async fn flush(&mut self, stop: &dyn StopSignal) -> Result<Step, RepositoryError>`:
    flushes every tag in key order; `Step::Next` when all are settled,
    else the first `Step::Ended(e)` or `Step::Cut`.
  - `async fn flush_tag(&mut self, key: &TagKey, stop: &dyn StopSignal) -> Result<Step, RepositoryError>`:
    one tag's group, the spec's flush steps 1 to 5. It removes the tag's
    entries from `buffer` only when it returns `Step::Next`; on `Ended`
    or `Cut` they stay, so `cursor()` still points before them.
  - `relabel` and `step` take `stop: &dyn StopSignal` (for `flush_tag`).
  - Test helper `set_tags(f)` keeps its name and expands each
    `set_tag_many <tag> a,b` line into `set_tag a Some("<tag>")`,
    `set_tag b Some("<tag>")`. It lists attempted writes, failed ones
    included (a failed group line and its per-mail retries both appear):
    assert written mails through the counters and the fake's tags. A new
    helper `batches(f) -> Vec<String>` returns the raw `set_tag_many`
    lines.

- [ ] **Step 1: Update the helpers and existing tests, and write the new failing tests**

  Existing tests: `set_tags` now counts mails; failure injection meant
  for a relabel moves to the group (`fail_on("set_tag_many", …)`), plus
  `fail_on("set_tag mX", …)` where a single mail must fail in the
  per-mail retry. `fail_on` matches by prefix, and `"set_tag"` also
  matches `set_tag_many` lines: name single writes `"set_tag "` (with
  the space) or `"set_tag mX"`, and arm the group failure first.
  Expected values come from the spec, not from the new
  code's output. The cap tests keep their shape at 5,000 rows.

  New tests in `label_check.rs` (use `checking`, `stored`, `stored_at`,
  `tagged`, `run`, `run_after`, `done`, `done_sync`, `started` as the
  existing tests do):

  - `relabels_of_one_tag_make_one_group`: m1, m2 tagged `work`, no box
    label → `batches(&f) == ["set_tag_many work m1,m2"]`, no `set_tag `
    line, `labeled == 2`.
  - `two_tags_make_two_groups`: m1 `work`, m2 `news`, m3 `work` → two
    lines, `news` group `m2`, `work` group `m1,m3`, in the buffer's
    stable order.
  - `buffer_spans_pages`: `PAGE + 1` rows, the first and the last
    needing `work` → one `set_tag_many work` line with both ids.
  - `full_group_is_flushed_before_the_end`: `GROUP + 1` rows tagged
    `work` → `batches` holds a line with 1,000 ids, then one with the
    last id.
  - `mixed_group_counts_each_kind` (sync): one `work` row without box
    label, one with box label `news` → one group,
    `labeled == 1`, `relabeled == 1`.
  - Guards at flush. The existing `not_labelled_when` tests (:2754-2825,
    the change made by `f.mails.after_label_rows` right after the page
    read) keep passing but cannot tell a re-read at flush from one at
    buffer time. Add `not_labelled_when_buffered(edit)`: `m0` needing a
    `work` relabel, then `PAGE` rows needing nothing (category `news`,
    box label `news`), so the walk reads two pages; the first
    `after_label_rows` hook arms a second one (`mails.after_label_rows`
    from inside the hook) that applies `edit` to `m0` when the second
    page is read, after `m0` was buffered. Assert no `set_tag_many` and
    `LabelCounts::default()`. One test per guard, with the edits of the
    existing ones: `flush_skips_a_row_moved_to_the_trash_since`,
    `flush_skips_a_row_gone_since`, `flush_skips_a_row_deleted_since`,
    `flush_skips_a_row_pending_since` (as :2804),
    `flush_skips_a_row_reclassified_since` (as :2816),
    `flush_skips_a_row_touched_since_listing` (as :2825).
  - `failed_group_retries_each_mail`: m1, m2, m3 `work`;
    `fail_on("set_tag_many", failed())`, `fail_on("set_tag m2", failed())`
    → `labeled == 2`, `label_failed == 1`, m1 and m3 tagged.
  - `unavailable_group_ends_and_keeps_the_rows`: m0 `work` already
    labelled in the box (needs nothing), then m1, m2 `work` without
    label; `run_after(Some(id of m0))`;
    `fail_on("set_tag_many", unavailable(None))` → `LabelOutcome::Ended`,
    `labeled == 0`, stored `label_after == Some(id of m0)`; a second
    `run_after` from the stored cursor writes m1 and m2.
  - `retry_hitting_unavailable_ends_the_pass`: group fails `failed()`,
    then `fail_on("set_tag m1", unavailable(None))` → `Ended`.
  - `end_flush_unavailable_on_second_tag_keeps_the_first`: `news` m1,
    `work` m2 (flush order `news` then `work`);
    `fail_on("set_tag_many work", unavailable(None))` → `Ended`,
    `labeled == 1`, m1 tagged, stored `label_after == Some(id of m1)`.
  - `stop_during_retry_is_cut`: m1, m2 `work`, group fails `failed()`;
    a `StopWhen` (`label_check.rs:3438`) whose closure answers true once
    the fake's calls hold a `set_tag m1` line → `LabelOutcome::Cut`,
    `labeled == 1`, no `set_tag m2` line.
  - `cut_with_a_buffer_writes_nothing`: rows buffered, stop raised before
    the next row → `Cut`, no `set_tag_many` line, stored cursor before
    the first buffered row.
  - `cut_with_first_row_buffered_keeps_no_cursor`: fresh run, m1 first
    and buffered, cut → `label_after == None`.
  - `checkpoint_after_classifier_uses_the_settled_cursor` (`classify`):
    m0 done before (`run_after(Some(id of m0))`), m1 `work` without label
    (buffered), m2 without category (classified, which stores a
    checkpoint), m3 anything. A `StopWhen` closure records the stored
    `f.resync.state(..).label_after` at each read and returns false;
    after the walk, the value recorded at the read before m3 is
    `Some(id of m0)`, not `Some(id of m2)`.
  - `index_cap_flushes_before_continue`: `index_per_cycle = 1`, m1 `work`
    buffered, m2 and m3 to classify → `Continue`, `batches` holds
    `set_tag_many work m1`.
  - `classify_path_still_writes_one_label`: an unclassified mail
    classified `work` → a `set_tag m1 Some("work")` line, no
    `set_tag_many`.
  - `dry_run_buffers_nothing`: dry-run, m1 `work` → `simulated == 1`,
    no `set_tag_many`.
  - Cap: `relabel_cap_continues` (5,001 rows: `labeled == 5_000`,
    `label_after == Some(MailId::new(5_000))`), and
    `failed_labels_stay_out_of_the_relabel_cap` (group failure then two
    per-mail failures: `labeled == 5_000`, `label_failed == 2`, the row
    after them untagged).

- [ ] **Step 2: Run them to verify they fail**

  Run: `cd server && cargo test -p application sync::label_check`
  Expected: the new tests FAIL (writes are still `set_tag`, cap 500).

- [ ] **Step 3: Implement the buffer, flush and settled cursor**

  - `relabel`: after the live-tag and `Mode::applies` checks, if
    `relabels + buffered >= RELABEL_PER_PASS`, `flush`; if that does not
    return `Next`, return its step (the row is not passed); if
    `relabels >= RELABEL_PER_PASS` still, return `Step::Stop`. Then push
    `Buffered { id: row.id, replace, before: self.after }` under `key`,
    and when that tag holds `GROUP` rows, `flush_tag` it and return its
    step. Else `Step::Next`.
  - `flush_tag`: the spec's steps 1 to 5. Extract the guard of `label()`
    (gone, pending, trash, category, `touched_since`) into one function
    both use; `listed_at` is the `touched_since` bound. `relabels` grows
    by the mails written. The stop is read before each mail of the
    per-mail retry.
  - `walk` keeps its exits. Right after it returns, in the caller
    (`finish`, :425-445, before the stall bookkeeping and the
    checkpoint), settle the buffer: on `Done` or `Continue`, `flush`; a
    flush returning `Ended(e)` turns the outcome into
    `LabelOutcome::Ended(e, counts)`, `Cut` into `LabelOutcome::Cut`. On
    `Cut` or `Ended` (from the walk or from that flush), set
    `self.after = self.cursor()` and clear the buffer, so the end-of-pass
    checkpoint stores the settled cursor. A `Done` turned `Ended` is
    then saved like any `Ended` (`finish` saves every outcome not
    `Done`).
  - `save`: stores `cursor()` instead of `after` (mid-walk checkpoints,
    after a classifier call and after a full page).
  - Docs: `RELABEL_PER_PASS`, the `LabelCheck` doc (writes grouped per
    tag, cap 5,000), `walk` doc (checkpoints store the settled cursor; a
    `Cut` rewinds to it instead of "the last row handled"), `label`'s doc
    moved to the shared guard.
  - README `:413` and `:506`: 500 → 5,000; add that labels are written
    in groups per tag (one Gmail `batchModify` per 1,000 mails).

- [ ] **Step 4: Run the tests to verify they pass**

  Run: `cd server && cargo test -p application && cargo test -p app`
  Expected: PASS. Then `mise run ci` (server and client): PASS, and
  `git diff --stat api/ client/` is empty.

- [ ] **Step 5: Commit**

  ```bash
  git add -A && git commit -m "perf: write re-applied labels in groups per tag" -m "Closes: #122"
  ```

---

### After the tasks

Per `CLAUDE.md`, before the PR: `mise run ci`, then `branch-reviewer`
and `test-reviewer` in parallel with the spec and this plan, then
`issue-auditor`; fix, re-run `mise run ci`, then `pr-shepherd`.
