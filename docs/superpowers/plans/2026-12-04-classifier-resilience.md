# Classifier Resilience and Monthly Budget Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Put an application service, `ClassifierGate`, in front of the
`Classifier` port: pause on service failures with a 1 to 30 min delay,
enforce a monthly budget in exact nano-dollars per UTC month, publish
the 80 % and 100 % events once per month, and expose the state on
`GET /api/v1/classifier/status`.

**Architecture:** Pure rules (`Month`, `Budget`, `Backoff`) in `domain`;
a `ClassifierSpendRepository` port implemented by `sqlite` (table
`classifier_spend`); `ClassifierGate`, `MailFailures` and the
`ClassifierStatus` use case in `application`; `Deps.classifier` becomes
the gate; `CLAUDE_BUDGET` parsed in `app`; a route and an SSE event in
`http`.

**Tech Stack:** Rust (tokio, sqlx/SQLite, axum, utoipa, thiserror,
chrono), `mise run ci`.

**Spec:** `docs/superpowers/specs/2026-12-04-classifier-resilience-design.md`

Branch: `feat/classifier-resilience` (spec already committed).

## Global Constraints

- `domain` has no I/O crate; `application` depends only on `domain` and
  `ports`; the `app/tests/layering.rs` test must stay green.
- The application never calls `Classifier` directly once Task 6 lands:
  only `ClassifierGate` holds it.
- Money is `Cost`, an exact `u64` of nano-dollars; no float anywhere.
- The month is the UTC month, code `YYYY-MM`.
- Delay: 1 min, doubling, capped at 30 min; the error's `retry_at` wins
  when later and does not change the next delay.
- `CLAUDE_BUDGET`: integer 0..=1000 whole USD, default 0 = unlimited;
  error message contains "an integer from 0 to 1000".
- Only a cost with `billing == Billing::Api` is recorded.
- Never log mail content or a secret; `detail` only.
- Test data is invented; no network, no real clock, no `sleep`.
- Commits follow Conventional Commits, scopes from CLAUDE.md
  (`domain`, `sqlite`, `app`, `http`, `api`, `claude`), each ending with
  the session's `Co-Authored-By` and `Claude-Session` lines.
- Every task ends with `mise run ci:server` green (Task 7 with
  `mise run ci`, which needs `npm ci` in `client/` once).

## Review Focus

1. A failure while the pause is still running (two concurrent callers):
   the second failure must not shorten a longer pause already set (e.g.
   a 3 h `retry_at`). Test in Task 4.
2. A month that turns between the pre-check and the add: the cost lands
   in the month of the clock *after* the call (`Month::of(now)` read
   again). Test in Task 4.
3. A budget lowered at restart below what is already spent: the first
   call returns `OverBudget` and publishes `Reached` once (no `Warning`
   needed). Test in Task 4.
4. `Rejected` with a usage whose cost is `None` (local model) or with
   `Billing::Subscription`: nothing recorded, no `add` (only the
   pre-call read). Test in Task 4.
5. `CLAUDE_BUDGET` with spaces (`" 50 "`) is accepted like the other
   integer variables. Test in Task 6.

---

### Task 1: Domain rules: `Cost`, `Month`, `Budget`, `Backoff`

**Files:**

- Create: `server/crates/domain/src/budget.rs` (`Cost` moved here,
  `Month`, `Budget`, `BudgetLevel`, `BudgetAlert`, errors)
- Create: `server/crates/domain/src/backoff.rs`
- Modify: `server/crates/domain/src/lib.rs` (modules, re-exports, the
  module list in the crate doc)
- Modify: `server/crates/ports/src/classifier.rs:41-52` (remove `Cost`,
  `pub use domain::Cost;` so `ports::Cost` paths keep working)

**Interfaces:**

- Produces (all re-exported from `domain`):
  - `Cost` unchanged API (`from_nanodollars`, `nanodollars`, derives)
    plus `pub fn saturating_add(self, other: Cost) -> Cost`.
  - `pub struct Month { year: i32, month: u32 }` (Copy, Eq, Ord, Hash,
    Debug): `Month::of(DateTime<Utc>) -> Month`,
    `as_code(&self) -> String` (`"2026-12"`),
    `from_code(&str) -> Option<Month>` (exactly 4 digits, `-`, 2
    digits, month 1..=12).
  - `pub enum Budget { Unlimited, Monthly(Cost) }` (Copy, Eq, Debug):
    `Budget::from_dollars(u32) -> Result<Budget, BudgetOutOfRange>`
    (0 → `Unlimited`, 1..=1000 → `Monthly(dollars × 1_000_000_000)`),
    `Budget::DEFAULT = Unlimited`, `limit(&self) -> Option<Cost>`,
    `level(&self, spent: Cost) -> BudgetLevel`.
  - `pub enum BudgetLevel { Under, Warning, Reached }` with
    `alerts(self) -> &'static [BudgetAlert]` (`[]`, `[Warning]`,
    `[Warning, Reached]`). The spec's `mark(month, level, at)` takes a
    `BudgetAlert` instead: `Under` is never marked or published.
  - `pub enum BudgetAlert { Warning, Reached }` (Copy, Eq, Debug) with
    `as_code()` → `"warning"` / `"reached"`.
  - `BudgetOutOfRange` (thiserror, `"budget_out_of_range"`).
  - `backoff::MIN_DELAY = TimeDelta::minutes(1)`,
    `MAX_DELAY = TimeDelta::minutes(30)`,
    `pub fn next_delay(previous: Option<TimeDelta>) -> TimeDelta`,
    `pub fn pause_end(now: DateTime<Utc>, delay: TimeDelta, retry_at: Option<DateTime<Utc>>) -> DateTime<Utc>`.

- [ ] **Step 1: Write the failing tests** (in each new file's
  `#[cfg(test)] mod tests`)

```rust
#[test]
fn delays_double_to_the_cap() {
    let mut d = None;
    let got: Vec<i64> = (0..7).map(|_| { let n = next_delay(d); d = Some(n); n.num_minutes() }).collect();
    assert_eq!(got, [1, 2, 4, 8, 16, 30, 30]);
}
#[test]
fn pause_end_takes_the_later() {
    let now: DateTime<Utc> = "2026-12-04T10:00:00Z".parse().unwrap();
    assert_eq!(pause_end(now, TimeDelta::minutes(2), None), now + TimeDelta::minutes(2));
    let later = now + TimeDelta::hours(3);
    assert_eq!(pause_end(now, TimeDelta::minutes(2), Some(later)), later);
    let earlier = now + TimeDelta::seconds(10);
    assert_eq!(pause_end(now, TimeDelta::minutes(2), Some(earlier)), now + TimeDelta::minutes(2));
}
```

  In `budget.rs`:
  - `budget_from_dollars`: 0 → `Unlimited`; 1 →
    `Monthly(Cost::from_nanodollars(1_000_000_000))`; 1000 →
    `Monthly(Cost::from_nanodollars(1_000_000_000_000))`; 1001 →
    `Err(BudgetOutOfRange)`.
  - `levels_at_exact_thresholds` with budget 1 USD:
    `799_999_999` → `Under`; `800_000_000` → `Warning`;
    `999_999_999` → `Warning`; `1_000_000_000` and `5_000_000_000` →
    `Reached`; `Unlimited.level(Cost::from_nanodollars(u64::MAX))` →
    `Under`. Also budget 1000 USD at `800_000_000_000` → `Warning`
    (no overflow in `spent * 5`: use `u128` or `checked_mul`).
  - `alerts`: `Under` → `[]`, `Reached` → `[Warning, Reached]`.
  - `month_boundary`: `Month::of("2026-12-31T23:59:59.999Z")` →
    `"2026-12"`; `Month::of("2027-01-01T00:00:00Z")` → `"2027-01"`.
  - `month_codes`: round trip `"2026-03"`; `from_code` refuses
    `"2026-13"`, `"2026-00"`, `"2026-3"`, `"26-03"`, `"2026-03 "`.
  - `cost_saturating_add`: `u64::MAX - 1 + 5` → `u64::MAX`.
  - `alert_codes`: `Warning.as_code()` = `"warning"`, `Reached` →
    `"reached"`.

- [ ] **Step 2: Run, expect compile failure**

  Run: `cd server && cargo test -p domain`
  Expected: FAIL to compile (items not defined).

- [ ] **Step 3: Implement** the items above. `level` compares in `u128`:
  `spent >= limit` → `Reached`, `spent * 5 >= limit * 4` → `Warning`.
  Move `Cost` with its doc comment; `ports` keeps `pub use domain::Cost`.

- [ ] **Step 4: Run** `cd server && cargo test -p domain && cargo test -p ports` — PASS.

- [ ] **Step 5: Commit** `feat(domain): add the budget, month and backoff rules`

---

### Task 2: `Event::ClassifierBudget` and its SSE DTO

**Files:**

- Modify: `server/crates/domain/src/event.rs` (variant)
- Modify: `server/crates/http/src/events.rs` (`EventDto` variant,
  `BudgetAlertDto`, `forward` arm; `forward` has no wildcard, so the
  build fails until the arm exists); register `BudgetAlertDto` in the
  `components(schemas(…))` of `http/src/lib.rs` if utoipa does not pick
  it up through `EventDto`
- Test: `server/crates/http/tests/events.rs`
- Regenerate: `api/openapi.json` (`mise run openapi`), client types
  (`cd client && npm run generate`)
- Modify: `README.md` "Jobs and events" section (the new event)

**Interfaces:**

- Consumes: `BudgetAlert` (Task 1).
- Produces: `Event::ClassifierBudget(BudgetAlert)`; DTO
  `{"type": "classifier_budget", "level": "warning" | "reached"}`.

- [ ] **Step 1: Failing tests** in `server/crates/http/tests/events.rs`,
  shaped like `settings_changed_arrives_as_its_type` (`:98`):
  `classifier_budget_arrives_with_its_level` publishes
  `Event::ClassifierBudget(BudgetAlert::Reached)` on `h.bus` and asserts
  `data(&chunk) == json!({"type": "classifier_budget", "level":
  "reached"})`; same for `Warning` → `"warning"`.
- [ ] **Step 2: Run** `cd server && cargo test -p http-api --test events` — FAIL
  to compile (variant missing).
- [ ] **Step 3: Implement** the variant, `BudgetAlertDto`
  (`rename_all = "snake_case"`), the arm in `forward`, schema
  registration. README: one bullet in "Jobs and events": the event is a
  hint to reload `GET /api/v1/classifier/status` (route lands in Task 7;
  write the sentence now).
- [ ] **Step 4: Run** `mise run openapi`, then `mise run ci:server` and
  `cd client && npm run check:contract` — PASS; `git diff api/` shows
  only the new schema.
- [ ] **Step 5: Commit** `feat(api): add the classifier budget event`
  (includes `api/openapi.json` and generated client types).

---

### Task 3: `ClassifierSpendRepository` port, SQLite adapter, fake

**Files:**

- Create: `server/crates/ports/src/classifier_spend.rs` (+ `lib.rs`
  module, re-export, crate doc line)
- Create: `server/crates/adapters/sqlite/migrations/0007_classifier_spend.sql`
- Create: `server/crates/adapters/sqlite/src/classifier_spend.rs`
  (+ `lib.rs` module)
- Modify: `server/crates/adapters/sqlite/src/schema_tests.rs` (table and
  `CHECK`s)
- Modify: `server/crates/application/src/testing.rs`
  (`InMemoryClassifierSpend`, implementing the port with
  `Cost::saturating_add`)

**Interfaces:**

- Consumes: `Month`, `Cost`, `BudgetAlert` (Task 1); `RepositoryError`
  (`ports/src/devices.rs:31`).
- Produces:

```rust
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonthSpend {
    pub spent: Cost,
    pub warned_at: Option<DateTime<Utc>>,
    pub reached_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait ClassifierSpendRepository: Send + Sync {
    /// Zero and no marks when the month has no row; creates nothing.
    async fn spend(&self, month: Month) -> Result<MonthSpend, RepositoryError>;
    /// Adds atomically; returns the new total and marks.
    async fn add(&self, month: Month, cost: Cost, at: DateTime<Utc>) -> Result<MonthSpend, RepositoryError>;
    /// Sets `warned_at` or `reached_at` when unset; `true` when this call set it.
    async fn mark(&self, month: Month, alert: BudgetAlert, at: DateTime<Utc>) -> Result<bool, RepositoryError>;
}
```

  `InMemoryClassifierSpend::new()`, with `fail_reads()`, `fail_adds()`,
  `fail_marks()`, `set(month, MonthSpend)` (seed), `get(month) ->
  MonthSpend`, `calls() -> usize` (any method), following
  `InMemorySettings`' style.

- [ ] **Step 1: Failing tests** in `sqlite/src/classifier_spend.rs`
  (using `test_store()`):
  - `spend_of_an_empty_month_is_zero_and_creates_no_row` (then
    `SELECT COUNT(*) FROM classifier_spend` = 0);
  - `add_creates_then_accumulates`: add 300, add 700 → `spent` 1000;
    another month stays 0;
  - `concurrent_adds_are_all_counted`: 20 `add(…, 1_000)` spawned on a
    `tokio::task::JoinSet` over an `Arc<Store>` (no new dev-dependency)
    → 20_000;
  - `mark_sets_once`: `mark(Warning)` → `true`, again → `false`,
    `mark(Reached)` → `true`; `spend()` returns both dates; `mark` on a
    month with no row creates it with `spent` 0;
  - `cost_above_i64_max_is_refused`: `add(Cost::from_nanodollars(u64::MAX))`
    → `Err`, total unchanged.
  - `schema_tests`: inserting `month = '2026-13x'` or `nanodollars = -1`
    fails the `CHECK`.
  - In `testing.rs`: none beyond what Task 4 exercises.
- [ ] **Step 2: Run** `cd server && cargo test -p sqlite classifier_spend` — FAIL.
- [ ] **Step 3: Implement.** Migration as in the spec's Storage section
  (`month TEXT PRIMARY KEY CHECK (month GLOB '[0-9][0-9][0-9][0-9]-[0-1][0-9]')`,
  `nanodollars INTEGER NOT NULL DEFAULT 0 CHECK (nanodollars >= 0)`,
  `warned_at TEXT`, `reached_at TEXT`, `updated_at TEXT NOT NULL`), with
  a header comment saying why it is not in `settings`. `add`:
  `INSERT … VALUES (?, ?, ?) ON CONFLICT (month) DO UPDATE SET
  nanodollars = nanodollars + excluded.nanodollars, updated_at =
  excluded.updated_at RETURNING nanodollars, warned_at, reached_at` on
  `self.write()`. `mark`, in one transaction: `INSERT … ON CONFLICT
  (month) DO NOTHING`, then `UPDATE classifier_spend SET warned_at = ?
  WHERE month = ? AND warned_at IS NULL` (or the same on `reached_at`:
  two static queries chosen by `alert`, never a formatted column name);
  `true` when `rows_affected() == 1`. Dates through `crate::time`'s
  writer and reader; a negative stored total or unreadable date → a
  file-local `fn corrupt(what: &str) -> RepositoryError`, as each
  sqlite module defines its own (e.g. `settings.rs:15`).
- [ ] **Step 4: Run** `mise run ci:server` — PASS.
- [ ] **Step 5: Commit** `feat(sqlite): store the classifier's monthly spend`

---

### Task 4: `ClassifierGate`

**Files:**

- Create: `server/crates/application/src/classifier/mod.rs`,
  `.../classifier/gate.rs` (+ `lib.rs` module and doc line)
- Modify: `server/crates/application/src/testing.rs` (helpers to build a
  `ClassifyRequest` and a `Usage` with a cost, if not present)

**Interfaces:**

- Consumes: `Classifier`, `ClassifyRequest`, `ClassifierOutcome`,
  `ClassifierError`, `Usage`, `Billing` (ports); `Clock`, `EventBus`;
  Task 1 rules; Task 3 port.
- Produces:

```rust
pub struct ClassifierGate { /* Arc ports, Budget, Mutex<PauseState> */ }

impl ClassifierGate {
    pub fn new(
        classifier: Arc<dyn Classifier>,
        clock: Arc<dyn Clock>,
        spend: Arc<dyn ClassifierSpendRepository>,
        events: Arc<dyn EventBus>,
        budget: Budget,
    ) -> ClassifierGate;
    pub async fn classify(&self, request: &ClassifyRequest) -> Result<ClassifierOutcome, GateError>;
    /// The pause end, only when in the future.
    pub fn paused_until(&self) -> Option<DateTime<Utc>>;
    pub fn budget(&self) -> Budget;
}

#[derive(Debug, thiserror::Error)]
pub enum GateError {
    #[error("classifier_paused")] Paused { until: DateTime<Utc> },
    #[error("classifier_over_budget")] OverBudget,
    #[error(transparent)] Classifier(ClassifierError),
    #[error("classifier_spend_storage")] Storage(RepositoryError),
}
```

Order inside `classify` is the spec's Application section, steps 1–6.
Points the spec leaves to the code, decided here:

- Step 4 reads `Month::of(clock.now())` again after the call (Review
  Focus 2).
- Step 5, failure: `delay = next_delay(delay)`; new end =
  `pause_end(now, delay, retry_at)`; `paused_until = max(existing
  paused_until, new end)` (Review Focus 1). Success (`Ok`, `Rejected`):
  `delay = None`, `paused_until = None`.
- The mutex is a `std::sync::Mutex`, locked in short blocks, never
  across `.await`.
- Logs: `warn!` on pause (detail, until), `error!` on a swallowed
  storage error, `info!` when an alert is published.

- [ ] **Step 1: Failing tests** in `gate.rs` (`#[tokio::test]`,
  `FixedClock` at `2026-12-04T10:00:00Z`, `ScriptedClassifier`,
  `RecordingBus`, `InMemoryClassifierSpend`, a 1 USD budget unless
  said; `usage(cost_nanos, Billing::Api)` helper):
  - `records_the_cost_of_every_answer`: `Classified` 100, `NoAnswer`
    200, `Rejected{usage: Some(300)}` → spend 600; returns are `Ok`,
    `Ok`, `Err(Classifier(Rejected))`.
  - `records_nothing_without_an_api_cost`: `Rejected{usage: None}`,
    usage with `cost: None`, usage with `Billing::Subscription` and a
    cost → `spend.calls()` counts only the pre-check reads, spend 0
    (Review Focus 4).
  - `unavailable_pauses_and_blocks_calls`: `Unavailable{retry_at: None}`
    → `paused_until() == now + 1 min`; next `classify` →
    `Paused{until}` and `classifier.requests().len()` unchanged.
  - `delays_grow_to_the_cap`: loop: fail, advance clock past the
    pause; observed pauses 1, 2, 4, 8, 16, 30, 30 min.
  - `retry_at_wins_without_changing_the_sequence`: first failure with
    `retry_at = now + 3 h` → paused 3 h; advance 3 h; plain failure →
    paused 2 min.
  - `failed_pauses_rejected_does_not`.
  - `success_resets_the_delay`: fail (1 min), advance, fail (2 min),
    advance, success, fail → 1 min.
  - `missing_api_key_pauses`: `Unavailable{detail:
    "anthropic_api_key_missing", retry_at: None}` → paused.
  - `concurrent_failure_keeps_the_longer_pause` (Review Focus 1): the
    pause update is a private `fn on_failure(&self, now, retry_at:
    Option<DateTime<Utc>>)`; call it with `retry_at = now + 3 h`, then
    with `None` (a second call that was already in flight) →
    `paused_until()` stays `now + 3 h`.
  - `crossing_80_then_100_publishes_each_once`: spend seeded 700_000_000;
    classify costing 100_000_000 → bus `[ClassifierBudget(Warning)]`;
    another costing 100_000_000 → no new event; one costing
    200_000_000 → `Reached`; next `classify` → `OverBudget`, classifier
    not called, no new event.
  - `one_call_can_publish_both`: 700_000_000 + 400_000_000 → events
    `[Warning, Reached]` in that order.
  - `over_budget_at_start_publishes_reached_once` (Review Focus 3):
    seeded 2_000_000_000, no marks → `OverBudget`, events `[Reached]`;
    again → `OverBudget`, no new event.
  - `marks_already_set_are_not_published`: seeded with `warned_at` set,
    crossing 80 % again → no event.
  - `new_month_starts_from_zero`: reached in December; clock to
    `2027-01-01T00:00:00Z` → call goes through; crossing 80 % in
    January publishes `Warning` again.
  - `cost_lands_in_the_month_after_the_call` (Review Focus 2): a
    `Classifier` fake that advances the `FixedClock` to January inside
    `classify` (small test-local struct) → spend recorded on `2027-01`.
  - `unlimited_never_refuses_and_still_records`: `Budget::Unlimited`,
    spend seeded at `u64::MAX / 2` → call goes through, spend grows, no
    event, and no pre-check read (`calls()` = 1, the add).
  - `storage_error_before_the_call_defers`: `fail_reads()` →
    `Err(Storage)`, classifier not called.
  - `storage_error_after_the_call_keeps_the_answer`: `fail_adds()` →
    `Ok(Classified)`; and with spend seeded at 700_000_000,
    `fail_marks()` and a call costing 200_000_000 → `Ok(Classified)`,
    no event.
  - `mark_error_still_refuses`: seeded over budget, `fail_marks()` →
    `OverBudget`, classifier not called, no event.
- [ ] **Step 2: Run** `cd server && cargo test -p application classifier::gate` — FAIL.
- [ ] **Step 3: Implement** `ClassifierGate` as specified.
- [ ] **Step 4: Run** `mise run ci:server` — PASS.
- [ ] **Step 5: Commit** `feat(claude): add the classifier gate with pause and budget`

---

### Task 5: `MailFailures`

**Files:**

- Create: `server/crates/application/src/classifier/failures.rs`

**Interfaces:**

- Produces:

```rust
pub const MAX_MAIL_TRIES: u32 = 3;
pub enum Verdict { Retry, GiveUp }
pub struct MailFailures<K: Hash + Eq> { /* Mutex<HashMap<K, u32>> */ }
impl<K: Hash + Eq> MailFailures<K> {
    pub fn new() -> Self;
    /// Counts one `Failed`; `GiveUp` at the third, which clears the key.
    pub fn record(&self, key: K) -> Verdict;
    /// On success or rejection.
    pub fn clear(&self, key: &K);
}
```

- [ ] **Step 1: Failing tests:** `record` ×3 → `Retry, Retry, GiveUp`;
  a 4th → `Retry` (cleared at give-up); `record, record, clear, record`
  → `Retry`; keys `"a"` and `"b"` independent
  (`test_claude_resilience.py` step 4).
- [ ] **Step 2: Run** `cd server && cargo test -p application failures` — FAIL.
- [ ] **Step 3: Implement**, with `impl Default` (clippy's
  `new_without_default`) and `Verdict` deriving `Debug, PartialEq, Eq`.
  Doc comment: lost on restart (as Mailbot), for #22; only `Failed`
  reaches it (`Unavailable` and `Paused` defer, `Rejected` clears).
- [ ] **Step 4: Run** `mise run ci:server` — PASS.
- [ ] **Step 5: Commit** `feat(claude): count classification failures per mail`

---

### Task 6: `CLAUDE_BUDGET`, `Deps` and wiring

**Files:**

- Modify: `server/crates/app/src/config.rs` (`KNOWN_VARIABLES` to 17,
  `Config.budget: Budget`, `Parser::budget`, tests)
- Modify: `server/crates/application/src/deps.rs` (`classifier:
  Arc<ClassifierGate>`, new `classifier_spend: Arc<dyn
  ClassifierSpendRepository>`)
- Modify: `server/crates/app/src/main.rs:81-108`: hoist the bus and the
  clock out of the `Deps` literal (`let events = Arc::new(MemoryBus::new(CAPACITY))`),
  build the gate from the classifier, the clock, `store.clone()`, the
  bus and `config.budget`; `classifier_spend: store.clone()`. Same in its
  test `Deps` (~`:381-399`).
- Modify: `server/crates/application/src/testing.rs`: `pub fn
  idle_gate() -> Arc<ClassifierGate>` (a `ScriptedClassifier`, its own
  `FixedClock`, `InMemoryClassifierSpend`, `RecordingBus`,
  `Budget::Unlimited`) for the `Deps` literals whose tests never
  classify.
- Modify: every other `Deps { … }` literal: `application/src/{audit/list_audit.rs,
  audit/purge_audit.rs, senders/mod.rs, jobs/mod.rs, settings/mod.rs,
  devices/mod.rs}`, `http/tests/common/mod.rs:92`, `http/tests/events.rs`
  (`grep -rn 'Deps {' server/crates` must list no site left with
  `ScriptedClassifier` as `classifier`). In `http/tests/common/mod.rs`,
  `harness_parts` takes a `Budget` and keeps the gate's
  `Arc<InMemoryClassifierSpend>`, `Arc<ScriptedClassifier>` and
  `Arc<ClassifierGate>` in `Harness` (`spend`, `classifier`, `gate`),
  built on the harness' own clock and
  bus; existing helpers pass `Budget::Unlimited`, a new
  `harness_with_budget(Budget)` is added for Task 7.
- Modify: `README.md` (Configuration table row after
  `AUDIT_RETENTION_DAYS`), `.env.example`

**Interfaces:**

- Consumes: Tasks 1, 3, 4.
- Produces: `Deps.classifier: Arc<ClassifierGate>`,
  `Deps.classifier_spend: Arc<dyn ClassifierSpendRepository>`,
  `Config.budget: Budget`.

- [ ] **Step 1: Failing test** `claude_budget_bounds` in `config.rs`,
  shaped like `audit_retention_bounds` (`:737`): unset →
  `Budget::Unlimited`; `"0"` → `Unlimited`; `"1000"` →
  `Budget::Monthly(Cost::from_nanodollars(1_000_000_000_000))`;
  `" 50 "` → `Monthly(Cost::from_nanodollars(50_000_000_000))`
  (Review Focus 5); `"1001"`, `"-1"`, `"abc"`, `"1.5"` → one error on
  `CLAUDE_BUDGET` containing `"0 to 1000"`.
- [ ] **Step 2: Run** `cd server && cargo test -p app config` — FAIL.
- [ ] **Step 3: Implement** `Parser::budget(&mut self, name) -> Budget`
  (`u32` parse then `Budget::from_dollars`, message
  `"an integer from 0 to 1000"`), the `Deps` change and every
  construction site. README row: `| \`CLAUDE_BUDGET\` | \`0\` | Whole US
  dollars per UTC month the classifier may spend through the API (0 to
  1000, 0 = unlimited). Counted from the price table of the adapter;
  the Claude subscription never counts. |` and `.env.example`
  `# CLAUDE_BUDGET=0` with a one-line comment.
- [ ] **Step 4: Run** `mise run ci:server` — PASS (layering test
  included).
- [ ] **Step 5: Commit** `feat(app): wire the classifier gate and CLAUDE_BUDGET`

---

### Task 7: `ClassifierStatus` and `GET /api/v1/classifier/status`

**Files:**

- Create: `server/crates/application/src/classifier/status.rs`
- Create: `server/crates/http/src/classifier.rs` (+ `lib.rs`:
  `.merge(classifier::routes())`, schemas)
- Modify: `server/crates/http/src/state.rs` (`classifier_status:
  Arc<ClassifierStatus>`)
- Create: `server/crates/http/tests/classifier.rs` (pattern of the
  existing route tests)
- Regenerate: `api/openapi.json` (`mise run openapi`), client types
  (`cd client && npm run generate`)
- Modify: `README.md`: a "Classifier budget and pause" section after
  "Jobs and events": what the budget counts (every API cost, refusals
  included; not the subscription), the UTC month, the 80 % and 100 %
  events, the pause (1 to 30 min, `retry-after`), over budget = indexed
  without AI, the status route.

**Interfaces:**

- Consumes: `Deps.classifier` (gate: `paused_until()`, `budget()`),
  `Deps.classifier_spend` (`spend(Month::of(clock.now()))`),
  `Deps.clock`; `harness_with_budget` (Task 6).
- Produces:

```rust
pub struct ClassifierStatusView {
    pub month: Month, pub spent: Cost, pub budget: Budget,
    pub warned: bool, pub reached: bool,
    pub paused_until: Option<DateTime<Utc>>,
}
pub struct ClassifierStatus(Deps);
impl ClassifierStatus {
    pub fn new(deps: Deps) -> Self;
    pub async fn execute(&self) -> Result<ClassifierStatusView, RepositoryError>;
}
```

  DTO `ClassifierStatusDto { month: String, spent_nanodollars: u64,
  budget_nanodollars: Option<u64> (required, nullable),
  warned: bool, reached: bool, paused_until: Option<String> (RFC 3339
  UTC, required, nullable) }`, `operation_id = "get_classifier_status"`,
  responses 200, 401, 500 as in `http/src/settings.rs`.

- [ ] **Step 1: Failing tests:**
  - application: `status_reads_without_writing` (empty month → spent 0,
    marks false, `calls()` = 1, the read);
    `status_reports_marks_and_pause` (seeded spend with both marks,
    gate paused by one `Unavailable` → `paused_until` set).
  - http: `GET /api/v1/classifier/status` without token → 401; with
    token, unlimited (the harness clock is `2026-01-01T00:00:00Z`) →
    `{"month":"2026-01","spent_nanodollars":0,
    "budget_nanodollars":null,"warned":false,"reached":false,
    "paused_until":null}` (exact JSON); with a 5 USD budget →
    `"budget_nanodollars":5000000000` (`harness_with_budget`); with
    `h.spend.fail_reads()` → 500 (limited budget: an unlimited one
    still reads the spend for the status); after
    `h.classifier.push(Err(Unavailable{…}))` and one
    `h.gate.classify(&request)`, `paused_until` is 1 min after the
    harness clock, in the RFC 3339 format the `Job` DTO uses.
- [ ] **Step 2: Run** `cd server && cargo test -p application classifier::status && cargo test -p http-api --test classifier` — FAIL.
- [ ] **Step 3: Implement** the use case, DTO, route, state field,
  README section.
- [ ] **Step 4: Run** `mise run openapi`, then `mise run ci` — PASS.
- [ ] **Step 5: Commit** `feat(http): expose the classifier budget and pause status`
  (with `api/openapi.json` and generated client types).

---

### Task 8: Issue comments (main session)

- [ ] On #21: the 2 per-call retries are dropped (spec "Dropped"); the
  60 s timeout and `MAX_BODY_CHARS` were done in #19b; link the spec.
- [ ] On #22 and #18: call `ClassifierGate::classify`, never the port;
  map `Paused` and `Storage` → defer the mail, `OverBudget` → index
  without AI (reason code for the budget), `Rejected` → index without
  AI and `MailFailures::clear`, `Failed` → `MailFailures::record`
  (`GiveUp` → index without AI); `Unavailable` → defer. Refs the spec.
- [ ] Then the end-of-branch agents (CLAUDE.md "Branches and pull
  requests").
