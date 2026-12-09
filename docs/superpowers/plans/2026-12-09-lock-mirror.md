# Lock Mirror Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** At the end of every account pass, mirror the lock between the
mailbox and `mails.locked` with Mailbot's `locked_remote` rule.

**Architecture:** A pure `lock_step` in `domain` decides per mail; a
`MirrorLocks` step in `application/src/sync/` runs inside
`SyncAccount::execute` after the folder loop, reads `locked_ids()` (now
with a completeness flag) and the candidate rows, and writes through a
compare-and-set `MailRepository::mirror_lock`. New audit actions
`locked` / `unlocked` (migration `0011`) and a `locks_failed` sync code.

**Tech Stack:** Rust workspace (`server/`), sqlx/SQLite, axum + utoipa,
wiremock for Gmail tests, tokio tests with the in-memory fakes of
`application/src/testing.rs`.

**Spec:** `docs/superpowers/specs/2026-12-09-lock-mirror-design.md`

## Global Constraints

- Branch `feat/lock-mirror`; Conventional Commits, scopes `domain`,
  `sqlite`, `http`, `api`, `gmail`, `app`; footer `Refs: #112`.
- `domain` stays free of I/O; `application` depends only on `domain`
  and `ports`.
- Test data invented (`example.test` addresses, ids like `m1`).
- No real network: Gmail through wiremock, the rest through fakes.
- Log codes only, never a mail id or an address: `lock_listing_failed`,
  `lock_listing_cut`, `lock_push_failed`.
- Codes verbatim: audit actions `locked`, `unlocked`; sync code
  `locks_failed`; migration file `0011_locks.sql`.
- Code priority in `finish`: `provider_unavailable` (end) >
  `mails_failed` > `locks_failed` > `classifier_paused`.
- A change to the API regenerates `api/openapi.json` (and the client's
  generated code) in the same commit.
- `mise run ci` green at the end of every task.

## Review Focus

1. A mail locked in the box but unknown to the database (not indexed
   yet) → nothing written, no provider call. Test in Task 5.
2. A mail stored in this very pass with `locked = locked_remote = box`
   → no write, no entry. Test in Task 5.
3. `locked_ids()` returning the same id twice → the row is handled
   once. Test in Task 5 (fake returns a duplicate).
4. A locked row in `trash` while the box lists it → ignored. Test in
   Task 4 (sqlite) and Task 5.
5. The lock label deleted in Gmail (`locked_ids` empty, complete)
   while rows have `locked = locked_remote = true` → unlocked from the
   box, `unlocked` entries. Test in Task 5.

---

### Task 1: `lock_step` and `Actor::mailbox` in `domain`

**Files:**
- Create: `server/crates/domain/src/lock.rs`
- Modify: `server/crates/domain/src/lib.rs` (module + re-exports),
  `server/crates/domain/src/audit.rs` (constructor near `:124-160`)

**Interfaces:**
- Produces: `pub enum LockStep { Nothing, Refresh(bool),
  TakeFromBox(bool), PushToBox(bool) }` (`Clone, Copy, Debug,
  PartialEq, Eq`); `pub fn lock_step(in_box: Option<bool>, ours: bool,
  last: bool) -> LockStep`; `Actor::mailbox(account: AccountId, email:
  &EmailAddress) -> Actor` (kind `Mailbox`, id `account.get()` as
  string, label the address, no detail).

- [ ] **Step 1: Write the failing tests** in `lock.rs` (`#[cfg(test)]`):
  `lock_step_table` iterating every combination:
  `(None, *, *) → Nothing`; `(Some(true), true, true) → Nothing`;
  `(Some(false), false, false) → Nothing`;
  `(Some(true), true, false) → Refresh(true)`;
  `(Some(false), false, true) → Refresh(false)`;
  `(Some(true), false, false) → TakeFromBox(true)`;
  `(Some(false), true, true) → TakeFromBox(false)`;
  `(Some(false), true, false) → PushToBox(true)`;
  `(Some(true), false, true) → PushToBox(false)`.
  In `audit.rs` tests: `mailbox_actor_carries_account_and_address`
  (`kind == ActorKind::Mailbox`, `id == Some("7")`, `label ==
  Some("someone@example.test")`, `detail == None`).
- [ ] **Step 2:** `cargo test -p domain lock` → FAIL (not defined).
- [ ] **Step 3: Implement** `lock_step` (table of the spec, doc comment
  quoting the rule and that `None` is "absent from a cut listing") and
  `Actor::mailbox`.
- [ ] **Step 4:** `cargo test -p domain` → PASS.
- [ ] **Step 5: Commit** `feat(domain): add the lock mirror rule and the mailbox actor`.

### Task 2: audit codes `locked` / `unlocked` and sync code `locks_failed`

**Files:**
- Modify: `server/crates/domain/src/audit.rs:73-90` (`AuditAction`),
  `server/crates/domain/src/sync.rs:31-38` and its test at `:110`
  (`SyncError`)
- Create: `server/crates/adapters/sqlite/migrations/0011_locks.sql`
- Modify: `server/crates/adapters/sqlite/src/schema_tests.rs`,
  `server/crates/http/src/audit.rs` (`AuditActionDto` and both `From`
  impls, `:120-160`), `server/crates/http/src/accounts.rs:78-92`
  (`last_error` doc), `api/openapi.json`, client generated code

**Interfaces:**
- Produces: `AuditAction::Locked` (`"locked"`),
  `AuditAction::Unlocked` (`"unlocked"`), `SyncError::LocksFailed`
  (`"locks_failed"`), `AuditActionDto::Locked`, `Unlocked`.

- [ ] **Step 1: Write the failing tests:** domain code tests list the
  two new actions and `locks_failed`; `schema_tests.rs`
  `audit_accepts_lock_codes` (insert `actor 'mailbox'`, `resource
  'mail'`, actions `locked`, `unlocked` OK; `teleported` refused) and
  `migration_0011_keeps_audit_rows` (database at version 10, one row
  per existing resource, migrate, same rows) following
  `migration_0009_keeps_audit_rows`; HTTP DTO round trip of both
  actions.
- [ ] **Step 2:** `cargo test -p domain -p sqlite -p http` → FAIL.
- [ ] **Step 3: Implement.** Migration copies `0009_process_mail.sql:24-63`
  (create `audit_new`, copy all columns including `actor_detail`, drop,
  rename, the four indexes) with `action` list + `'locked', 'unlocked'`.
  `last_error` doc adds `locks_failed` (locks could not be read or
  written). README `### Audit log` action list (`README.md:520`) gains
  `locked`, `unlocked`.
- [ ] **Step 4:** regenerate `api/openapi.json` and the client's
  generated types (`client/src/lib/api/schema.d.ts`, `AuditActionDto`
  gains the two values) as the `contract-checker` agent does; `mise run
  ci` → PASS.
- [ ] **Step 5: Commit** `feat(api): add the lock audit actions and the locks_failed code`.

### Task 3: `locked_ids` reports completeness

**Files:**
- Modify: `server/crates/ports/src/mail_provider.rs:217-223` (+ new
  type near `Listing`, `:68-73`), `server/crates/adapters/gmail/src/provider.rs:204-219,359,370-380`,
  `server/crates/adapters/gmail/tests/read.rs:698-729,835-881`,
  `server/crates/adapters/gmail/README.md:90`,
  `server/crates/application/src/testing.rs:1202,1580-1589` (+ state
  field), `server/crates/application/src/sync/account.rs:791`,
  `server/crates/app/src/sync.rs:322`

**Interfaces:**
- Produces: `pub struct LockedIds { pub ids: Vec<ProviderMailId>, pub
  complete: bool }` (`Clone, Debug, PartialEq, Eq`, no `Default`: an
  empty default would read as a cut listing) in `ports`; `async fn locked_ids(&self) -> Result<LockedIds,
  MailProviderError>`; `FakeMailProvider::cut_locked_ids(&self)` (next
  `locked_ids` answers `complete: false`, ids as stored) and
  `FakeMailProvider::duplicate_locked_ids(&self)` (each id returned
  twice — Review Focus 3); `FakeMailProvider::set_box_lock(&self, id:
  &str, locked: bool)` (changes `meta.locked` of the stored mail
  without recording a call, to simulate a webmail change).
  `CountingProvider` (`app/src/sync.rs:322`) answers `LockedIds { ids:
  vec![], complete: true }`.

- [ ] **Step 1: Update the tests:** `locked_ids_cut_at_the_cap_is_logged`
  asserts `locked.ids.len() == 100_000 && !locked.complete`;
  `locked_ids_complete_logs_nothing` asserts `complete`;
  `locked_ids_without_lock_label_is_empty` asserts `ids` empty and
  `complete`; `locked_ids_lists_the_lock_label` asserts on `.ids`; fake
  self-test at `testing.rs:1202` asserts the `LockedIds`, the cut flag
  and `set_box_lock` (no call recorded).
- [ ] **Step 2:** `cargo test -p gmail -p application` → FAIL (type).
- [ ] **Step 3: Implement.** `ids_of_label` returns `(Vec<String>,
  bool)`, keeping the warning; `tagged` ignores the flag (#111);
  `locked_ids` builds `LockedIds`. Port doc: a cut listing is
  `complete: false`, and a caller must not treat an absent id as
  unlocked.
- [ ] **Step 4:** `mise run ci:server` → PASS.
- [ ] **Step 5: Commit** `feat(gmail): say when the locked ids listing is cut`.

### Task 4: `MailRepository::lock_states` and `mirror_lock`

**Files:**
- Modify: `server/crates/ports/src/mails.rs` (types near `:65-98`,
  trait `:100-136`), `server/crates/adapters/sqlite/src/mails.rs`
  (impl + tests), `server/crates/application/src/testing.rs`
  (`InMemoryMails`, `MailsState` `:1687`)

**Interfaces:**
- Produces:
  - `pub struct LockState { pub id: MailId, pub provider_id:
    ProviderMailId, pub subject: String, pub locked: bool, pub
    locked_remote: bool }`
  - `async fn lock_states(&self, account: AccountId, box_ids:
    &[ProviderMailId]) -> Result<Vec<LockState>, RepositoryError>`:
    rows of `account`, `location != 'trash'`, where `locked = 1 OR
    locked_remote = 1 OR provider_id IN box_ids` (box ids in chunks of
    `KNOWN_CHUNK` = 500, rows deduplicated by id).
  - `async fn mirror_lock(&self, id: MailId, expected: (bool, bool),
    locked: bool, locked_remote: bool, audit: Option<AuditEntry>) ->
    Result<bool, RepositoryError>`: one transaction; `UPDATE mails SET
    locked = ?, locked_remote = ? WHERE id = ? AND locked = ? AND
    locked_remote = ?`; the entry inserted (with `resource_id` as
    given) only when one row changed; returns whether it did.
  - `InMemoryMails::set_lock(&self, id: MailId, locked: bool,
    locked_remote: bool)` and `InMemoryMails::lock(&self, id: MailId)
    -> (bool, bool)`; inserted rows start at `(meta.locked, meta.locked)`
    (`MailMeta` has no `locked_remote`; the sqlite insert binds
    `meta.locked` twice, `mails.rs:182-183`); location is the recorded one
    when `record_action` changed it.
  - `InMemoryMails::change_lock_after_read(&self, id: MailId, locked:
    bool, locked_remote: bool)`: applied right after the next
    `lock_states` returns, to simulate a user lock (#41) racing the
    mirror.

- [ ] **Step 1: Write the failing sqlite tests:**
  `lock_states_spans_more_than_one_chunk` (600 box ids, row 550
  returned); `lock_states_skips_trash` (locked row in trash, listed in
  box → absent); `lock_states_skips_rows_with_nothing_to_do` (unlocked,
  `locked_remote` 0, not in box → absent);
  `lock_states_other_account_ignored`;
  `mirror_lock_writes_and_audits` (returns `true`, columns set, one
  `audit` row with action `locked`, actor `mailbox`);
  `mirror_lock_stale_expected_writes_nothing` (returns `false`,
  columns unchanged, no audit row).
- [ ] **Step 2:** `cargo test -p sqlite mails` → FAIL.
- [ ] **Step 3: Implement** the port types, the sqlite impl (reads on
  `self.read()`, write in `self.write().begin()` with `insert_entry`)
  and the `InMemoryMails` impl (same compare-and-set semantics;
  entries pushed to its `audit` list).
- [ ] **Step 4:** `mise run ci:server` → PASS.
- [ ] **Step 5: Commit** `feat(sqlite): read and mirror mail locks`.

### Task 5: `MirrorLocks` in the account pass

**Files:**
- Create: `server/crates/application/src/sync/locks.rs`
- Modify: `server/crates/application/src/sync/mod.rs` (`pub mod
  locks;`), `server/crates/application/src/sync/account.rs`
  (`PassReport` `:30-42`, `execute` `:197-251`, `finish` `:509-550`,
  tests from `:576`), `server/crates/application/src/sync/all.rs:92-103`
  (`total.locks_failed |= report.locks_failed`)

**Interfaces:**
- Consumes: `lock_step`, `LockStep`, `Actor::mailbox` (Task 1);
  `AuditAction::Locked/Unlocked`, `SyncError::LocksFailed` (Task 2);
  `LockedIds`, `FakeMailProvider::cut_locked_ids`,
  `duplicate_locked_ids` (Task 3); `lock_states`, `mirror_lock`,
  `InMemoryMails::set_lock`, `lock` (Task 4); `EffectiveMode`,
  `ActionOrigin::LockMirror`.
- Produces: `PassReport.locks_failed: bool`;
  `pub(crate) struct MirrorLocks(Deps)` with `async fn execute(&self,
  account: &Account, provider: &dyn MailProvider) ->
  Result<LockOutcome, RepositoryError>` where `pub(crate) enum
  LockOutcome { Done { failed: bool }, Ended(MailProviderError) }`;
  `SyncAccount` maps `Ended` through `ended_by` and `failed` into
  `pass.report.locks_failed`.

Behavior (spec "`application`: `MirrorLocks`"): mode via
`EffectiveMode`, `push = mode.applies(ActionOrigin::LockMirror)`;
`locked_ids` `Reconnect`/`Unavailable` → `Ended`, other error → warn
`lock_listing_failed`, `Done { failed: true }`; cut → warn
`lock_listing_cut`; ids into a `HashSet`; per row `in_box =
contains ? Some(true) : complete ? Some(false) : None`; `Refresh` /
`TakeFromBox` / `PushToBox` as in the spec; entry
`AuditEntry::new(now, &Actor::mailbox(account.id, &account.email),
Resource::Mail, Locked|Unlocked).resource_id(id).resource_label(subject)
.account_id(account.id).changes(Changes::diff([("locked",
Bool(ours), Bool(b))]))`; `set_locked` `Reconnect`/`Unavailable` →
`Ended` (stop), other → warn `lock_push_failed`, failed, next row; one
info log with `to_db`, `to_box`, `simulated` when non-zero. Called in
`execute` after the folder loop only when `pass.end.is_none() &&
!pass.cut`.

- [ ] **Step 1: Write the failing tests** in `account.rs` tests (the
  `fixture()` already builds `SyncAccount` with `FakeMailProvider` and
  `InMemoryMails`; store rows with `f.add(..)` + a pass, then
  `set_lock`, then a second pass):
  - `box_lock_is_taken_with_a_mailbox_entry`: `m1` stored unlocked by
    a first pass, then `set_box_lock("m1", true)` → `lock(id) ==
    (true, true)`; one entry `Locked`, actor kind `Mailbox`, label the
    account address; no `set_locked` call.
  - `box_unlock_is_taken_with_an_unlocked_entry`.
  - `stale_locked_remote_is_refreshed_without_entry`: row `(true,
    false)`, box locked → `(true, true)`, no entry, no `set_locked`.
  - `server_lock_is_pushed_to_the_box`: row `(true, false)`, box
    unlocked → call `set_locked m1 true`, row `(true, true)`, no entry;
    and `server_unlock_is_pushed_to_the_box`.
  - `dry_run_skips_the_push_then_active_pushes_it`:
    `settings.store_mode(Mode::DryRun)` on the fixture's
    `InMemorySettings` (expose it on `Fixture` if needed) → no
    `set_locked`, row `(true, false)`; `store_mode(Mode::Active)`, pass
    → pushed.
  - `dry_run_still_takes_the_box_change`.
  - `cut_listing_never_unlocks`: row `(true, true)` absent from a cut
    listing → unchanged, no call; another row listed is handled.
  - `locked_ids_failure_records_locks_failed`: `fail_on("locked_ids",
    Failed)` → rows unchanged, `last_error == "locks_failed"`.
  - `locked_ids_unavailable_ends_the_pass` (`provider_unavailable`) and
    `locked_ids_reconnect_marks_the_account`.
  - `push_failure_continues_with_the_next_mail`: `fail_on("set_locked
    m1", Failed)` → `m2` pushed, `m1` stays `(true, false)`,
    `locks_failed`.
  - `lost_compare_and_set_writes_nothing`: row `(false, false)`, box
    locked, `change_lock_after_read(id, true, false)` → row stays
    `(true, false)`, no entry (the push happens on the next pass).
  - `trash_row_is_ignored`, `unknown_box_id_is_ignored` (Focus 1),
    `mail_stored_this_pass_needs_no_write` (Focus 2),
    `duplicate_box_ids_handled_once` (Focus 3),
    `deleted_lock_label_unlocks_from_the_box` (Focus 5).
  - `ended_or_cut_pass_skips_the_mirror`: stop raised / list
    `Unavailable` → no `locked_ids` call.
  - `mails_failed_wins_over_locks_failed` and
    `locks_failed_wins_over_classifier_paused`.
- [ ] **Step 2:** `cargo test -p application sync::account` → FAIL.
- [ ] **Step 3: Implement** `locks.rs`, the call in `execute`, the
  `finish` arm `None if pass.report.locks_failed =>
  Some(SyncError::LocksFailed)` between `MailsFailed` and
  `ClassifierPaused`.
- [ ] **Step 4:** `mise run ci:server` → PASS.
- [ ] **Step 5: Commit** `feat(app): mirror the lock between the mailbox and the server`.

### Task 6: Documentation and full check

**Files:**
- Modify: `README.md` (`### Sync`, `:242-288`)

- [ ] **Step 1:** In `### Sync`, a paragraph: every pass ends with the
  lock mirror; the side that changed since the last agreement wins; a
  box change is logged by the `mailbox` actor (`locked`, `unlocked`);
  dry-run reads the box but does not write locks to it; a cut Gmail
  listing (over 100,000 locked mails) never unlocks. Add
  `locks_failed` to the `last_error` list (`:267-268`).
- [ ] **Step 2:** `npm ci` in `client/` if needed, then `mise run ci`
  → PASS.
- [ ] **Step 3: Commit** `docs: document the lock mirror`.
