# Conversations, to reply and waiting for a reply

Issue: #39. Builds on the [unified inbox](2026-12-26-unified-inbox-design.md),
[Home](2026-12-28-home-design.md),
[muted conversations](2026-12-29-mute-conversations-design.md) and
[search](2026-12-30-search-design.md). Sent mails are indexed since
[#30](2026-12-18-index-sent-design.md).

## Intent

Know who waits for an answer from you, and whose answer you wait for, without
reading the inbox again. Read a mail with the exchange it belongs to.

Goals:

- "To reply" and "waiting for a reply" are lists one can empty: each mail
  leaves by itself once answered, or by hand, and by hand can be undone.
- One line per exchange, not one per mail.
- An action never touches a mail that the screen did not announce.

Not here: writing the reply or a reminder (#51), snoozing (#246), an alert for
these states, muting from the thread view beyond the existing menu.

Failures to avoid: a mail listed "to reply" after the user answered, a number
on Home that its list contradicts, an archived conversation that takes a mail
out of the junk.

Four pull requests:

1. **Server, follow-up**: the two states, settling, the settings.
2. **Screens, follow-up**: filters, search, Home, the open mail.
3. **Thread**: the other mails of the conversation in the reader.
4. **Grouped list**: one row per conversation.

## Approaches

Where the two states are decided:

- **Computed by the queries** (chosen). An answer, a mute or a move changes
  the state at once, and nothing can get out of date.
- **Stored on each mail.** Faster to read, but every sync, move and mute would
  have to update them, and time passing too.

What "handled" and "no longer waiting" are:

- **One mark, "settled"** (chosen): nothing more is expected of this exchange
  up to this mail. The screens name it after the state it ends.
- **Two marks**, as in Mailbot. Two columns, two routes and four audit actions
  for the same idea.

How the grouped list is served:

- **Its own route** (chosen), with the filters of the list. Its items are
  conversations and its total counts them.
- **A parameter of `GET /mails`**, as in Mailbot. The same field would count
  mails or conversations.

## The states

A conversation is an account and the thread id of the provider, as for muting.
A mail without a thread id is a conversation of its own.

### To reply

A mail received is to reply when all of these are true:

- Claude said that an answer is expected (`needs_reply`, stored already);
- it is in the inbox, received in the last `REPLY_DAYS` days;
- it is neither tagged spam nor flagged as phishing;
- its conversation is not muted;
- it is not settled;
- no mail written by the user, from the Sent folder or from the address of an
  account, is later in its conversation;
- no later mail of its conversation meets the conditions above: only the
  newest one is listed.

A later mail that expects no answer ("thanks") does not hide an older one that
does. Read, locked or missing from the mailbox changes nothing.

### Waiting for a reply

A mail sent by the user is waiting when all of these are true:

- it was sent at least `FOLLOWUP_DAYS` days ago, and at most 60;
- it has a thread id, and no mail is later in its conversation, whatever it is,
  apart from the copy that the user receives of their own mail;
- it is not in the trash;
- its conversation is not muted;
- it is not settled;
- at least one of its recipients can answer: neither an address of the
  accounts of the server, nor one that contains, whatever the case,
  `unsubscribe`, `desabonnement`, `désabonnement`, `noreply`, `no-reply`,
  `no_reply`, `donotreply`, `do-not-reply`, `ne-pas-repondre`,
  `nepasrepondre` or `ne_pas_repondre`.

### Settling

Settling a mail marks it and every earlier mail of its conversation. A later
mail is not marked: it can be to reply, or waiting, again. Undoing takes the
mark off the mails that the action changed, and no other.

Nothing changes in the mailbox, so dry-run mode holds nothing back.

### Limits

- Only the `To` recipients are stored: a mail sent with only `Cc` or `Bcc`
  has nobody to wait for.
- An answer counts once synced. One that a filter of the mailbox files directly
  in a folder is not seen by the sync: the mail sent keeps waiting until it is
  settled, or until a history pass finds the answer, when the history is on.
- In Gmail, a mail that the user also sends to themselves is stored as
  received: it answers a mail to reply, but never waits for a reply.
- An automatic reply, a bounce or an answer that landed in the junk ends the
  wait, as in Mailbot.

## Settings

| Variable | Default | Range | Meaning |
| --- | --- | --- | --- |
| `REPLY_DAYS` | 30 | 1 to 365 | a mail older than that is no longer to reply |
| `FOLLOWUP_DAYS` | 3 | 1 to 30 | a mail sent waits for a reply after that |

Read and checked in `app`, passed as one `FollowUpPolicy` value.

## Server: follow-up

- Migration: a column `settled` on `mails`, 0 by default; the audit actions
  `settled` and `unsettled`; an index for the mails that need a reply. The
  audit table is built again, as in 0034.
- `GET /mails`, `/mails/counts` and `/mails/senders` take `to_reply` and
  `waiting`. Each narrows the list, like the other states.
- Without a `location` or `folder`, `waiting` searches everywhere but the
  trash: the sent mails are what it lists. The default places of the other
  requests do not change.
- `MailDto` and `MailDetailDto` get `to_reply` and `waiting`.
- `POST /mails/settle` takes `{ "ids": [1], "settled": true }`, 1 to 1,000
  mails, and answers `{ "changed": [1] }`, the mails to undo. With `false`, it
  takes the mark off exactly the mails given. An unknown mail, or one of an
  account being removed, is left alone. One audit entry per mail named in the
  request that changed, not for the earlier ones it settles. A change
  publishes `mails_changed`.
- The bounds in time are computed from the clock on each request.

## Screens: follow-up

### Filters and search

- The panel gets the states "To reply" and "Waiting for a reply", with their
  chips and `is=to_reply`, `is=waiting` in the address. They exclude each
  other: choosing one removes the other.
- Choosing "Waiting" turns Inbox alone into Everywhere, by the panel as by the
  search: no mail of the inbox can be waiting.
- `est:à-répondre`, `est:répondre`, `is:to-reply` and `est:en-attente`,
  `est:attente`, `is:waiting` choose them.

### The open mail and the list

- The facts of a mail in one of the states say so, with a button: "Handled"
  for a mail to reply, "Stop waiting" for a mail waiting.
- The key `d` and the "…" menu do the same, on the open mail and on a
  selection. They are offered only when a mail of the selection is in one of
  the states.
- A row in one of the states has an icon with its name.
- No confirmation; the message has "Undo", and `z` works.

### Home

After the mails that need attention, two parts, absent when empty:

| Part | Filters | Address |
| --- | --- | --- |
| To reply | inbox, spam hidden, to reply | `?is=to_reply` |
| Waiting for a reply | everywhere, spam hidden, waiting | `?in=everywhere&is=waiting` |

- Each shows its number and its five newest mails, with the button that
  settles; the number opens the list.
- A mail can be in "need your attention" and in "to reply": the first is about
  reading, the second about answering, and each number matches its list.
- The sentence "Nothing needs your attention" becomes "Nothing new, but 2
  mails wait for your reply" when some are to reply. The cases before it do
  not change.

## Thread in the reader

- `GET /mails/{id}/conversation` answers the mails of the conversation, oldest
  first, sent ones included, as `MailDto`. Those in the trash are left out,
  except the mail asked for. At most the 100 newest, with `total`.
- An unknown mail answers 404; a mail without a thread id, itself alone.
- From two mails on, the reader shows "Conversation, 4 mails" below the body:
  for each one who wrote ("You" for a sent mail), the date, where it is when
  not in the inbox, and the summary or the start of the text. The open one is
  marked.
- A line in the facts at the top leads to it: a long mail would hide it.
- Choosing a mail opens it in the reader, with the same protections as any
  other. Only that mail is marked read. Back returns to the previous one.
- It loads after the mail, never delays it, and loads again on
  `mails_changed`. A failure is said there, with "Try again".

## Grouped list

- `GET /conversations` takes the parameters of `GET /mails`. The filters
  choose the mails; the conversations are made of the mails chosen.
- An item has `mails`, all the mails chosen, newest first, as `MailDto`: what an
  action does depends on the state of each one. It also has an `id` that names
  the conversation, and, over the whole conversation, `count`, `participants`
  (the last three names in order of first appearance) and `user_wrote`. The
  trash is left out of these, except the mails chosen.
- The order is that of the first of `mails`, newest first, with the cursor of
  the list. `total` counts conversations.
- A button "Group by conversation" in the bar of the list, off at first and
  remembered on the device.
- A row shows its newest mail, with the participants and the number of mails
  when there are several. It is bold when one of the mails chosen is unread: an
  unread mail in the junk, which the row cannot mark, does not count. A lock, a
  mute, a state or a phishing warning shows when any of these mails has it.
- **An action on a row applies to `mails`, those that the view chose.** In
  the inbox, archiving a conversation archives its mails of the inbox. The
  message says how many mails; undoing returns each to where it was.
- An action from the open mail applies to that mail only. When it leaves, the
  next mail of its row takes its place, in the list and, beside it, in the
  reader.
- A page has no limit of mails, only of conversations: a cap would leave some of
  the mails chosen out of the actions.

## Differences from Mailbot

| Mailbot | Here |
| --- | --- |
| one line per mail to reply | the newest one of the conversation |
| "handled" marks one mail | the conversation up to that mail |
| neither "handled" nor "stop following" can be undone | both can |
| a phishing mail can be to reply | never |
| one no-reply recipient ends the wait | only when no recipient can answer |
| own address searched as a part of the recipients | compared whole, over every account |
| a mail without a known recipient waits | it does not |
| an action on a group reaches its junk and archived mails | only the mails of the view |
| an action on the open mail reaches the conversation | only that mail |
| the mails of the thread open as plain text in place | they open in the reader |
| "Me" for every mail from the address of the account | "You" for the mails sent only |

## Tests

- Server: each condition of each state, alone, true and false; bounds of the
  two windows; two accounts with the same thread id; the counts against the
  list; settling with a later mail, undoing only what changed; the plan of the
  queries, which must not read every mail from the table; the bounds of the
  settings.
- Thread: order, trash, sent mails, no thread id, more than 100 mails.
- Grouped list: pages without a repeated or missing conversation; `mails` against
  the filters; a conversation half in the junk.
- Client: the exclusive states, the scope of "Waiting", the operators, each
  case of the sentence of Home, settling and undoing from the three places, the
  thread that fails to load, actions on a grouped row.
- By hand: the real server with the Gmail and Outlook test accounts, for the
  thread ids and an answer sent from the webmail.
