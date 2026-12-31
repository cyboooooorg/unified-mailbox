# History of one mail

Issue: #304. Builds on `2026-12-31-audit-log-screen-design.md`.

## Why

"Why is this mail here?" The reader says the tag and Claude's reason, not who
moved the mail, when, nor what came before. The audit log knows, but one has to
leave the mail and search for its subject.

## Approaches

- **A. In the "..." menu of the open mail, a dialog (chosen by the user).**
  Always at the same place, without scrolling, and it takes no room on a phone.
  Costs one press to find it.
- **B. A row among the facts, next to "Why".** Seen at once, but one more line
  on every mail, above its text.
- **C. A closed part under the text, as in Mailbot.** In no one's way, but at
  the end of a long newsletter.

The question is rare, and the facts already answer the common cases.

## What it does

The last item of the menu, "See the history", opens a dialog:

```text
History of this mail
Today
14:02  Phone moved this mail to Archive                    v
Yesterday
09:12  Claude sorted this mail as Newsletters              v
         Model: ...
                                                   [Close]
```

- The item is there for the open mail only, not for a selection, and also for a
  mail gone from its mailbox.
- The entries are read when the dialog opens:
  `GET /api/v1/audit?resource=mail&resource_id=<id>`, 50 at a time, newest first,
  with the same "Show more" as the log.
- The sentences are those of the log, with "this mail" for its name. The rows
  have no link to the mail and no account: the reader shows both.
- **Nothing**: "The log has nothing about this mail: it only keeps recent
  actions." The retention may have removed them, and the client does not know
  how many days it keeps.
- A failure says so and offers to try again.
- While it is open, an event reads the newest page again, as in the log.
- The list scrolls inside the dialog, so that "Close" stays in sight.
- Another mail opened meanwhile (Back) closes it.

No link to the whole log: all there is about the mail is in the dialog. So the
address of the log takes no `resource_id`.

No change to the server or to the contract. No key opens it.

## Code

- `lib/audit/AuditEntries.svelte`: the days, the rows and "Show more", taken out
  of the page of the log, which uses it too.
- `lib/audit/MailHistory.svelte` in `lib/audit/HistoryDialog.svelte`.
- `tell` (`lib/audit/sentence.ts`): `thisMail` in what is known.

## Tests

- `sentence.test.ts`: the name, the link and the account with `thisMail`.
- Component tests of the dialog: request, pages, empty, failure, event.
- Component tests of the inbox: the item opens it, the focus comes back, Back
  closes it.
- e2e: from the menu to an unfolded row, at 360 and 1100 px, light and dark.
