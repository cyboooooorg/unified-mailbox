# Grouped list implementation plan

> Executed natively in one session, test first, then the end-of-branch
> reviews.

**Goal:** one row for each conversation in the list, on demand.

**Architecture:** `MailQueries::conversations` finds the newest chosen mail of
each conversation from the index of the list, then reads the chosen mails of
the page and who wrote in their conversations. In the client the list still
holds mails, each with its own state: grouping only decides which of them make
a row. Every action, its undo and what the server confirms stay per mail.

**Spec:** `docs/superpowers/specs/2026-12-30-conversations-design.md`, "Grouped
list".

## Constraints

- `GET /conversations` takes the parameters of `GET /mails`; `limit` and
  `total` count conversations.
- Only the mails of the page are read from the table: `mails_list` gains
  `thread_id`.
- An action on a row applies to the mails chosen, one from the open mail to that
  mail only.
- Off at first, remembered on the device (`unified-mailbox.grouped`).
- Texts in English and French; buttons are 44 px to the touch.

## Review focus

- The same thread id in two accounts; mails without a thread id.
- A conversation whose mails lie on both sides of a page's end.
- The newest mail leaves from the reader: the next one makes the row.
- A row whose mails are in different states: some read, some locked.
- Grouping switched while mails are selected, or one is open.

## Tasks

### 1. Server

- [x] Migration `0036_mail_list_thread.sql`: `thread_id` in `mails_list`.
- [x] `ports`: `ConversationSummary { id, mails, count, participants,
  user_wrote }`, `ConversationListPage { items, total, next }`,
  `MailQueries::conversations(&MailListQuery, &FollowUpWindow)`.
- [x] `sqlite`: tests of the pages, the filters, the participants, the trash,
  the accounts and the query plans, then the queries.
- [x] `application`: `ListConversations`; `http`: `GET /conversations`; the
  contract, the client's types and the README.

### 2. State of the list

- [x] `list.svelte.ts`: `fetchPage` may give conversations; `items` are the
  rows, `mailsOf(id)` the mails of a row, `rowOf(id)` the row of a mail.
- [x] Tests: totals, a part that leaves, order, undo, the next page, the
  comparison with the server.

### 3. Screens

- [x] `MailList.svelte`: the button, the actions of a row and of a selection.
- [x] `MailRow.svelte`: participants and number.
- [x] End-to-end test, `client/README.md`, captures for the user.
