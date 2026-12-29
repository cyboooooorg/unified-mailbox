# Moving mails, with undo

Issue: #40. Style: [UI style](2026-12-24-ui-style-design.md), "Actions".
Selection, list and read or unread:
[Unified inbox](2026-12-26-unified-inbox-design.md).

## Intent

Clear the inbox by hand: archive, put in the trash, in spam or back in the
inbox, one mail or many, and take it back when it was a mistake.

Goals:

- Undo puts each mail where it was, and says when it could not.
- What the user asks for wins over what Claude had planned.
- A mail the server cannot move stays where it is, and the user knows it.

Not here: the lock (#41), snooze and mute (#42), corrections of the tag or
of phishing and "confirm spam" (#43), choosing any folder as a target,
"always accept" (#92).

Two pull requests: the server, then the screens.

## Approaches

Where Undo finds the origin of a mail:

- **The server keeps it, with the job that moved the mail** (chosen). It
  knows what was really moved, can check that the mail did not move since,
  and can stop a job still running.
- **The client keeps it, as Mailbot does.** Nothing to store, but a reload
  loses it, a page that is late sends a wrong origin, and undoing while the
  job runs lets the rest go on.

How a move and a pass avoid each other on the same mail:

- **A lock per mail, in memory** (chosen). Held for one mail's move, so
  nobody waits long. One server process owns the database.
- **The lock of the account.** A pass can hold it for minutes.
- **Conditional writes only.** They protect the index, not the mailbox: two
  moves sent at the same time end in either place.

## Rules

| Action | Goes to | Skipped when the mail is |
| --- | --- | --- |
| Archive | archive | in the archive, the trash or the sent mails |
| Spam | junk | in the junk, the trash or the sent mails |
| Trash | trash | in the trash or the sent mails |
| Move to inbox | inbox | in the inbox or the sent mails |

- As in Mailbot: a mail in the trash only leaves it for the inbox. A locked
  mail moves, since the user asked for it by hand. All of it applies in
  dry-run (new origin `ActionOrigin::Move`).
- The place of a mail is the one its mailbox gives (`locate`), asked right
  before the move. The index can be days late on a mail moved from a
  webmail: a click on "archive" would do nothing, and Undo would put the
  mail in the wrong place. It costs a call per mail (0.2 s in the trials).
  A mail already there, unknown to the index, counts as moved: the list
  shows it at its place.
- A skipped mail is neither a success nor a failure. It has its own count.
- An unknown id counts as failed, as for read or unread.
- **Sent mails do not move.** No provider move puts a mail back among the
  sent ones, so Undo could not keep its word. Mailbot moves them, and an
  undone trash leaves them in the inbox.
- **Review.** From junk to the inbox: `rescued`, so the sender becomes known.
  To junk: `confirmed`. Leaving the junk any other way clears `confirmed`:
  Mailbot keeps it, and its purge could later take the mail at once.
- The tag, the priority, the lock and the read state do not change.
- Audited with the device, one entry per mail moved (`moved`, or `rescued`).

### Against Claude's pending action

A mail can wait up to a day for a move that failed (#182).

- Asking for a move drops the planned one before the mailbox is called
  (`action` becomes `none`), even when the mail is skipped because it is
  already there, or when the user's move then fails: "leave it here" is a
  choice too. The row stays pending when its tag is still to be written.
- The pass takes the same lock of the mail around its own move, and reads
  the row again once it has it.
- `mails.moved_at` is written before the mailbox is called, then again after
  (not `touched_at`, which also tells the label check that a tag was written). A
  listing started before either one cannot undo the move, nor say that the
  mail is gone because its id changed.

### Failures

Same rules as read or unread: the accounts side by side, the mails of one
account in turn; once a mailbox must be reconnected, asks to wait, or was out
of reach three times in a row, its remaining mails fail without a call. A
move whose answer was lost is looked up at once. A mail moved under another
id is found by its key. **No later try**: the user has been told, and may
have changed their mind by then.

A pass can list a mail under its new id (Outlook, IMAP) just before the move
is stored. While a mail is being moved, one with the same `Message-ID` is not
taken for a new mail.

## Undo

- It takes back a whole job, once. There is no undo of an undo.
- A mail not moved yet is left alone: the job stops there.
- A mail moved goes back to its place, folder or label included, even from
  the trash. Its former review comes back with its date. **Undoing "spam"
  does not make the sender known**, as it does in Mailbot.
- A mail that moved since is skipped. The mailbox is asked where the mail is
  (`locate`), not the index, which may be late. An archived Gmail mail reads
  as being in one of its other labels, or as sent when the user wrote it to
  themselves: that is no move. On Outlook and IMAP it is one.
- Not covered: a server stopped in the middle. The mail being moved at that
  instant cannot be undone, and an undo cut short is not started again. These
  mails can still be moved by hand.
- An undo that fails for some mails says how many. Mailbot always says that
  the action was undone.
- A folder deleted meanwhile is created again, as in Mailbot. The mailbox is
  opened anew for each undo, so the list of the folders of Outlook is read
  after the action, not taken from an earlier pass. A folder deleted during
  the few seconds of the undo itself can still receive a mail (#181 stays
  open for the rules, #44).
- The origins are kept as long as the job (30 days). The screens offer Undo
  for 8 seconds, as the style asks.
- After a restart, a job interrupted is not resumed, and what it moved can
  still be undone.

## Archive all from a sender

The mails of one exact address, case ignored, in the inbox of every account,
read or not, whatever their age. Not the locked ones, as in Mailbot, nor the
ones missing from their mailbox.

It asks first, with the number: "Archive the 214 mails from `news@example.com`
that are in the inbox?". The row of the Statistics page shows another number
(30 days, archived mails included). Mailbot asks nothing. Undo is offered
afterwards all the same. With no mail to archive, it says so.

## API

| Route | Body | Answer |
| --- | --- | --- |
| `POST /api/v1/mails/move` | `{ids, to}`, 1 to 1,000 ids, `to`: `archive`, `inbox`, `junk`, `trash` | 202 `{job_id}` |
| `GET /api/v1/mails/archive-sender?sender=` | | `{count}` |
| `POST /api/v1/mails/archive-sender` | `{sender}` | 202 `{job_id}` |
| `POST /api/v1/mails/moves/{job_id}/undo` | | 202 `{job_id}` of the undo |

- One route for one mail or many: Undo needs a job in both cases.
- Undo answers `not_found` for an unknown job or one of another kind, and
  `move_already_undone` (409) the second time.
- Job kinds: `mails_move`, `mails_move_undo`. `done`, `failed` and `total` as
  for the other jobs, and the counters `moved` and `skipped`.
- No new event: `mails_changed` and `job` already say it.

## Storage

Table `mail_moves`, one row per mail of a job: the job, the mail, where it
was (location, folder), its former review and date, the target, and a state:
`waiting`, `moving`, `moved`, `skipped`, `failed`, `undone`, `dropped`. All
the rows are written when the job is created. A row goes with its mail or its job.

## The screens

### Places

- **Row, on a computer:** archive, then read or unread, on hover and focus.
- **Reader:** archive, read or unread, trash, then a "…" menu.
- **Selection:** the same, on the selected mails.
- **"…" menu:** "Move to inbox" ("Not spam" for a mail in the junk) and
  "Spam".
- An action that does not apply is disabled, never removed. In a selection,
  when it applies to none of the mails.
- **Top senders** of the Statistics page: "Archive all" on each row, the row
  itself still opening the list. Mailbot shows it only for the senders whose
  mails are mostly newsletters; here it is always there.

### Keys

`e` archive, `#` or `Delete` trash, `!` spam, `i` move to inbox, `z` undo the
last action. On the selected mails, otherwise on the current one, from the
list and from the open mail. They are added to the `?` list. Disabled
actions do nothing.

### After an action

- The mails leave the list at once when its filters no longer show them;
  otherwise the row says its new place. The selection ends.
- If the open mail leaves the list, the next one opens on a computer, the
  previous one at the end of the list. On a phone, the list comes back.
- A message says what was done, with Undo for 8 seconds, from the moment the
  action is asked: "3 mails archived". Failures are added when the job ends:
  "2 could not be moved", and those mails come back in the list.
- Undo says "Action undone", or how many mails could not be put back.
- A selection of more than 1,000 mails goes in several jobs, undone together.
- Leaving the screen does not stop a job.

## Tests

- **Domain, application:** the table of the rules, one case per cell; each
  origin back to its place; review after each path; a pending action dropped
  on success, skip and failure, its tag still written; a pass and a move on
  the same mail, in both orders; a listing started before the move; undo of
  a running job, of a mail moved since in the index and in the mailbox, with
  a failure, twice; a lost answer.
- **Adapters:** the trash back to a folder or a label, on the three
  providers; a folder deleted, then created again.
- **HTTP:** limits, unknown target, unknown job, already undone, contract.
- **Client:** each place and key, what is disabled, the next mail that opens,
  a failure that brings mails back, undo before the end of the job.
- **End to end**, three browsers: archive and undo on a phone and a computer;
  "archive all" from the Statistics page.
- **Real accounts** (Gmail and Outlook test mailboxes, invented mails only):
  each action and its undo, from the inbox, a folder, the junk and the trash.
