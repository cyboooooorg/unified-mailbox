# Trusted and Known Senders Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps
> use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Compute the `trusted` and `known_sender` inputs of `decide`
(#24): trusted-sender patterns from `TRUSTED_SENDERS` and the database,
their `/api/v1/trusted-senders` routes, the known-sender query over the
stored mails, and the startup check that `ARCHIVE_CATEGORIES` names live
tags. Nothing calls `decide` yet (#22).

**Architecture:**

- `domain/src/sender.rs` owns the pattern rules: parsing, the public
  webmail domains, matching, the merged set.
- Two ports, `TrustedSenderRepository` and `KnownSenders`, both
  implemented by `sqlite::Store`, with in-memory fakes for tests.
- Four use cases: `ListTrustedSenders`, `AddTrustedSender`,
  `RemoveTrustedSender`, `SenderStanding`. Writes publish
  `Event::TrustedSendersChanged`.
- `http` exposes three routes and two new 409 codes; `app` reads
  `TRUSTED_SENDERS` and checks `ARCHIVE_CATEGORIES` after the seed.

**Tech Stack:** Rust 2024, sqlx 0.8 (SQLite, `json_each`), axum 0.8,
utoipa 5, async-trait. Client: generated types, paraglide messages.

**Spec:** `docs/superpowers/specs/2026-11-30-senders-design.md`

## Global Constraints

- **Layering.** `domain` gains no dependency; `application` depends only
  on `domain` and `ports`. The configuration patterns reach the use
  cases as a value in `Deps`.
- **Pattern rules.** Trimmed and lowercased; one leading `@` is dropped
  when the rest holds no `@`. With `@`: must parse as `EmailAddress`.
  Without: at least two labels, each non-empty, ASCII letters, digits
  and `-` only. A domain equal to one of `PUBLIC_DOMAINS` is refused;
  an address on it is accepted.
- **Matching.** Address: equal. Domain `d`: the sender's domain equals
  `d` or ends with `"." + d`.
- **`PUBLIC_DOMAINS`** (Mailbot `app/worker.py:85-89`): `gmail.com`,
  `googlemail.com`, `hotmail.com`, `hotmail.fr`, `outlook.com`,
  `outlook.fr`, `live.com`, `live.fr`, `msn.com`, `yahoo.com`,
  `yahoo.fr`, `icloud.com`, `me.com`, `orange.fr`, `free.fr`, `sfr.fr`,
  `laposte.net`, `wanadoo.fr`, `proton.me`, `protonmail.com`, `gmx.fr`,
  `gmx.com`.
- **Known sender.** `KNOWN_MIN_MAILS = 2`. Conditions in Task 2.
- **Errors.**
  - `trusted_sender_exists` and `trusted_sender_from_config` answer 409.
  - An unknown pattern on `DELETE` answers 404 `not_found`.
  - An invalid pattern answers 422 `invalid_request`, its message the
    `TrustedPatternError` code (`pattern_empty`,
    `pattern_invalid_address`, `pattern_invalid_domain`,
    `public_domain`).
- **Test data is invented** (`example.com`, `example.org`, `x.test`).
  Public domains appear only as the domains themselves or with an
  invented local part (`friend@gmail.com`).
- **Contract.** `mise run openapi` regenerates `api/openapi.json`, then
  `npm run generate` in `client/` regenerates
  `client/src/lib/api/schema.d.ts`, in the commit that changes the
  API.
- **CI.** `mise run ci:server` passes at the end of Tasks 1 and 2;
  `mise run ci` (after `npm ci` in `client/`) at the end of Tasks 3
  to 5, which change the contract (Task 3 through `EventDto`).
- **Packages** for `cargo -p`: `domain`, `ports`, `application`,
  `sqlite`, `http-api`, `app`.
- **Commit scopes:** `domain`, `sqlite`, `http`, `api`, `app`,
  `client`, or none. Footer `Refs: #24`.
- **Documentation ships in the commit that changes the behaviour.**

## Review Focus

- **A public domain written another way** (`@Gmail.COM`, ` gmail.com `)
  is refused like `gmail.com`: normalization runs before the public
  check. Tested in Task 1.
- **`DELETE /trusted-senders/@Example.COM`** deletes `example.com`: the
  path goes through the same parsing as the body. Tested in Task 4.
- **A sender trusted but failing DMARC**: `SenderStanding` always
  computes both facts so the caller gets them in one call; `decide`
  does not need `known` for a trusted sender. Tested in Task 3.
- **A pattern both in the configuration and stored** is listed once as
  `config`, `DELETE` answers 409 and `POST` answers 409. Tested in
  Task 3.
- **The judged mail is the sender's only rescued mail**: with it
  excluded, the sender is not known. Tested in Task 2.

---

### Task 1: Domain pattern rules

**Files:**

- Create: `server/crates/domain/src/sender.rs` (rules and unit tests)
- Modify: `server/crates/domain/src/lib.rs` (module and re-exports)

**Interfaces:**

- Consumes: `EmailAddress` (`domain/src/account.rs:53-83`: `parse`,
  `as_str`, `domain`).
- Produces:
  - `pub enum TrustedPattern { Address(EmailAddress), Domain(DomainName) }`,
    derives `Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord`;
    `DomainName` is a newtype over `String` with a private constructor
    and `as_str()`.
  - `TrustedPattern::parse(raw: &str) -> Result<TrustedPattern, TrustedPatternError>`
  - `TrustedPattern::as_str(&self) -> &str` (stored form) and `Display`.
  - `TrustedPattern::kind(&self) -> PatternKind`, with
    `pub enum PatternKind { Address, Domain }`.
  - `TrustedPattern::matches(&self, sender: &EmailAddress) -> bool`
  - `TrustedPattern::for_sender(sender: &EmailAddress) -> TrustedPattern`
  - `pub enum TrustedPatternError { Empty, InvalidAddress, InvalidDomain, PublicDomain }`
    (`thiserror`; the `Display` message is the code, as for `TagError`:
    `pattern_empty`, `pattern_invalid_address`, `pattern_invalid_domain`,
    `public_domain`).
  - `pub const PUBLIC_DOMAINS: [&str; 22]`
  - `pub const KNOWN_MIN_MAILS: u32 = 2;`
  - `pub enum PatternSource { Config, User }` (`Clone, Copy, Debug, PartialEq, Eq`).
  - `pub struct TrustedSet` with
    `TrustedSet::new(config: impl IntoIterator<Item = TrustedPattern>, stored: impl IntoIterator<Item = TrustedPattern>) -> TrustedSet`,
    `matches(&self, sender: &EmailAddress) -> bool`,
    `source(&self, pattern: &TrustedPattern) -> Option<PatternSource>`
    (`Config` wins when both hold it).

- [ ] **Step 1: Write the failing tests** in `sender.rs` `mod tests`:
  - `parses_an_address`: `" Friend@Example.COM "` gives
    `Address`, `as_str() == "friend@example.com"`.
  - `parses_a_domain`: `"Example.com"` and `"@example.com"` both give
    `Domain`, `as_str() == "example.com"`; `"sub.example.co.uk"` parses.
  - `refuses_bad_patterns`: `""`, `"  "`, `"@"` → `Empty`;
    `"a@b@c.test"`, `"@a@b.test"`, `"a @b.test"` → `InvalidAddress`;
    `"com"`, `".example.com"`, `"example..com"`, `"example.com."`,
    `"*.example.com"`, `"exa mple.com"`, `"exämple.com"` →
    `InvalidDomain`.
  - `refuses_public_domains`: `"gmail.com"`, `"GMAIL.com"`,
    `"@gmail.com"`, `" outlook.fr "` → `PublicDomain`; every entry of
    `PUBLIC_DOMAINS` → `PublicDomain`.
  - `accepts_an_address_on_a_public_domain`: `"friend@gmail.com"` →
    `Address`.
  - `address_matches_only_itself`: `a@example.com` matches
    `a@example.com`, not `b@example.com` nor `a+x@example.com`.
  - `domain_matches_itself_and_subdomains`: `example.com` matches
    `a@example.com` and `a@mail.example.com`, not
    `a@evil-example.com` nor `a@notexample.com` nor `a@example.com.evil.test`.
  - `for_sender_keeps_the_address_on_public_domains`:
    `friend@gmail.com` → `Address("friend@gmail.com")`;
    `news@shop.example.com` → `Domain("shop.example.com")`; a sender
    whose domain is not a valid pattern domain (`a@localhost`) →
    `Address`.
  - `set_matches_both_sources_and_prefers_config`: config
    `{example.com}`, stored `{friend@example.org, example.com}`;
    `matches` true for `x@example.com` and `friend@example.org`, false
    for `other@example.org`; `source(example.com) == Some(Config)`,
    `source(friend@example.org) == Some(User)`, unknown → `None`.

- [ ] **Step 2: Run them to see them fail**

  Run: `cd server && cargo test -p domain sender`
  Expected: compile errors (`TrustedPattern` not found).

- [ ] **Step 3: Implement** the items listed under Produces. Parsing
  order: trim and lowercase; strip one leading `@` only when the
  remainder holds no `@`; empty (before or after the strip) → `Empty`;
  the remainder with an `@` goes
  to `EmailAddress::parse` (any error → `InvalidAddress`), without
  one to the domain check, then the public check. `for_sender` falls
  back to the address when the domain is public or fails the domain
  check.

- [ ] **Step 4: Run the tests and the server checks**

  Run: `cd server && cargo test -p domain sender && mise run ci:server`
  Expected: PASS.

- [ ] **Step 5: Commit**

  `feat(domain): add trusted-sender patterns and the public domains`

---

### Task 2: Ports and SQLite storage

**Files:**

- Create: `server/crates/ports/src/senders.rs`
- Modify: `server/crates/ports/src/lib.rs`
- Create: `server/crates/adapters/sqlite/src/senders.rs` (impls and tests)
- Modify: `server/crates/adapters/sqlite/src/lib.rs`
- Modify: `server/crates/adapters/sqlite/README.md:6` (trusted senders
  and the known-sender query are implemented)

**Interfaces:**

- Consumes: Task 1 (`TrustedPattern`, `KNOWN_MIN_MAILS`);
  `EmailAddress`, `AccountId` (`get() -> i64`), `ProviderMailId`,
  `RepositoryError`; for tests `crate::store::test_store()` and
  `crate::schema_tests::{account, mail}` (`mail` takes
  `(column, SQL literal)` overrides, e.g. `("provider_id", "'p1'")`).
- Produces (in `ports`, re-exported):
  - `pub struct StoredPattern { pub pattern: TrustedPattern, pub created_at: DateTime<Utc> }`
  - `pub enum TrustedSenderWriteError { Exists, Repository(#[from] RepositoryError) }`
  - `#[async_trait] pub trait TrustedSenderRepository: Send + Sync`:
    - `async fn list(&self) -> Result<Vec<StoredPattern>, RepositoryError>`
      (order: `created_at`, then `pattern`; a row that no longer parses
      is a `RepositoryError` naming it)
    - `async fn insert(&self, pattern: &TrustedPattern, at: DateTime<Utc>) -> Result<(), TrustedSenderWriteError>`
      (`Exists` on the primary-key clash)
    - `async fn delete(&self, pattern: &TrustedPattern) -> Result<bool, RepositoryError>`
  - `#[async_trait] pub trait KnownSenders: Send + Sync`:
    - `async fn is_known(&self, sender: &EmailAddress, exclude: Option<(AccountId, &ProviderMailId)>) -> Result<bool, RepositoryError>`

- [ ] **Step 1: Write the failing tests** in `sqlite/src/senders.rs`
  (each builds its rows with `schema_tests::mail`; `sender` is stored
  in mixed case in at least one test to prove the `NOCASE` match):
  - repository: `insert_then_list_in_creation_order`,
    `insert_twice_is_exists`, `delete_reports_whether_a_row_went`.
  - `unknown_sender_is_not_known` (empty table, and mails from others).
  - `wrote_to_them_makes_known`: a `location='sent'` mail with
    `recipients='["papa@example.com","other@example.org"]'` →
    `papa@example.com` known, `apapa@example.com` not.
  - `sent_recipients_compare_without_case`: recipients
    `'["Papa@Example.com"]'` → `papa@example.com` known.
  - `a_received_mail_listing_them_does_not_count`: same recipients on
    an `inbox` mail → not known.
  - `rescued_makes_known`: one `review='rescued'` mail, DMARC failed,
    category NULL → known.
  - `one_legit_mail_is_not_enough_two_are` (category `'work'`,
    `dmarc_passed=1`, `inbox` and `archive`).
  - `trash_and_archive_count`: two legit mails in `trash` and `archive`
    → known.
  - `these_do_not_count`: one legit mail plus one of each of: category
    `'spam'`, `'unknown'`, NULL; `is_phishing=1`; `location='junk'`;
    `dmarc_passed=0` → not known.
  - `other_accounts_count`: two legit mails on two accounts → known.
  - `the_judged_mail_is_excluded`: two legit mails, `exclude` one of
    them → not known; the only rescued mail excluded → not known; an
    `exclude` on another account with the same `provider_id` excludes
    nothing.

- [ ] **Step 2: Run them to see them fail**

  Run: `cd server && cargo test -p sqlite senders`
  Expected: compile errors.

- [ ] **Step 3: Implement** the ports, then both traits on `Store`.
  `created_at` uses the same text format as `tags.created_at`.
  `is_known` is one query, `?1` the lowercased address, `?2`/`?3` the
  excluded `(account_id, provider_id)` or NULLs:

  ```sql
  SELECT EXISTS (
    SELECT 1 FROM mails m, json_each(m.recipients) r
    WHERE m.location = 'sent' AND lower(r.value) = ?1
      AND NOT (m.account_id IS ?2 AND m.provider_id IS ?3))
  OR EXISTS (
    SELECT 1 FROM mails WHERE sender = ?1 COLLATE NOCASE AND review = 'rescued'
      AND NOT (account_id IS ?2 AND provider_id IS ?3))
  OR (SELECT count(*) FROM mails WHERE sender = ?1 COLLATE NOCASE
      AND dmarc_passed = 1 AND category IS NOT NULL
      AND category NOT IN ('spam', 'unknown') AND is_phishing = 0
      AND location <> 'junk'
      AND NOT (account_id IS ?2 AND provider_id IS ?3)) >= ?4
  ```

  with `?4 = KNOWN_MIN_MAILS`.

- [ ] **Step 4: Run the tests and the server checks**

  Run: `cd server && cargo test -p sqlite senders && mise run ci:server`
  Expected: PASS.

- [ ] **Step 5: Commit**

  `feat(sqlite): store trusted senders and answer known senders`

---

### Task 3: Use cases, fakes, event and `Deps`

**Files:**

- Create: `server/crates/application/src/senders/{mod.rs,list_trusted_senders.rs,add_trusted_sender.rs,remove_trusted_sender.rs,sender_standing.rs}`
- Modify: `server/crates/application/src/{lib.rs,deps.rs,testing.rs}`
- Modify: `server/crates/domain/src/event.rs` (`TrustedSendersChanged`)
- Modify: `server/crates/http/src/events.rs`: its `forward` match on
  `Event` is exhaustive, so the SSE variant comes with the event:
  `EventDto::TrustedSendersChanged` (`"trusted_senders_changed"`),
  tested in `server/crates/http/tests/events.rs`. `EventDto` is in the
  contract: regenerate `api/openapi.json` (`mise run openapi`) and
  `client/src/lib/api/schema.d.ts` (`npm run generate` in `client/`).
- Modify: every `Deps { .. }` literal (8): `app/src/main.rs:75` (store
  for both ports, `trusted_config: BTreeSet::new()` until Task 5),
  `app/src/main.rs:278`, `http/tests/common/mod.rs:54`,
  `http/tests/events.rs:150`, and the fixtures in
  `application/src/{tags,devices,settings,jobs}/mod.rs`.

**Interfaces:**

- Consumes: Tasks 1 and 2.
- Produces:
  - `Deps` gains `pub trusted_senders: Arc<dyn TrustedSenderRepository>`,
    `pub known_senders: Arc<dyn KnownSenders>`,
    `pub trusted_config: BTreeSet<TrustedPattern>` (`TRUSTED_SENDERS`).
  - `pub struct TrustedSenderSummary { pub pattern: TrustedPattern, pub source: PatternSource, pub created_at: Option<DateTime<Utc>> }`
  - `pub enum SenderUseCaseError { Invalid(TrustedPatternError), Exists, FromConfig, NotFound, Repository(RepositoryError) }`
    with `From` for `TrustedPatternError`, `TrustedSenderWriteError`
    (`Exists` → `Exists`) and `RepositoryError`.
  - `ListTrustedSenders::execute(&self) -> Result<Vec<TrustedSenderSummary>, RepositoryError>`:
    configuration patterns first (sorted, `created_at: None`), then
    stored ones not in the configuration, in repository order.
  - `AddTrustedSender::execute(&self, raw: &str) -> Result<TrustedSenderSummary, SenderUseCaseError>`
  - `RemoveTrustedSender::execute(&self, raw: &str) -> Result<(), SenderUseCaseError>`
    (checks: parse, `FromConfig`, then delete, `NotFound` when nothing
    went)
  - `pub struct Standing { pub trusted: bool, pub known: bool }` and
    `SenderStanding::execute(&self, sender: &EmailAddress, exclude: Option<(AccountId, &ProviderMailId)>) -> Result<Standing, RepositoryError>`:
    builds a `TrustedSet` from `trusted_config` and `list()` on each
    call, and always queries `is_known`.
  - `testing::InMemoryTrustedSenders` (`new()`), and
    `testing::InMemoryKnownSenders::with(addresses: &[&str])` that also
    records each `exclude` it receives.
  - Each use case is `pub struct X(Deps)` with `new(deps: Deps)`, as
    in `application/src/tags/`.

- [ ] **Step 1: Write the failing tests** in `senders/mod.rs`
  `mod tests` (fixture as in `tags/mod.rs`, counting
  `TrustedSendersChanged` on the `RecordingBus`):
  - `add_normalizes_stores_and_publishes`: `"@Example.COM"` →
    summary `example.com`, `User`, `created_at` = the fixed clock;
    one event.
  - `add_refuses_invalid_and_public`: `"com"` →
    `Invalid(InvalidDomain)`, `"gmail.com"` → `Invalid(PublicDomain)`;
    no event, nothing stored.
  - `add_refuses_a_duplicate`: stored twice → `Exists`; a
    configuration pattern → `Exists`; one event in total.
  - `remove_deletes_and_publishes`; `remove_unknown_is_not_found`;
    `remove_from_config_is_refused` (`FromConfig`, no event);
    `remove_parses_like_add` (`"@EXAMPLE.com"` removes `example.com`).
  - `list_puts_config_first_and_shows_a_duplicate_once`: config
    `{example.org}`, stored `example.com` then `example.org` → two
    items: `example.org` `Config` with `created_at` `None`, then
    `example.com` `User`.
  - `config_and_stored_duplicate_cannot_be_removed`: the same setup,
    remove `example.org` → `FromConfig`, the stored row stays.
  - `standing_reports_trusted_and_known`: config `example.org`,
    stored `friend@example.com`, known `{papa@example.net}` →
    `x@mail.example.org` trusted, `friend@example.com` trusted,
    `papa@example.net` known not trusted, `other@example.net` neither.
  - `standing_queries_known_even_when_trusted`: a trusted and known
    sender → both true; the fake saw the `exclude` passed in.
  - `standing_sees_a_pattern_added_through_the_api`: add then query
    with the same `Deps` → trusted.
  - in `http/tests/events.rs`: an `AddTrustedSender` through the
    harness's bus sends `{"type":"trusted_senders_changed"}`.

- [ ] **Step 2: Run them to see them fail**

  Run: `cd server && cargo test -p application senders`
  Expected: compile errors.

- [ ] **Step 3: Implement** the event variant and its SSE mapping, the
  use cases, the fakes and the `Deps` fields; fix every `Deps` literal;
  regenerate the contract and the client types.

- [ ] **Step 4: Run the tests and the full checks**

  Run: `(cd server && cargo test -p application senders) && mise run ci`
  Expected: PASS, contract check clean.

- [ ] **Step 5: Commit**

  `feat: add trusted-sender use cases and sender standing`

---

### Task 4: HTTP routes, SSE, contract and client messages

**Files:**

- Create: `server/crates/http/src/senders.rs`, `server/crates/http/tests/senders.rs`
- Modify: `server/crates/http/src/{lib.rs,state.rs,error.rs}`
- Regenerate: `api/openapi.json`, `client/src/lib/api/schema.d.ts`
- Modify: `client/src/lib/api/errors.ts`, `client/messages/en.json`,
  `client/messages/fr.json`
- Modify: `README.md` (API section, after the tags example)

**Interfaces:**

- Consumes: Task 3 use cases.
- Produces:
  - `ErrorCode::TrustedSenderExists` and
    `ErrorCode::TrustedSenderFromConfig`, both 409;
    `impl From<SenderUseCaseError> for ApiError`: `Invalid(e)` → 422
    `invalid_request` with `e.code()` as message, `Exists` /
    `FromConfig` → their codes, `NotFound` → 404, `Repository` → 500.
  - `TrustedSenderDto { pattern: String, kind: "address"|"domain", source: "config"|"user", created_at: Option<DateTime<Utc>> }`
    (`created_at` `#[schema(required = true)]`, nullable);
    `TrustedSenderCreateDto { pattern: String }`.
  - Routes (operations `list_trusted_senders`, `add_trusted_sender`,
    `remove_trusted_sender`):
    `GET /trusted-senders` 200, `POST /trusted-senders` 201,
    `DELETE /trusted-senders/{pattern}` 204, each listing 401, 413,
    415, 422, 500 like the tags routes plus their 404 and 409.
  - `AppState` gains `Arc`s of the three use cases.
  - Client messages `error_trusted_sender_exists` and
    `error_trusted_sender_from_config` (en: "This sender is already
    trusted." / "This sender is set in the server configuration and
    cannot be removed here."; fr: "Cet expéditeur est déjà de
    confiance." / "Cet expéditeur est défini dans la configuration du
    serveur et ne peut pas être retiré ici.").

- [ ] **Step 1: Write the failing tests** in `http/tests/senders.rs`
  (harness as `tests/tags.rs`):
  - `list_shape`: a `config` and a `user` item with every field,
    `created_at` `null` on the first.
  - `add_answers_201_with_the_item`; `add_duplicate_is_409` (code
    `trusted_sender_exists`); `add_invalid_is_422` (message
    `pattern_invalid_domain`); `add_public_domain_is_422` (message
    `public_domain`); `add_missing_field_is_422`.
  - `delete_answers_204`; `delete_unknown_is_404`;
    `delete_config_is_409` (`trusted_sender_from_config`);
    `delete_normalizes_the_path` (`/trusted-senders/%40Example.COM`
    deletes `example.com`); `delete_invalid_path_is_422` (`com`).
  - `every_route_needs_a_token` (401 on the three).

- [ ] **Step 2: Run them to see them fail**

  Run: `cd server && cargo test -p http-api --test senders`
  Expected: compile errors or 404s.

- [ ] **Step 3: Implement** the DTOs, routes, error mapping (`Invalid(e)`
  → `e.to_string()` as message, like `TagUseCaseError::Invalid`) and
  state; regenerate the contract (`mise run openapi`) and
  the client types; add the two client mappings and messages; document
  the routes in the README with a `curl` example per route and the two
  409 codes, as for tags.

- [ ] **Step 4: Run the full checks**

  Run: `(cd client && npm ci) && mise run ci`
  Expected: PASS, contract check clean.

- [ ] **Step 5: Commit**

  `feat(http): add the trusted senders API`

---

### Task 5: Configuration and startup

**Files:**

- Modify: `server/crates/app/src/config.rs` (variable, parser, tests)
- Modify: `server/crates/app/src/main.rs` (wiring, archive check)
- Modify: `server/crates/app/tests/startup.rs`
- Modify: `README.md` (Configuration table), `.env.example`

**Interfaces:**

- Consumes: Task 1 (`TrustedPattern::parse`), Task 3 (`Deps.trusted_config`).
- Produces:
  - `Config.trusted_senders: BTreeSet<TrustedPattern>`, read from
    `TRUSTED_SENDERS` (comma list, empty items dropped, duplicates
    collapsed); `KNOWN_VARIABLES` becomes `[&str; 10]`.
  - A bad item is a `ConfigError { variable: "TRUSTED_SENDERS", .. }`
    quoting the item: "an address or a domain such as example.com"
    for the parse errors, and for `PublicDomain` "an address or a
    domain: {item:?} is a public webmail domain; trust an address on
    it instead".
  - `fn missing_archive_tags(archive: &BTreeSet<TagKey>, tags: &[Tag]) -> Vec<TagKey>`
    in `main.rs`; `serve()` calls it after `SeedTags` with
    `deps.tags.list()` and, on a non-empty result, prints
    `ARCHIVE_CATEGORIES: "<key>" is not a tag; create the tag first, then add it here`
    for each key and returns `ExitCode::FAILURE`.
  - `main.rs` passes `config.trusted_senders.clone()` as
    `trusted_config`. The "store ready" log keeps
    `protect_known_senders` (no use case consumes the policy yet).

- [ ] **Step 1: Write the failing tests**
  - `config.rs`: `trusted_senders_default_empty`;
    `trusted_senders_parsed` (`" Example.com, friend@gmail.com,,@example.com "`
    → `{example.com, friend@gmail.com}`); `trusted_senders_bad_item`
    (`"com"`) and `trusted_senders_public_domain` (`"gmail.com"`) →
    one error each, naming the variable and quoting the item.
  - `main.rs` unit: `missing_archive_tags` on the defaults with
    `{newsletter}` → empty; with `{newsletter, invoices}` →
    `[invoices]`.
  - `startup.rs` (helper `run(dir, vars) -> Output`):
    `archive_category_naming_no_tag_fails_startup`
    (`ARCHIVE_CATEGORIES=invoices` on a fresh data dir → non-zero exit,
    stderr contains `ARCHIVE_CATEGORIES` and `invoices`);
    `trusted_senders_public_domain_fails_startup`; the existing
    `archive_categories_protect_their_tags_from_deletion` still passes.

- [ ] **Step 2: Run them to see them fail**

  Run: `cd server && cargo test -p app`
  Expected: compile errors or failures on the new tests.

- [ ] **Step 3: Implement** the parser, the wiring and the check;
  document `TRUSTED_SENDERS` in the README table (comma list,
  addresses or domains, subdomains included, public webmail domains
  refused, read-only through the API) and in `.env.example`; add to
  the `ARCHIVE_CATEGORIES` row that each key must be an existing tag
  and how to add a user tag (create it through the API, then add it
  and restart).

- [ ] **Step 4: Run the full checks**

  Run: `mise run ci`
  Expected: PASS.

- [ ] **Step 5: Commit**

  `feat(app): read TRUSTED_SENDERS and check ARCHIVE_CATEGORIES tags`
