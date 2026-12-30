# Follow-up, server side: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking.

**Goal:** the states "to reply" and "waiting for a reply" on the mail routes,
and `POST /mails/settle`.

**Architecture:** the settings and the bounds in time are values of `domain`.
The use cases turn the clock into a window and give it to `MailQueries`, whose
SQLite adapter computes both states in the query. The mark is written through
`CorrectionRepository`, as "left out" is.

**Tech Stack:** Rust, sqlx, SQLite, axum, utoipa.

**Spec:** [Conversations](../specs/2026-12-30-conversations-design.md),
sections "The states", "Settings" and "Server: follow-up". The screens, the
thread and the grouped list get their own plans.

## Global Constraints

- `REPLY_DAYS` 30 (1 to 365), `FOLLOWUP_DAYS` 3 (1 to 30), 60 days at most for
  a mail that waits.
- The list is filtered in the index `mails_list`; the candidates of each state
  come from their own partial index.
- Settling: 1 to 1,000 ids. Nothing changes in the mailbox.
- Test data is invented. The contract is regenerated in the same commit.

## Review Focus

- The same thread id in two accounts: two conversations (task 2).
- Two mails to reply received at the same instant: one line (task 2).
- A mail without a thread id: to reply on its own, settled alone, never
  waiting (tasks 2, 3).
- A recipient list with one no-reply address and one person: waiting (task 2).
- Undoing after a newer mail arrived: only the mails named change (task 3).

### Task 1: settings and window

**Files:** create `server/crates/domain/src/follow_up.rs`; modify
`server/crates/app/src/config.rs`, `application/src/deps.rs` and what builds
`Deps`, `README.md`, `.env.example`.

**Produces:** `FollowUpPolicy { reply_days: u16, followup_days: u16 }` with
`Default` and `window(&self, now) -> FollowUpWindow { reply_since, sent_since,
sent_until }`; `NO_REPLY: [&str; 11]`; `Deps::follow_up`.

- [ ] Test the window at a fixed time, the defaults and the bounds of both
  variables; see them fail; implement; see them pass.

### Task 2: the two states in the queries

**Files:** create `server/crates/adapters/sqlite/migrations/0035_settled.sql`;
modify `ports/src/mail_queries.rs`, `adapters/sqlite/src/mail_queries.rs`,
`application/src/mails/{list_mails,count_mails,count_senders,get_mail}.rs`.

**Produces:** `MailListQuery::{to_reply, waiting}: bool`,
`MailSummary::{to_reply, waiting}: bool`; `list`, `counts`, `senders` and
`detail` take a `&FollowUpWindow`.

- [ ] Test each condition true and false, both ends of the windows, the
  default places of `waiting`, the counts against the list, the query plans
  and the migration; see them fail; implement; see them pass.

### Task 3: settling

**Files:** create `application/src/mails/settle.rs`, `http/src/settle.rs`;
modify `domain/src/audit.rs`, `ports/src/corrections.rs`,
`adapters/sqlite/src/corrections.rs`, `http/src/{audit,mails,state,lib}.rs`,
`README.md`, `api/openapi.json`.

**Produces:** `CorrectionRepository::settle(&[MailId], bool, AuditEntry) ->
Vec<MailId>`, `SettleMails::execute(&[MailId], bool, &Actor)`,
`POST /mails/settle`, the parameters and fields `to_reply` and `waiting`.

- [ ] Test the earlier mails, a later one, two accounts, undoing, the audit,
  the event, the limits and the token; see them fail; implement; see them pass.

### Task 4: checks

- [ ] `mise run openapi`, `npm run generate`, `mise run ci`.
- [ ] Try it on the real server with the Gmail and Outlook test accounts.
