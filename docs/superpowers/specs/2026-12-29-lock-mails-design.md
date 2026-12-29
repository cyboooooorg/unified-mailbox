# Locking mails

Issue: #41. Builds on the [lock mirror](2026-12-09-lock-mirror-design.md)
and on [moving mails](2026-12-29-move-mails-design.md).

## Intent

Say "do not move this mail for me", from the app, for one mail or many. The
server already reads the locks set in a webmail, and respects them. What is
missing is setting one from the app.

Goals:

- A lock protects the mail as soon as it is asked for, even when the mailbox
  cannot be reached.
- What the user chose is never overwritten by a pass that read the mailbox
  earlier.
- The user knows when the lock is not in the mailbox, and whether it will be.

Not here: a rule that locks (Mailbot has none); and the archiving of muted
threads (#42), the rules (#44) and the purge of spam (#48), which will read the
lock when they are written.

Two pull requests: the server, then the screens.

## What a lock does

| Action | On a locked mail |
| --- | --- |
| Claude's move (junk, archive, back from junk), its later tries | held back |
| "Archive all" from a sender | leaves it |
| Claude's sorting, its tag and its label in the mailbox | still done |
| Read or unread | still done |
| A move by hand, one mail or a selection | still done |

As in Mailbot. A lock is about one mail, not its conversation. Any mail can be
locked, wherever it is, except one missing from its mailbox.

## Approaches

What comes first:

- **The index, then the mailbox** (chosen). The lock protects at once, and
  the mirror, which already compares both sides at each pass, sends what
  could not be sent. As in Mailbot.
- **The mailbox, then the index**, as for read or unread. A mailbox out of
  reach would refuse the lock, when the server alone can keep its word.

How a user's lock and a pass avoid each other:

- **The lock per mail in memory, and the time of the choice** (chosen). The
  first keeps two writes to the mailbox apart. The second tells the mirror
  that its listing is older than the choice.
- **The lock of the account.** A pass can hold it for minutes.

## Rules

### Locking

1. All the mails asked for are written in the index together, in one
   transaction: `locked`, and `lock_changed_at`. A mail already in that state
   does not change. `locked_remote` takes the opposite value, so that the
   change is always sent: the mailbox may have taken an earlier request whose
   answer was lost. One audit entry per change, `locked` or `unlocked`, with
   the device.
2. Then the mailbox, mail by mail, as for the moves: the accounts side by
   side; once a mailbox must be reconnected, asks to wait, or was out of
   reach three times in a row, it is not called for its remaining mails.
3. For each mail, under its lock in memory, the row is read again and its
   **current** value is sent when `locked` and `locked_remote` differ. Two
   opposite requests that cross end on the last one. `locked_remote` and
   `lock_changed_at` are then written.

A mail the mailbox knows under another id is found by its key. One it cannot
find keeps its lock and waits: the reconciliation says whether it is gone.

All of it applies in dry-run (`ActionOrigin::LockPush`).

### The mirror

Four changes:

- **An older listing says nothing.** A row whose `lock_changed_at` is not
  before the start of the listing is left to the next pass. Today the mirror
  can take the former value back from the mailbox, as if the webmail had
  changed it. The same goes for a mail moved from here since: its new id is
  not in the listing, which would read as unlocked.
- **Under the lock of the mail.** Before it writes to the mailbox or to the
  index, the mirror takes the lock of the mail and reads the row again. A row
  that changed is left to the next pass.
- **It sends in dry-run too.** Only the user can make `locked` differ from
  `locked_remote`, so the origin becomes `LockPush`, and `LockMirror` goes.
  This changes the decision of #112. Mailbot sends the lock at once in
  dry-run, but its daily check does not try again.
- **It tries again wherever the mail is.** Rows of the trash are read when
  the two columns differ. A listing that was cut no longer holds back what is
  to be sent: `lock_step(None, ours, last)` gives `PushToBox` when they differ.

### Before Claude moves a mail

`ProcessMail` and `ResumePendingAction` read `mails.locked` once they hold the
lock of the mail. Either lock is enough, that of the index or that of the
mailbox. The move is then given up as today (`pending_locked`), and the tag is
still written. Unlocking the mail later does not bring that move back, except
when the tag could not be written: the next try decides again, with the lock
as it is then.

"Archive all" reads the lock again when the turn of each mail comes: one
locked while the job runs stays, and counts in `skipped`.

### A folder that takes no keyword

On IMAP, a folder can refuse keywords in a mailbox that takes them elsewhere.
`set_locked` answers as if the lock were written; from the code, the next
listing then unlocks the mail in the index. A test shows it first.

`MailProvider::set_locked` now returns `LockWritten::Yes` or
`LockWritten::Unsupported`. In the second case `locked_remote` does not
change: the lock stays in the index, and each pass tries again, which puts it
in the mailbox if the mail has moved to a folder that takes it.

Known limit: a mail locked in a folder that takes keywords, then moved from
another client to one that does not, still reads as unlocked by the webmail.
Nothing in the mailbox tells the two apart. #243 follows it.

## API

| Route | Body | Answer |
| --- | --- | --- |
| `PUT /api/v1/mails/{id}/lock` | `{locked}` | 200 `{mailbox}` |
| `POST /api/v1/mails/lock` | `{ids, locked}`, 1 to 1,000 ids | 202 `{job_id}` |

- `mailbox`: `written`, `waiting` (the server will try again) or
  `unsupported`. A mailbox that fails is not an error: the lock holds.
- `not_found` for an unknown mail, or one missing from its mailbox.
- Job kind `mails_lock`. `failed`: the mails not found. Counters `waiting`
  and `unsupported`.
- No undo route. The former state is the opposite of the new one, and the
  screens send only the mails they change.
- No new event: `mails_changed` and `job` say it. A change of `locked` wakes
  them, as it does for the mirror.

## Storage

`mails.lock_changed_at`, a date, empty for the existing rows: no choice was
made from the app before.

## The screens

### Places

- **Row, on a computer:** a third button after archive and read or unread. The
  three lie over the end of the row, on hover or once Tab reaches one of them:
  hidden, they take no width from the text.
- **"…" menu** of the open mail and of the selection: "Lock" or "Unlock", on
  a computer as on a phone. The bar of a phone has no room left, and one
  place is easier to remember than two.
- **Key:** `v`, on the selected mails, otherwise on the current one, from the
  list and from the open mail. Added to the `?` list.
- For a selection: "Lock" as long as one mail is not locked, otherwise
  "Unlock". Mails already in that state are left out.
- Disabled when every mail is missing from its mailbox.
- As for the moves, the menu and the buttons of the open mail act on that
  mail alone, whatever is selected.

### After the action

- The padlock changes at once in the row and the open mail. The selection
  ends.
- Under the filter "Locked", an unlocked mail leaves the list, except the open
  one, which stays until it is closed.
- A message, with Undo for 8 seconds (`z`): "Mail locked. Automatic sorting
  will not move it." or "Mail unlocked. Automatic sorting can move it."; with
  the number for several.
- When the mailbox did not take it, once this is known, still with Undo:
  - `waiting`: "Not in your mailbox yet: the server will try again."
  - `unsupported`: "Your mailbox cannot store it: it stays in the app."; after
    an unlock, "Your mailbox cannot remove its lock: only the app is unlocked."
- A request the server refused puts the padlock back, and says so.
- Undo changes back only the mails the action changed. Mailbot unlocks them
  all, the ones locked before included.

The text of the open mail becomes "No automatic action moves this mail.": it
says today that none touches it, and tags are still written.

## Tests

- **Domain:** `lock_step`, the new line for a cut listing; `LockPush` in
  dry-run.
- **Application:** lock and unlock; nothing written nor audited when the
  state is the same; protected at once with a mailbox out of reach, then sent
  by the next pass, in dry-run and in the trash too; two opposite requests
  that cross; a choice made after the listing, then between the reading of
  the rows and the write; a mail found under another id; a mailbox that fails
  three times.
- **Claude's moves:** a lock set after the mail was stored and before its
  move; before a later try, the mailbox not holding the lock; the tag still
  written in both.
- **Adapters:** a folder without keywords, first to show the fault; Gmail and
  Outlook unchanged.
- **HTTP:** the three answers, limits, unknown and missing mail, contract.
- **Client:** each place and the key; a mixed selection; what Undo changes
  back; the filter; each message; a refusal.
- **End to end**, three browsers: lock and undo on a phone and a computer.
- **Real accounts** (Gmail and Outlook test mailboxes, invented mails only):
  lock, unlock and undo, checked in the mailbox; a lock set in the webmail
  still taken; "archive all" leaving a locked mail. No real IMAP (#188).

## Documentation

README: the routes, the lock mirror (dry-run, trash, folders without
keywords). Client README: the key, the menu, the row.
