# Label Check Outside the Account Lock Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An account's incremental passes run during its own resync's label check (#140).

**Architecture:** The full pass keeps the account lock up to its pass record (`finish`), then releases it and runs the label check with the provider it already opened. The check protects its provider writes against a concurrent incremental pass with a re-read of the row before each `set_tag` and an id ceiling read at the start of its walk.

**Tech Stack:** Rust workspace in `server/`, `async_lock`, sqlx/SQLite, tokio tests.

**Spec:** `docs/superpowers/specs/2026-12-11-label-check-outside-lock-design.md`

## Global Constraints

- No change to the API, `api/openapi.json`, the migrations, the domain, the label check's counters, caps or cursor semantics.
- `application` depends only on `domain` and `ports`; it spawns no task.
- Test data is invented (`example.test` addresses); no network.
- Every commit follows Conventional Commits, scope `app`, `sqlite` or none, with the session's attribution lines.
- Run `mise run ci` (after `npm ci` in `client/` once) before the last commit of each task; it must be green.

## Review Focus

- A label check held in a long classifier call while the user moves the mail in the box (Outlook/IMAP id change): the label lands on the new id. Pinned in Task 2 (`relabel_uses_the_current_provider_id`).
- A mail the concurrent sync sent to the trash between the page read and the label write: no label in the trash. Pinned in Task 2.
- A provider `Reconnect` during the check, after the pass was recorded: the account is still marked for reconnection and the job step is `Abandoned` as today. Pinned in Task 3.
- A stop raised while the check runs without the lock: the check is cut and stores its cursor (unchanged behavior). Pinned by the existing `Cut` tests; Task 3 keeps them passing.
- An account with no mail at all reaching the label check: `last_id` is `None`, the walk ends `Done`. Pinned in Task 2.

---

### Task 1: Repository reads for the ceiling and the re-read

**Files:**
- Modify: `server/crates/ports/src/mails.rs` (`label_rows` around line 244, new `LabelTarget` next to `LabelRow` line 114, two new trait methods)
- Modify: `server/crates/adapters/sqlite/src/mails.rs` (`label_rows` line 446, tests near line 1561)
- Modify: `server/crates/application/src/testing.rs` (in-memory `label_rows` line 2566, its test line 3743)
- Modify: every caller of `label_rows` (only `application/src/sync/label_check.rs` `walk`): pass `MailId::new(i64::MAX)` for now; Task 2 replaces it with the ceiling.

**Interfaces:**
- Produces:
  - `MailRepository::label_rows(&self, account: AccountId, since: DateTime<Utc>, after: Option<MailId>, up_to: MailId, limit: usize) -> Result<Vec<LabelRow>, RepositoryError>`: rows with `id <= up_to` in addition to today's filters.
  - `MailRepository::last_id(&self, account: AccountId) -> Result<Option<MailId>, RepositoryError>`: the largest id of the account's rows, any state; `None` when it has none.
  - `MailRepository::label_target(&self, id: MailId) -> Result<Option<LabelTarget>, RepositoryError>`; `None` when the row no longer exists.
  - `pub struct LabelTarget { pub provider_id: ProviderMailId, pub location: Location, pub category: Option<Category>, pub gone: bool, pub pending: bool }` (`Clone, Debug, PartialEq, Eq`), exported from `ports` like `LabelRow`. `gone` = `gone_since IS NOT NULL`; `pending` = `action_status = 'pending'`.

- [ ] **Step 1: Write the failing SQLite tests** in `adapters/sqlite/src/mails.rs`, beside `label_rows_filters`:
  - `label_rows_stops_at_up_to`: three rows ids a < b < c in the window; `label_rows(account, since, None, b, 10)` returns `[a, b]`.
  - `last_id_is_the_largest_id_of_the_account`: empty account → `None`; two rows in the account and a later one in another account → the account's larger id.
  - `label_target_reads_the_current_row`: a row moved (`reconcile` to a new `provider_id` and `Location::Trash`), then `label_target` returns the new `provider_id`, `Location::Trash`, its category, `gone: false`, `pending: false`; after `mark_gone` → `gone: true`; a row inserted pending → `pending: true`; a missing id → `None`.
- [ ] **Step 2: Run them, expect compile failure** — `cargo test -p sqlite label_` (from `server/`): FAIL, methods missing.
- [ ] **Step 3: Implement the port, SQLite and in-memory versions.** SQLite: `AND id <= ?` in `label_rows`; `SELECT MAX(id) FROM mails WHERE account_id = ?`; `label_target` reads `provider_id, location, folder_path, category, gone_since IS NOT NULL, action_status IS 'pending'` by id on `self.read()`. The in-memory fake mirrors them (`current[id]` for the live fields, as its `label_rows` does), with the same `fail_next` handling. Doc comments on the three trait methods say who uses them (the label check's ceiling and re-read). Update the in-memory `label_rows_skips_…` test call and the `adapters/sqlite/README.md` method list if it lists `label_rows`.
- [ ] **Step 4: Run** `cargo test -p sqlite label_ && cargo test -p application label_rows` — PASS, then `mise run ci` — green.
- [ ] **Step 5: Commit** `feat(sqlite): read a label check's ceiling and its row before a label write` (body: Refs #140).

### Task 2: The label check's ceiling and re-read (opus: concurrency)

**Files:**
- Modify: `server/crates/application/src/sync/label_check.rs` (`Run` construction around line 270-310, `walk` line 338, `relabel` line 425, `label` line 446, `classify` line 459-575, tests from line 576)

**Interfaces:**
- Consumes: Task 1's `label_rows(.., up_to, ..)`, `last_id`, `label_target`, `LabelTarget`.
- Produces: no new public item; `LabelCheck::execute` keeps its signature.

- [ ] **Step 1: Write the failing tests** in the `label_check.rs` test module, with the existing `Fixture` (`fixture`, `mail`, `set_tags`) and a provider hook to act between the page read and the write:
  - `relabel_uses_the_current_provider_id`: a row needing `Relabel` whose `provider_id` changes (through `mails.reconcile`) after `label_rows` was read (do it from the `tagged` hook, or by a fake hook on `set_tag`'s first call that is not taken) → `set_tags(&f) == ["set_tag <new id> Some(\"work\")"]`, `labeled == 1`.
  - `no_label_on_a_row_moved_to_the_trash_since`, `…_gone_since`, `…_deleted_since`, `…_pending_since`, `…_recategorized_since`: each → `set_tags(&f)` empty, `labeled == 0`, `label_failed == 0`; with `RELABEL_PER_PASS` rows after it still relabelled (cap untouched) in one of them.
  - `classified_mail_moved_to_the_trash_meanwhile_is_counted_but_not_labelled`: the row goes to the trash during the classifier call → `classified == 1`, no `set_tag`.
  - `rows_inserted_after_the_ceiling_wait_for_the_next_pass`: a row inserted from inside `tagged` (after the ceiling is read) is not walked (no `set_tag`, not counted); a second `execute` from the stored cursor walks it and finds its label (`Nothing`).
  - `account_without_mail_ends_done`: no rows → `LabelOutcome::Done`, no `label_rows` call (the `tagged` listing is still taken, as today).
- [ ] **Step 2: Run** `cargo test -p application label_check` — the new tests FAIL.
- [ ] **Step 3: Implement.**
  - In `Run` construction, before `provider.tagged`: `ceiling = deps.mails.last_id(account.id)`; `None` → the walk returns `Done` without reading rows (store it on `Run` as `up_to: Option<MailId>`). `walk` passes `up_to` to `label_rows`.
  - `label` becomes `label(&mut self, row: MailId, key: &TagKey) -> Result<Step, RepositoryError>`: `label_target(row)`; skip (return `Step::Next`, count nothing) when `None`, `gone`, `pending`, `location == Location::Trash`, or `category != Some(Category::Tag(key.clone()))`; otherwise `set_tag(&target.provider_id, Some(key))` with today's error mapping. `relabel` and `classify` call it with `row.id`; `relabel`'s cap accounting stays as is (only a written label counts).
  - Doc comment of `LabelCheck` and `label`: the check runs beside the account's incremental passes; why the ceiling and the re-read.
- [ ] **Step 4: Run** `cargo test -p application label_check resync` — PASS, then `mise run ci` — green.
- [ ] **Step 5: Commit** `fix(app): re-read a mail before the label check writes its label` (body explains ceiling and re-read; Refs #140).

### Task 3: Release the account lock before the label check (opus: lock and concurrency)

**Files:**
- Modify: `server/crates/application/src/sync/account.rs` (`execute` line 387, `run` line 429-555, `label_check` line 607, `finish` line 1009, tests)
- Modify: `server/crates/application/src/sync/resync_all.rs` (per-account future line 71-100, tests near line 1811)
- Modify: `server/crates/application/src/sync/runtime.rs` (doc of the lock map and `AccountGuard`)
- Modify: `README.md` (Sync section, the sentence saying the account gets no incremental pass during its full pass)
- Modify: `docs/superpowers/specs/2026-12-11-resync-outside-cycle-design.md` (Decisions, "The whole full pass moves" and "One lock per account": a line pointing to the new spec)
- Modify: `docs/superpowers/specs/2026-12-10-full-resync-design.md` (Full pass step 4: one line on the ceiling and the re-read, pointing to the new spec)

**Interfaces:**
- Consumes: `AccountGuard` (`runtime.rs:51`), Task 2's label check.
- Produces: `SyncAccount::execute_holding(&self, account: &Account, kind: PassKind, progress: Option<&Progress>, stop: &dyn StopSignal, held: AccountGuard) -> Result<PassReport, RepositoryError>`: as `execute`, and drops `held` once the pass is recorded, before the label check. `execute` keeps its signature (no guard to release).

- [ ] **Step 1: Write the failing tests.**
  - In `resync_all.rs` tests, `incremental_pass_runs_during_the_label_check`: a requested resync in `LabelCheck` phase with one unclassified mail whose classifier call is held (a gated classifier, as the stall tests' fixtures allow, or a `HookedProvider` gate on `fetch`); while `ResyncAll::execute` is pending on it, `f.deps.sync.try_account(f.id())` is `Some`, and `SyncAll::execute` runs the account's incremental pass (a new mail added to the fake provider is stored). Release the gate: the round ends, the run is `done`.
  - `pass_is_recorded_before_the_label_check`: from inside the held classifier call, the account's `last_sync_at` (`accounts.get`) is already set by this pass.
  - `incremental_pass_leaves_the_label_check_state_alone`: during the held check, the incremental pass runs; afterwards `label_after`, `label_stalled_since` and `label_abandoned` equal what the check alone stores (compare with the same scenario without the incremental pass).
  - `reconnect_during_the_label_check_marks_the_account`: `set_tag` (or `fetch`) answers `Reconnect` during the check → the account is marked for reconnection, the cursor is stored, the pass report's resync status is `Abandoned`, and `record_sync` was called once (the pass record before the check).
  - `unavailable_during_the_label_check_sets_retry_at`: `Unavailable { retry_at }` → `sync.retry_at` holds it, status `Pending`, `record_sync` once.
  - In `account.rs` tests: the existing `pass_holds_its_account_lock_to_its_end` (in `all.rs`) and the inventory isolation tests stay green; add `full_pass_holds_the_lock_through_its_inventory` if no existing test asserts `try_account` is `None` from inside `inventory` during a `ResyncAll` round.
- [ ] **Step 2: Run** `cargo test -p application resync_all` — the new tests FAIL (the lock is held, `record_sync` comes after the check).
- [ ] **Step 3: Implement.**
  - `run` stops before the label check and hands back the open provider (e.g. `Option<Box<dyn MailProvider>>` or a private struct) plus whether the check is due (phase `LabelCheck`, no end, not cut, no backlog). The lock mirror runs before the check, as the spec's order says.
  - `finish` takes `&Pass` (or the pieces it reads) so the pass survives it; it is called before the check, unchanged otherwise.
  - A private `pass(.., held: Option<AccountGuard>)` does: `run`, `finish`, `drop(held)`, then the label check when due; on an `Ended` outcome, `ended_by(id, error)` then, for `End::Reconnect(code)`, `MarkForReconnect::execute(id, code)`; `pass.end` is set so `Pass::resync` gives today's status. `Pass::resync` is computed after the check. `execute` calls it with `None`, `execute_holding` with `Some(held)`.
  - `ResyncAll`: `let held = deps.sync.account(account.id).await;` then `sync.execute_holding(account, kind, None, stop, held)`; the `Skipped`/`Failed` early returns drop it as today.
  - Doc comments: `execute`/`execute_holding` (the order, what the lock covers), `ResyncAll`, `SyncRuntime`'s lock map ("held for an incremental pass, and for a full pass up to its pass record"), `AccountGuard`.
  - README and the two specs as listed in Files.
- [ ] **Step 4: Run** `cargo test -p application && cargo test -p app` — PASS, then `mise run ci` — green.
- [ ] **Step 5: Commit** `fix(app): release the account lock before a resync's label check` (body: why, the order, `Closes: #140`).

## After the tasks (main session)

- Comment on #28: the IMAP adapter must accept two sessions per account (spec "Constraints").
- End-of-branch agents, then the PR with `Closes #140`.
