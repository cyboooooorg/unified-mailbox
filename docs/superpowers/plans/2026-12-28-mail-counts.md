# Mail Counts Implementation Plan

> **For agentic workers:** steps use checkbox (`- [ ]`) syntax for tracking.
> Tests first. No review after each task: the end-of-branch agents review the
> whole branch (`CLAUDE.md`).

**Goal:** the server counts mails with the filters of the list, and tells how
many mails wait to be sorted.

**Architecture:** three filters join `MailListQuery` and the index of the
list. A `counts` query shares the `WHERE` of the list. The sync loop stores,
for each inbox, the listed mails it did not store.

**Tech Stack:** Rust, sqlx (SQLite), axum, utoipa.

**Spec:** `docs/superpowers/specs/2026-12-28-home-design.md`, section "Server".

## Global Constraints

- A mail left out by a filter is never read from the table: `mails_list` holds
  every column filtered on.
- `application` depends only on `domain` and `ports`.
- Test data is invented.

## Review Focus

- A tag deleted while mails carry it: its key is still counted.
- A classifier refusal (`unknown`) merges with "no tag" in the counts.
- A mail that always fails to download still waits, and the listings do not
  grow for it.
- A pass ended by the provider halfway: what was not stored still waits.
- A mail that left the mailbox between the listing and the download: it does
  not wait.

---

### Task 1: the three filters

**Files:** `ports/src/mail_queries.rs`, `adapters/sqlite/src/mail_queries.rs`,
`adapters/sqlite/migrations/0027_mail_list_filters.sql`, `http/src/mails.rs`,
`http/tests/mails.rs`.

**Produces:** `MailListQuery { phishing: bool, tagged: bool, sort_failed: bool }`;
query parameters of the same names.

- [ ] SQLite tests: each filter alone; `sort_failed` over every `ai_outcome`,
  with and without a tag; the query plan with every filter on.
- [ ] HTTP tests: each flag sets its own filter.
- [ ] Migration, predicates, DTO. Commit `feat(api): filter mails by phishing,
  tagged and failed sorting`.

### Task 2: the counts

**Files:** the same, and `application/src/mails/count_mails.rs`.

**Produces:** `MailQueries::counts(&self, &MailListQuery) -> Result<MailCounts,
RepositoryError>`; `MailCounts { total: u64, tags: Vec<TagCount> }`;
`TagCount { tag: Option<TagKey>, count: u64 }`; use case `CountMails`; route
`GET /mails/counts`.

- [ ] SQLite tests: `total` equals that of the list for each filter; tags by
  count then key; no tag and `unknown` are one entry; no row gives 0 and an
  empty list; the plan reads only the index.
- [ ] HTTP tests: token, filters received, body, `422`.
- [ ] Implement. Commit `feat(api): count mails with the filters of the list`.

### Task 3: the mails waiting

**Files:** `ports/src/sync.rs`, `adapters/sqlite/src/sync_state.rs`,
`adapters/sqlite/migrations/0028_sync_waiting.sql`,
`application/src/sync/{account,control}.rs`, `application/src/testing.rs`,
`http/src/sync.rs`.

**Produces:** `SyncStateRepository::record_waiting(account, &InboxPass) ->
Result<bool, RepositoryError>` (true when the number changed) and
`waiting() -> Result<u64, RepositoryError>`; `InboxPass { since, complete,
settled, left }`; `SyncStatus.waiting: u64`; `waiting` in `SyncStatusDto`.

The branch review replaced the first version, a number for each folder with a
longer retry: it went back to 0 while a mail was still missing.

- [ ] SQLite tests: sum over accounts, an account being removed is left out, an
  unknown account is a no-op; a mail missing from a listing waits unless the
  listing is complete and reaches it.
- [ ] Sync tests: put off, over the batch, failed download, ended by the
  provider or before the inbox was indexed, stopped; gone meanwhile, stored
  with a failed move, archived by the user and junk do not wait; a mail out of
  the listings waits until a resync; an event only on a change.
- [ ] Implement, regenerate the contract, README. Commit `feat(app): tell how
  many mails wait to be sorted`.
