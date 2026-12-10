# Prune Gone Mails Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps
> use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Remove from the index the rows the mailbox no longer has,
behind a 10 % breaker the user can confirm, and stop the lock mirror
from reading a deleted locked mail as unlocked.

**Architecture:** Pure rules in `domain` (breaker, `Prune` step,
`PruneState`); new repository methods in `ports`, implemented in
`sqlite` and the in-memory fakes; the inventory use case counts, then
walks and prunes; `MirrorLocks` locates before an unlock read from
absence; `RequestResync` accepts a suspended prune; `http` exposes
`AccountDto.prune` and the request body.

**Tech Stack:** Rust (tokio, sqlx/SQLite, axum, utoipa), Svelte client
(generated API code only).

**Spec:** `docs/superpowers/specs/2026-12-10-prune-gone-design.md`

**Branch:** `feat/prune-gone` (exists, holds the spec). Closes #32.

## Global Constraints

- `PRUNE_DELAY` = 12 h; `PRUNE_MAX_SHARE_PERCENT` = 10 (strict `>`, integer
  arithmetic `kept_missing * 10 > kept`); `PRUNE_MIN_MISSING` = 20;
  lock mirror `locate` cap = 50 per pass and account.
- Breaker counts rows outside `Trash` and `Junk` only, gone rows
  included on both sides; `kept == 0` never trips.
- The prune (count, breaker, marking, removal) needs `complete.present`
  and a non-empty inventory, nothing else: `locations` or `read` false
  do not stop it, since the absence rule only reads `present` (as the
  `gone` marking does today). `Skipped` means failed, empty or
  `present` false (spec).
- No provider write anywhere in this change; the prune runs in dry-run.
- Audit: removal = action `pruned`, actor `Actor::system(SystemTask::Prune)`,
  resource `Mail`, id the mail id, label the subject, account id,
  `details` `gone_since`; never a body. Confirmation = actor the
  device, resource `Account`, action `Updated`, changes
  `prune_accepted` before → after.
- Logs carry codes and counters, never a mail id, subject or address.
  Codes: `prune_suspended` (warn, `kept`, `missing`), `lock_gone`
  (info), `lock_locate_failed` (warn).
- Job counters added to `resync`: `pruned`, `prune_waiting`,
  `prune_suspended` (0 or 1 per account).
- Test data is invented. No network in tests.
- Every commit follows Conventional Commits with the session's
  `Co-Authored-By` and `Claude-Session` trailers; scopes `domain`,
  `sqlite`, `app`, `http`, `api`.
- Each task ends with `mise run ci:server` green (task 5 and 6:
  `mise run ci`).

## Review Focus

1. A run cut (stop or provider end) after it removed rows: `total` must
   already count them (incremented in the removal transaction), and no
   `PruneState` is written. Test in task 3.
2. An account whose inventory comes back empty over stored rows must
   end `Skipped`, never `Suspended` nor `Done`. Test in task 3.
3. Two stored rows sharing one message key, one entry in the inventory:
   the breaker count and the walk must agree (one absent row, same in
   both). Test in task 3.
4. `confirm_prune` sent while the account's run is between its count
   and its state write: the run's `pruned(.., clear_accepted)` must not
   wipe a fresh acceptance unless that run did not need it. Test in
   task 2 (SQL) by calling `accept_prune` then `pruned` with
   `clear_accepted: false`.
5. A locked row that `locate` says is in the trash: it is found, so the
   unlock is written as today (no `gone_since`). Test in task 4.

---

### Task 1: Domain rules

**Files:**

- Modify: `server/crates/domain/src/reconcile.rs` (`Stored`,
  `ReconcileStep`, `inventory_step`)
- Create: `server/crates/domain/src/prune.rs` (exported from `lib.rs`)
- Modify: `server/crates/domain/src/audit.rs` (`AuditAction::Pruned`
  `"pruned"`, `SystemTask::Prune` `"prune"`)
- Modify: `server/crates/domain/src/resync.rs` (`ResyncState.prune`)
- Modify: `server/crates/adapters/sqlite/src/mails.rs` (`reconcile_row`
  reads `gone_since` as a time, `RECONCILE_COLUMNS` already selects it)
- Modify: every caller of `Stored.gone` / `ReconcileStep` (application
  `sync/reconcile.rs:150` match, tests, fakes) so the workspace builds

**Interfaces:**

- Produces:
  - `Stored.gone: bool` replaced by `gone_since: Option<DateTime<Utc>>`,
    plus `impl Stored { pub fn is_gone(&self) -> bool }`. All existing
    rules read `is_gone()`.
  - `ReconcileStep::Prune` (doc: "Remove the row from the index: gone
    for at least `PRUNE_DELAY` and absent from a complete inventory").
    `application/src/sync/reconcile.rs` gets `ReconcileStep::Prune =>
    {}` (only the inventory produces it).
  - `pub fn inventory_step(stored: &Stored, found: Option<&Inventoried>,
    complete: InventoryComplete, now: DateTime<Utc>) -> ReconcileStep`.
  - In `prune.rs`:
    - `pub const PRUNE_DELAY: TimeDelta = TimeDelta::hours(12);`
    - `pub const PRUNE_MAX_SHARE_PERCENT: u64 = 10;`
    - `pub const PRUNE_MIN_MISSING: u64 = 20;`
    - `pub fn counts_for_breaker(location: &Location) -> bool`
    - `pub fn breaker(kept: u64, kept_missing: u64, accepted: Option<u64>) -> bool`
      (true = trips)
    - `pub enum PruneStatus { Done, Suspended, Skipped }` with
      `code()`/`from_code()` (`done`, `suspended`, `skipped`)
    - `pub struct PruneState { pub status: PruneStatus, pub at: DateTime<Utc>,
      pub kept: u64, pub missing: u64, pub removed: u64, pub waiting: u64,
      pub accepted: Option<u64>, pub total: u64 }` (Clone, Debug,
      PartialEq, Eq)
  - `ResyncState.prune: Option<PruneState>`: `None` until a run writes
    a status (task 2).

- [ ] **Step 1: Write the failing tests** (in `prune.rs` and
  `reconcile.rs` test modules)

```rust
#[test] fn breaker_holds_at_exactly_ten_percent() { assert!(!breaker(200, 20, None)); }
#[test] fn breaker_trips_just_above_ten_percent() { assert!(breaker(200, 21, None)); }
#[test] fn breaker_needs_twenty_missing() {
    assert!(!breaker(40, 19, None));      // 47 %, under the floor
    assert!(breaker(100, 20, None));
}
#[test] fn breaker_never_trips_on_empty_kept() { assert!(!breaker(0, 0, None)); }
#[test] fn mailbot_case_ten_of_forty_no_longer_trips() {
    // Deliberate deviation (spec, floor of 20): Mailbot tripped here.
    assert!(!breaker(40, 10, None));
}
#[test] fn accepted_lifts_the_breaker_up_to_its_number() {
    assert!(!breaker(100, 25, Some(25)));
    assert!(breaker(100, 26, Some(25)));
}
#[test] fn trash_and_junk_are_not_counted() {
    assert!(!counts_for_breaker(&Location::Trash));
    assert!(!counts_for_breaker(&Location::Junk));
    assert!(counts_for_breaker(&Location::Archive));
}
// reconcile.rs, with t0 and a stored row gone since t0:
// inventory_step(gone(t0), None, complete, t0 + 12h)          == ReconcileStep::Prune
// inventory_step(gone(t0), None, complete, t0 + 11h59m)       == ReconcileStep::Nothing
// inventory_step(gone(t0), None, present_false, t0 + 13h)     == ReconcileStep::Nothing
// inventory_step(not_gone, None, complete, now) sets gone (unchanged rule)
// inventory_step(gone(t0), Some(found), complete, t0 + 13h) clears gone (unchanged rule)
// PruneStatus code round-trip; AuditAction::Pruned.code() == "pruned";
// SystemTask::Prune.code() == "prune"
// sqlite mails.rs: inventory_rows_carries_gone_since (a row marked gone
// at t0 comes back with stored.gone_since == Some(t0))
```

- [ ] **Step 2: Run** `cargo test -p domain` — Expected: FAIL (items not
  defined).
- [ ] **Step 3: Implement** the interfaces above; fix every caller so the
  workspace compiles (`cargo check --workspace --all-targets`).
- [ ] **Step 4: Run** `mise run ci:server` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(domain): add the prune rules and breaker`.

### Task 2: Ports, SQLite and fakes

**Files:**

- Create: `server/crates/adapters/sqlite/migrations/0015_prune.sql`
- Modify: `server/crates/ports/src/mails.rs`, `ports/src/resync.rs`
- Modify: `server/crates/adapters/sqlite/src/mails.rs` (`prune`,
  `mark_gone`), `adapters/sqlite/src/resync.rs`
- Modify: `server/crates/application/src/testing.rs` (`InMemoryMails`,
  `InMemoryResync`)
- Modify: `server/crates/adapters/sqlite/README.md` (migration 0015, new
  methods)

**Interfaces:**

- Consumes: task 1 types.
- Produces (ports):
  - `MailRepository::prune(&self, id: MailId, expected_gone_since:
    DateTime<Utc>, reconcile_from: DateTime<Utc>, audit: AuditEntry) ->
    Result<bool, RepositoryError>` — deletes when `gone_since` equals
    the expected one, `action_status IS NOT 'pending'`, `touched_at IS
    NULL OR touched_at < reconcile_from`; in the same transaction
    writes `audit` and `UPDATE resync SET pruned_total = pruned_total +
    1` for the row's account (`INSERT ... ON CONFLICT DO UPDATE`: the
    row normally exists, a run being in progress).
    `false` when nothing was deleted (no audit, no increment).
  - `MailRepository::mark_gone(&self, id: MailId, at: DateTime<Utc>,
    expected_locked: (bool, bool)) -> Result<bool, RepositoryError>` —
    sets `gone_since = at` when it is null and `(locked,
    locked_remote)` equal the expected pair.
  - `ResyncRepository::pruned(&self, account: AccountId, state:
    &PruneState, clear_accepted: bool) -> Result<(), RepositoryError>`
    — writes status, at, kept, missing, removed, waiting; never
    `pruned_total`; sets `prune_accepted = NULL` only when
    `clear_accepted`.
  - `ResyncRepository::accept_prune(&self, account: AccountId,
    expected_missing: u64, audit: AuditEntry) -> Result<bool,
    RepositoryError>` — when `prune_status = 'suspended' AND
    prune_missing = expected_missing`, sets `prune_accepted =
    expected_missing` and writes `audit` in the same transaction.
  - `ResyncRepository::get` fills `ResyncState.prune`: `Some` when
    `prune_status` is set (with `pruned_total`), `None` otherwise. A
    first run cut after removing rows leaves `None` until a run ends;
    its total shows then.
  - `start` and `done` leave every `prune_*` column alone.
- Migration `0015_prune.sql`: rebuild `audit` exactly as 0011 with
  `'pruned'` appended to the action list (copy rows, recreate
  `audit_at` and `audit_resource`); `ALTER TABLE resync ADD COLUMN`
  `prune_status TEXT CHECK (prune_status IN ('done','suspended','skipped'))`,
  `prune_at TEXT`, `prune_kept INTEGER`, `prune_missing INTEGER`,
  `prune_removed INTEGER`, `prune_waiting INTEGER`, `prune_accepted
  INTEGER`, `pruned_total INTEGER NOT NULL DEFAULT 0`.

- [ ] **Step 1: Write the failing SQLite tests** (next to the existing
  `mails.rs` / `resync.rs` tests):
  - `prune_removes_row_fts_entry_writes_audit_and_counts_total`: seed a
    row gone since `t0` with a searchable subject; `prune(.., t0, rf,
    entry)` → `true`; row gone, FTS match empty, one audit row action
    `pruned` actor `system`, and `SELECT pruned_total FROM resync`
    `== 1` (`get().prune` stays `None`: no status written yet).
  - `prune_refuses_each_guard`: other `gone_since` → `false`;
    `action_status = 'pending'` → `false`; `touched_at >= rf` →
    `false`; in each case the row stays, no audit, total 0.
  - `mark_gone_sets_once_and_checks_lock_state`: wrong lock pair →
    `false`; right pair → `true`, `gone_since = at`; second call →
    `false`.
  - `pruned_keeps_total_and_accepted_unless_cleared`: `accept_prune`
    on a suspended state with the right `missing` → `true` and audit
    row; wrong `missing` or status `done` → `false`, no audit;
    `pruned(.., false)` keeps `accepted`; `pruned(.., true)` clears it;
    `start`/`done` keep every prune column.
  - `migration_0015_keeps_audit_rows_and_accepts_pruned`.
- [ ] **Step 2: Run** `cargo test -p sqlite` — Expected: FAIL.
- [ ] **Step 3: Implement** the migration, ports and SQLite methods;
  mirror them in `InMemoryMails` (prune also bumps a per-account total
  in the shared `InMemoryResync` — give `InMemoryMails` an
  `Arc<InMemoryResync>` handle or a shared totals map, whichever the
  fixture wiring allows) and `InMemoryResync`.
- [ ] **Step 4: Run** `mise run ci:server` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(sqlite): store the prune state and remove gone rows`
  (README in the same commit).

### Task 3: Inventory prune (application)

**Files:**

- Modify: `server/crates/application/src/sync/inventory.rs`
- Modify: `server/crates/application/src/sync/account.rs`
  (`ResyncCounts`, line ~213 where `inventory_cut` is filled)
- Modify: `server/crates/application/src/sync/all.rs` (`count()`, the
  zero-counter test near line 1366)

**Interfaces:**

- Consumes: tasks 1–2.
- Produces:
  - A shared matcher in `inventory.rs`, used by both the count and the
    walk: `async fn match_page(deps, account, rows: &[ReconcileRow],
    index: &InventoryIndex, used: &mut HashSet<usize>) ->
    Result<Vec<Option<usize>>, RepositoryError>` where
    `InventoryIndex` holds today's `by_id`/`by_key` maps. The count and
    the walk each start with a fresh `used` and page rows in id order,
    so they decide the same matches.
  - `InventoryCounts` gains `prune: PruneCounts { pruned: u64, waiting:
    u64, suspended: bool }`.
  - `ResyncCounts` gains `pruned: u64`, `prune_waiting: u64`,
    `prune_suspended: bool`; `count()` reports `("pruned", ..)`,
    `("prune_waiting", ..)`, `("prune_suspended", u64::from(..))`.

Flow in `InventoryReconcile::run` (spec "Inventory"):

1. Inventory failed (non-ending error), `present` false, or empty over
   stored rows: as today (the walk still writes what the other flags
   allow); when the outcome is `Done`, write `PruneState { status:
   Skipped, at: now, kept: 0, missing: 0, removed: 0, waiting: 0, .. }`
   with `clear_accepted: false`. `Ended`/`Cut` write nothing. The
   `failed` branch returns `Done` early today: write the state there
   too.
2. `present` true and not emptied: count pass over `inventory_rows`
   (read only, `match_page`, stop → `Cut`): `kept` = rows with
   `counts_for_breaker(&row.stored.location)`, `kept_missing` = those
   unmatched. `locations`/`read` false do not matter here. The empty
   check moves before the count (an empty `inventory.mails` with at
   least one stored row).
3. `accepted` = `ResyncState.prune.and_then(|p| p.accepted)` read via
   `deps.resync.get`. `breaker(kept, kept_missing, accepted)`:
   - trips → warn `prune_suspended`, `counts.prune.suspended = true`,
     walk with `complete.present = false`; state `Suspended { kept,
     missing: kept_missing, removed: 0, waiting: 0 }`.
   - holds → walk; `Prune` → `mails.prune(row.id, gone_since,
     reconcile_from, entry)`, `true` → `pruned += 1`; an absent row not
     pruned (marked now, not old enough, or refused by a guard) →
     `waiting += 1`; state `Done { kept, missing: kept_missing,
     removed: pruned, waiting }`.
4. Walk done → `resync.pruned(account, &state, clear_accepted)` with
   `clear_accepted = !breaker(kept, kept_missing, None)`.
5. Info log when `pruned + waiting > 0`.

- [ ] **Step 1: Write the failing tests** (in `inventory.rs`, using the
  existing fixture helpers `seed`, `seed_keyed`, `t0`, `hours`,
  `StopFlag`, and a fixture with 40 rows `id0..id39` outside trash,
  keys `<k0>..<k39>`, ported from `tests/test_prune_gone.py`):
  - `incomplete_inventory_skips_prune`: `present` false, `failed`,
    and empty over stored rows each → state `Skipped`, nothing marked
    or removed (Review Focus 2);
  - `locations_cut_still_prunes`: `present` true, `locations` false →
    the count, the breaker and the removal run; no location written;
  - `moved_mail_matched_by_key_is_not_missing` (id2 listed as `new2`
    with `<k2>`; id0, id1 absent → marked, `prune_waiting == 2`);
  - `second_pass_under_twelve_hours_removes_nothing`;
  - `back_cleared_and_old_absent_removed` (id1 back, id0 gone 13 h →
    id0 removed, audit `pruned` by system `prune` with `gone_since`
    detail, total 1, `pruned == 1`);
  - `breaker_suspends_marking_and_removal` (25 of 100 missing, one row
    gone 13 h among them → nothing marked, nothing removed, state
    `Suspended { kept: 100, missing: 25 }`, a moved row still moved, a
    back row still cleared, `prune_suspended == true`);
  - `under_the_floor_does_not_trip` (10 of 40 missing → marked; doc
    comment: deliberate deviation from Mailbot's 10-of-40 case);
  - `trash_rows_missing_do_not_trip` (40 trash rows absent, the 40
    others intact but id0 → all 41 marked; 13 h later all removed;
    breaker still trips when 25 of the others go);
  - `gone_rows_count_on_both_sides`;
  - `accepted_prunes_then_clears`: 25 of 100 missing → `Suspended`;
    accept 25; run 2 → the 25 marked, state `Done`, `accepted` kept
    (25 would still trip without it); run 3, 13 h later → the 25
    removed, `accepted` still kept (the count before removal still
    sees 25); run 4 → nothing missing, `accepted` cleared. Variant:
    after accepting 25, 26 missing → `Suspended { missing: 26 }`,
    nothing marked;
  - `touched_or_pending_row_not_removed`;
  - `stop_during_count_or_walk_writes_no_state` and
    `cut_after_removal_keeps_total` (Review Focus 1);
  - `shared_key_count_and_walk_agree` (Review Focus 3: two rows with
    `<k5>`, one entry → exactly one absent in both; with 20+ such
    pairs and `kept` small, the breaker decision matches the walk's
    marks);
  - `dry_run_prunes_the_same`;
  - `gone_by_locate_removed_after_twelve_hours` (row with `gone_since`
    set by reconciliation, absent from a complete inventory 13 h later
    → removed);
  - `all.rs`: the zero-counter test lists the three new names; a
    two-account job sums `pruned`.
- [ ] **Step 2: Run** `cargo test -p application inventory` — Expected:
  FAIL.
- [ ] **Step 3: Implement** the flow above.
- [ ] **Step 4: Run** `mise run ci:server` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(app): remove gone mails after a confirmed absence`.

### Task 4: Lock mirror locates before an unlock from absence

**Files:**

- Modify: `server/crates/application/src/sync/locks.rs`

**Interfaces:**

- Consumes: `MailRepository::mark_gone` (task 2),
  `MailProvider::locate(&ProviderMailId) -> Result<Location,
  MailProviderError>`.
- Produces: `const LOCATE_PER_PASS: usize = 50;` in `locks.rs`.

Behavior: only for `LockStep::TakeFromBox(false)` with `seen ==
Some(false)`. Past 50 locates in the pass, such rows are left untouched.
`Ok(_)` → today's unlock write; `NotFound` → `mark_gone(row.id, now,
state(&row))`, no audit, info `lock_gone`; `Reconnect`/`Unavailable` →
`LockOutcome::Ended`; other errors → warn `lock_locate_failed`, `failed
= true`, row skipped.

- [ ] **Step 1: Write the failing tests**: `absent_locked_row_located_not_found_marks_gone`
  (no `unlocked` audit, `gone_since` set, locate called once);
  `absent_locked_row_found_unlocks_as_before`;
  `found_in_trash_still_unlocks` (Review Focus 5);
  `locate_failed_skips_and_flags`; `locate_unavailable_ends_mirror`;
  `locate_capped_at_fifty` (51 absent locked rows → 50 locates, 1 row
  untouched); `cut_listing_never_locates`;
  `box_lock_still_taken_without_locate` (`TakeFromBox(true)`).
- [ ] **Step 2: Run** `cargo test -p application locks` — Expected: FAIL.
- [ ] **Step 3: Implement**; replace the comment at `locks.rs:148` ("the
  prune (#32) deals with the row") so it stays true.
- [ ] **Step 4: Run** `mise run ci:server` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(app): locate a locked mail before reading its absence`.

### Task 5: Confirmation and API

**Files:**

- Modify: `server/crates/application/src/sync/control.rs`
  (`RequestResync::execute`)
- Modify: `server/crates/application/src/accounts/list_accounts.rs`
  (`AccountList`), `application/src/accounts/set_history.rs`
- Modify: `server/crates/http/src/sync.rs`, `http/src/accounts.rs`
- Modify: `server/crates/app` wiring only if signatures require it
- Regenerate: `api/openapi.json` and the client's generated code (use
  the `contract-checker` agent or the repo's task)

**Interfaces:**

- Consumes: `ResyncRepository::accept_prune`, `ResyncState.prune`.
- Produces:
  - `RequestResync::execute(&self, actor: &Actor, confirm_prune: bool)
    -> Result<JobId, RepositoryError>`: with `confirm_prune`, before the
    requests, for each listed account whose `get().prune` is
    `Suspended`, `accept_prune(account, missing, entry)` with the
    device's audit entry (resource `Account`, id the account id,
    action `Updated`, `Changes::diff([("prune_accepted", before,
    after)])` with `AuditValue::Null` or `AuditValue::Int`). An `Err` there is logged (`code = "storage"`) and the
    request goes on.
  - `AccountList.prune: HashMap<AccountId, PruneState>` filled from
    `deps.resync.get(id)` per account.
  - `SetHistory` (`application/src/accounts/set_history.rs`) returns
    the prune state with the account, read the same way:
    `set_account_history` also answers an `AccountDto`.
  - `impl From<Account> for AccountDto` becomes `AccountDto::new(account:
    Account, prune: Option<PruneState>) -> AccountDto`, used by both
    handlers.
  - `PruneStateDto { status: PruneStatusDto, at, kept, missing,
    removed, waiting, accepted: Option<u64> (required, nullable), total }`,
    `PruneStatusDto` snake_case `done | suspended | skipped`;
    `AccountDto.prune: Option<PruneStateDto>` (`required = true,
    nullable`), doc: statuses, 12 h delay, 10 % and 20 floor, what
    `accepted` means.
  - `ResyncRequest { confirm_prune: bool }` (`#[serde(default)]`);
    `request_resync` takes `Option<Json<ResyncRequest>>` so an empty
    body still works; doc lists the three new counters and explains
    `confirm_prune`.

- [ ] **Step 1: Write the failing tests**: application —
  `confirm_accepts_only_suspended_accounts` (one suspended, one done →
  one `accept_prune`, one audit entry by the device, both accounts
  requested); `no_confirm_accepts_nothing`. HTTP —
  `list_accounts_prune_null_then_each_status`;
  `set_account_history_answers_prune`;
  `request_resync_without_body_still_202`;
  `request_resync_with_confirm_prune_accepts`.
- [ ] **Step 2: Run** `cargo test -p application control` and
  `cargo test -p http` — Expected: FAIL.
- [ ] **Step 3: Implement**, then regenerate `api/openapi.json` and the
  client code in the same commit.
- [ ] **Step 4: Run** `mise run ci` — Expected: PASS (server and
  client: contract, svelte-check, build).
- [ ] **Step 5: Commit** `feat(http): expose the prune state and its confirmation`.

### Task 6: Documentation

**Files:**

- Modify: `README.md` (Sync section near line 245: the prune — when a
  mail leaves the index, 12 h, breaker 10 % and 20, `AccountDto.prune`,
  `confirm_prune`, the three counters; remove the lock mirror limit at
  lines ~297-302 and the "until the prune (#32)" notes at ~326 and
  ~408)
- Modify: `docs/superpowers/specs/2026-12-10-full-resync-design.md`
  ("Left to other issues": #32 → point to the prune spec)
- Modify: `docs/superpowers/specs/2026-12-09-lock-mirror-design.md`
  ("Known limits": point to the prune spec)
- Modify: `docs/superpowers/specs/2026-12-09-reconcile-design.md` (line
  ~404, #32 line)

- [ ] **Step 1:** Update the files; check every `#32` mention in
  `README.md` and `docs/` with `grep -rn '#32' README.md docs` still
  reads true.
- [ ] **Step 2: Run** `mise run ci` — Expected: PASS.
- [ ] **Step 3: Commit** `docs: document the removal of gone mails`.

### After the tasks (main session)

- File the backlog issue "notify when the prune breaker trips"
  (`issue-writer`), planned in phase #4 or `## Later` of #60.
- Comment on the client issue (after #77): display of
  `AccountDto.prune` and the confirm button.
- End-of-branch agents (`branch-reviewer`, `test-reviewer`,
  `issue-auditor`), fixes, `mise run ci`, then `pr-shepherd`
  (`Closes #32`).
