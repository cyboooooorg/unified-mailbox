# Conversation thread implementation plan

> Executed natively in one session, test first, then the end-of-branch
> reviews.

**Goal:** show the other mails of its conversation below the open mail, and
open any of them from there.

**Architecture:** one read of the index, `MailQueries::conversation`, served by
`GET /mails/{id}/conversation`. In the client, `conversation.svelte.ts` follows
the open mail as the attachments do, and `Conversation.svelte` shows it. Opening
a mail from it adds an entry to the history, which moving through the list does
not.

**Spec:** `docs/superpowers/specs/2026-12-30-conversations-design.md`, "Thread
in the reader".

## Constraints

- Oldest first, sent mails included, trash left out except the mail asked for,
  the 100 newest at most, with `total`.
- 404 for an unknown mail or an account being removed; a mail without a thread
  id is alone.
- Shown from two mails on. It never delays the mail, nor moves what is read.
- Text of a mail is never rendered as HTML.
- Buttons are 44 px to the touch. Texts exist in English and French.

## Review focus

- Two accounts with the same thread id.
- A late answer for the mail open before.
- Back after two mails of the thread, then "Back to the list": the app never
  leaves the inbox for a mail already closed.
- A failed reload keeps the thread on screen.
- More than 100 mails: the number says how many there are, and that the oldest
  are not listed.

## Tasks

### 1. Server

- [ ] `ports`: `Conversation { mails, total }`, `CONVERSATION_MAX = 100`,
      `MailQueries::conversation(id, window) -> Option<Conversation>`.
- [ ] `sqlite`: the query, by the index `mails_thread`; tests of order, trash,
      sent mails, accounts, no thread id, more than 100, account being removed,
      query plan.
- [ ] `application`: `GetConversation`; `http`: the route, its DTO, 401 and
      404; the contract and the client's types.

### 2. The thread in the client

- [ ] `conversation.svelte.ts`: `follow(id)`, `reload()`, `retry()`; late
      answers dropped, a failed reload ignored.
- [ ] `Conversation.svelte`: one row for each mail (who, date, place, summary
      or start of the text), the open one marked; the failure with "Try again".
- [ ] `Facts.svelte`: a line that leads to it.

### 3. Opening from the thread

- [ ] `routes/inbox/+page.svelte`: a new history entry, how many entries lie
      above the list (`page.state`), closing goes back over all of them.

### 4. Checks

- [ ] End-to-end test, trial on the real server, captures shown to the user,
      then the pull request.
