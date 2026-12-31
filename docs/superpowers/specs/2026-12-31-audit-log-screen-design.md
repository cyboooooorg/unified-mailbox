# Audit log screen

Issue: #95. Server side: `2026-12-01-audit-design.md` (`GET /api/v1/audit`).

## Why

The server keeps who changed what for `AUDIT_RETENTION_DAYS` (30 by
default), and only `curl` can read it. The screen answers two questions: "what
did I do, and from which device?" and "why is this mail here?".

## Approaches

- **A. Sentences, by day (chosen by the user).** Reads at a glance and fits a
  phone. Costs one sentence for each kind of entry, in both languages.
- **B. A table, as in Mailbot.** Dense, but dry, and five columns do not fit a
  phone.

The automatic actions fill the log (mails sorted, moved, daily cleaning), so
the screen opens on what the user did.

## The screen

A page of its own, `/settings/audit`, with a link back to Settings. Settings
gets a last section, "Audit log": one line of text and the link.

```text
< Settings
Audit log
[Search…]                             [Filters]
(You) (Claude) (Mailboxes) (Server) (Everything)

Today
14:32  Laptop revoked the device Phone
14:10  Laptop changed the tag Work                v
         Color: blue -> green
         Name: Job -> Work
Yesterday
18:05  Laptop switched to active mode
                  [Show more]
```

- **Who.** One choice, on "You" at first: `actor=device`, whatever the
  device. "Everything" sends no `actor`. `rule` is never written and has no
  choice of its own.
- **Search** (`q`): the server looks in the names, the subjects and the
  values, not in the sentences. The hint says "Name, subject, value…". The
  field stops at 200 characters.
- **Filters**, closed at first: what was changed (`resource`), account, from
  and to (days of the browser's time zone, both included). The button says how
  many are set. No filter by action: 28 names for a need the others cover.
- **The address keeps all of it** (`who`, `q`, `resource`, `account`, `from`,
  `to`), replaced without a new entry in the history. A value that is not
  valid is ignored, as in the inbox. `who` is left out on "You".
- **Days**: Today, Yesterday, then the date. The time of each row is that of
  the browser's time zone, with the full date as its title. After midnight the
  headings follow. The list keeps the order of the ids: an entry whose time goes
  back over midnight joins its day's group, so a day has one heading.
- **Show more** reads the next page (`before`), 50 entries at a time. A
  failure keeps what is shown and offers to try again. The same button stays
  throughout; after the last page the focus goes to the first entry it brought.
- **Nothing**: "Nothing yet." without a filter, otherwise "Nothing matches."
  and a button that clears the search and the filters, not the choice of who.
- **New entries.** No event says that the log grew, and none is added: when
  another event arrives, the stream connects again or the page becomes
  visible, the newest page is read again, at most once per `GROUP_MS`, and the
  entries not shown yet go on top. An entry never changes. When the page read
  and the list do not meet, the list starts again from that page.

## A row

A sentence, whose names and subjects come from people: isolated, and without
bidirectional marks. An empty subject shows as in the inbox.

A row with something to unfold is a button (`aria-expanded`). It shows:

- `changes`, one line for each field: "Name: Job -> Work". A null before shows
  the value alone, a null after "none". A missing `changes` or an empty one
  shows nothing;
- the `details` worth reading (below);
- for Claude, the model, the effort when known, the engine (API or Claude
  Code), and the model served when it is another one;
- the account, by its address, when there are several and the row is about a
  mail;
- a link to the tag, the mail or the account's section when it may still
  exist: never for a deletion, a removal or a pruned mail. A tag that the list
  of tags no longer holds has no link. A mail that is gone shows what the
  reader shows for any unknown mail.

Values are translated from their codes: tags by their name, places, colors,
languages, modes, yes and no, percentages for `spam_confidence`. A code, a
field or a detail the client does not know shows as it is: the log never hides
one. An action unknown for its resource falls back to "{actor}: {action},
{resource} {name}" with the codes.

### Who acted

| Actor | Name |
|---|---|
| `device` | its name at that time |
| `claude` | Claude |
| `mailbox` | the address of the mailbox |
| `system`, `cli` | The command line |
| `system`, others | The server |

### Sentences

`{a}` is the actor, `{n}` the name of what was changed.

| Resource, action | Sentence |
|---|---|
| tag created, updated, deleted | {a} created / changed / deleted the tag {n} |
| trusted_sender added, removed | {a} trusted {n} / no longer trusts {n} |
| device paired | {n} was paired |
| device revoked | {a} revoked the device {n}; itself: {a} revoked its own access |
| pairing_code created | {a} created a pairing code |
| setting `language` | {a} set the language to {value} |
| setting `mode` | {a} switched to active mode / to simulation |
| setting `autosync_paused` | {a} paused / resumed the automatic sync |
| audit purged | The server removed {count} old entries from this log; none: The server found no old entry to remove from this log |
| account added, reconnected, removed | {a} connected / reconnected / removed the mailbox {n} |
| account disconnected | The mailbox {n} must be connected again |
| account updated, `history_enabled` | {a} turned on / off the history of {n} |
| account updated, `prune_accepted` | {a} accepted that the mails gone from {n} be forgotten |
| account classification_abandoned | Claude could not sort {count} mails of {n} |
| mail classified | {a} sorted {n} as {tag}; category `unknown`: {a} could not sort {n}; no category: {a} sorted {n} |
| mail moved | {a} moved {n} to {place}; place unchanged or unknown: {a} moved {n} |
| mail rescued | {a} took {n} out of the junk |
| mail locked, unlocked | {a} locked / unlocked {n} |
| mail muted, unmuted | {a} muted / unmuted the conversation of {n} |
| mail corrected | {a} changed the tag of {n} to {tag}; `unknown` or none: {a} removed the tag of {n}; phishing alone: as phishing_flagged or phishing_cleared |
| mail phishing_flagged, phishing_cleared | {a} reported {n} as phishing / said that {n} is not phishing |
| mail spam_confirmed, spam_unconfirmed | {a} confirmed {n} as spam / took back the spam confirmation of {n} |
| mail left_out, counted_again | {a} left {n} out of the statistics / counted {n} again |
| mail settled, unsettled | {a} settled {n} / put {n} back among the mails to follow |
| mail updated, `is_read` | {a} marked {n} as read / as unread |
| mail pruned | The server forgot {n}, gone from its mailbox |

A place that is a folder shows its path (`folder_path`). Details shown:
`expires_at` and `gone_since` as dates, `retention_days`, `move_to` as a tag,
`mails_refiled`, `code`, `cause`, `unclassified`, `classifier`.

## Code

- `lib/audit/address.ts`: the filters, from and to the address, and the query.
- `lib/audit/sentence.ts`: pure, an entry to its sentence, its lines and its
  link. Types come from the contract, so that a new action of the contract
  does not compile until it has its sentence.
- `lib/audit/log.svelte.ts`: pages, new entries, late answers dropped.
- `routes/settings/audit/+page.svelte` and `lib/audit/AuditRow.svelte`.

No change to the server or to the contract.

## Limits

- An entry names its mail by id. Since migration 0037 (#302) the id of a
  deleted mail is never given again, so the link of an entry opens its own mail
  or none. An id given twice before that migration stays ambiguous until the
  retention removes the older entries.
- One entry may stand for several changes, as when a conversation is settled:
  the log says what the server wrote.

## Not here

The history of one mail in the reader, an export, and a filter by action.

## Tests

- Unit: every resource and action of the contract has its sentence, in both
  languages; unknown codes; null names; empty subjects; empty `changes`; each
  link and each absence of one; the address both ways, with invalid values; the
  days around midnight and a change of clocks.
- Component, three engines: opens on "You"; each choice and filter sends its
  query and its address; pages, a failure and its retry; new entries on top,
  without losing the ones unfolded; a late answer of a former filter dropped;
  the keyboard; nothing found.
- Browser: from Settings to the log and back, on a phone and a computer, light
  and dark, without a violation of the CSP nor anything wider than the screen.
