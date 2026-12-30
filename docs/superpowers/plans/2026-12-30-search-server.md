# Search, server side: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking.

**Goal:** `text` and `from` on `GET /mails`, `/mails/counts` and
`/mails/senders`.

**Architecture:** a checked value in `domain`, two fields in `ports`, one FTS5
expression for each in the shared `push_filters`, two parameters in `http`.

**Tech Stack:** Rust, sqlx, SQLite FTS5, axum, utoipa.

**Spec:** [Search with operators](../specs/2026-12-30-search-design.md), section
"Server". The screens get their own plan.

## Global Constraints

- At most 200 characters for a value, 10 values for a parameter; a value needs
  a letter or a digit. Otherwise 422 `invalid_request`.
- `text` narrows; `from` widens, together with `sender`.
- The list is filtered in the index `mails_list` alone. No migration.
- Test data is invented. The contract is regenerated in the same commit.

## Review Focus

- A NUL or a quote in a value: words like the others, never a 500 (tasks 1, 2).
- A piece of punctuation between words (`EDF & GDF`): ignored (task 1).
- The largest accepted query runs (task 2).
- A mail without a sender, under `from`: left out, no error (task 2).
- `from` typed as a whole address: finds that address (task 2).

### Task 1: `SearchText`

**Files:** create `server/crates/domain/src/search.rs`; modify
`server/crates/domain/src/lib.rs`.

**Produces:** `SearchText::parse(&str) -> Result<SearchText, SearchError>`,
`SearchText::words(&self) -> impl Iterator<Item = &str>`,
`SearchText::MAX_CHARS: usize = 200`,
`SearchError::{TooLong, NoWord}` (codes `search_too_long`, `search_no_word`).

- [ ] Tests: words cut at spaces and control characters; punctuation alone
  dropped, kept inside a word; `""`, `" "`, `"&"` give `NoWord`; 200 characters
  accepted, 201 refused, counted in characters and once trimmed.
- [ ] See them fail, implement, see them pass, commit.

### Task 2: the filters

**Files:** modify `server/crates/ports/src/mail_queries.rs` and
`server/crates/adapters/sqlite/src/mail_queries.rs`.

**Consumes:** `SearchText`.
**Produces:** `MailListQuery.text: Vec<SearchText>`,
`MailListQuery.from: Vec<SearchText>`,
`ports::SEARCH_TEXTS_MAX: usize = 10`.

- [ ] Tests, in the module of the adapter: accents and case both ways, start of
  a word but not its middle, each of the five columns, words in two columns,
  any order; `d'août` in a row only; `OR`, `NEAR`, `*`, `"`, `:` as plain
  words; two `text` narrow; `from` in the name, the address, both, not in the
  body; two `from` widen; `from` with `sender` widen; a mail without a sender;
  a summary written later; ten values of a hundred words each.
- [ ] Add both to `counts_agree_with_the_list_for_every_filter` and to
  `whatever_the_filters_only_the_page_is_read_from_the_table`.
- [ ] See them fail, implement in `push_filters`: each word is
  `"<word, quotes doubled>"*`, joined with `AND`; a sender is
  `{sender sender_name} : (<words>)`, joined with `OR`. Pass, commit.

### Task 3: the parameters

**Files:** modify `server/crates/http/src/mails.rs`,
`server/crates/http/tests/mails.rs`, `api/openapi.json`, `README.md`, the
client's generated API code if it is committed.

**Consumes:** the fields and the limit of task 2.

- [ ] Tests: both parameters, repeated, reach the query and the three routes;
  422 for an empty value, `%26`, 201 characters, 11 values, of each parameter.
- [ ] See them fail, implement in `MailQueryDto::into_query`, run
  `mise run openapi`, document both in the README table. Pass, commit.
