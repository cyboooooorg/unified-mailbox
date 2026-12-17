# Label Sync Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `POST /api/v1/sync/resync` with `{"sync_labels": true}` makes the
resync's label check walk the whole index and replace a box label that
disagrees with the stored category, in dry-run too.

**Architecture:** The rule is one more arm of `domain::label_check_step`
(`Replace`), driven by a `LabelScope`. The flag is stored with the
resync request and fixed on the run when it starts (two columns), carried
by `PassKind::Full` to `LabelCheck`, which drops the window from its row
query, classifies only rows inside the window, and writes labels under
`ActionOrigin::LabelSync`.

**Tech Stack:** Rust (axum, sqlx/SQLite, utoipa), Svelte client with
generated types.

**Spec:** `docs/superpowers/specs/2026-12-17-label-sync-design.md`

## Global Constraints

- Worktree `~/Developer/Cyboooooorg/um-feat-label-sync`, branch
  `feat/label-sync`; every commit Conventional Commits, scopes from
  `CLAUDE.md`, footer `Refs: #33`.
- `RELABEL_PER_PASS` stays 500 and counts `labeled` and `relabeled`
  together.
- New counter name: `relabeled`. No `conflicts`.
- Sync writes check `ActionOrigin::LabelSync`; a label written after a
  classification keeps `ActionOrigin::Reclassify`; a non-sync check keeps
  `ActionOrigin::LabelCheck`.
- Trash, gone and pending rows stay excluded; no audit entry for a
  label write; adoption audit unchanged.
- Without `sync_labels`, behavior is unchanged (existing tests pass
  untouched, apart from call sites updated for new parameters).
- Test data invented; no network.
- Each task ends with `cargo test` on the touched crates green and
  `cargo clippy --all-targets -- -D warnings` clean (from `server/`);
  the last task runs `mise run ci`.

## Review Focus

1. A sync request made while a run without it is in progress: the run's
   remaining walk must not switch to the whole index (the cursor would
   skip older rows); the next run syncs. Pinned in Task 2 (sqlite) and
   Task 3 (`kind`).
2. Dry-run with a sync: both missing and replaced labels written,
   `simulated` 0; without a sync, dry-run still simulates. Pinned in
   Task 3.
3. An old mail (outside the window) with neither category nor label:
   no classifier call, not counted. Pinned in Tasks 1 and 3.
4. The cap shared by `labeled` and `relabeled`, with resumption after
   the cursor. Pinned in Task 3.
5. A row changed between listing and write (category changed, touched
   after the listing) is not overwritten by `Replace`. Pinned in Task 3.

---

### Task 1: `domain` — the sync rule and the resync flags

**Files:**

- Modify: `server/crates/domain/src/label_check.rs` (enum `LabelStep`,
  `label_check_step`, tests)
- Modify: `server/crates/domain/src/resync.rs` (`ResyncState`)
- Modify: `server/crates/application/src/sync/label_check.rs` (call site
  of `label_check_step` and the `match` in `Run::step` only)

`domain/src/lib.rs` already re-exports `label_check::*`: `LabelScope`
needs no new `use`.

**Interfaces:**

- Produces:
  - `LabelStep::Replace(TagKey)` — the box carries a live tag other than
    the stored one; the stored tag replaces it.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct LabelScope
    { pub classify: bool, pub sync: bool, pub in_window: bool }` with
    `pub const fn check(classify: bool) -> LabelScope` (`sync: false,
    in_window: true`).
  - `pub fn label_check_step(category: Option<&Category>, box_tag:
    &BoxTag, scope: LabelScope, remembered: bool) -> LabelStep`.
  - `ResyncState { .., pub sync_labels: bool, pub run_sync_labels: bool }`
    — `sync_labels`: the waiting request asks for a label sync;
    `run_sync_labels`: the run in progress is a label sync.

- [ ] **Step 1: Write the failing tests** in `label_check.rs` tests:

```rust
fn sync() -> LabelScope { LabelScope { classify: false, sync: true, in_window: true } }

#[test]
fn sync_replaces_a_disagreeing_label() {
    let t = BoxTag::Tagged(k("work"));
    assert_eq!(label_check_step(Some(&news()), &t, sync(), false), LabelStep::Replace(k("news")));
}

#[test]
fn sync_leaves_a_matching_label() {
    let t = BoxTag::Tagged(k("news"));
    assert_eq!(label_check_step(Some(&news()), &t, sync(), false), LabelStep::Nothing);
}

#[test]
fn check_still_leaves_a_disagreeing_label() {
    let t = BoxTag::Tagged(k("work"));
    assert_eq!(label_check_step(Some(&news()), &t, LabelScope::check(false), false), LabelStep::Nothing);
}

#[test]
fn outside_the_window_an_unclassified_mail_is_not_counted() {
    let old = LabelScope { classify: true, sync: true, in_window: false };
    assert_eq!(label_check_step(None, &BoxTag::Untagged, old, false), LabelStep::Nothing);
}

#[test]
fn sync_keeps_the_other_rules() {
    // adopt, relabel, classify inside the window, unknown box
    assert_eq!(label_check_step(None, &BoxTag::Tagged(k("news")), sync(), false), LabelStep::Adopt(k("news")));
    assert_eq!(label_check_step(Some(&news()), &BoxTag::Untagged, sync(), false), LabelStep::Relabel(k("news")));
    let ask = LabelScope { classify: true, sync: true, in_window: true };
    assert_eq!(label_check_step(None, &BoxTag::Untagged, ask, false), LabelStep::Classify);
    assert_eq!(label_check_step(Some(&news()), &BoxTag::Unknown, sync(), false), LabelStep::Nothing);
    assert_eq!(label_check_step(Some(&Category::Unknown), &BoxTag::Untagged, sync(), false), LabelStep::Nothing);
}
```

Existing tests switch their `classify` argument to
`LabelScope::check(classify)` and keep their assertions.

- [ ] **Step 2: Run** `cargo test -p domain label_check` — expected:
  compile failure (`LabelScope`, `Replace` missing).

- [ ] **Step 3: Implement.** New arms, before the existing ones they
  shadow: `(Tagged(other), Some(Tag(k))) if scope.sync &&
  !other.as_str().eq_ignore_ascii_case(k.as_str()) => Replace(k)`;
  `(Untagged, None) if !scope.in_window => Nothing`. Update the doc
  comments (`LabelStep::Replace`, the function's rules). Add the two
  `ResyncState` fields with doc comments; `Default` gives `false`.

- [ ] **Step 4: Run** `cargo test -p domain` — expected: PASS. Then
  keep the workspace compiling, changing no behavior: at
  `application/src/sync/label_check.rs:277` pass
  `LabelScope::check(self.classify)`, and give the exhaustive `match`
  in `Run::step` an arm `LabelStep::Replace(_) => Ok(Step::Next)`
  (unreachable until Task 3 sets `sync`; Task 3 replaces it). Run
  `cargo test -p application` — expected: PASS.

- [ ] **Step 5: Commit** `feat(domain): add the label sync step`.

### Task 2: storage — the flags and the whole-index rows

**Files:**

- Create: `server/crates/adapters/sqlite/migrations/0018_label_sync.sql`
- Modify: `server/crates/ports/src/resync.rs` (`request` docs and
  signature, `start` and `done` docs)
- Modify: `server/crates/ports/src/mails.rs` (`LabelRow`, `label_rows`)
- Modify: `server/crates/adapters/sqlite/src/resync.rs` (`get`,
  `request`, `start`, `done`, tests)
- Modify: `server/crates/adapters/sqlite/src/mails.rs` (`label_rows`,
  tests), `src/schema_tests.rs:1191`
- Modify: `server/crates/application/src/testing.rs` (`InMemoryResync`,
  `InMemoryMails::label_rows`), callers of `request` and `label_rows`
- Modify: `server/crates/adapters/sqlite/README.md` (resync row section,
  around line 268)

**Interfaces:**

- Consumes: `ResyncState::{sync_labels, run_sync_labels}` (Task 1).
- Produces:
  - `ResyncRepository::request(&self, account: AccountId, at:
    DateTime<Utc>, classify: bool, sync_labels: bool)` — both flags
    kept once true.
  - `start(..) -> Result<bool, _>`: when it starts a run (`started_at IS
    NULL`) it moves `sync_labels` into `run_sync_labels` and resets
    `sync_labels`; a run in progress changes no flag. It returns the
    run's `run_sync_labels` (false without a row), and the pass takes
    it as its own flag.
  - `done` clears `run_sync_labels` and never touches `sync_labels`.
  - `LabelRow { .., pub received_at: DateTime<Utc> }`.
  - `MailRepository::label_rows(&self, account: AccountId, since:
    Option<DateTime<Utc>>, after: Option<MailId>, up_to: MailId, limit:
    usize)` — `None`: no `received_at` bound.

Migration:

```sql
ALTER TABLE resync ADD COLUMN sync_labels INTEGER NOT NULL DEFAULT 0
    CHECK (sync_labels IN (0, 1));
ALTER TABLE resync ADD COLUMN run_sync_labels INTEGER NOT NULL DEFAULT 0
    CHECK (run_sync_labels IN (0, 1));
```

- [ ] **Step 1: Write the failing sqlite tests** (in
  `adapters/sqlite/src/resync.rs` and `mails.rs` test modules, invented
  data):
  - `request_keeps_sync_labels_once_true`: `request(a, t0, false, true)`
    then `request(a, t1, false, false)` → `get(a).sync_labels == true`.
  - `start_moves_the_sync_request_into_the_run`: request with sync,
    `start(a, t1)` returns true → `run_sync_labels == true`,
    `sync_labels == false`.
  - `sync_request_during_a_run_waits_for_the_next`: `request(a, t0,
    false, false)`, `start(a, t1)`, `request(a, t2, false, true)`,
    `start(a, t3)` → `run_sync_labels == false`, `sync_labels == true`;
    `done(a, t1, None)` → `run_sync_labels == false`, `sync_labels ==
    true`; `start(a, t4)` returns true → `run_sync_labels == true`.
  - `plain_request_during_a_sync_run_does_not_sync_the_next`: sync
    request t0, `start(a, t1)`, plain request t2, `done(a, t1, None)`,
    `start(a, t3)` returns false.
  - `done_clears_the_run_flag`: request with sync at t0, `start(a, t1)`,
    `done(a, t1, None)` → both `false`.
  - `label_rows_without_since_reads_the_whole_index`: rows received
    3,650 days and 1 day before now, one in trash, one gone, one
    pending; `label_rows(a, None, …)` returns the two live rows in id
    order with their `received_at`; `label_rows(a, Some(now - 30 days),
    …)` returns the recent one only.

- [ ] **Step 2: Run** `cargo test -p sqlite` — expected: compile
  failure.

- [ ] **Step 3: Implement** the migration, port signatures and docs,
  SQL (`AND (?2 IS NULL OR received_at >= ?2)` or two statements, the
  builder's call; select `received_at`), `get` reading both columns,
  the in-memory fakes matching the same rules, and every caller
  (`control.rs:178` passes `false` for now; tests pass `false` /
  `Some(since)`). `ResyncState` literals that name every field
  (`adapters/sqlite/src/resync.rs` tests around lines 364, 382, 721,
  `application/src/testing.rs` around 1437, 1564, 1581) get the two new
  fields, `false` unless the test is about them.

- [ ] **Step 4: Run** `cargo test -p sqlite -p application` — expected:
  PASS.

- [ ] **Step 5: Commit** `feat(sqlite): store the label sync request and
  read the whole index`.

### Task 3: `application` — the sync walk

**Files:**

- Modify: `server/crates/application/src/sync/label_check.rs`
  (`LabelCounts`, `LabelCheck::execute`, `Run`, `walk`, `step`,
  `relabel`, `label`, end-of-pass log, tests)
- Modify: `server/crates/application/src/sync/account.rs`
  (`PassKind::Full`, `FullRun`, `label_check`)
- Modify: `server/crates/application/src/sync/resync_all.rs` (`kind`,
  `count`, tests)

`PassKind::Full { .. }` is built or matched in about ten places
(`grep -rn "PassKind::Full {" server/crates`): each gets
`sync_labels`, `false` in existing tests.

**Interfaces:**

- Consumes: Tasks 1 and 2.
- Produces:
  - `LabelCounts { .., pub relabeled: u64 }` — labels replaced because
    they disagreed with the stored category.
  - `LabelCheck::execute(&self, account, provider, classify: bool,
    sync: bool, after, stall, stop)`.
  - `PassKind::Full { .., sync_labels: bool }`, `FullRun { ..,
    sync_labels: bool }`.
  - `ResyncAll::kind`: `sync_labels = if started_at.is_some() {
    state.run_sync_labels } else { state.sync_labels }`.
  - Counter `relabeled` in `count()`, after `labeled`.

- [ ] **Step 1: Write the failing tests** in `label_check.rs`, with a
  helper `done_sync(f, classify) -> LabelCounts` (and `run_sync`) next
  to `done`/`run`, and `old()` = `t0() - TimeDelta::days(3_650)` used
  through `stored_at`:
  - `sync_replaces_an_old_disagreeing_label`: `stored_at(m1,
    tagged("news"), Some("work"), old())` → `set_tags == ["set_tag m1
    Some(\"news\")"]`, counts `{ relabeled: 1, .. }`, category
    unchanged, no audit.
  - `sync_labels_an_old_unlabelled_mail`: category `work`, no label,
    old → `labeled: 1`.
  - `sync_adopts_an_old_label`: no category, label `work`, old →
    `adopted: 1`, category `work`.
  - `sync_writes_in_dry_run`: `Mode::DryRun`, one replace and one
    missing label → both written, `simulated: 0`.
  - `check_still_simulates_in_dry_run`: existing `simulates_in_dry_run`
    stays as the non-sync pin (no change).
  - `sync_leaves_an_old_unclassified_mail`: no category, no label, old,
    `done_sync(f, true)` → no classifier call (classifier fake records
    none), counts all zero.
  - `sync_classifies_inside_the_window`: same mail at `received()`,
    `done_sync(f, true)` with a classifier answer → `classified: 1`.
  - `sync_cap_counts_both_kinds`: 300 replaces then 201 missing labels
    → `Continue`, `relabeled + labeled == 500`, `label_after` at the
    500th mail; a second `run_sync` after it writes the last one.
  - `sync_replace_failure_goes_on`: provider fails `set_tag` for m1
    (non-reconnect error), m2 replaced → `label_failed: 1, relabeled:
    1`.
  - `sync_replace_skips_a_row_changed_since_listing`: via
    `after_label_rows`, change m1's category to `work` → no write,
    counts zero.
  - `sync_dead_label`: both mails at `old()`, `done_sync(f, false)`:
    category `work` with label `old` (no live tag) → `labeled: 1`; no
    category with label `old` → nothing written, nothing else counted
    (inside the window it would count `unclassified`, hence `old()`).
  - In `resync_all.rs`: `kind_takes_the_run_flag_once_started`, state
    set with `f.resync.set(id, ResyncState { .. })`: `started_at:
    Some(t0)`, `requested_at: Some(t1)`, `run_sync_labels: false`,
    `sync_labels: true` → the pass kind has `sync_labels: false`; with
    `started_at: None` (due from the request) → `true`. And the job's
    `counters` include `relabeled`.

- [ ] **Step 2: Run** `cargo test -p application sync::` — expected:
  compile failure.

- [ ] **Step 3: Implement.**
  - `Run` keeps `sync`; `walk` computes `since` as today and asks
    `label_rows(account, (!self.sync).then_some(since), …)`; per row
    `LabelScope { classify: self.classify, sync: self.sync, in_window:
    row.received_at >= since }`.
  - `step`: `Replace(key)` goes through the `relabel` path.
  - `relabel` (shared by `Relabel` and `Replace`): origin
    `if self.sync { ActionOrigin::LabelSync } else {
    ActionOrigin::LabelCheck }`; cap counts any successful write; the
    success bumps `labeled` for `Relabel`, `relabeled` for `Replace`
    (pass which one to `label`, or let `label` return whether it wrote;
    the builder's call). The cap detection today compares
    `counts.labeled` before and after the write: it must see a
    `relabeled` write too. The label write after a classification is
    untouched.
  - Replace Task 1's placeholder arm `LabelStep::Replace(_) =>
    Ok(Step::Next)`.
  - The end-of-pass log adds `relabeled` and `sync`.
  - Update the doc comments of `LabelCheck`, `LabelCounts`,
    `PassKind::Full`.

- [ ] **Step 4: Run** `cargo test -p application` — expected: PASS.

- [ ] **Step 5: Commit** `feat(app): run the label sync in the resync's
  label check`.

### Task 4: request, API, contract and docs

**Files:**

- Modify: `server/crates/application/src/sync/control.rs`
  (`RequestResync::execute`, tests)
- Modify: `server/crates/http/src/sync.rs` (`ResyncRequest`, handler,
  endpoint doc)
- Test: `server/crates/http/tests/sync.rs` (next to
  `request_resync_with_confirm_prune_accepts`, harness
  `common::harness_with_accounts`, state through `h.resync`)
- Regenerate: `api/openapi.json`, `client/src/lib/api/schema.d.ts`
- Modify: `README.md` (resync section around lines 370 and 490: the
  option, dry-run, cap and resumption, the `relabeled` counter)

**Interfaces:**

- Consumes: `ResyncRepository::request(.., classify, sync_labels)`.
- Produces:
  - `pub struct ResyncOptions { pub confirm_prune: bool, pub
    sync_labels: bool }` (derive `Clone, Copy, Debug, Default`) in
    `control.rs`; `RequestResync::execute(&self, actor: &Actor,
    options: ResyncOptions) -> Result<JobId, RepositoryError>`.
  - `ResyncRequest { #[serde(default)] confirm_prune: bool,
    #[serde(default)] sync_labels: bool }`.

- [ ] **Step 1: Write the failing tests.**
  - `control.rs`: `request_with_sync_labels_stores_it` →
    `f.resync.state(id).sync_labels`; without it → `false`.
  - `http/tests/sync.rs`: body `{"sync_labels": true}` reaches the use
    case (the account's stored `sync_labels` true); no body and `{}` →
    false; `{"confirm_prune": true, "sync_labels": true}` → both the
    prune accepted and the flag stored; `{"sync_labels": "yes"}` → 422,
    as the `confirm_prune` case at line 149.

- [ ] **Step 2: Run** `cargo test -p application control` and `cargo
  test -p http-api --test sync` — expected: compile failure.

- [ ] **Step 3: Implement** `ResyncOptions`, the handler mapping, and
  the endpoint doc: add `relabeled` (labels replaced because they
  disagreed with the stored category) to the counter list, and a
  paragraph: `{"sync_labels": true}` makes the label check walk every
  stored mail outside trash and gone mails, the stored category
  replacing a disagreeing label, writes in dry-run too, at most 500
  labels per pass, resumed over passes; a request made during a run
  applies to the next run.

- [ ] **Step 4: Regenerate and check.** `mise run openapi`, then
  `cd client && npm ci && npm run generate`; then `mise run ci`. Expected: green;
  `git diff api/openapi.json` shows only the `sync_labels` property and
  the description.

- [ ] **Step 5: Update `README.md`** (option, dry-run, cap, resumption,
  counter), markdownlint rules.

- [ ] **Step 6: Commit** `feat(api): add the sync_labels option to the
  resync` (contract and docs in the same commit).
