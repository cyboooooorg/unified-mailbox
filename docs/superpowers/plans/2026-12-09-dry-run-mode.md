# Dry-run Mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the dry-run/active mode a stored setting the client
switches at runtime (with a server-side confirmation to go active), and
list in `domain` which action origins apply in dry-run.

**Architecture:** The mode lives under the key `mode` of the `settings`
table; `DRY_RUN` is only the default (`Deps.default_mode`). Use cases
read it through an `EffectiveMode` use case at each run, like
`EffectiveLanguage`. `SetMode` enforces the confirmation, the adapter
decides the audit entry, `Event::SettingsChanged` goes out on SSE.

**Tech Stack:** Rust (axum, utoipa, sqlx/SQLite, async-trait), Svelte
client (generated types, paraglide messages).

**Spec:** `docs/superpowers/specs/2026-12-08-dry-run-design.md`

## Global Constraints

- Branch `feat/dry-run-mode` (from `main`, spec already committed).
- `domain` gets no I/O dependency; `application` depends only on
  `domain` and `ports`; HTTP DTOs are converted in `http`.
- Mode codes: `dry_run`, `active`. Setting key and audit `resource_id`:
  `mode`. Audit: `Resource::Setting`, `AuditAction::Updated`, changes
  `{"mode": [before, after]}`.
- Error code `confirmation_required`, HTTP `409`.
- No client screen; the client changes only through generated types and
  `client/src/lib/api/errors.ts` plus `client/messages/{en,fr}.json`.
- Test data invented; no network in tests.
- Commits: Conventional Commits, scopes from CLAUDE.md, ending with the
  `Co-Authored-By` and `Claude-Session` lines of the session.
- Every task ends with `mise run ci:server` green (Task 5 also
  `mise run ci:client`, after `npm ci` in `client/`).

## Review Focus

1. **The first explicit choice equal to the default is stored**:
   `DRY_RUN=true`, nothing stored, `PUT dry_run` → row written, no
   audit entry, no event; a later default of `Active` no longer changes
   the effective mode. (Task 2 sqlite + fake tests, Task 3 `SetMode`.)
2. **Already active, `PUT active` without `confirm`** → `409`, nothing
   written. (Task 3, Task 5.)
3. **Unreadable stored mode**: `mode()` errors, `ProcessMail` stores
   nothing and calls neither the classifier nor the provider, and a
   `PUT` overwrites it with an audit entry whose before is the raw
   text, even when the request equals the default. (Tasks 2, 4.)
4. **Mode switched between two mails without rebuilding the use
   case**: the first `simulated`, the second applied. (Task 4.)
5. **`confirm` omitted from the JSON body** is the same as `false`
   (serde default), not a `422`. (Task 5.)

---

### Task 1: `ActionOrigin` and `Mode::applies` (`domain`)

**Files:**
- Modify: `server/crates/domain/src/processing.rs` (`Mode` at 10-25;
  tests in the same file). `lib.rs` already has `pub use
  processing::*`: nothing to add there.
- Modify: `server/crates/application/src/mails/process_mail.rs:211`
  (caller of the removed method)

**Interfaces:**
- Produces: `domain::ActionOrigin` (`coded_enum!`, variants and codes
  below), `ActionOrigin::applies_in_dry_run(self) -> bool`,
  `Mode::applies(self, origin: ActionOrigin) -> bool`.
  `Mode::applies_automatic_actions` is removed.

Variants (code = snake_case of the name): `ClaudeDecision`,
`LockMirror`, `LabelCheck`, `Reclassify` (skipped in dry-run); `Rule`,
`SpamPurge`, `Mute`, `Rescue`, `TrustSender`, `ConfirmSpam`,
`ClearPhishing`, `LabelSync`, `LockPush`, `CategoryChange` (applied in
dry-run). Doc comment on each variant: what it is and the Mailbot site
from the spec's table.

- [ ] **Step 1: Write the failing tests** in `processing.rs`'s test
  module:

```rust
#[test]
fn dry_run_skips_the_automatic_origins() {
    for origin in [
        ActionOrigin::ClaudeDecision,
        ActionOrigin::LockMirror,
        ActionOrigin::LabelCheck,
        ActionOrigin::Reclassify,
    ] {
        assert!(!origin.applies_in_dry_run(), "{origin:?}");
        assert!(!Mode::DryRun.applies(origin), "{origin:?}");
    }
}

#[test]
fn dry_run_applies_the_user_and_rule_origins() {
    for origin in [
        ActionOrigin::Rule,
        ActionOrigin::SpamPurge,
        ActionOrigin::Mute,
        ActionOrigin::Rescue,
        ActionOrigin::TrustSender,
        ActionOrigin::ConfirmSpam,
        ActionOrigin::ClearPhishing,
        ActionOrigin::LabelSync,
        ActionOrigin::LockPush,
        ActionOrigin::CategoryChange,
    ] {
        assert!(origin.applies_in_dry_run(), "{origin:?}");
        assert!(Mode::DryRun.applies(origin), "{origin:?}");
    }
}

#[test]
fn active_applies_every_origin() {
    for origin in [
        ActionOrigin::ClaudeDecision,
        ActionOrigin::LockMirror,
        ActionOrigin::LabelCheck,
        ActionOrigin::Reclassify,
        ActionOrigin::Rule,
        ActionOrigin::SpamPurge,
        ActionOrigin::Mute,
        ActionOrigin::Rescue,
        ActionOrigin::TrustSender,
        ActionOrigin::ConfirmSpam,
        ActionOrigin::ClearPhishing,
        ActionOrigin::LabelSync,
        ActionOrigin::LockPush,
        ActionOrigin::CategoryChange,
    ] {
        assert!(Mode::Active.applies(origin), "{origin:?}");
    }
}

#[test]
fn origin_codes_round_trip() {
    assert_eq!(ActionOrigin::ClaudeDecision.code(), "claude_decision");
    assert_eq!(ActionOrigin::CategoryChange.code(), "category_change");
    assert_eq!(ActionOrigin::from_code("lock_push"), Some(ActionOrigin::LockPush));
}
```

  Delete `only_active_applies_automatic_actions` (`processing.rs:
  199-203`); keep `codes_round_trip` and the `Mode::from_code("live")`
  check, which test `Mode`'s codes.

- [ ] **Step 2: Run** `cd server && cargo test -p domain processing`.
  Expected: FAIL (`ActionOrigin` not found).

- [ ] **Step 3: Implement** `ActionOrigin`, `applies_in_dry_run` (an
  exhaustive `match`, **no `_` arm**), and `Mode::applies`. Replace
  `deps.mode.applies_automatic_actions()` at `process_mail.rs:211`
  with `deps.mode.applies(ActionOrigin::ClaudeDecision)`.

- [ ] **Step 4: Run** `mise run ci:server`. Expected: PASS.

- [ ] **Step 5: Commit** `feat(domain): list the action origins and
  which apply in dry-run` with `Refs: #23`.

---

### Task 2: Store the mode (`ports`, `sqlite`, in-memory fake)

**Files:**
- Modify: `server/crates/ports/src/settings.rs`
- Modify: `server/crates/adapters/sqlite/src/settings.rs` (impl and its
  tests, modelled on the `set_language` tests at 109-244)
- Modify: `server/crates/application/src/testing.rs:440-500`
  (`InMemorySettings`)

**Interfaces:**
- Produces, on `SettingsRepository`:

```rust
/// `None` until a mode was stored.
async fn mode(&self) -> Result<Option<Mode>, RepositoryError>;

/// Stores `mode`; `default` is the mode in effect when none is
/// stored. Returns whether the effective mode changed, and writes
/// the audit entry (completed with `mode: [before, after]`) only then.
/// See the three cases below.
async fn set_mode(
    &self,
    mode: Mode,
    default: Mode,
    at: DateTime<Utc>,
    audit: AuditEntry,
) -> Result<bool, RepositoryError>;
```

- `InMemorySettings` gains the same behavior, its `fail_reads` and
  `fail_writes` apply to the mode too, plus
  `pub fn store_raw_mode(&self, code: &str)` (sets an unreadable value
  for tests: the fake keeps the stored mode as `Option<String>` code),
  `pub fn store_mode(&self, mode: Mode)` (stores a mode directly, no
  audit entry, not counted: a test setup helper) and
  `pub fn mode_set_count(&self) -> usize` (rows written by
  `set_mode`).

The three cases of `set_mode`, in one write transaction (sqlite) or
under the lock (fake), after reading the stored code:

1. The stored code equals `mode.code()` → write nothing, `Ok(false)`.
2. No stored code and `mode == default` → upsert the row only (no
   entry), `Ok(false)`.
3. Otherwise → upsert the row, write `audit.changes(Changes::diff([(
   "mode", before, mode.code())]))` where `before` is the stored text
   (unknown code included) or `default.code()`; `Ok(true)`.

`mode()` on an unknown code: `corrupt("mode")` (sqlite), a
`RepositoryError` (fake).

- [ ] **Step 1: Write the failing sqlite tests** (helpers `entry()`,
  `changes_rows`, `t0()` already exist there):
  - `mode_is_none_until_set`: fresh store → `mode()` is `None`.
  - `first_mode_differing_from_default_records_the_default_as_before`:
    `set_mode(Active, DryRun, …)` → `true`; `mode()` = `Some(Active)`;
    one audit row `("setting", "mode", _, "updated")`, changes
    `{"mode": ["dry_run", "active"]}`.
  - `first_mode_equal_to_default_stores_the_row_without_entry`:
    `set_mode(DryRun, DryRun, …)` → `false`; `mode()` =
    `Some(DryRun)`; zero audit rows; then `set_mode(DryRun, Active, …)`
    → `false`, still zero rows (the stored choice wins over a new
    default).
  - `same_stored_mode_writes_nothing`: after `Active` stored,
    `set_mode(Active, DryRun, at2, …)` → `false`, `updated_at`
    unchanged, one audit row total.
  - `switching_back_records_both_codes`: `Active` then `DryRun` →
    second changes `{"mode": ["active", "dry_run"]}`.
  - `invalid_stored_mode_is_an_error`: raw `UPDATE`/`INSERT` of
    `'live'` → `mode()` is `Err`.
  - `unreadable_stored_mode_is_replaced_even_with_the_default`: raw
    `'live'`, `set_mode(DryRun, DryRun, …)` → `true`, changes
    `{"mode": ["live", "dry_run"]}`, `mode()` = `Some(DryRun)`.
  - `failed_audit_rolls_the_mode_back`: as
    `failed_audit_rolls_the_language_back`.

- [ ] **Step 2: Write the failing fake tests** in
  `application/src/settings/mod.rs`'s test module, the same three
  cases on `InMemorySettings`:
  `fake_set_mode_equal_to_default_stores_without_entry`,
  `fake_set_mode_records_default_as_before`,
  `fake_unreadable_mode_is_replaced` (via `store_raw_mode("live")`).

- [ ] **Step 3: Run** `cd server && cargo test -p sqlite settings` and
  `cargo test -p application settings`. Expected: FAIL (no method).

- [ ] **Step 4: Implement** the trait methods, the sqlite impl, the
  fake.

- [ ] **Step 5: Run** `mise run ci:server`. Expected: PASS.

- [ ] **Step 6: Commit** `feat(sqlite): store the mode with DRY_RUN as
  its default`, `Refs: #23`.

---

### Task 3: `default_mode`, `EffectiveMode`, `SetMode` (`application`)

**Files:**
- Modify: `server/crates/application/src/deps.rs:55` (`mode` →
  `default_mode`, doc: "The mode when none is stored, from `DRY_RUN`.")
- Modify: every `mode: domain::Mode::DryRun` fixture listed below →
  `default_mode: …`: `app/src/main.rs:158,528`,
  `application/src/{accounts/mod.rs:94, audit/list_audit.rs:75,
  audit/purge_audit.rs:73, classifier/status.rs:109,
  devices/mod.rs:73, jobs/mod.rs:86, senders/mod.rs:140,
  settings/mod.rs:59, tags/mod.rs:121}`, `mails/process_mail.rs`
  fixtures (~613), `http/tests/common/mod.rs:173`,
  `http/tests/events.rs:232`.
- Create: `server/crates/application/src/settings/effective_mode.rs`
- Create: `server/crates/application/src/settings/set_mode.rs`
- Modify: `server/crates/application/src/settings/mod.rs` (modules,
  re-exports, tests)

**Interfaces:**
- Consumes: Task 2's `mode()`, `set_mode(...)`; Task 1's `Mode`.
- Produces:

```rust
pub struct EffectiveMode(Deps);
impl EffectiveMode {
    pub fn new(deps: Deps) -> Self;
    /// The stored mode, else `Deps.default_mode`.
    pub async fn execute(&self) -> Result<Mode, RepositoryError>;
}

pub struct SetMode(Deps);
impl SetMode {
    pub fn new(deps: Deps) -> Self;
    pub async fn execute(&self, actor: &Actor, mode: Mode, confirmed: bool)
        -> Result<(), SetModeError>;
}

#[derive(Debug, thiserror::Error)]
pub enum SetModeError {
    /// Going active needs an explicit confirmation.
    #[error("switching to active mode needs a confirmation")]
    ConfirmationRequired,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}
```

`SetMode`: `Active && !confirmed` → `ConfirmationRequired` before any
read or write. Otherwise audit entry `AuditEntry::new(now, actor,
Resource::Setting, AuditAction::Updated).resource_id("mode")`, call
`set_mode(mode, default_mode, now, audit)`, publish
`Event::SettingsChanged` only on `true` (same shape as `SetLanguage`).

- [ ] **Step 1: Write the failing tests** in `settings/mod.rs` (the
  fixture gains a `default_mode` parameter or a second constructor):
  - `effective_mode_is_the_default_until_stored` (both defaults).
  - `effective_mode_prefers_the_stored_one`.
  - `going_active_without_confirmation_is_refused`: `Err(
    ConfirmationRequired)`, `mode_set_count() == 0`, no event.
  - `going_active_when_already_active_still_needs_confirmation`.
  - `going_active_with_confirmation_stores_and_publishes`: one
    `Event::SettingsChanged`, one audit entry with
    `resource_id == Some("mode")`, actor the device.
  - `going_back_to_dry_run_needs_no_confirmation`.
  - `first_choice_equal_to_default_publishes_nothing`: default
    `DryRun`, `execute(DryRun, false)` → `Ok`, `mode_set_count() == 1`,
    no event, no audit entry.
  - `failed_write_publishes_nothing`: `fail_writes()` →
    `Err(Repository(_))`, no event.

- [ ] **Step 2: Run** `cd server && cargo test -p application
  settings`. Expected: FAIL.

- [ ] **Step 3: Implement** the rename, `EffectiveMode`, `SetMode`.
  `ProcessMail` keeps `deps.default_mode` for now (Task 4 switches it).

- [ ] **Step 4: Run** `mise run ci:server`. Expected: PASS.

- [ ] **Step 5: Commit** `feat: switch the mode at runtime with a
  confirmation to go active`, `Refs: #23`.

---

### Task 4: `ProcessMail` reads the current mode

**Files:**
- Modify: `server/crates/application/src/mails/process_mail.rs`
  (read at ~148 next to `EffectiveLanguage`; status at ~211; fixtures
  ~613-620; dry-run tests ~1217, ~1241)

**Interfaces:**
- Consumes: `EffectiveMode` (Task 3), `Mode::applies` and
  `ActionOrigin::ClaudeDecision` (Task 1).

The mode is read once, right after the language and before any
classifier call; a read error is `ProcessError::Storage`. The status
uses `mode.applies(ActionOrigin::ClaudeDecision)`. In the tests,
`fixture_with(mode, budget)` (~613) passes `mode` as `default_mode`,
and the fixture keeps its `Arc<InMemorySettings>` in a `settings` field
so a test can call `store_mode` / `store_raw_mode` on it. Existing
helpers: `f.run()` processes `m1`, `f.provider.calls()` lists provider
calls (`"fetch m1"`, `"move_to …"`), `f.classifier.push(answer(..))`
queues a classifier answer, `stored_of(&processed)` returns `(outcome,
action, status)`.

- [ ] **Step 1: Write the failing tests:**
  - `mode_switch_applies_without_rebuilding`: one fixture (one
    `ProcessMail`), default `DryRun`, two mails in the provider fake
    (`m1`, `m2`), two `answer("spam", 99)` queued; `m1` → status
    `Simulated`, provider calls only `fetch m1`; then
    `f.settings.store_mode(Mode::Active)`; `m2` → status `Applied`,
    provider calls include a `move_to` for `m2`.
  - `stored_mode_wins_over_the_default`: default `Active`,
    `store_mode(DryRun)` → `Simulated`, provider calls only `fetch m1`.
  - `unreadable_mode_stores_nothing_and_asks_no_one`:
    `store_raw_mode("live")`, one answer queued →
    `Err(ProcessError::Storage(_))`, `f.mails.rows()` empty, the queued
    answer still unconsumed (the classifier was not called), provider
    calls only `fetch m1`.
  - Adapt `dry_run_simulates` and
    `dry_run_without_a_move_is_simulated_too` to the new fixture.

- [ ] **Step 2: Run** `cd server && cargo test -p application
  process_mail`. Expected: the new tests FAIL.

- [ ] **Step 3: Implement** the read and the status change.

- [ ] **Step 4: Run** `mise run ci:server`. Expected: PASS.

- [ ] **Step 5: Commit** `feat: read the current mode for every
  processed mail`, `Refs: #23`.

---

### Task 5: `GET`/`PUT /api/v1/settings/mode` (`http`, contract, client)

**Files:**
- Modify: `server/crates/http/src/settings.rs` (DTOs, two handlers,
  `routes!`)
- Modify: `server/crates/http/src/error.rs` (`ErrorCode::
  ConfirmationRequired` → `StatusCode::CONFLICT`; `From<SetModeError>
  for ApiError`)
- Modify: `server/crates/http/src/state.rs` (`effective_mode:
  Arc<EffectiveMode>`, `set_mode: Arc<SetMode>`)
- Modify: `server/crates/http/src/lib.rs:56-58` (schemas)
- Create: `server/crates/http/tests/settings_mode.rs`
- Modify: `server/crates/http/tests/contract.rs:88,98` (route list)
- Regenerate: `api/openapi.json` (`mise run openapi`),
  `client/src/lib/api/schema.d.ts` (`cd client && npm run generate`)
- Modify: `client/src/lib/api/errors.ts`,
  `client/messages/en.json`, `client/messages/fr.json`

**Interfaces:**
- Consumes: `EffectiveMode`, `SetMode`, `SetModeError` (Task 3).
- Produces (wire): `ModeDto` (`"dry_run" | "active"`, serde
  `snake_case`), `ModeSettingDto { mode: ModeDto }`,
  `ModeUpdateDto { mode: ModeDto, #[serde(default)] confirm: bool }`;
  operations `get_mode`, `set_mode`; `PUT` returns
  `ModeSettingDto { mode: <requested> }`. Responses documented: `GET`
  200/401/500; `PUT` 200/401/409/413/415/422/500. Doc comments:
  `GET` "Returns the mode in effect: the one stored, else `DRY_RUN`."
  `PUT` "Sets the mode. Going active needs `confirm: true`; otherwise
  `409 confirmation_required`."
- Client messages: key `error_confirmation_required`; en "Confirm to
  switch to active mode.", fr "Confirme le passage en mode actif."

- [ ] **Step 1: Write the failing tests** in
  `http/tests/settings_mode.rs`, modelled on `tests/settings.rs`:
  - `get_is_the_default_until_set` → `{"mode": "dry_run"}`.
  - `put_active_without_confirm_is_a_conflict`: body
    `{"mode":"active"}` → 409, `error.code == "confirmation_required"`;
    a following `GET` still `dry_run`.
  - `put_active_with_confirm_false_is_a_conflict`.
  - `put_active_with_confirm_switches_and_publishes`: 200
    `{"mode":"active"}`; SSE chunk
    `"data: {\"type\":\"settings_changed\"}\n\n"`; `GET` → `active`;
    audit entry with the calling device as actor.
  - `put_dry_run_needs_no_confirm`.
  - `put_unknown_mode_is_invalid_request` → 422.
  - `routes_need_a_token` → 401 for both.
  Add the two routes to `contract.rs`'s list.

- [ ] **Step 2: Run** `cd server && cargo test -p http-api
  settings_mode`. Expected: FAIL (404).

- [ ] **Step 3: Implement** DTOs, handlers, error mapping, state,
  schemas.

- [ ] **Step 4: Regenerate** `mise run openapi`, then `cd client && npm
  run generate`; add the message and the `errors.ts` entry.

- [ ] **Step 5: Run** `mise run ci`. Expected: PASS (contract check
  included).

- [ ] **Step 6: Commit** `feat(api): get and set the mode, confirming
  the switch to active`, `Refs: #23`.

---

### Task 6: Startup warning and documentation

**Files:**
- Modify: `server/crates/app/src/main.rs:76-85` (startup log)
- Modify: `README.md:102` (table row) and `README.md:232-233` (dry-run
  text), `.env.example:15`
- Modify: `docs/superpowers/specs/2026-11-26-configuration-design.md:106`
- Modify: `docs/superpowers/specs/2026-12-08-process-mail-design.md:158`
  (`Mode` in `processing.rs`; `Deps.mode` → `default_mode` through
  `EffectiveMode`)

**Interfaces:**
- Consumes: `EffectiveMode` (Task 3), `SettingsRepository::mode`.

After the store opens, `app` reads the stored mode once:
- read error → `tracing::warn!` that the stored mode cannot be read and
  mails will not be processed until a `PUT /api/v1/settings/mode`
  replaces it (the server still starts);
- stored and different from `default_mode` → `tracing::warn!` naming
  both values and saying the stored mode wins, changed through
  `PUT /api/v1/settings/mode`;
- the `info` "store ready" log carries `mode = <effective code>` and
  `dry_run_default = config.dry_run` instead of `dry_run`.

Put this in a small `fn` in `main.rs` taking `&dyn
SettingsRepository` and `Mode`, returning the effective mode and the
warning (an enum or `Option<String>`), so it is unit-tested without
`tracing` capture.

Also move the `DRY_RUN` mapping (`main.rs:158`) into
`fn default_mode(dry_run: bool) -> Mode`.

- [ ] **Step 1: Write the failing tests** in `main.rs`'s tests, using
  `InMemorySettings` (`app`'s dev-dependency on `application` already
  enables `testing`): `startup_mode_is_the_default_when_none_stored`,
  `startup_warns_when_stored_mode_differs`,
  `startup_does_not_warn_when_stored_mode_equals_default`,
  `startup_warns_when_stored_mode_is_unreadable`,
  `dry_run_maps_to_default_mode` (`true` → `DryRun`, `false` →
  `Active`).

- [ ] **Step 2: Run** `cd server && cargo test -p app`. Expected: FAIL.

- [ ] **Step 3: Implement** the function and the log changes.

- [ ] **Step 4: Documentation**:
  - README table: `DRY_RUN` → "Mode until one is set through the API:
    change nothing in the mailboxes, except actions the user asked for.
    Once a mode is stored, it wins."
  - README dry-run text: default from `DRY_RUN`; switch with `PUT
    /api/v1/settings/mode` (`{"mode":"active","confirm":true}`; back
    with `{"mode":"dry_run"}`); the stored mode wins over `DRY_RUN`;
    simulated decisions are not replayed (link #109); in dry-run,
    rules, the confirmed-spam purge, muted threads and the user's own
    actions still apply as their features land.
  - `.env.example`: comment that `DRY_RUN` is the default until a mode
    is stored.
  - Configuration spec table row and the process-mail spec fix.
  - markdownlint rules (CLAUDE.md global).

- [ ] **Step 5: Run** `mise run ci`. Expected: PASS.

- [ ] **Step 6: Commit** `feat(app): warn when the stored mode differs
  from DRY_RUN` (docs in the same commit), `Refs: #23`.

---

## End of branch

Per CLAUDE.md: `mise run ci`; then `branch-reviewer`, `test-reviewer`
and `issue-auditor` (last, with the other reports and the draft PR
text) in parallel, given the branch, the spec and this plan; fix, re-run
`mise run ci`; open the PR with `pr-shepherd`, `Closes #23`.
