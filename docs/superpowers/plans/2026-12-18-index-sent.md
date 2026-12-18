# Index Sent Mail Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every sync pass reads the Sent folder last and stores its
unknown mails without classification, so the known-sender clause "the
user wrote to this address" works.

**Architecture:** `domain::SyncFolder` gains `Sent` (window of the
inbox, no ask window). A new use case `IndexSentMail` fetches and stores
a sent mail with `source = 'sent'`. `SyncAccount::run` lists and
indexes the Sent folder after the inventory and the lock mirror,
reusing `list_folder` and `index_folder`, outside the reconciliation.
A SQLite migration rebuilds `mails` so `source` accepts `'sent'`;
`IS_KNOWN` reads `source = 'sent'` and `label_rows` skips it.

**Tech Stack:** Rust workspace in `server/` (tokio, sqlx/SQLite with
FTS5, the in-memory fakes of `application/src/testing.rs`).

**Spec:** `docs/superpowers/specs/2026-12-18-index-sent-design.md`

## Global Constraints

- Work in `~/Developer/Cyboooooorg/um-feat-index-sent-threads`, branch
  `feat/index-sent-threads`.
- No permanent deletion; no Claude call, rule, decision or audit entry
  for a sent mail.
- No API, SSE, client or configuration change: `api/openapi.json` is
  not regenerated, no new environment variable.
- New log code: `sync_sent_listing_failed` only, with the account id and
  no mail data.
- Test data is invented (`example.test` addresses); no test touches the
  network.
- Commits follow Conventional Commits, scope `domain`, `sqlite` or none,
  footer `Refs: #30`, then the attribution lines.
- `mise run ci` passes at the end of each task (run `npm ci` in
  `client/` once first).

## Review Focus

1. A mail the user sent to themself (Gmail: `INBOX` and `SENT`, fetched
   as `Location::Inbox`) is never stored unclassified by the Sent phase:
   Task 3 `inbox_or_junk_mail_is_not_sent`, Task 4
   `self_sent_mail_is_left_to_the_inbox_pass`.
2. An account disconnected while listing Sent is marked to reconnect:
   Task 4 `sent_listing_reconnect_ends_the_pass_after_the_inbox`.
3. A mailbox without a Sent folder (`NotFound`) is not marked
   unavailable and a full run's label check still runs: Task 4
   `sent_listing_not_found_is_logged_and_the_pass_goes_on`.
4. A database migrated with mails in it still finds them by full-text
   search, and a mail deleted after the migration leaves the index:
   Task 2 `rebuild_keeps_rows_and_full_text_search`.
5. A requested full resync (`classify: true`) never asks Claude about a
   stored sent mail: Task 2 `label_rows_skip_sent_mails` (SQLite and
   in-memory), Task 4 `requested_resync_does_not_classify_sent_mails`.

---

### Task 1: `SyncFolder::Sent` in the domain

**Files:**
- Modify: `server/crates/domain/src/sync.rs:10-28` (`SyncFolder`,
  `all`, `location`), `:66-84` (`window`, `ask_window`), its tests
- Modify: `server/crates/application/src/sync/account.rs:1122-1127`
  (`scope`)
- Modify: `server/crates/application/src/sync/reconcile.rs:277-305`
  (`seen_of`)
- Modify: `server/crates/domain/src/reconcile.rs:47` (`Seen.location`
  doc)

**Interfaces:**
- Produces: `SyncFolder::Sent`; `SyncFolder::Sent.location() ==
  Location::Sent`; `SyncFolder::all()` unchanged (`[Inbox, Junk]`, the
  reconciled folders; its doc says so and that Sent is read apart);
  `SyncPolicy::window(Sent) == window(Inbox)`;
  `SyncPolicy::ask_window(Sent) == TimeDelta::zero()`;
  `scope(Sent) == ListScope::Sent`.

- [ ] **Step 1: Write the failing tests** in `domain/src/sync.rs` tests:

```rust
#[test]
fn sent_reads_the_inbox_window_and_asks_about_nothing() {
    let p = policy(90, 3);
    assert_eq!(p.window(SyncFolder::Sent), p.window(SyncFolder::Inbox));
    assert_eq!(policy(2, 7).window(SyncFolder::Sent), TimeDelta::days(7));
    assert_eq!(p.ask_window(SyncFolder::Sent), TimeDelta::zero());
    assert_eq!(SyncFolder::Sent.location(), Location::Sent);
    assert_eq!(SyncFolder::all(), [SyncFolder::Inbox, SyncFolder::Junk]);
}
```

- [ ] **Step 2: Run** `cargo test -p domain sync::` from `server/`.
  Expected: FAIL, no variant `Sent`.
- [ ] **Step 3: Implement** the variant and its arms. In `seen_of`, the
  `Sent` arm maps to `Location::Sent` with a comment that the Sent
  listing is never reconciled (no panic). Update the `SyncFolder` and
  `Seen.location` docs.
- [ ] **Step 4: Run** `mise run ci:server`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(domain): add the sent sync folder`.

### Task 2: Store `source = 'sent'` in SQLite

**Files:**
- Create: `server/crates/adapters/sqlite/migrations/0021_mails_source_sent.sql`
- Modify: `server/crates/adapters/sqlite/src/senders.rs:100-121`
  (`IS_KNOWN` and its doc)
- Modify: `server/crates/adapters/sqlite/src/mails.rs:448-528`
  (`label_rows`)
- Modify: `server/crates/application/src/testing.rs:3206`
  (`InMemoryMails::label_rows`)
- Modify: `server/crates/ports/src/mails.rs:37-38` (`NewMail.source`
  doc), `:271-275` (`label_rows` doc: sent mails skipped), `server/crates/ports/src/mail_provider.rs:304-310`
  (`inventory` doc: the Sent folder is part of the mailbox; a stored
  sent mail absent from a complete inventory is pruned)
- Test: `sqlite/src/schema_tests.rs`, `sqlite/src/fts_tests.rs`,
  `sqlite/src/senders.rs` tests, `sqlite/src/mails.rs` tests,
  `application/src/testing.rs` tests

**Interfaces:**
- Produces: `mails.source` accepts `'inbox' | 'junk' | 'sent'`;
  `MailRepository::insert` with `source: Location::Sent` succeeds;
  `label_rows` (both implementations) never returns a row whose
  `source` is Sent; `KnownSenders::is_known` matches recipients of any
  `source = 'sent'` row.

- [ ] **Step 1: Write the failing tests**
  - `schema_tests.rs`: extend the `source` loop at `:327-328` to
    `["inbox", "junk", "sent"]`; a value `'archive'` is still rejected
    (`:118` stays).
  - `fts_tests.rs` `rebuild_keeps_rows_and_full_text_search`: open an
    in-memory pool by hand, foreign keys off as in `Store::open`
    (`store.rs:111-133`), and run a `sqlx::migrate::Migrator` built from
    `sqlx::migrate!("./migrations")` with its `migrations` filtered to
    `version <= 20`; insert an account and two mails (subjects
    `"Quarterly invented report"`, `"Other invented subject"`); run the
    full migrator (foreign keys still off), then assert: both rows have the same `id`;
    `MATCH 'quarterly'` returns the first id; a mail inserted after
    with subject `"Fresh invented memo"` is found by `MATCH 'fresh'`;
    after `DELETE` of the first mail, `MATCH 'quarterly'` returns
    nothing; `PRAGMA foreign_key_check` is empty; the index names of
    `mails` (`sqlite_master`) equal the set before the migration.
  - `senders.rs` tests `written_to_reads_the_sent_source`: an account,
    a mail with `source = 'sent'` and recipients
    `["papa@example.test", "other@example.test"]`: for each stored
    location `sent`, `folder` (with a `folder_path`), `trash`,
    `is_known("papa@example.test")` is true and
    `is_known("apapa@example.test")` is false; a mail with
    `source = 'inbox'`, location `sent` and the same recipients makes
    no address known.
  - `mails.rs` tests `label_rows_skip_sent_mails`: an inbox mail and a
    `source = Sent` mail (location `Sent`), both in range:
    `label_rows` returns only the inbox mail's id.
  - `testing.rs` test with the same name and assertion on
    `InMemoryMails`.
- [ ] **Step 2: Run** `cargo test -p sqlite -p application` from
  `server/`. Expected: the new tests FAIL (CHECK constraint on insert,
  sent row returned).
- [ ] **Step 3: Write the migration.** Header comment: why (#30), that
  no table references `mails` (so no foreign key is rewritten), that
  `Store::open` runs it with foreign keys off. `CREATE TABLE mails_new`
  with every column of `0001` in the same order, then `ai_outcome`,
  `action`, `action_status` (`0009`), `touched_at` (`0012`),
  `ai_tried_at` (`0017`) with their CHECKs, `source` CHECK
  `IN ('inbox', 'junk', 'sent')`; `INSERT INTO mails_new SELECT` with
  an explicit column list; `DROP TABLE mails`; `ALTER TABLE mails_new
  RENAME TO mails`; recreate the seven indexes (`mails_message_key`,
  `mails_thread`, `mails_location`, `mails_received`, `mails_sender`,
  `mails_category`, `mails_action_status`) and the three FTS triggers
  verbatim from `0001`. `mails_fts` is not touched (same rowids).
- [ ] **Step 4: Change the queries.** `IS_KNOWN` sent clause:
  `m.source = 'sent'` (doc: why the source, not the location).
  `label_rows`: `AND source <> 'sent'`. The in-memory fake skips
  `mail.source == Location::Sent`.
- [ ] **Step 5: Run** `mise run ci:server`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(sqlite): accept sent mail as a source`.

### Task 3: `IndexSentMail` use case

**Files:**
- Create: `server/crates/application/src/mails/index_sent.rs`
- Modify: `server/crates/application/src/mails/mod.rs` (module and
  re-exports), `server/crates/application/src/lib.rs` if it re-exports
  the mail use cases

**Interfaces:**
- Consumes: `Deps` (only `mails`),
  `ProcessError` and `BODY_MAX_CHARS` from `process_mail.rs` (make
  `BODY_MAX_CHARS` `pub(crate)` if needed).
- Produces:

```rust
pub struct SentMailToIndex {
    pub account: AccountId,
    pub provider: Arc<dyn MailProvider>,
    pub id: ProviderMailId,
}

pub enum Indexed { Stored(MailId), AlreadyKnown, NotSent, AccountGone }

pub struct IndexSentMail(Deps);
impl IndexSentMail {
    pub fn new(deps: Deps) -> Self;
    pub async fn execute(&self, mail: SentMailToIndex) -> Result<Indexed, ProcessError>;
}
```

- [ ] **Step 1: Write the failing tests** in `index_sent.rs`, with
  `FakeMailProvider`, `InMemoryMails`, `ScriptedClassifier` (no answer
  scripted) and the `process_mail.rs` fixture style:
  - `stores_a_sent_mail_without_classification`: a fetched mail with
    location `Sent`, recipients `["friend@example.test"]`, thread
    `"t-1"`, `is_read: None`, `tag: Some("Invoices".to_owned())`: `Indexed::Stored(_)`; the stored `NewMail` has
    `source == Location::Sent`, `meta.location == Location::Sent`,
    `meta.is_read == Some(true)`, thread `"t-1"`, the recipients,
    `category == None`, `classification == None`, `action == None`,
    `action_status == None`, `ai_outcome == AiOutcome::NotAsked`,
    `classified_at == None`, `ai_tried_at == None`; no audit entry;
    the classifier received no call.
  - `labelled_sent_mail_keeps_its_location`: location
    `Location::Folder(FolderPath::parse("Projects").unwrap())` is stored with that location and
    `source == Sent`.
  - `known_mail_is_not_fetched`: a mail already stored:
    `AlreadyKnown`, no `fetch` call.
  - `inbox_or_junk_mail_is_not_sent`: fetched as `Inbox`, then as
    `Junk`: `NotSent`, nothing stored.
  - `fetch_error_is_returned`: provider `fail_next(Unavailable { .. })`
    (the next provider call is the fetch):
    `Err(ProcessError::Provider(Unavailable { .. }))`, nothing stored.
  - `long_body_is_cut`: a body of `BODY_MAX_CHARS + 10` characters is
    stored with `BODY_MAX_CHARS`.
  - `removed_account_is_gone`: `InMemoryMails::gone(account)` before
    the call: `Indexed::AccountGone`.
- [ ] **Step 2: Run** `cargo test -p application index_sent`. Expected:
  FAIL (module missing).
- [ ] **Step 3: Implement** the steps of the spec's `IndexSentMail`
  section: `exists`, `fetch`, `NotSent` for `Inbox | Junk`, then
  `insert(NewMail { .. }, None)`. Doc comment: why no tag, mode or
  classifier is read.
- [ ] **Step 4: Run** `mise run ci:server`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: store sent mail without classification`.

### Task 4: The Sent phase of a sync pass

**Files:**
- Modify: `server/crates/application/src/sync/account.rs`:
  `PassReport` (`:40-58`), `run` (`:512-626`), `list_folder`
  (`:820-880`), `index_folder` (`:884-977`), `Outcome` and `batch`
  (`:276-1050`), tests (helpers `complete()` `:1585`, new tests)
- Modify: `server/crates/application/src/sync/all.rs:117-135` (sum and
  log `sent`)
- Test: `server/crates/application/src/sync/inventory.rs` tests
- Modify: `server/crates/app/src/sync.rs:276-301`, `:753-757`
  (`CountingProvider`, listing assertion)
- Modify: `README.md` (configuration rows `INDEX_DAYS`,
  `INDEX_PER_CYCLE` at `:113-114`; the sync loop section at
  `:255-290`; the known-sender sentence at `:240`)

**Interfaces:**
- Consumes: Task 1 `SyncFolder::Sent`, `scope(Sent)`; Task 3
  `IndexSentMail`, `SentMailToIndex`, `Indexed`.
- Produces: `PassReport.sent: u64` (sent mails stored this pass);
  `SyncAll`'s `sync: cycle ended` log gains `sent`.

- [ ] **Step 1: Write the failing tests** in `account.rs` tests. Mails
  added with `f.add(id, Location::Sent, t0() - days(n))`. Update
  `complete()` to also set `SyncFolder::Sent` to 90 days; existing
  tests that assert the exact call list gain the trailing
  `list Sent …` call, nothing else.
  - `pass_indexes_sent_mail_last`: an inbox mail `i` and a sent mail
    `s`: `report.processed == 1`, `report.sent == 1`; both stored; in
    `f.calls()`, the `fetch i` call comes before `list Sent`; the
    stored `s` has `source == Sent`; Sent `sync_state.days == 90`.
  - `sent_listing_is_incremental_once_covered`: Sent days 90: the Sent
    listing's `since` is `t0() - days(2)` (read from the call string as
    the inbox tests do).
  - `sent_backlog_keeps_the_window_open`: `index_per_cycle` 2 and three
    sent mails: two stored, `report.backlog`, Sent days 0.
  - `sent_listing_reconnect_ends_the_pass_after_the_inbox`:
    `f.provider.fail_on("list Sent", Reconnect { .. })` (calls read
    `list {scope:?} {since} {limit}`): the inbox mail is stored,
    the account is marked to reconnect (as the existing inbox-listing
    Reconnect test asserts).
  - `sent_listing_unavailable_ends_the_pass_after_the_inbox`: same with
    `fail_on("list Sent", Unavailable { .. })`: inbox mail stored, `SyncError::ProviderUnavailable`
    recorded.
  - `sent_listing_not_found_is_logged_and_the_pass_goes_on`:
    `fail_on("list Sent", NotFound)`: inbox mail stored, no sync error
    recorded, Sent days unchanged; and with a full run in
    `FullPhase::LabelCheck`, the label check still runs (its counts are
    set).
  - `ended_or_cut_pass_does_not_list_sent`: two cases, each with no
    `list Sent` call: `fail_on("list Inbox", Unavailable { .. })`; and a
    `HookedProvider` whose `on_fetch` hook stops the pass's `StopFlag`
    while the inbox mail is fetched (the pass is cut).
  - `sent_mail_is_stored_while_the_classifier_is_paused`: classifier
    paused: the inbox mail is deferred, the sent mail stored.
  - `sent_listing_is_not_reconciled`: a stored sent row (`is_read`
    `Some(true)`, location `Sent`) listed in Sent: after a pass its
    read state, location and `gone_since` are unchanged and
    `report.reconciled` counts nothing.
  - `full_pass_lists_sent_over_the_full_window`: `PassKind::Full` in
    the inventory phase: the Sent listing's `since` is
    `t0() - max(window(Inbox), window(Junk))`.
  - `self_sent_mail_is_left_to_the_inbox_pass`: a mail `s` added with
    location `Sent` and a `HookedProvider` whose `on_fetch` hook calls
    `provider.set_box_location("s", Location::Inbox)`, so it is listed
    in Sent and fetched as `Inbox`: not stored, `report.sent == 0`.
  - `requested_resync_does_not_classify_sent_mails`: a stored sent row
    without a category, a full run with `classify: true` in its label
    check phase, built as the existing full-run tests of `account.rs`
    build it: `ScriptedClassifier::requests()` is empty and the run's
    label counts (`report.resync` counts `labels`) show no unclassified
    mail.
  - `inventory_follows_sent_rows`, in `sync/inventory.rs` tests with its
    fixture: a stored `source = Sent` row absent from a complete
    inventory is marked gone; one present with location `Folder` is
    located there.
  - `all.rs`: the cycle total sums `sent` (extend the existing total
    test).
  - `app/src/sync.rs:753-757`: no change. That test stops the server
    during the inbox fetch, so the pass never reaches Sent and the
    listing assertion keeps `[Inbox, Junk]`.
- [ ] **Step 2: Run** `cargo test -p application sync::` and
  `cargo test -p app`. Expected: the new tests FAIL.
- [ ] **Step 3: Implement**
  - `PassReport.sent: u64` with its doc.
  - `list_folder`: for `SyncFolder::Sent`, an error other than
    `Reconnect` or `Unavailable` logs `warn!(account, code =
    "sync_sent_listing_failed", error = error_code(&error), …)` and
    returns `Ok(None)` without `end_with`.
  - `run`: after the lock mirror, when `pass.end.is_none() &&
    !pass.cut` (a `stop.stopped()` there sets `pass.cut`, as the folder
    loop does): `list_folder(Sent)` then, if
    listed, `index_folder`. The Sent listing is never pushed to
    `listed` (no reconciliation).
  - `index_folder` / `batch`: the per-mail use case depends on the
    folder (Sent: `IndexSentMail`, others: `ProcessMail`), the builder
    picks the mechanism; `Outcome` gains a mapping from
    `Result<Indexed, ProcessError>` (`Stored` → `Outcome::Stored`,
    `AlreadyKnown | NotSent` → `Ignored`, `AccountGone` → `Gone`,
    errors as for `ProcessMail`). For Sent, `tally.processed` goes to
    `pass.report.sent`, not `processed`. The classifier pause branch is
    already skipped by the zero ask window.
  - `all.rs`: `total.sent += report.sent;` and `sent = total.sent` in
    the log.
  - `README.md`: the sync loop section says the Sent folder is read
    last, over the inbox's window, stored without classification, not
    reconciled, followed by the full resync's inventory; a Sent listing
    error other than reconnect or unavailable is logged and skipped;
    the known-sender sentence says "a sender the user wrote to"; the
    `INDEX_DAYS` and `INDEX_PER_CYCLE` rows mention the Sent folder.
- [ ] **Step 4: Run** `mise run ci`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: index the sent folder on every sync pass`
  with a body explaining the phase order and the error rule.
