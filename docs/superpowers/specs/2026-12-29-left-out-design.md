# Leaving a mail out of the statistics

Issue: #43, second and last part. Follows "Mails left out of the statistics"
in the [statistics spec](2026-12-29-statistics-design.md), and builds on the
[corrections](2026-12-29-corrections-design.md).

## Intent

Some mails drown the others in the statistics: the alerts of a service, a
mailing list read elsewhere. The user takes them out of the numbers without
moving, tagging or deleting anything.

Goals:

- A mail left out is missing from what was received and from the top senders.
- Each number still opens exactly the mails it counted.
- One switch brings these mails back into the numbers.
- Undo touches only the mails the action changed.

Not here: leaving mails out by a rule (#44, which will set the same mark).

Two pull requests: the server, then the screens. The second closes #43.

## Approaches

Where the mark lives:

- **A column of `mails`** (chosen), as for a lock. It joins the index of the
  list, so that no count reads the table.
- **A table of marks.** Nothing to rebuild, but one lookup per mail counted.

What the page asks for:

- **The counts and senders routes, with one more filter** (chosen). A number
  and its link keep coming from the same filters.
- **Counts that leave these mails out by default.** Home and the tab title
  would change too, which the statistics spec refuses.

## Rules

1. The mark is kept by the server only. Nothing is written in the mailbox,
   and the mail does not move.
2. It can be set wherever the mail is, and on a mail gone from the mailbox,
   which counts until it is removed from the index. The mails of the sent
   folder are ignored: no number counts them. A sent mail filed in another
   folder counts as any other there, and can be left out.
3. It applies in dry-run, and to a locked mail.
4. It changes neither the sorting of the mail nor an action still planned.
5. It is set on the mails chosen, never on the rest of their conversation.
6. It stays through a move, a correction, a mute and a full resync. It leaves
   with the row: a mail pruned from the index, then indexed again, counts.
7. Only the user clears it.

What it changes:

| Number | A mail left out |
| --- | --- |
| Received: chart, tags, total | missing, unless the switch is on |
| Top senders | missing, unless the switch is on |
| Unread, sorted without you, spam, phishing | counted |
| Home, title of the tab, lists | counted, shown |

"Archive all", beside a sender, still archives all the mails it announces,
those left out included: it has its own count.

## Differences with Mailbot

| Subject | Mailbot | Here |
| --- | --- | --- |
| Undo of a selection | flips every mail sent, those already left out too | only those changed |
| Message | counts the mails sent | counts the mails changed |
| Over 1,000 mails | refused | sent in several requests |
| Filter of the list | none | counted, or left out |
| Switch | on three cards, always shown | once, when there is something to include |
| Mails of the sent folder | can be marked, without effect | ignored |

## API

| Route | Body | Answer |
| --- | --- | --- |
| `POST /api/v1/mails/leave-out` | `{ids, left_out}`, 1 to 1,000 ids | 200 `{changed: [id]}` |

- `left_out: false` counts the mails again.
- `changed` has only the mails whose mark changed. An unknown id, a mail of
  the sent folder and a mail of an account being removed are left out of it, without an error.
- The body is checked as for `confirm-spam`, with the same errors.
- `left_out` joins the mails of the list and the open mail.
- `GET /mails`, `/mails/counts` and `/mails/senders` take `left_out`: `false`
  for the counted mails only, `true` for those left out only. Without it, both.
- `mails_changed` is sent when at least one mail changed.
- The audit log gets one entry per mail changed: `left_out` or
  `counted_again`.

## Storage

Migration `0034`:

- `mails.left_out`, 0 or 1, 0 for every mail already there;
- `mails_list` rebuilt with `left_out`;
- the two actions added to the list `audit` accepts.

The marks and their audit entries are written in one transaction. A mail
already in the state asked for is not written.

## The screens

### Marking

- "Leave out of statistics" or "Count in statistics" in the "…" menu of the
  open mail and of a selection. Not for the mails of the sent folder. No key.
- For a selection, it leaves out as soon as one mail is counted, and counts
  again when all are left out, as for a lock.
- The screen changes at once, with a message and Undo for 8 seconds: "Left out
  of the statistics." or "{count} mails left out of the statistics." Undo
  sends the opposite for the mails of `changed`.
- A refusal puts the former state back and says so, as for the corrections.
- The open mail says "Left out of the statistics" among its facts. The rows of
  the list do not: the filter finds these mails.

### Filter

- In the panel, "Statistics": all mails (at first), only counted, only left
  out. One choice, since the last two exclude each other.
- In the address: `statistics=counted` or `statistics=left-out`. Anything else
  is ignored.
- A chip, which can be removed: "Counted in statistics" or "Left out of
  statistics".
- A mail marked while the filter is on leaves the list, and Undo brings it
  back.

### Statistics page

```text
< Home
Statistics

[ ] Include the 12 mails left out

Received, last 7 days                                    148 mails
```

- The switch acts on the chart, its tags and total, and the top senders. Its
  number is that of the mails left out in the last 30 days, everywhere, spam
  hidden: the widest set these numbers draw from.
- It is off at first and remembered on the device. Without storage, it lasts
  as long as the page.
- It is shown when that number is not 0. At 0 it would change nothing.
- Switched, the page keeps its numbers until the new ones are there.
- The links of these numbers carry `statistics=counted` while the switch is
  off and at least one mail is left out. Otherwise the filter would change
  nothing, and they stay as they are today, without a chip.

## Tests

- **Server:** the mark, set and cleared; only the changed mails in the answer
  and the audit log; unknown, sent, gone and removed-account mails; the three
  routes with `left_out` true, false and absent; the mark kept through a move
  and a full resync; the plan of the queries, still without the table; the
  migration on a filled database; 0, 1, 1,000 and 1,001 ids.
- **Client:** the menu for one mail and for a mixed selection; Undo of a mixed
  selection; a refusal; two quick actions; leaving for another page before
  the answer; the filter in the address, the panel and the chip; the switch
  shown, hidden, remembered, and without storage; each number and its link,
  with the switch on and off.
- **End to end**, three browsers, phone and computer: leave a mail out, see the
  numbers change, include it, open the list from a number, undo.
- **Real server**, Gmail and Outlook test accounts (dry-run, invented mails,
  copies of the data, deleted afterwards): the mark and its Undo, the numbers,
  nothing written in the mailbox, the mark kept after a move.

## Documentation

`client/README.md`, the README of the SQLite adapter, and a comment on #44
with the column and the audit actions its rules will use.
