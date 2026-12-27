# Mail Detail API Implementation Plan

> **For agentic workers:** steps use checkbox (`- [ ]`) syntax for tracking.
> Tests first. No review after each task: the end-of-branch agents review the
> whole branch (`CLAUDE.md`).

**Goal:** `GET /api/v1/mails/{id}` answers with the facts, the stored text and
whether the mail may be shown as HTML.

**Architecture:** One more read on the `MailQueries` port, served by the SQLite
`Store`; a pure rule in `domain`; a use case `GetMail`; its own DTO in `http`.

**Tech Stack:** Rust, sqlx, axum, utoipa; the generated TypeScript schema.

**Spec:** `docs/superpowers/specs/2026-12-27-mail-reader-design.md`, section
"The detail". The other sections have their own plans.

## Global Constraints

- Read from the index only: no call to the mailbox.
- `application` depends only on `domain` and `ports`; DTOs live in `http`.
- Invented data only (`example.test`); English everywhere.
- `api/openapi.json` and `client/src/lib/api/schema.d.ts` are regenerated in
  the commit that changes the API.
- No migration.

## Review Focus

- A phishing mail the user rescued: `formatted` is false (Task 1).
- A mail rescued, then put back in junk: false (Task 1).
- A mail whose account is being removed: `not_found` (Task 2).
- A text of exactly 50,000 characters, accents included: `text_truncated`
  counts characters, not bytes (Task 2).
- A mail stored without a text: `text` is null, not empty (Task 2).

---

### Task 1: The `formatted` rule

**Files:** create `server/crates/domain/src/formatted.rs`; modify
`server/crates/domain/src/lib.rs` (module, its line in the crate docs,
re-export).

**Produces:**

```rust
pub struct FormattedFacts<'a> {
    pub location: &'a Location,
    pub is_phishing: bool,
    pub review: Option<Review>,
    /// First seen in the junk folder (`source = 'junk'`).
    pub seen_in_junk: bool,
    pub category: Option<&'a Category>,
}
/// Whether the mail may be shown as HTML, its images included.
pub fn may_show_formatted(facts: &FormattedFacts<'_>) -> bool;
```

In this order: junk folder or phishing, no; `Review::Rescued`, yes;
`seen_in_junk` or the `spam` tag, no; otherwise yes. Use the existing constant
or constructor of the `spam` key if `domain` has one.

- [ ] Write a table test, one named row per case. Mailbot's
  (`tests/test_rich_view.py`): seen in junk and in junk, no; seen in junk, in
  the trash, spam, no; the same without a category, no; inbox and spam, no;
  phishing in the inbox, no; rescued to the inbox, yes; rescued, in a user
  folder, spam, yes; rescued but phishing, no; ordinary inbox, yes. Added:
  rescued but back in junk, no; `Review::Confirmed` seen in junk, no;
  `Category::Unknown` in the inbox, yes; never sorted, yes; sent, yes.
- [ ] See it fail, implement, see it pass
  (`cargo test -p domain formatted`).
- [ ] Commit: `feat(domain): decide which mails may show as HTML`.

### Task 2: Port, query, use case and route

**Files:** modify `ports/src/mail_queries.rs`,
`adapters/sqlite/src/mail_queries.rs`, `http/src/mails.rs`,
`http/src/state.rs`, the wiring in `app`, the fakes that implement
`MailQueries`; create `application/src/mails/get_mail.rs`. Regenerate the
contract and the client schema. Document the route in the repository
`README.md`, where the other mail routes are.

**Produces:**

```rust
// ports
pub struct MailDetail {
    pub mail: MailSummary,
    pub authenticated: bool,            // dmarc_passed
    pub reason: Option<String>,
    pub gone_since: Option<DateTime<Utc>>,
    pub text: Option<String>,           // body, None when NULL
    pub seen_in_junk: bool,             // source = 'junk'
    pub review: Option<Review>,
}
// trait MailQueries
/// `None` for an unknown mail, or one whose account is being removed.
async fn detail(&self, id: MailId) -> Result<Option<MailDetail>, RepositoryError>;

// application
pub struct OpenedMail { pub detail: MailDetail, pub formatted: bool, pub text_truncated: bool }
impl GetMail { pub async fn execute(&self, id: MailId) -> Result<Option<OpenedMail>, RepositoryError>; }
```

`text_truncated` is true when the text holds `BODY_MAX_CHARS` characters
(`mails/process_mail.rs`). Share the column list and `summary(row)` with the
list rather than copying them.

`MailDetailDto` has the fields of `MailDto` except `preview`, then
`authenticated`, `reason`, `gone_since`, `text`, `text_truncated`, `formatted`,
with `#[schema(required = true)]` on the nullable ones. The route takes
`CurrentDevice` first; 200, 401, 404 `not_found` (an id that is not a number
included), 500, declared as on the routes beside it.

- [ ] SQLite tests: every field of a full mail; `text` null without a body; a
  gone mail gives its date; seen in junk and rescued; an unknown id and an
  account being removed give `None`.
- [ ] Use case tests: `formatted` follows the rule (one mail each way);
  `text_truncated` false at 49,999 characters `é`, true at 50,000.
- [ ] Route tests: the exact JSON of a mail, without `preview`; 401 without a
  token; 404 `not_found`, also for an id that is not a number.
- [ ] See them fail, implement, see them pass.
- [ ] Regenerate the contract and the schema with the repository's tasks
  (`mise.toml`).
- [ ] `mise run ci`.
- [ ] Commit: `feat(server): read one mail`.
