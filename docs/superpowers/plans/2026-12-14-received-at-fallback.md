# Plausible Reception Date Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every fetched Gmail mail gets a plausible `received_at`, and rows already stored with an implausible one are repaired by the daily inventory.

**Architecture:** A pure rule in `domain` picks the first plausible date among the provider's date, the `Date` header and "now". The Gmail adapter feeds it both sources. The inventory re-fetches a matched row whose stored date is below the floor and rewrites it through a guarded repository method.

**Tech Stack:** Rust, chrono 0.4 (`std` only, `parse_from_rfc2822`), sqlx/SQLite, tokio tests, wiremock (gmail tests).

**Spec:** `docs/superpowers/specs/2026-12-14-received-at-fallback-design.md`

Closes #133.

## Global Constraints

- Floor: `2000-01-01T00:00:00Z`, plausible itself. Future margin: one day; `now + 1 day` is plausible, one millisecond more is not.
- Candidate order: provider date, then `Date` header, then `now` (`FirstSeen`). No mail is refused for its date.
- `domain` stays pure: `now` is a parameter, no clock, no I/O crate.
- No migration, no schema change, no new crate, no change to `api/openapi.json`.
- Logs carry the account id and codes only: never a mail id, a subject or a header value.
- Test data is invented. No test touches the network (wiremock and fakes only).
- Every commit follows Conventional Commits with scopes from `CLAUDE.md` (`domain`, `gmail`, `sqlite`, `app`), ends with the session's attribution lines, and carries `Refs: #133`.
- Each task ends with `mise run ci:server` green (run from the repository root).

## Review Focus

1. A `Date` header with a trailing comment or zone name, `Mon, 1 Dec 2025 10:00:00 +0100 (CET)`: parsed, or falls back to `now` without failing the fetch. Task 3 pins it.
2. An `internalDate` that is a JSON number rather than a string, or negative (`"-1"`): treated as missing, no `unreadable`. Task 3 pins `"-1"`.
3. The repair when the re-fetched date equals the stored one (a provider or fake that bypasses the rule): no write, no count, and no loop beyond one fetch per inventory. Task 4 pins it.
4. The repair on a row matched by message key whose stored provider id is stale: fetch uses the mailbox entry's id. Task 4 pins it.
5. A repair racing a correction: `repair_received_at` on a row already above the floor returns `false` and writes nothing. Task 2 pins it.

---

### Task 1: The plausibility rule in `domain`

**Files:**
- Create: `server/crates/domain/src/received.rs`
- Modify: `server/crates/domain/src/lib.rs` (add `pub mod received; pub use received::*;` beside the others)

**Interfaces:**
- Produces:
  - `pub const RECEIVED_FLOOR: DateTime<Utc>` (2000-01-01T00:00:00Z; build it with a `const` constructor, or expose `pub fn received_floor() -> DateTime<Utc>` if chrono 0.4 cannot do it in `const`; later tasks call whichever exists, named `received_floor()` in this plan).
  - `pub const RECEIVED_FUTURE_MARGIN: TimeDelta` (one day).
  - `pub fn is_plausible_received(at: DateTime<Utc>, now: DateTime<Utc>) -> bool`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum ReceivedSource { Provider, DateHeader, FirstSeen }` with `pub fn code(self) -> &'static str` returning `"provider"`, `"date_header"`, `"first_seen"`.
  - `pub fn received_at(provider: Option<DateTime<Utc>>, header: Option<DateTime<Utc>>, now: DateTime<Utc>) -> (DateTime<Utc>, ReceivedSource)`.

- [ ] **Step 1: Write the failing tests** in `received.rs` (`#[cfg(test)] mod tests`), with `now = 2026-06-01T00:00:00Z`:
  - `plausible_provider_date_wins`: provider 2026-05-31, header 2026-05-01 → `(provider, Provider)`.
  - `epoch_provider_falls_back_to_header`: provider 1970-01-01, header 2026-05-01 → `(header, DateHeader)`.
  - `missing_provider_falls_back_to_header`: `None`, header 2026-05-01 → `(header, DateHeader)`.
  - `nothing_plausible_gives_now`: provider 1970, header 2027-01-01 → `(now, FirstSeen)`; `None, None` → `(now, FirstSeen)`.
  - `floor_is_inclusive`: `is_plausible_received(received_floor(), now)` true; minus 1 ms false.
  - `margin_is_inclusive`: `now + RECEIVED_FUTURE_MARGIN` true; plus 1 ms false.
  - `source_codes`: the three `code()` strings above.
- [ ] **Step 2:** `cargo test -p domain received` from `server/`: FAIL (module missing).
- [ ] **Step 3:** Implement the items above, with doc comments pointing to the spec's intent (a provider may return epoch 0).
- [ ] **Step 4:** `cargo test -p domain received`: PASS. Then `mise run ci:server`.
- [ ] **Step 5: Commit** `feat(domain): pick a plausible reception date`.

### Task 2: `repair_received_at` in the repository (opus: database)

**Files:**
- Modify: `server/crates/ports/src/mails.rs` (trait `MailRepository`, after `prune`)
- Modify: `server/crates/adapters/sqlite/src/mails.rs` (`impl MailRepository for Store`, and its tests)
- Modify: `server/crates/application/src/testing.rs` (`impl MailRepository for InMemoryMails`, ~line 2534)
- Modify: `server/crates/adapters/sqlite/README.md` (the `impl MailRepository for Store` list, ~line 173-215)

**Interfaces:**
- Produces: `async fn repair_received_at(&self, id: MailId, received_at: DateTime<Utc>, floor: DateTime<Utc>) -> Result<bool, RepositoryError>;`
  Doc: "Rewrites the reception date of a row whose stored date is before `floor`. Returns whether the row changed. No audit entry: the date is not a user-visible action."

- [ ] **Step 1: Write the failing sqlite tests** (same style as the existing `mails.rs` tests; seed a row, set its date with the existing test helper or `UPDATE mails SET received_at` as `mails.rs:1697` does):
  - `repair_received_at_rewrites_a_row_below_the_floor`: stored `1970-01-01T00:00:00.000Z`, call with `2026-01-01T00:00:00Z` and floor 2000-01-01 → `Ok(true)`, re-read row date is `2026-01-01T00:00:00.000Z`.
  - `repair_received_at_leaves_a_plausible_row`: stored `2025-12-31T00:00:00.000Z` → `Ok(false)`, date unchanged.
  - `repair_received_at_leaves_a_row_at_the_floor`: stored exactly the floor → `Ok(false)` (the guard is strict `<`).
  - `repair_received_at_on_an_unknown_id_is_false`.
- [ ] **Step 2:** `cargo test -p sqlite repair_received_at`: FAIL to compile.
- [ ] **Step 3:** Add the trait method; implement in sqlite as one `UPDATE mails SET received_at = ? WHERE id = ? AND received_at < ?` on the write pool, binding both dates through `to_db` (text comparison is valid: same fixed format). Implement in `InMemoryMails` with the same guard, and add an in-memory unit test mirroring the first two sqlite cases if `testing.rs` has tests for its fakes; otherwise the Task 4 tests cover it.
- [ ] **Step 4:** `cargo test -p sqlite repair_received_at`: PASS; `mise run ci:server`.
- [ ] **Step 5:** Add one line to `adapters/sqlite/README.md` describing `repair_received_at` and its guard.
- [ ] **Step 6: Commit** `feat(sqlite): repair a stored reception date below the floor`.

### Task 3: Gmail falls back to the `Date` header, then to now

**Files:**
- Modify: `server/crates/adapters/gmail/src/message.rs:28-41` (`parse`)
- Modify: `server/crates/adapters/gmail/src/http.rs` (`impl Api`: add `pub(crate) fn now(&self) -> DateTime<Utc>` delegating to `self.core.now()`)
- Modify: `server/crates/adapters/gmail/src/provider.rs:259-276` (`fetch` passes `self.api.now()`)
- Test: `server/crates/adapters/gmail/tests/read.rs` (with `fetch_edited`, `read.rs:81`)
- Modify: `docs/superpowers/specs/2026-12-08-gmail-adapter-design.md:110` and the gmail adapter README if it states the date source

**Interfaces:**
- Consumes: `domain::received_at`, `domain::ReceivedSource` (Task 1).
- Produces: `pub(crate) fn parse(account: AccountId, id: &ProviderMailId, message: &Value, labels: &[Label], now: DateTime<Utc>) -> Result<FetchedMail, MailProviderError>`.

- [ ] **Step 1: Write the failing tests** in `tests/read.rs`. The test clock is `common::now()` = 2026-01-01T00:00:00Z; push headers as the existing tests do (`json!({"name": "Date", "value": ...})` into `payload.headers`):
  - `internal_date_zero_without_date_header_is_now`: `internalDate` `"0"` → `meta.received_at == common::now()`.
  - `internal_date_zero_uses_the_date_header`: `"0"` + `Date: Wed, 31 Dec 2025 10:00:00 +0100` → `2025-12-31T09:00:00Z`.
  - `internal_date_zero_with_an_invalid_date_header_is_now`: `"0"` + `Date: not a date` → `now`.
  - `missing_internal_date_uses_the_date_header`: key removed + valid `Date` → that date (was `gmail_response_unreadable`).
  - `negative_internal_date_is_missing`: `"-1"` + no header → `now`.
  - `future_date_header_is_now`: `"0"` + `Date: Fri, 1 Jan 2027 00:00:00 +0000` → `now`.
  - `date_header_with_a_comment`: `"0"` + `Date: Wed, 31 Dec 2025 10:00:00 +0100 (CET)` → `2025-12-31T09:00:00Z` if chrono accepts it; if it does not, assert `now` and note it in the test name (`..._falls_back`) — either way the fetch succeeds.
  - `valid_internal_date_wins_over_date_header`: fixture's `internalDate` + `Date: Wed, 31 Dec 2025 10:00:00 +0000` → `2026-01-01T12:00:00Z`.
  - `fallback_is_logged_without_mail_id`: with the crate's existing log capture (if gmail tests have none, use `tracing_subscriber` test writer as `application` does), `"0"` + valid `Date` logs `received_at_fallback` and `date_header`, and the output contains neither `m1` nor the header value.
- [ ] **Step 2:** `cargo test -p gmail --test read`: the new tests FAIL.
- [ ] **Step 3:** In `parse`: `internalDate` becomes `Option<DateTime<Utc>>` (no `unreadable` for it); read `header(&headers, "date")`, `DateTime::parse_from_rfc2822(value.trim())` → `with_timezone(&Utc)`; call `domain::received_at(provider, header, now)`; when the source is not `Provider`, `info!(account = account.get(), source = source.code(), code = "received_at_fallback", "gmail: reception date fallback")`. Update the unit-test call sites of `parse`, if any.
- [ ] **Step 4:** `cargo test -p gmail`: PASS; `mise run ci:server`.
- [ ] **Step 5:** In the Gmail spec, change "date from `internalDate`" to "date from `internalDate`, falling back to the `Date` header then first seen (`2026-12-14-received-at-fallback-design.md`)", listed under "Changed from Mailbot".
- [ ] **Step 6: Commit** `fix(gmail): fall back when internalDate is missing or implausible`.

### Task 4: The inventory repairs implausible stored dates

**Files:**
- Modify: `server/crates/application/src/sync/inventory.rs` (`InventoryCounts` ~line 27, `execute` ~line 230, `run` row loop ~line 370-420, tests)
- Modify: `README.md` (repository root, the resync/sync log section ~line 386-470) only if it lists inventory log codes; add `received_at_repaired` and `received_at_repair_failed` there

**Interfaces:**
- Consumes: `domain::{is_plausible_received, received_floor}` (Task 1); `MailRepository::repair_received_at` (Task 2); `MailProvider::fetch` (existing).
- Produces: `InventoryCounts::dates_repaired: usize`.

- [ ] **Step 1: Write the failing tests** in `inventory.rs`'s test module, using the existing fixture (`seed`, `seed_keyed`, `f.calls()` which records `"fetch <id>"`, `capture_warnings`/`LOGS`). Seed rows dated 1970-01-01 by passing that date to the seeding helper (or by setting `received_at` on the seeded meta); give the fake provider a fetchable mail with a plausible date:
  - `implausible_matched_row_is_refetched_and_repaired`: one 1970 row present in the inventory, fetch returns 2025-12-30 → calls contain `fetch <id>`, stored date is 2025-12-30, `done(&f).dates_repaired == 1`.
  - `plausible_row_is_not_fetched`: a row dated within the last week → no `fetch` call.
  - `unmatched_implausible_row_is_not_fetched`: 1970 row absent from the inventory → no `fetch`.
  - `gone_implausible_row_is_not_fetched`: 1970 row with `gone_since` set, matched or not → no `fetch`.
  - `pruned_row_is_not_fetched`: 1970 row pruned in the same pass → no `fetch`.
  - `repair_fetches_the_mailbox_id`: a row seeded with `seed_keyed` under a stale provider id, matched by key to an inventory entry with a new id → the call is `fetch <new id>`.
  - `failed_repair_fetch_logs_and_continues`: fetch fails (`Failed`) → warning with `received_at_repair_failed`, the account id and no mail id; row date unchanged; the rest of the pass done (`counts.failed == false`, other rows reconciled).
  - `same_date_is_not_counted`: fetch returns the stored 1970 date → `dates_repaired == 0`.
- [ ] **Step 2:** `cargo test -p application inventory`: the new tests FAIL.
- [ ] **Step 3:** In `run`'s row loop, after the `match step` block: when `!pruned`, `found` is `Some(entry)`, `!row.stored.is_gone()` and `!is_plausible_received(row.stored.received_at, deps.clock.now())`, call `provider.fetch(&entry.<provider id field>)`. On `Ok(f)` with `f.meta.received_at != row.stored.received_at`, call `deps.mails.repair_received_at(row.id, f.meta.received_at, received_floor())` and add 1 to `dates_repaired` when it returns `true`. On `Err(e)`, `warn!(account = account.id.get(), code = "received_at_repair_failed", error = error_code(&e), "sync: reception date not repaired")` (reuse the crate's existing error-code helper) and continue. In `execute`, when `dates_repaired > 0`, `info!(account, repaired = n, code = "received_at_repaired", "sync: reception dates repaired")`. A stop signal checked at the top of the row iteration already covers the extra fetch.
- [ ] **Step 4:** `cargo test -p application`: PASS; `mise run ci:server`.
- [ ] **Step 5:** Update the root `README.md` log codes if it lists inventory codes; otherwise no doc change in this task.
- [ ] **Step 6: Commit** `fix(app): repair implausible reception dates in the inventory`.
