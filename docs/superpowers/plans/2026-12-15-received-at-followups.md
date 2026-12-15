# Reception date follow-ups Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Never take a mail's reception date from its `Date` header (#151), repair stored dates beyond the future margin, and cover the repair loop's untested branches (#152).

**Architecture:** The plausibility rule stays in `domain/src/received.rs` and gains `received_ceiling`; the Gmail adapter drops the header source; the inventory repair (`application/src/sync/inventory.rs`) and `MailRepository::repair_received_at` (ports, sqlite, in-memory fake) take both bounds.

**Tech Stack:** Rust workspace in `server/`, chrono, sqlx (SQLite), tokio tests, wiremock (Gmail tests).

**Spec:** `docs/superpowers/specs/2026-12-15-received-at-followups-design.md`

Worktree: `~/Developer/Cyboooooorg/um-fix-received-at-followups`, branch `fix/received-at-followups`. Paths below are relative to `server/crates/` unless they start with `docs/` or `README.md`.

## Global Constraints

- Floor: 2000-01-01T00:00:00Z inclusive (`received_floor()`, unchanged).
- Ceiling: `now + RECEIVED_FUTURE_MARGIN` (one day), inclusive.
- Chain: provider date if plausible, else `(now, FirstSeen)`. No `Date` header source.
- Logs carry no mail id, no header value, no mail content.
- Invented test data only; no network.
- Commits follow Conventional Commits, scopes from CLAUDE.md, with the session's attribution footer after the `Closes:`/`Refs:` footer.
- Run cargo commands from `server/` in the worktree.

## Review Focus

- A row stored exactly at the ceiling (now + 1 day) must not be fetched: pinned by the sqlite "at the ceiling" case and the inventory "inside the margin" case.
- A stored date compared as text: `to_db` is fixed-width (`YYYY-MM-DDTHH:MM:SS.mmmZ`), so `>` on text matches `>` on instants; the sqlite ceiling test pins it.
- A forged plausible old header with `internalDate` 0 must give `now` (the #151 case): Task 1 test.
- `NotFound` must not stop later repairs, `Reconnect` must: Task 3 tests.

---

### Task 1: Drop the `Date` header from the reception date chain (#151)

**Files:**
- Modify: `domain/src/received.rs` (whole file: rule, enum, unit tests)
- Modify: `adapters/gmail/src/message.rs:37-53`
- Modify: `adapters/gmail/tests/read.rs:1245-1360` (reception date tests)
- Modify: `adapters/gmail/tests/received_log.rs:41-87`
- Modify: `adapters/gmail/README.md` ("Reception date", lines 132-141)
- Modify: `docs/superpowers/specs/2026-12-14-received-at-fallback-design.md` (one line under "Design", pointing to the new spec for the header)

**Interfaces:**
- Produces: `pub fn received_at(provider: Option<DateTime<Utc>>, now: DateTime<Utc>) -> (DateTime<Utc>, ReceivedSource)`; `pub enum ReceivedSource { Provider, FirstSeen }` (codes `"provider"`, `"first_seen"`); `pub fn received_ceiling(now: DateTime<Utc>) -> DateTime<Utc>` returning `now + RECEIVED_FUTURE_MARGIN`; `is_plausible_received` keeps its signature and uses `received_ceiling`.

- [ ] **Step 1: Rewrite the domain unit tests** in `received.rs`:
  - `plausible_provider_date_wins`: `received_at(Some(at(2026,5,31)), now()) == (at(2026,5,31), Provider)`.
  - `epoch_provider_gives_now`: `received_at(Some(at(1970,1,1)), now()) == (now(), FirstSeen)`.
  - `missing_provider_gives_now`: `received_at(None, now()) == (now(), FirstSeen)`.
  - `future_provider_gives_now`: `received_at(Some(at(2027,1,1)), now()) == (now(), FirstSeen)`.
  - `ceiling_is_now_plus_margin`: `received_ceiling(now()) == now() + RECEIVED_FUTURE_MARGIN`.
  - Keep `floor_is_inclusive` and `margin_is_inclusive`; `source_codes` asserts only `provider` and `first_seen`.
  - Delete `epoch_provider_falls_back_to_header` and `missing_provider_falls_back_to_header`.
- [ ] **Step 2:** `cd server && cargo test -p domain received` → FAIL (compile error: wrong arity, missing `received_ceiling`).
- [ ] **Step 3:** Implement the new signature, drop `DateHeader`, add `received_ceiling`, update the module doc ("the provider's date, else the time the mail was first seen; the `Date` header is the sender's and never used").
- [ ] **Step 4:** `cargo test -p domain received` → PASS.
- [ ] **Step 5: Rewrite the Gmail reception date tests** in `tests/read.rs`:
  - `internal_date_zero_ignores_a_plausible_date_header` (the #151 case): `received(Some("0"), Some("Thu, 1 Jan 2015 10:00:00 +0000")).await == now()`.
  - `missing_internal_date_ignores_the_date_header`: `received(None, Some("Wed, 31 Dec 2025 10:00:00 +0100")).await == now()`.
  - `non_numeric_internal_date_is_missing`: `received(Some("abc"), Some("Wed, 31 Dec 2025 10:00:00 +0100")).await == now()`.
  - `numeric_internal_date_is_missing`: for `json!(0)` and `json!(1_767_268_800_000_i64)`, with and without the header, `== now()`.
  - Keep `internal_date_zero_without_date_header_is_now`, `negative_internal_date_is_missing`, `valid_internal_date_wins_over_date_header` unchanged.
  - Delete `internal_date_zero_uses_the_date_header`, `internal_date_zero_with_an_invalid_date_header_is_now`, `missing_internal_date_uses_the_date_header`, `padded_date_header_is_read`, `future_date_header_is_now`, `date_header_with_a_comment`.
- [ ] **Step 6:** In `received_log.rs`, `fallback_is_logged_without_mail_id` keeps the `"0"` internalDate and the `Date` header, and asserts: `received_at == now()` (`tests/common/mod.rs:28`, 2026-01-01T00:00Z), logs contain `received_at_fallback` and `first_seen`, not `date_header`, not `m1`, not `31 Dec`.
- [ ] **Step 7:** `cargo test -p gmail` → FAIL (compile error on `received_at` arity).
- [ ] **Step 8:** In `message.rs::parse`, remove the `from_header` read and call `domain::received_at(provider, now)`. Keep the `received_at_fallback` log as is. Remove the `DateTime::parse_from_rfc2822` import if unused.
- [ ] **Step 9:** `cargo test -p domain -p gmail` → PASS.
- [ ] **Step 10:** Docs: Gmail README "Reception date" now says: otherwise the adapter uses the time of the fetch ("first seen"); the `Date` header is written by the sender and never used; the log's source is `first_seen`. In the #133 spec, add under "Design" a line: "Amended by `2026-12-15-received-at-followups-design.md`: the `Date` header is no longer a source (#151)."
- [ ] **Step 11: Commit**

```bash
git add server/crates/domain server/crates/adapters/gmail docs/superpowers/specs/2026-12-14-received-at-fallback-design.md
git commit -m "fix(gmail): never take the reception date from the Date header" -m "The header is written by the sender: a forged plausible old date on a mail with internalDate 0 hid it from every window and from the repair." -m "Closes: #151"
```

### Task 2: Repair stored dates beyond the ceiling (#152, point 1)

**Files:**
- Modify: `ports/src/mails.rs:354-362` (`repair_received_at` signature and doc)
- Modify: `adapters/sqlite/src/mails.rs:766-784` and its tests at ~2809-2870
- Modify: `application/src/testing.rs:3125-3145` (fake) and its test at ~4581 (two calls, 4595 and 4609)
- Modify: `application/src/sync/inventory.rs:7-11` (domain import), `:379`, `:420-442`, tests ~1853
- Modify: `adapters/sqlite/README.md:220`, `README.md:340-345`, spec #133 (same amendment line, extend it)

**Interfaces:**
- Consumes: `domain::received_ceiling(now)`, `domain::is_plausible_received(at, now)` (Task 1).
- Produces: `async fn repair_received_at(&self, id: MailId, received_at: DateTime<Utc>, floor: DateTime<Utc>, ceiling: DateTime<Utc>) -> Result<bool, RepositoryError>`; rewrites only while the stored date is `< floor` or `> ceiling`.

- [ ] **Step 1: sqlite tests** (`mails.rs` ~2804-2870, helper `day(y, m, d)`): update the four existing calls to pass `ceiling = day(2026, 6, 1)` (after every row they store, so their outcome is unchanged). Add, seeding rows the way `repair_received_at_rewrites_a_row_below_the_floor` does:
  - `repair_received_at_rewrites_a_row_above_the_ceiling`: row stored at `day(2026,7,1)`, ceiling `day(2026,6,1)` → `true`, stored date becomes `day(2026,1,1)`.
  - `repair_received_at_leaves_a_row_at_the_ceiling`: row at `day(2026,6,1)`, ceiling `day(2026,6,1)` → `false`, unchanged.
- [ ] **Step 2: fake test** (`testing.rs` ~4581): pass the ceiling; add a row above it that is rewritten (`true`).
- [ ] **Step 3: inventory tests**:
  - Replace `future_dated_row_is_not_fetched` with `future_dated_row_is_refetched_and_repaired`: seed `m1` at `t0() + hours(24 * 30)`, `set_box_received_at("m1", fixed())` → one fetch, stored date `fixed()`, `dates_repaired == 1`.
  - `row_inside_the_margin_is_not_fetched`: seed at `t0() + hours(12)` → no fetch, `dates_repaired == 0`.
- [ ] **Step 4:** `cd server && cargo test -p sqlite repair_received_at` and `cargo test -p application` → FAIL (arity, then behavior).
- [ ] **Step 5:** Port: new signature; doc: "rewrites the date of a row stored before `floor` or after `ceiling`". SQLite: `UPDATE mails SET received_at = ? WHERE id = ? AND (received_at < ? OR received_at > ?)`, binding `to_db(floor)`, `to_db(ceiling)`. Fake: same guard.
- [ ] **Step 6:** Inventory: import `is_plausible_received` and `received_ceiling` from `domain` (line 7-11). Next to `repair_stopped` (line 379), compute `let ceiling = received_ceiling(reconcile_from);` (`reconcile_from` is the pass's clock reading, line 284, `t0()` in tests). The condition becomes `!is_plausible_received(row.stored.received_at, reconcile_from)`; the call passes `received_floor(), ceiling`.
- [ ] **Step 7:** `cd server && cargo test -p ports -p sqlite -p application` → PASS.
- [ ] **Step 8:** Docs: sqlite README — "only while it is strictly before the floor or strictly after the ceiling (rows at either bound are kept)". Root README (~line 340): "a stored mail dated before 2000-01-01 or more than a day ahead". #133 spec amendment line: add "and stored dates beyond the ceiling are repaired (#152)".
- [ ] **Step 9: Commit**

```bash
git add server/crates/ports server/crates/adapters/sqlite server/crates/application README.md docs/superpowers/specs/2026-12-14-received-at-fallback-design.md
git commit -m "fix(app): repair stored reception dates in the future" -m "The inventory repair now uses the same plausibility rule as the fetch: a stored date more than a day ahead is fetched again and rewritten." -m "Refs: #152"
```

### Task 3: Cover the repair loop's remaining branches (#152, point 3)

**Files:**
- Modify: `application/src/testing.rs` (fake: a switch to answer `false`)
- Modify: `application/src/sync/inventory.rs` (tests module, after `same_date_is_not_counted`)

**Interfaces:**
- Consumes: Task 2's `repair_received_at` signature.
- Produces: `InMemoryMails::refuse_repairs(&self)`: every later `repair_received_at` returns `Ok(false)` without writing (test helper only).

- [ ] **Step 1: Write the tests**:
  - `refused_repair_is_not_counted`: seed `m1` at `epoch()`, `set_box_received_at("m1", fixed())`, `f.mails.refuse_repairs()` → one fetch, `stored_date == epoch()`, `dates_repaired == 0`.
  - `reconnect_repair_fetch_stops_the_repairs`: same shape as `unavailable_repair_fetch_stops_the_repairs` with `MailProviderError::Reconnect { detail: "revoked".to_owned() }` → one fetch, both dates still `epoch()`, `m3` reconciled to `Archive`, exactly one `received_at_repair_failed`.
  - `not_found_repair_fetch_continues`: `capture_warnings()`; seed `m1` and `m2` at `epoch()`, `set_box_received_at("m2", fixed())`, `fail_on("fetch m1", MailProviderError::NotFound)` → two fetches, `m1` still `epoch()`, `m2` is `fixed()`, `dates_repaired == 1`, `logs.matches("received_at_repair_failed").count() == 1`, logs contain `not_found`.
  - Note: `fail_on` matches a call prefix and fires once (`testing.rs:1892-1900`); `capture_warnings` records `warn` and above for the current thread (`sync/account.rs:2788`).
- [ ] **Step 2:** `cd server && cargo test -p application inventory` → FAIL (`refuse_repairs` missing).
- [ ] **Step 3:** Add `refuse_repairs` to the fake (a `bool` in its state checked before the guard).
- [ ] **Step 4:** `cargo test -p application inventory` → PASS. Check each test fails when its branch is broken: temporarily make `repair_stopped` ignore `Reconnect`, then make `NotFound` stop, then count `dates_repaired` regardless of the return value; each must fail one test. Revert.
- [ ] **Step 5: Commit**

```bash
git add server/crates/application
git commit -m "test(app): cover refused, revoked and missing repair fetches" -m "Closes: #152"
```

### Task 4: Full checks

- [ ] **Step 1:** In the worktree: `cd client && npm ci`, then `mise run ci` → every task passes (no API change: `api/openapi.json` unchanged).
- [ ] **Step 2:** `git status` clean; `git log --oneline origin/main..` shows the spec commit, this plan's commit and the three task commits.
