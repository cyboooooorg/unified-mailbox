# Process a mail Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The `ProcessMail` use case: fetch one new mail, adopt its
live tag or classify it, decide, store it `pending`, apply unless
dry-run, record the result, with the Claude audit entries.

**Architecture:** `domain` gains the processing codes (`Mode`,
`AiOutcome`, `PlannedAction`, `ActionStatus`, `Review`, `MailId`,
location codes) and the mail audit codes with the Claude actor detail;
`ports` gains `MailRepository` and `FetchedMail::has_unsubscribe`;
`sqlite` adds migration `0009` and implements the repository;
`application` adds `InMemoryMails` and `ProcessMail`; `http` exposes
the new audit codes and `actor.detail`; `app` wires it. No route calls
`ProcessMail` (#18 will).

**Tech Stack:** Rust 2024, `async-trait`, `sqlx` (SQLite), `axum` +
`utoipa`, `serde_json` in adapters and `http` only.

**Spec:** `docs/superpowers/specs/2026-12-08-process-mail-design.md`
(read it first; section names below refer to it).

## Global Constraints

- Branch `feat/process-mail`; Conventional Commits, scopes `domain`,
  `sqlite`, `gmail`, `http`, `api`, `app` or none; footer `Refs: #22`
  (the last commit may use `Closes: #22`).
- `domain` pure, no `serde`; `application` depends only on `domain`
  and `ports` (`app/tests/layering.rs`); no `tokio` in `application`.
- No `Delete` anywhere; `ProcessMail` never calls `move_to` with
  `Trash` or `Folder`.
- Dry-run: `ProcessMail` makes no provider write (no `set_tag`, no
  `move_to`) when `Mode::DryRun`; the check is in the use case, never
  in an adapter.
- No audit entry for a simulated or failed action, nor for a mail
  adopted, `not_asked` or stored without AI (`over_budget`,
  `rejected`, `failed`).
- Logs: codes and ids only, never a subject, sender, body, summary or
  reason.
- Test data invented (`example.test` addresses); no network.
- `mise run ci:server` green at the end of Tasks 1–4 (the contract
  does not change before Task 5), `mise run ci` at the end of Task 5.

## Review Focus

- A mail whose fetched location is neither inbox nor junk (archive,
  folder): `source` is `inbox`, `decide` returns `None`, the tag is
  still written in active mode, nothing moves. Test in Task 4.
- A fetched tag with surrounding spaces or another case (`" Work "`)
  adopts the live tag `work`. Test in Task 4.
- An account removed between fetch and insert: `AccountGone`, no
  provider write. Test in Task 4 (fake) and Task 3 (SQLite).
- A body of 50,001 characters ending in a multibyte character is cut
  to 50,000 characters without panicking. Test in Task 4.
- The migration keeps every audit row written before it, including
  `account` rows of `0008`. Test in Task 3.

---

### Task 1: Domain codes and mail audit entries

**Files:**
- Create: `server/crates/domain/src/processing.rs` (re-export from `lib.rs`)
- Modify: `server/crates/domain/src/mail.rs` (`MailId`, location codes)
- Modify: `server/crates/domain/src/audit.rs`
- Modify: `server/crates/domain/src/decision.rs` (tests only)

**Interfaces:**
- Produces:
  - `Mode { DryRun, Active }`, `code()` → `dry_run`/`active`,
    `from_code`, `fn applies_automatic_actions(self) -> bool`
    (`Active` only).
  - `AiOutcome { Classified, Adopted, Refused, Truncated, OverBudget,
    Rejected, Failed, NotAsked }`, codes `classified`, `adopted`,
    `refused`, `truncated`, `over_budget`, `rejected`, `failed`,
    `not_asked`; `from_code`.
  - `PlannedAction { None, Junk, Archive, Inbox }`, codes `none`,
    `junk`, `archive`, `inbox`; `from_code`; `fn from_move(Option<&Move>)
    -> PlannedAction` (`Trash`/`Folder` → `debug_assert!(false)`, then
    `None`); `fn as_move(self) -> Option<Move>`.
  - `ActionStatus { Pending, Applied, Simulated, Failed }`, codes
    `pending`, `applied`, `simulated`, `failed`; `from_code`.
  - `Review { Rescued, Confirmed }`, codes `rescued`, `confirmed`.
  - `MailId(i64)` with `new(i64)`, `get() -> i64`, `Display`.
  - `Location::code(&self) -> &'static str` (`inbox`, `archive`,
    `junk`, `trash`, `sent`, `folder`), `Location::folder_path(&self)
    -> Option<&FolderPath>`, `Location::from_stored(code: &str,
    folder_path: Option<&str>) -> Result<Location, MailError>`.
  - `Resource::Mail` (`mail`); `AuditAction::Classified`, `Moved`,
    `Rescued` (`classified`, `moved`, `rescued`).
  - `Actor { kind, id, label, detail: Option<Details> }`;
    `Actor::device` and `Actor::system` set `detail: None`.
  - `ClassifierEngine { Api, ClaudeCode }`, codes `api`,
    `claude_code`.
  - `ClassifierIdentity { engine: ClassifierEngine, model: String,
    effort: Option<String> }`.
  - `Actor::claude(identity: &ClassifierIdentity, served_model:
    Option<&str>) -> Actor`: kind `Claude`, `id: None`, `label: None`,
    detail `{engine, model, effort, served_model}` in that order, a
    missing `effort` or `served_model` as `AuditValue::Null`.

- [ ] **Step 1: Write the failing tests**

In `processing.rs`: every code round-trips through `from_code` for each
enum; `PlannedAction::from_move(None) == PlannedAction::None`,
`from_move(Some(&Move::Junk)) == Junk`, `Archive`, `Inbox`;
`Mode::Active.applies_automatic_actions()` and
`!Mode::DryRun.applies_automatic_actions()`.

In `mail.rs`: `Location::from_stored("folder", Some("A/B"))` gives
`Folder` with levels `["A", "B"]`; `from_stored("folder", None)` and
`from_stored("bogus", None)` fail; `code()` of each variant.

In `audit.rs`: `Actor::claude(&ClassifierIdentity { engine: Api, model:
"claude-sonnet-x".into(), effort: Some("low".into()) },
Some("claude-sonnet-x-served"))` has kind `Claude`, no id, no label,
and detail fields in order `engine=Text("api")`,
`model=Text("claude-sonnet-x")`, `effort=Text("low")`,
`served_model=Text("claude-sonnet-x-served")`; with `effort: None` and
`served_model: None` both are `Null`. `Resource::from_code("mail")`,
`AuditAction::from_code("rescued")` round-trip.

In `decision.rs`, the Mailbot cases with no test yet (fixture already
there):
- `spam` at confidence 90, threshold 90 → `Some(Junk)`; at 89 → `None`.
- `work`, `is_phishing`, confidence 89 → `None`; 90 → `Some(Junk)`.
- `spam` at 95 with `spam` in `policy.archive` → `Some(Junk)` (spam
  wins over archive).
- known sender, DMARC passed, protection on: `spam` at 95 → `None`;
  the same sender in an archived category → `Some(Archive)`.
- protection off, known sender, DMARC passed, `spam` at 95 →
  `Some(Junk)`.
Skip any case an existing test already pins with the same values.

- [ ] **Step 2: Run them to see them fail**

Run: `cd server && cargo test -p domain`
Expected: compile errors on the new names (the `decide` tests may
already pass: that is fine, they pin Mailbot's behavior).

- [ ] **Step 3: Implement the types listed in Interfaces**

Use the `codes!`-style macro already in `audit.rs` where it fits.
Fix the sites that build `Actor { .. }` literally (the SQLite reader
in `adapters/sqlite/src/audit.rs`, tests) with `detail: None` so the
workspace compiles; Task 3 reads the stored detail.

- [ ] **Step 4: Run the tests**

Run: `cd server && cargo test -p domain && cargo build --workspace --all-targets`
Expected: PASS, build OK.

- [ ] **Step 5: Commit**

`feat(domain): add mail processing codes and the claude audit actor`

### Task 2: Mail repository port and the unsubscribe flag

**Files:**
- Create: `server/crates/ports/src/mails.rs` (re-export from `lib.rs`)
- Modify: `server/crates/ports/src/mail_provider.rs` (`FetchedMail`)
- Modify: `server/crates/adapters/gmail/src/message.rs` and its tests
- Modify: `server/crates/application/src/testing.rs` (sites building
  `FetchedMail`)

**Interfaces:**
- Consumes: Task 1 types.
- Produces:
  - `FetchedMail { .., has_unsubscribe: bool }`.
  - In `ports::mails`:

    ```rust
    pub struct StoredClassification {
        pub classification: Classification,
        pub classified_at: DateTime<Utc>,
    }
    pub struct StoredUsage { pub model: Option<String>, pub input_tokens: u64,
                             pub output_tokens: u64, pub billing: Billing }
    pub struct NewMail {
        pub meta: MailMeta,
        pub message_key: Option<MessageKey>,
        pub body: String,                 // already cut to 50,000 chars
        pub source: Location,             // Inbox or Junk only
        pub category: Option<Category>,
        pub classification: Option<StoredClassification>,
        pub usage: Option<StoredUsage>,
        pub ai_outcome: AiOutcome,
        pub action: Option<PlannedAction>,
        pub action_status: Option<ActionStatus>,
    }
    pub enum Inserted { Stored(MailId), AlreadyKnown, AccountGone }
    pub struct ActionResult { pub status: ActionStatus, pub location: Location,
                              pub provider_id: ProviderMailId,
                              pub review: Option<Review>, pub at: DateTime<Utc> }
    pub enum RecordError { NotFound, Repository(RepositoryError) }

    #[async_trait]
    pub trait MailRepository: Send + Sync {
        async fn exists(&self, account: AccountId, id: &ProviderMailId)
            -> Result<bool, RepositoryError>;
        /// `audit`'s `resource_id` is set by the adapter to the new id.
        async fn insert(&self, mail: NewMail, audit: Option<AuditEntry>)
            -> Result<Inserted, RepositoryError>;
        async fn record_action(&self, id: MailId, result: ActionResult,
            audit: Option<AuditEntry>) -> Result<(), RecordError>;
    }
    ```

    `classified_at` is also written for a refusal (the time of the
    answer); `category` is `Some(Category::Unknown)` for a refusal,
    `Some(Tag)` for adopted and classified, `None` otherwise. Every
    type above derives `Clone, Debug` (and `PartialEq` where its fields
    allow): the fake returns copies.

- [ ] **Step 1: Write the failing Gmail test**

In the Gmail message tests, with an invented recorded message: a
`List-Unsubscribe: <mailto:unsubscribe@example.test>` header (any case
of the name) gives `has_unsubscribe == true`; the existing fixture
without it gives `false`.

- [ ] **Step 2: Run it**

Run: `cd server && cargo test -p gmail`
Expected: FAIL (no field).

- [ ] **Step 3: Implement**

Add the field, set it in `message.rs` from
`header(&headers, "list-unsubscribe").is_some()`, default `false` in
the fakes and tests; add `ports::mails` as above.

- [ ] **Step 4: Run**

Run: `cd server && cargo test -p gmail -p ports && cargo build --workspace --all-targets`
Expected: PASS.

- [ ] **Step 5: Commit**

`feat(gmail): report the unsubscribe header` and
`feat: add the mail repository port` (two commits).

### Task 3: SQLite migration and repository

**Files:**
- Create: `server/crates/adapters/sqlite/migrations/0009_process_mail.sql`
- Create: `server/crates/adapters/sqlite/src/mails.rs` (module in `lib.rs`)
- Modify: `server/crates/adapters/sqlite/src/audit.rs` (write and read
  `actor_detail`)
- Modify: `server/crates/adapters/sqlite/src/schema_tests.rs`

**Interfaces:**
- Consumes: Tasks 1 and 2.
- Produces: `impl MailRepository for Store`.

Migration content:
- `ALTER TABLE mails ADD COLUMN ai_outcome TEXT CHECK (ai_outcome IN
  ('classified','adopted','refused','truncated','over_budget',
  'rejected','failed','not_asked'))`; the same for `action`
  (`none`,`junk`,`archive`,`inbox`) and `action_status`
  (`pending`,`applied`,`simulated`,`failed`). The pairing rule
  `(action IS NULL) = (action_status IS NULL)` is enforced in
  `insert` (an unpaired `NewMail` is a `RepositoryError`, with a test),
  with a comment in the migration saying so (no rebuild of `mails`).
- `CREATE INDEX mails_action_status ON mails (action_status) WHERE
  action_status = 'pending'`.
- Rebuild `audit` as `0008` does, adding `'mail'` to `resource`,
  `'classified','moved','rescued'` to `action`, and `actor_detail TEXT
  CHECK (actor_detail IS NULL OR json_valid(actor_detail))`; copy every
  row; recreate the four indexes.

Repository rules:
- `insert`: one transaction. `SELECT removing_at FROM accounts WHERE
  id = ?`: no row or not NULL → `AccountGone`. `INSERT … ON CONFLICT
  (account_id, provider_id) DO NOTHING RETURNING id`: no row →
  `AlreadyKnown`, no audit. Otherwise write the entry with
  `resource_id` = the new id. Booleans as 0/1, `recipients` as a JSON
  array, `location` and `folder_path` from `Location::code`/
  `folder_path`, `source` code, `spam_confidence`, `priority` codes,
  `category` (`'unknown'` for `Category::Unknown`).
- `record_action`: one transaction, `UPDATE mails SET action_status,
  location, folder_path, provider_id, review, review_at WHERE id = ?`;
  0 rows → `RecordError::NotFound`; then the entry. `review_at` is
  `result.at` when `review` is set, else unchanged.
- The audit writer binds `actor_detail` from `entry.actor.detail` as a
  JSON object (same conversion as `details`); the reader fills
  `Actor::detail`.

- [ ] **Step 1: Write the failing tests** (in `mails.rs`, over a temp store)

- `insert_stores_and_audits`: a classified `NewMail` → `Stored(id)`;
  the row has the classification codes, `ai_outcome = 'classified'`,
  `action_status = 'pending'`; one `audit` row `resource = 'mail'`,
  `resource_id = id`, `action = 'classified'`, `actor = 'claude'`,
  `actor_detail` JSON with the four keys.
- `insert_twice_is_already_known`: second insert → `AlreadyKnown`,
  still one audit row.
- `insert_for_removing_account_is_gone`: account with `removing_at`
  set → `AccountGone`, no mail, no audit; unknown account id → same.
- `insert_rolls_back_when_audit_fails`: the `fail_audit` trigger
  pattern of `audit.rs` tests → error, no mail row.
- `record_action_moves_and_audits`: `Applied`, location `Junk`, new
  provider id → columns updated, one `moved` row.
- `record_action_rescue_sets_review_at`: `review: Some(Rescued)` →
  `review = 'rescued'`, `review_at = at`.
- `record_action_unknown_id_is_not_found`.
- `insert_rejects_unpaired_action`: `action: Some(None)`,
  `action_status: None` → error, nothing written.
- `unknown_category_is_stored_as_unknown`: a refusal → `category =
  'unknown'`, `ai_outcome = 'refused'`.
- `classified_entry_is_found_by_q`: list the audit with `q = "spam"`
  finds the classified entry whose `category` is `spam`; booleans stored
  as JSON `true`/`false` do not break the search.

In `schema_tests.rs`: `migration_0009_keeps_audit_rows` (insert one row
of each earlier resource before running `0009` with the harness the
`0008` test uses, all still there after) and the new `CHECK` values
accepted, a bogus `ai_outcome` refused.

- [ ] **Step 2: Run**

Run: `cd server && cargo test -p sqlite`
Expected: FAIL.

- [ ] **Step 3: Implement the migration and `mails.rs`**

- [ ] **Step 4: Run**

Run: `cd server && cargo test -p sqlite`
Expected: PASS.

- [ ] **Step 5: Commit**

`feat(sqlite): store processed mails and their audit entries`

### Task 4: `ProcessMail` and its wiring

**Files:**
- Create: `server/crates/application/src/mails/mod.rs`,
  `server/crates/application/src/mails/process_mail.rs`
- Modify: `server/crates/application/src/deps.rs`,
  `server/crates/application/src/lib.rs`,
  `server/crates/application/src/testing.rs` (`InMemoryMails`),
  every `Deps { .. }` site (`application/src/accounts/mod.rs` and the
  other test `deps()` helpers, `http/tests/common/mod.rs`,
  `http/tests/events.rs`, `app/src/main.rs` twice)
- Modify: `server/crates/app/src/main.rs` (wiring), `README.md`

**Interfaces:**
- Consumes: Tasks 1–3, `ClassifierGate::classify`, `GateError`,
  `MailFailures<(AccountId, ProviderMailId)>`, `SenderStanding`,
  `decide`, `EffectiveLanguage`, `TagRepository::list`.
- Produces:
  - `Deps` gains `mails: Arc<dyn MailRepository>`, `mode: Mode`,
    `spam_policy: SpamPolicy`, `classifier_identity:
    ClassifierIdentity`, `mail_failures: Arc<MailFailures<(AccountId,
    ProviderMailId)>>`. `archive_tags` stays (its users keep working);
    `app` fills both from `config.spam`.
  - `MailToProcess`, `Processed`, `DeferReason { Paused { until },
    Unavailable, Storage, FailedRetry }`, `ProcessError { Provider(
    MailProviderError), Storage(RepositoryError) }` as in the spec,
    `ProcessMail::new(deps)`, `async fn execute(&self, mail:
    MailToProcess) -> Result<Processed, ProcessError>`.
  - `InMemoryMails`: `new() -> Arc<Self>`, `fail_next(RepositoryError)`,
    `gone(AccountId)` (inserts for it return `AccountGone`),
    `rows() -> Vec<(MailId, NewMail, Option<ActionResult>)>`,
    `audit() -> Vec<AuditEntry>`; `exists` true after an insert.

Behavior: the spec's Steps 1–9, with these exact rules:
- Body cut: `body.chars().take(50_000).collect()`.
- `source`: `Location::Junk` if the fetched location is `Junk`, else
  `Location::Inbox`.
- Adoption: `fetched.tag.trim()` compared with
  `eq_ignore_ascii_case` to each live tag key.
- `ClassifyRequest` from the fetched mail (`has_unsubscribe`
  included), the live tags and `EffectiveLanguage`.
- Usage stored: `model = usage.served_model.or(Some(identity.model))`.
- The `classified` entry: `Changes::created` with `category` (code),
  `priority` (code), `needs_reply` (Bool), `is_phishing` (Bool),
  `spam_confidence` (Int); a refusal: `category` = `"unknown"` only.
  `resource_label` = subject, `account_id` set.
- The `moved`/`rescued` entry: changes `location: [before code, after
  code]`, plus `folder_path` when either side has one, plus `review:
  [null, "rescued"]` for a rescue (action `rescued`).
- `record_action`'s `RecordError::NotFound`: log `warn` with the mail
  id and return `Stored` with the status reached.

- [ ] **Step 1: Write the failing tests** (`process_mail.rs`)

Fixture: `FakeMailProvider` holding one inbox mail `m1` from
`news@example.test`, DMARC passed, subject `Invented subject`; live
tags `work`, `newsletter`, `spam`; `ScriptedClassifier` through
`ClassifierGate::new(classifier, FixedClock, InMemoryClassifierSpend,
RecordingBus, Budget::Unlimited)` (as `idle_gate()` does, but keeping
the classifier); `Mode::Active`;
policy threshold 90, archive `{newsletter}`, protection on.

- `already_known_does_not_fetch`: `exists` true → `AlreadyKnown`,
  provider `calls()` empty.
- `adopts_a_live_tag_whatever_case_and_age`: tag `" Work "`,
  `ask_classifier: false` → outcome `Adopted`, category `work`, no
  classifier request, no provider write, no audit.
- `ignores_a_dead_tag`: tag `oldtag` → classifier called, outcome
  `Classified`.
- `not_asked_without_tag`: `ask_classifier: false`, no tag →
  `NotAsked`, no category, no action, no write.
- `classified_and_archived`: `newsletter` at 10 → calls
  `set_tag m1 Some(newsletter)` then `move_to m1 Inbox Archive`;
  status `Applied`; two entries `classified` then `moved` with
  `location: ["inbox", "archive"]`; actor detail engine/model.
- `classified_without_move_still_tags`: `work` → `set_tag` only,
  status `Applied`, action `None`, one entry.
- `locked_mail_is_tagged_not_moved`: locked, `spam` at 99 → `set_tag`
  only.
- `trusted_dmarc_junk_mail_is_rescued`: junk location, trusted pattern
  `example.test` → `move_to … Junk Inbox`, review `Rescued`, entry
  `rescued`.
- `archive_folder_mail_is_only_tagged`: location `Archive` → source
  `inbox`, `set_tag` only.
- `refusal_and_truncation_store_unknown`: `NoAnswer { Refused }` and
  `{ Truncated }` → category `Unknown`, outcomes `Refused`/`Truncated`,
  no provider write, one entry with `category: [null, "unknown"]`.
- `gate_errors` (one test per row of #21's table): `Unavailable` →
  `Deferred(Unavailable)`, nothing stored; then a second mail with the
  same gate (now paused, clock unchanged) → `Deferred(Paused)` without
  a classifier request; `OverBudget` (gate with a monthly budget and
  `InMemoryClassifierSpend` already at it) →
  stored `OverBudget`, no entry; `Rejected` → stored `Rejected`, no
  entry, failures cleared; `Failed` twice → `Deferred(FailedRetry)`,
  third → stored `Failed`.
- `dry_run_simulates`: `Mode::DryRun`, `spam` at 99 → action `Junk`,
  status `Simulated`, provider `calls()` has only `fetch`, one entry
  (`classified`), location still inbox.
- `set_tag_failure_skips_move`: `fail_next(Unavailable)` armed after
  fetch → status `Failed`, no `move_to`, `apply_error` set, one entry.
- `move_failure_returns_reconnect`: the move fails with `Reconnect` →
  `Failed`, `apply_error == Some(Reconnect { .. })`.
- `account_gone_on_insert`: `InMemoryMails::gone` → `AccountGone`, no
  `set_tag`.
- `body_is_cut_on_a_char_boundary`: body of 49,999 `a` then `é`, `é` →
  stored body 50,000 chars ending in `é`.
- `standing_without_exclude`: `InMemoryKnownSenders::excludes()` is
  `[None]`.
- `no_sender_is_neither_trusted_nor_known`: `sender: None`, `spam` at
  99 → `Junk` applied, no standing call.
- `fetch_error_is_returned`: `fail_next(NotFound)` →
  `Err(ProcessError::Provider(NotFound))`, nothing stored.

- [ ] **Step 2: Run**

Run: `cd server && cargo test -p application process_mail`
Expected: FAIL.

- [ ] **Step 3: Implement `ProcessMail`, `InMemoryMails`, the `Deps` fields and every construction site**

In `app/src/main.rs`: `mails: store.clone()`, `mode` from
`config.dry_run` (`true` → `DryRun`), `spam_policy:
config.spam.clone()`, `classifier_identity` from `ClassifierConfig`
(`AnthropicApi` → `Api`, `ClaudeCode` → `ClaudeCode`, `model.as_str()`,
`Some(effort.as_str())`), `mail_failures:
Arc::new(MailFailures::new())`.

README: in the section describing the sort (or a new "How a mail is
sorted" under the existing overview), five lines: a live tag already in
the mailbox is adopted, otherwise Claude classifies recent mails, the
code decides the move (junk at or above `SPAM_THRESHOLD`, archive for
`ARCHIVE_CATEGORIES`, known senders spared junk), dry-run (default)
records what would be done without touching the mailbox.

- [ ] **Step 4: Run**

Run: `mise run ci:server`
Expected: PASS.

- [ ] **Step 5: Commit**

`feat: process a new mail from fetch to stored decision`

### Task 5: Audit API codes and the contract

**Files:**
- Modify: `server/crates/http/src/audit.rs` and its tests
- Modify: `api/openapi.json`, the client's generated API code (through
  `contract-checker`)
- Modify: `docs/superpowers/specs/2026-12-01-audit-design.md` (one
  line under "Left to later issues": mail entries are specified in
  `2026-12-08-process-mail-design.md`)

**Interfaces:**
- Consumes: Task 1 codes, Task 3's `AuditRecord` with `actor.detail`.
- Produces: `ResourceDto::Mail`, `AuditActionDto::Classified`, `Moved`,
  `Rescued`; `AuditActorDto { kind, id, label, detail:
  Option<serde_json::Map<String, Value>> }` with `#[schema(required =
  true)]`, documented "the classifier's engine, model, effort and
  served model for a `claude` actor; null otherwise".

- [ ] **Step 1: Write the failing test**

In the http audit tests: an `InMemoryAudit` holding a `classified`
mail entry by `Actor::claude(..)` → `GET /api/v1/audit` returns
`resource.kind == "mail"`, `action == "classified"`,
`actor.detail.engine == "api"`; a device entry returns
`actor.detail == null`; the filter `resource=mail` is accepted.

- [ ] **Step 2: Run**

Run: `cd server && cargo test -p http-api audit`
Expected: FAIL.

- [ ] **Step 3: Implement the DTO changes; regenerate the contract and client code with `contract-checker`**

- [ ] **Step 4: Run**

Run: `mise run ci`
Expected: PASS (contract up to date, client checks green).

- [ ] **Step 5: Commit**

`feat(api): expose mail audit entries and the claude actor detail`
with footer `Closes: #22`.
