# Mail List API Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking.

**Goal:** Expose the mails and folders of every account, and tell the clients
when a mail changed.

**Architecture:** A read-only port, `MailQueries`, implemented by the SQLite
`Store`, serves `GET /mails` and `GET /folders`. A decorator of `MailRepository`
wakes a background task of `app`, which publishes `Event::MailsChanged` at most
once a second.

**Tech Stack:** Rust, axum, utoipa, sqlx (SQLite); the generated TypeScript
schema.

**Spec:** `docs/superpowers/specs/2026-12-26-unified-inbox-design.md`, sections
"Reading" and "The event". Read or unread and the screen have their own plans.

## Global Constraints

- `application` depends only on `domain` and `ports`; DTOs live in `http`.
- Page: 1 to 200 mails, 50 when absent. Order: `received_at` descending, then id
  descending.
- Preview: the first 200 characters of the text.
- Invented data only (`example.test`); English everywhere.
- `api/openapi.json` and `client/src/lib/api/schema.d.ts` are regenerated in the
  commit that changes the API.

## Review Focus

- Two mails received at the same millisecond on each side of a page: neither
  lost nor repeated (Task 1).
- A folder whose name holds `%`, `_`, `:` or an accented capital: only it and
  its subfolders match (Tasks 1 and 3).
- A mail that arrives while the user pages: the next page starts where the last
  one ended (Task 1).
- A change during the second that follows an event: still announced (Task 2).
- An account being removed: neither its mails nor its folders show (Task 1).

---

### Task 1: The query port and its SQLite implementation

**Files:**

- Create: `server/crates/ports/src/mail_queries.rs`,
  `server/crates/adapters/sqlite/src/mail_queries.rs`
- Modify: both `lib.rs`; a migration `0025_mail_list.sql` if the starting view
  scans the table

**Interfaces (produced):**

```rust
pub enum TagFilter { Key(TagKey), None }
pub struct MailPosition { pub received_at: DateTime<Utc>, pub id: MailId }
pub struct MailListQuery {
    pub locations: Vec<Location>,                 // never Folder
    pub folders: Vec<(AccountId, FolderPath)>,    // subfolders included
    pub accounts: Vec<AccountId>,
    pub tags: Vec<TagFilter>,
    pub unread: bool, pub locked: bool, pub gone: bool, pub hide_spam: bool,
    pub since: Option<DateTime<Utc>>, pub until: Option<DateTime<Utc>>,
    pub before: Option<MailPosition>, pub limit: u16,
}
pub struct MailSummary { /* the fields of the item in the spec, domain types */ }
pub struct MailListPage { pub items: Vec<MailSummary>, pub total: u64, pub next: Option<MailPosition> }
pub struct MailFolder { pub account: AccountId, pub path: FolderPath }
#[async_trait] pub trait MailQueries: Send + Sync {
    async fn list(&self, query: &MailListQuery) -> Result<MailListPage, RepositoryError>;
    async fn folders(&self) -> Result<Vec<MailFolder>, RepositoryError>;
}
```

- [ ] Tests, one per rule of the spec: each filter alone; location and folder
      widen together; tags widen, `none` holds null and `unknown`; filters
      narrow each other; no scope leaves out trash, sent and junk; `hide_spam`
      drops the spam tag and phishing, and keeps untagged mails; unread leaves
      out the unknown state; equal dates across pages; an insert between two
      pages; a folder with its subfolders, `Clients` without `Clients2`, `été`
      finding `Été/2026`, `%` and `_` literal; an account being removed; `total`
      independent of the page; the preview cut on characters, not bytes.
- [ ] Run them, see them fail.
- [ ] Implement with `QueryBuilder`. Folders are resolved in Rust against the
      stored paths (Unicode lowercase), then matched exactly. `total` and the
      page are read in one transaction.
- [ ] Check the starting view with `EXPLAIN QUERY PLAN` in a test: no full scan,
      no sort.
- [ ] Commit `feat(sqlite): list the mails of every account`.

### Task 2: The event

**Files:**

- Create: `server/crates/application/src/mails/announced.rs`,
  `server/crates/app/src/mail_events.rs`
- Modify: `domain/src/event.rs`, `http/src/events.rs`, `app/src/main.rs`,
  `client/src/lib/events/stream.ts`, the generated contract

**Interfaces (produced):** `Event::MailsChanged`; `EventDto::MailsChanged`
(`mails_changed`);
`AnnouncedMails::new(inner: Arc<dyn MailRepository>, waker: Arc<dyn SyncWaker>)`,
a `MailRepository`.

- [ ] Tests of the decorator: each write that changes what a list shows wakes
      once; a refused compare-and-set, an already known mail, a provider id or
      key alone, a lock only mirrored, a deferred action and a remembered
      rejection do not wake.
- [ ] Tests of the task, on a paused clock: one event at once; ten changes in a
      second give two events, the second after the pause; none without a change.
- [ ] HTTP test: the bus event gives exactly `{"type":"mails_changed"}`.
- [ ] Implement, wire in `main.rs`, regenerate the contract, add the type to
      `KNOWN_TYPES`.
- [ ] Commit `feat(server): announce the mails that changed`.

### Task 3: The routes

**Files:**

- Create: `server/crates/application/src/mails/list_mails.rs`,
  `list_mail_folders.rs`, `server/crates/http/src/mails.rs`,
  `server/crates/http/tests/mails.rs`
- Modify: `deps.rs` (`mail_queries: Arc<dyn MailQueries>`), `testing.rs`
  (`InMemoryMailQueries`, records the query and returns a set page),
  `http/src/{lib,state}.rs`, `README.md`

- [ ] Tests: 401 without a token; the defaults; every parameter, repeated ones
      included, reaching the query; `next_before` given back as `before`; a
      folder path with `:` and percent encoding; 422 for a bad location, folder,
      cursor, date and limit (0, 201); every field of an item; the folders.
- [ ] Implement `GET /api/v1/mails` (`list_mails`) and `GET /api/v1/folders`
      (`list_mail_folders`). Repeated parameters need an extractor that reads
      them (`ApiQuery` does not). The cursor is `<milliseconds>_<id>`,
      documented as opaque.
- [ ] Regenerate the contract and the client schema.
- [ ] Commit `feat(http): expose the mails and their folders`.

### Task 4: Checks and pull request

- [ ] `mise run ci`, then `branch-reviewer`, `test-reviewer`, and
      `issue-auditor` last.
- [ ] Try the routes on the test server with throwaway accounts.
- [ ] Pull request: `Refs #35`, `Refs #118`.
