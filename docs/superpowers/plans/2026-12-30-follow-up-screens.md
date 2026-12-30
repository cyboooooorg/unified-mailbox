# Follow-up screens implementation plan

> Executed natively in one session, test first, then the end-of-branch
> reviews.

**Goal:** show the mails to reply and those that wait for a reply in the list,
the open mail, the search and Home, and let the user settle them.

**Architecture:** `to_reply` and `waiting` become switches of the list
(`lib/inbox/list.svelte.ts`), so that settling follows the path of the other
corrections: at once on screen, put back when refused, undone by a message.
What the screens say of the two states lives in `lib/moves/follow-up.ts`. Home
has no list: it hides what was settled until it has loaded again.

**Spec:** `docs/superpowers/specs/2026-12-30-conversations-design.md`,
"Screens: follow-up".

## Constraints

- The client never computes a state: it only stops showing one that a choice
  made here ends (moved out of the inbox, muted, flagged as phishing, spam).
- An undo names every mail that the server settled, earlier ones included, by
  1,000 at most in each request.
- Buttons are 44 px to the touch. Texts exist in English and French.

## Review focus

- A selection with mails in both states: one message, one Undo.
- Undo pressed before the answer, or after a lost answer.
- A mail settled from Home while a load is on its way: it must not come back.
- `is=to_reply&is=waiting` in an address: one of them only.
- `est:en-attente dans:réception`: the place typed is kept.

## Tasks

### 1. Filters and search

- [ ] `filters.ts`: states `to_reply` and `waiting`; `withState(filters,
      state, on): Filters` keeps them exclusive and turns Inbox alone into
      Everywhere for `waiting`; `parseFilters` keeps the first of the two.
- [ ] `search.ts`: the operators; the last of the two wins; a place typed
      stays. Snoozed (#246) still answers "not available yet".
- [ ] Names, panel, search help.

### 2. The list and its actions

- [ ] `follow-up.ts`: `followUpOf(mail)`, `settleable(mails)`,
      `settleLabel(mails)`, the texts, `SETTLE_KEY = 'd'`.
- [ ] `jobs.ts`: `settle(ids, settled)`, by parts of 1,000.
- [ ] `list.svelte.ts`: `settle(mails, settled, among?)`; the comparison with
      the server ignores a state that a choice made here has ended.
- [ ] `MailList.svelte`: key `d`, menu of the selection, `settle` for the open
      mail; `MailRow.svelte`: an icon with its name.

### 3. The open mail

- [ ] `Facts.svelte`: a line and its button; the "…" menu; the key `d`.

### 4. Home

- [ ] `numbers.ts`, `load.ts`: the two lists of five and their totals.
- [ ] `sentence.ts`: `to_reply` in place of `nothing`.
- [ ] `HomeMail.svelte` (one mail), `FollowUp.svelte` (one part and its
      buttons), `settling.svelte.ts` (what is hidden, and until when).

### 5. Checks

- [ ] End-to-end test, trial on the real server, captures shown to the user,
      then the pull request.
