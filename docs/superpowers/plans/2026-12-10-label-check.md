# Label check (full resync, PR B) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** At the end of each full resync, give back their Mailbot label
to the stored mails of the window that lost it, adopt the label the
mailbox carries for unclassified mails, and classify the rest when the
user asked for the resync.

**Architecture:** A pure `label_check_step` in `domain` decides per row;
a `LabelCheck` step in `application/src/sync/label_check.rs` reads
`tagged()` and the window's rows, writes through two new compare-and-set
methods of `MailRepository`, and reuses `ProcessMail`'s classifier call.
`SyncAccount` gains the persisted `LabelCheck` phase between the
inventory and `resync.done`.

**Tech Stack:** Rust workspace in `server/` (tokio, sqlx/SQLite, axum,
utoipa), OpenAPI contract `api/openapi.json`, client codegen.

**Spec:** `docs/superpowers/specs/2026-12-10-full-resync-design.md`
(sections "Changed from Mailbot", `domain`, `ports`, "Full pass" step
4, `http`, "Tests > Label check (B)"). Mailbot reference:
`app/worker.py:943-1059`, `tests/test_audit_worker.py:226-245`.

Branch `feat/label-check` from `main`. PR closes #111, refs #33, #44.

## Global Constraints

- `domain` has no I/O; `application` depends only on `domain` and
  `ports`.
- No mail is ever moved by the check: `set_tag` only, never `move_to`.
- Every label write goes through `Mode::applies`: `ActionOrigin::LabelCheck`
  for a re-applied label, `ActionOrigin::Reclassify` for the label of a
  classification. The classification itself is stored in dry-run.
- Caps: 500 re-applied labels per pass and account
  (`RELABEL_PER_PASS`); `policy.index_per_cycle` classifications per
  pass and account.
- Logs carry no mail id, subject or address. Warn code
  `label_listing_failed`.
- Test data invented; no network.
- Counter names (job `counters`): `labeled`, `adopted`, `classified`,
  `unclassified`, `simulated`, `label_failed`, added to the existing
  `new`, `moved`, `read`, `gone`, `back`, `inventory_cut`,
  `inventory_failed`.
- Commits: Conventional Commits, scopes `domain`, `app`, `sqlite`,
  `gmail`, `http`, `api`; every commit passes `cargo test` for the
  crates it touches; `mise run ci` before the end-of-branch agents.

## Review Focus

- A pass in `LabelCheck` that re-lists the 20,000-mail window on every
  cycle (it must list incrementally): test in Task 5.
- A run that never ends: over budget, a persistent `set_tag` failure,
  dry-run relabels. Each must reach `resync.done`: tests in Tasks 4
  and 5.
- A mail beyond a cut `tagged()` listing relabelled or classified
  (it must be left alone): test in Task 4.
- A user change racing the check (category set by the user between
  `label_rows` and the write) overwritten: compare-and-set tests in
  Task 3.
- A row in the trash or gone relabelled: `label_rows` filter test in
  Task 3.

---

### Task 1: `domain`: `LabelCheck` phase and `label_check_step`

**Files:**
- Modify: `server/crates/domain/src/resync.rs` (`ResyncPhase`, `phase`)
- Create: `server/crates/domain/src/label_check.rs`; export from
  `server/crates/domain/src/lib.rs`

**Interfaces:**
- Produces:
  - `ResyncPhase::LabelCheck { started_at: DateTime<Utc> }`, returned by
    `phase` when `started_at` and `inventoried_at` are both set;
    `Inventory { started_at }` when only `started_at` is.
  - `pub enum BoxTag { Tagged(TagKey), Untagged, Unknown }`
  - `pub enum LabelStep { Nothing, Unclassified, Adopt(TagKey), Relabel(TagKey), Classify }`
  - `pub fn label_check_step(category: Option<&Category>, box_tag: &BoxTag, classify: bool) -> LabelStep`
  - `pub fn box_tag(carried: Option<&str>, live: &[Tag], complete: bool) -> BoxTag`:
    `Some(x)` matching a live key case-insensitively (after trim) →
    `Tagged(live key)`; `Some` of a deleted tag or `None` →
    `Untagged` when `complete`, `Unknown` when not. (A mail seen with a
    live tag is `Tagged` even in a cut listing.)

- [ ] **Step 1: Write the failing tests** in `label_check.rs` and
  `resync.rs`:
  - `phase_label_check_when_inventoried`: `started_at` and
    `inventoried_at` set → `LabelCheck { started_at }`;
    `inventoried_at` alone set without `started_at` → not
    `LabelCheck` (falls through to request/interval rules).
  - One test per rule of the spec table, with `Category::Tag(k("news"))`
    and `Category::Unknown`:
    `Tagged` + `None` → `Adopt(news)`; `Tagged` + `Unknown` →
    `Adopt(news)`; `Tagged` + a category → `Nothing`; `Untagged` +
    `Unknown` → `Nothing`; `Untagged` + `Tag(work)` →
    `Relabel(work)`; `Untagged` + `None` + `classify` → `Classify`;
    `Untagged` + `None` + `!classify` → `Unclassified`; `Unknown` box
    with every category → `Nothing`.
  - `box_tag`: `"NEWS"` with live `news` → `Tagged(news)`; `"old"`
    (no live tag) complete → `Untagged`, cut → `Unknown`; `None`
    complete → `Untagged`, cut → `Unknown`; `" news "` → `Tagged`.
- [ ] **Step 2:** `cargo test -p domain` → FAIL (types missing).
- [ ] **Step 3:** Implement. Update every exhaustive `match` on
  `ResyncPhase` (`application/src/sync/all.rs:204` `kind()`: map
  `LabelCheck` to `PassKind::Full { started_at: Some(..) }` for now;
  Task 5 finishes it).
- [ ] **Step 4:** `cargo test -p domain -p application` → PASS.
- [ ] **Step 5:** Commit `feat(domain): add the label check step and phase`.

### Task 2: `ports` and `gmail`: `tagged()` reports completeness

**Files:**
- Modify: `server/crates/ports/src/mail_provider.rs:232-241`
- Modify: `server/crates/adapters/gmail/src/provider.rs:387-403`, its
  tests, `server/crates/adapters/gmail/README.md`
- Modify: `server/crates/application/src/testing.rs:1881`
  (`FakeMailProvider`), the test wrappers at
  `application/src/sync/account.rs:1096` and `app/src/sync.rs:325`

**Interfaces:**
- Produces: `pub struct Tagged { pub items: Vec<(ProviderMailId, String)>, pub complete: bool }`
  (no `Default`, as `Inventory`); `async fn tagged(&self, keys: &[TagKey]) -> Result<Tagged, MailProviderError>`;
  `FakeMailProvider::cut_tagged(&self)` makes the next calls return
  `complete: false` with the items they have.

- [ ] **Step 1: Write the failing Gmail test**
  `tagged_reports_a_cut_label`: recorded, invented `messages.list`
  pages where one `Mailbot/<key>` label reaches `LABEL_LIMIT` →
  `complete == false` and the ids listed so far are returned; a second
  case under the limit → `complete == true`. Follow the existing
  `ids_of_label`/`locked_ids` cut tests for the fixture style.
- [ ] **Step 2:** `cargo test -p gmail` → FAIL.
- [ ] **Step 3:** Change the port and every impl; Gmail ANDs the
  `bool` of each `ids_of_label`. Doc of the port: a mail absent from an
  incomplete listing may carry a tag; the caller concludes nothing for
  it.
- [ ] **Step 4:** `cargo test --workspace` (from `server/`) → PASS.
- [ ] **Step 5:** Commit `feat(gmail): report whether the tag listing is complete`.

### Task 3: repositories: `inventoried`, `label_rows`, adoption and classification writes

**Files:**
- Modify: `server/crates/ports/src/resync.rs`, `server/crates/ports/src/mails.rs`
- Modify: `server/crates/adapters/sqlite/src/resync.rs`, `server/crates/adapters/sqlite/src/mails.rs`
- Modify: `server/crates/application/src/testing.rs` (`InMemoryResync`
  at 3152, `InMemoryMails` at 2072)

**Interfaces:**
- Produces:
  - `ResyncRepository::inventoried(&self, account: AccountId, at: DateTime<Utc>) -> Result<(), RepositoryError>`:
    sets `inventoried_at` only when `started_at` is set.
  - `pub struct LabelRow { pub id: MailId, pub provider_id: ProviderMailId, pub message_key: Option<MessageKey>, pub location: Location, pub category: Option<Category>, pub subject: String }`
  - `MailRepository::label_rows(&self, account: AccountId, since: DateTime<Utc>, after: Option<MailId>, limit: usize) -> Result<Vec<LabelRow>, RepositoryError>`:
    `received_at >= since`, `location <> 'trash'`, `gone_since IS
    NULL`, `action_status IS NOT 'pending'`, `id > after`, by id.
  - `MailRepository::adopt_category(&self, id: MailId, expected: Option<Category>, key: TagKey, audit: Option<AuditEntry>) -> Result<bool, RepositoryError>`:
    writes `category = key` (and `ai_outcome = 'adopted'` when
    `expected` is `None`) only when the stored category still equals
    `expected`; `false` when it changed or the row is gone; the audit
    entry in the same transaction.
  - `pub struct StoredClassification { pub category: Category, pub classification: Option<Classification>, pub classified_at: DateTime<Utc>, pub usage: Option<StoredUsage>, pub ai_outcome: AiOutcome }`
  - `MailRepository::store_classification(&self, id: MailId, answer: StoredClassification, audit: Option<AuditEntry>) -> Result<bool, RepositoryError>`:
    only when `category IS NULL`; writes the columns `insert` writes
    for the same fields (`category`, `priority`, `needs_reply`,
    `is_phishing`, `spam_confidence`, `summary`, `reason`,
    `classified_at`, `model`, `billing`, `ai_outcome`), adds
    `input_tokens`/`output_tokens` to the stored ones.

- [ ] **Step 1: Write the failing SQLite tests** (style of the
  existing ones in `adapters/sqlite/src/mails.rs` and `resync.rs`):
  - `inventoried_sets_the_phase` / `inventoried_without_a_run_is_ignored`;
    `done` clears `inventoried_at` (already, keep green).
  - `label_rows_filters`: rows in trash, gone, pending, received
    before `since`, of another account → absent; archive, folder,
    junk, inbox rows → present with their category; paging with
    `after` and `limit`.
  - `adopt_category_compare_and_set`: `expected None` on a `NULL` row →
    `true`, category and `ai_outcome = adopted`; `expected
    Some(Unknown)` on a row now `Tag(work)` → `false`, unchanged; the
    audit entry written only on success.
  - `store_classification_only_when_unclassified`: `NULL` row →
    `true`, fields written, tokens added to stored ones; row already
    categorised → `false`, unchanged.
  - Same behaviors in `InMemoryMails`/`InMemoryResync` (one test each
    in `testing.rs` or reuse via Task 4's tests; the fakes must honor
    the compare-and-set).
- [ ] **Step 2:** `cargo test -p sqlite` → FAIL.
- [ ] **Step 3:** Implement (no migration: columns exist).
- [ ] **Step 4:** `cargo test --workspace` → PASS.
- [ ] **Step 5:** Commit `feat(sqlite): read and write the label check rows`.

### Task 4: `application`: the `LabelCheck` step (hard: opus)

**Files:**
- Create: `server/crates/application/src/sync/label_check.rs`
  (`pub(crate) mod label_check;` in `sync/mod.rs`)
- Create: `server/crates/application/src/mails/judge.rs`, moving
  `ProcessMail::judge` (process_mail.rs:327) and the
  `ClassifyRequest` building of `execute` (process_mail.rs:162-175)
  and `classified_entry` there; `ProcessMail` calls them unchanged in
  behavior.

**Interfaces:**
- Consumes: Task 1 `label_check_step`, `box_tag`; Task 2 `Tagged`;
  Task 3 `label_rows`, `adopt_category`, `store_classification`.
- Produces:
  - `pub(crate) async fn judge(deps: &Deps, key: (AccountId, ProviderMailId), request: &ClassifyRequest) -> Judged`
    and `pub(crate) fn classify_request(fetched: &FetchedMail, body: String, tags: Vec<Tag>, language: Language) -> ClassifyRequest`
    in `mails/judge.rs` (names of `Judged`/`Judgment` kept).
  - `pub(crate) const RELABEL_PER_PASS: usize = 500;`
  - `#[derive(Default, Clone, Copy)] pub struct LabelCounts { pub labeled: u64, pub adopted: u64, pub classified: u64, pub unclassified: u64, pub simulated: u64, pub label_failed: u64 }`
    (public: it goes in `ResyncCounts`, Task 5).
  - `pub(crate) enum LabelOutcome { Done(LabelCounts), Continue(LabelCounts), Ended(MailProviderError, LabelCounts), Cut(LabelCounts) }`
    — `Continue`: a cap was reached, or the classifier is paused or
    unavailable; the phase resumes next cycle.
  - `pub(crate) struct LabelCheck(Deps)`, `fn new(deps: Deps)`,
    `async fn execute(&self, account: &Account, provider: &dyn MailProvider, classify: bool, stop: &dyn StopSignal) -> Result<LabelOutcome, RepositoryError>`

Algorithm (what the tests do not fix):

1. Mode through `EffectiveMode`, tags through `deps.tags.list()`.
2. `provider.tagged(&live keys)`: `Reconnect`/`Unavailable` →
   `Ended`; other error → warn `label_listing_failed`,
   `label_failed = 1`, `Done`. Map items by provider id.
3. `since = now - max(policy.window(Inbox), policy.window(Junk))`;
   page `label_rows` by 1,000. Per row: `box_tag(map.get(id), &tags,
   complete)`, then `label_check_step(row.category, .., classify)`.
4. `Adopt(key)`: `adopt_category(id, row.category, key, entry)`, entry
   only when `row.category == Some(Unknown)`: actor
   `Actor::mailbox(account.id, &account.email)`, action `Classified`,
   `Changes` `category: unknown → key`. Counted `adopted` when `true`.
5. `Relabel(key)`: key not live → `Nothing`. Over
   `RELABEL_PER_PASS` → remember a remainder, skip. Else
   `mode.applies(ActionOrigin::LabelCheck)` → `set_tag(provider_id,
   Some(key))`: `Ok` → `labeled`; `Reconnect`/`Unavailable` → `Ended`;
   other error → `label_failed`. Not applies → `simulated`.
6. `Classify`: over `index_per_cycle` → remainder, skip. Budget
   spent earlier in the pass → `unclassified`. Else fetch the mail
   (`NotFound` → skip; `Reconnect`/`Unavailable` → `Ended`; other →
   `label_failed`), `classify_request`, `judge`:
   - `Classified` / refused / truncated → `store_classification`
     (refusal: `Category::Unknown`, no classification) with
     `classified_entry` (actor Claude); `classified += 1`. When the
     category is a tag, the row not in trash, and
     `mode.applies(ActionOrigin::Reclassify)` → `set_tag` (errors as
     in 5, a failure counted `label_failed`).
   - `OverBudget` → this row and every later `Classify` row counted
     `unclassified`; no more classifier calls this pass.
   - `Defer(Paused | Unavailable | Storage | FailedRetry)` → stop
     classifying, remainder.
   - `Rejected` / `Failed` → `label_failed`.
7. `Unclassified` step → `unclassified += 1`.
8. `stop.stopped()` checked per page → `Cut`.
9. End: remainder → `Continue`, else `Done`. One info line with
   non-zero counts.

- [ ] **Step 1: Write the failing tests** in `label_check.rs`
  (`FakeMailProvider`, `InMemoryMails`, `FixedClock`, existing
  `testing.rs` builders):
  - `adopts_an_unknown_category_with_a_mailbox_entry`: row
    `Unknown`, box `news` → category `news`, one audit entry actor
    `mailbox`, changes `category: ["unknown","news"]`, `adopted == 1`
    (Mailbot `test_audit_worker.py:226-231`).
  - `adopts_without_entry_when_uncategorised` (Mailbot 232-236).
  - `adopts_the_live_key_whatever_the_case`: box `"NEWS"` → `news`.
  - `relabels_in_active_mode` → `set_tag` call with the row's key,
    `labeled == 1`, no audit entry; `simulates_in_dry_run` → no
    `set_tag`, `simulated == 1`, outcome `Done`.
  - `relabels_over_a_deleted_tag_label`: box `old` (no tag), row
    `work` → `set_tag(work)`.
  - `leaves_a_tagged_mail_with_another_category` → no call, nothing.
  - `never_relabels_unknown`: row `Unknown`, no box tag → nothing.
  - `classifies_only_on_request`: `classify = false` →
    `unclassified == 1`, no classifier call; `true` → stored with the
    answer, `set_tag` in active, `classified == 1`.
  - `classifies_in_dry_run_without_label`: stored, no `set_tag`.
  - `refusal_stores_unknown`.
  - `over_budget_counts_unclassified_and_ends`: two rows to classify,
    gate over budget → `unclassified == 2`, outcome `Done`, no call.
  - `paused_classifier_continues_next_cycle` → `Continue`, nothing
    stored.
  - `cut_tag_listing_touches_no_untagged_mail`: `cut_tagged`, row
    `work` absent from the listing → no `set_tag`; a row seen with a
    live tag and no category is still adopted.
  - `tag_listing_failure_counts_label_failed_and_ends` → `Done`,
    `label_failed == 1`.
  - `failed_set_tag_counts_and_goes_on`: first `set_tag` fails, second
    succeeds → `label_failed == 1`, `labeled == 1`, `Done`.
  - `relabel_cap_continues`: 501 rows to relabel → 500 `set_tag`,
    `Continue`; `classify_cap_continues` with `index_per_cycle = 1`.
  - `user_change_wins`: the fake mails repository changes the category
    between read and write (or `adopt_category` returns `false`) →
    not counted, no entry.
  - `ProcessMail` tests stay green after the move to `judge.rs`.
- [ ] **Step 2:** `cargo test -p application label_check` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test -p application` → PASS.
- [ ] **Step 5:** Commit `feat(app): add the label check of the full resync`.

### Task 5: `application`: the phase in the pass, counters, HTTP docs (hard: opus)

**Files:**
- Modify: `server/crates/application/src/sync/account.rs`
  (`PassKind`, `FullRun`, `Pass::resync`, `run`, `inventory`,
  `ResyncCounts`)
- Modify: `server/crates/application/src/sync/all.rs` (`kind()`,
  `count()`)
- Modify: `server/crates/http/src/jobs.rs:55-57`,
  `server/crates/http/src/sync.rs:109-110` (counter lists),
  `api/openapi.json` and the client's generated code (through
  `contract-checker`)

**Interfaces:**
- Consumes: Task 1 `ResyncPhase::LabelCheck`; Task 3
  `ResyncRepository::inventoried`; Task 4 `LabelCheck`, `LabelOutcome`,
  `LabelCounts`.
- Produces:
  - `pub enum FullPhase { Inventory, LabelCheck }`
  - `PassKind::Full { started_at: Option<DateTime<Utc>>, phase: FullPhase, classify: bool }`
    — `kind()` fills `classify` from `ResyncState::classify`, `phase`
    from `ResyncPhase` (`Due` → `Inventory`).
  - `ResyncCounts` gains `pub labels: LabelCounts`.

Flow in `run`:

- `phase == Inventory`: as today (full listing, no `locate`, index,
  inventory). After the inventory, unless ended or cut:
  `resync.inventoried(now)` (also when cut or failed), the run's phase
  becomes `LabelCheck` in memory.
- `phase == LabelCheck`: the listing is the incremental one (as
  `PassKind::Incremental`: `list_folder` and `locate` take
  `pass.full` + phase into account), then index.
- Then, in both, when the run is in `LabelCheck`, not ended, not cut,
  and `!pass.report.backlog`: `LabelCheck::execute(.., classify, ..)`.
  `Done` → `resync.done(started_at)`, `full.done = true`, "sync:
  resync done" info line; `Continue` → nothing; `Cut` → `pass.cut`;
  `Ended` → `end_with`.
- Lock mirror after, unchanged.

- [ ] **Step 1: Write the failing tests** in `account.rs` / `all.rs`
  test modules:
  - `full_pass_checks_labels_then_ends_the_run`: due account, a stored
    row without its label → `set_tag` after the inventory, run `done`,
    report `Done` with `labels.labeled == 1`.
  - `backlog_defers_the_label_check`: more unknown mails than
    `index_per_cycle` → `inventoried_at` set, no `tagged` call, run
    not done; next pass (phase `LabelCheck`, no backlog) checks and
    ends.
  - `label_check_pass_lists_incrementally`: state in `LabelCheck` →
    `list` calls use `INCREMENTAL_LIMIT` and `now - 2 days`, no
    `inventory` call.
  - `cut_inventory_still_checks_labels`: `cut_inventory` → label check
    runs, run done; same for a failed inventory.
  - `continue_keeps_the_run`: relabel cap reached → no `done`, next
    cycle's `kind()` is `Full { phase: LabelCheck, .. }`.
  - `manual_request_during_a_run_classifies`: run in `LabelCheck`
    started by the interval, then `request(.., classify = true)` →
    `kind()` gives `classify: true`, the unclassified row is
    classified.
  - `automatic_run_never_classifies`: due by interval → no classifier
    call, `unclassified` counted.
  - `count()` adds the six label counters to the job (extend the
    existing resync job test with non-zero label counts).
- [ ] **Step 2:** `cargo test -p application sync` → FAIL.
- [ ] **Step 3:** Implement; update the doc comments of `PassKind`,
  `execute` and `inventory` (the run now ends after the label check).
- [ ] **Step 4:** Update the two HTTP counter lists; run
  `contract-checker` to regenerate `api/openapi.json` and the client
  code; `cargo test --workspace` → PASS.
- [ ] **Step 5:** Commit `feat(app): run the label check as the last resync phase`
  (contract regenerated in the same commit).

### Task 6: documentation

**Files:**
- Modify: `README.md` (resync section: what the label check does,
  adoption, re-applied labels, classification on manual requests only,
  dry-run, caps, new counters, Gmail cost of `Mailbot/*` listings)
- Modify: `server/crates/adapters/gmail/README.md` if Task 2 did not
  cover `tagged`'s flag

- [ ] **Step 1:** Write the sections; markdownlint rules (ATX,
  blank lines, fenced languages).
- [ ] **Step 2:** `mise run ci` → PASS.
- [ ] **Step 3:** Commit `docs: document the label check of the full resync`.

## After the tasks

1. `mise run ci`.
2. End-of-branch agents in parallel: `branch-reviewer`, `test-reviewer`
   (branch + this plan + the spec), then `issue-auditor` with their
   reports and the draft PR text.
3. Fix, `mise run ci`, file what the audit finds missing
   (`issue-writer`), then `pr-shepherd` (Closes #111, Refs #33, #44).
   Expected issue: re-applying labels with `batchModify` (spec "Left to
   other issues").
