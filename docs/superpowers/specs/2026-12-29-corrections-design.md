# Correcting a mail by hand

Issue: #43, first part. Builds on [moving mails](2026-12-29-move-mails-design.md),
[muting conversations](2026-12-29-mute-conversations-design.md) and
[trusted and known senders](2026-11-30-senders-design.md).

## Intent

Say "Claude got this one wrong", and have it stay said: the tag, the phishing
flag, and the verdict on a mail of the junk.

Goals:

- A correction is never undone by the server: not by a move Claude had
  planned, not by a tag it was about to write.
- A sender whose mail was corrected away from spam is no longer sent to the
  junk.
- What Claude had said stays visible.
- Every correction can be taken back at once.

Already done by #40: taking a mail out of the junk ("Not spam", `rescued`),
which makes its sender known.

Not here: leaving a mail out of the statistics, the second part of #43, with
its own spec; the rule proposed after a correction (#44, which has the rules);
"Always accept" (#92); the purge of confirmed spam (#48); correcting the tag of
a selection, which Mailbot does not have either.

Two pull requests: the server, then the screens.

## Approaches

What comes first, for a tag:

- **The mailbox, then the index** (chosen), as for read or unread, and as in
  Mailbot. A tag refused by the mailbox changes nothing, and the user knows.
- **The index, then the mailbox**, as for a lock. A lock protects even when
  only the server knows it. A tag has no such use, and nothing sends it again
  later without a full resync.

What a correction does to the move Claude had planned:

- **Drops it** (chosen), as a move by hand does. The user looked at the mail
  where it is and corrected it there.
- **Decides again from the corrected tag.** The mail would move although the
  user only asked for a tag.

## Rules

### The tag

1. Under the lock of the mail, the row is read again, then the tag is written
   in the mailbox, then in the index. A mail the mailbox knows under another
   id is found by its key.
2. **The mail does not move.** Choosing "Spam" does not send it to the junk,
   and choosing another tag does not take it out. As in Mailbot.
3. Any tag other than "Spam" clears the phishing flag. "Spam" leaves it.
4. Priority, summary, reason, lock and read state do not change.
5. It applies in dry-run (`ActionOrigin::CategoryChange`), to a locked mail,
   and wherever the mail is, the trash included.
6. The tag must be one of the user's: `unknown` and a deleted tag are refused.
   A tag deleted while the mailbox answers is not stored either.
7. A mail sent by the user is refused: it is never sorted.
8. The mailbox is written even when the index already has that tag, since the
   mailbox may differ. Nothing is audited then.

The index keeps the tag the mail had before its first correction. Correcting
again keeps that first one; choosing it again ends the correction. The mail may
have had no tag, or `unknown`: that is remembered too.

### Phishing

Only the index holds the flag, so the mailbox is not called and the mail does
not move. It can be cleared or set, on any mail not sent by the user. The tag
does not change. A mail flagged this way is shown as text only, like the
others.

Clearing the flag does not make the sender known by itself, as in Mailbot.

What decides whether a mail is shown as HTML (`may_show_formatted`) does not
change: a mail first seen in the junk stays text only until it is rescued,
whatever its tag.

### Confirming spam

For the mails that are in the junk: the verdict becomes `confirmed`, with its
date, and the mail stays there. #48 will send the confirmed ones to the trash.
The tag and the phishing flag do not change.

- One request takes up to 1,000 mails. The mailbox is not called, so there is
  no job: the answer names the mails that changed.
- Left alone: a mail outside the junk, already confirmed, sent by the user, or
  missing from its mailbox. The date of a mail already confirmed does not
  change.
- The opposite request removes the verdict `confirmed`, and nothing else. A
  mail rescued once, put back in the junk from a webmail, then confirmed by
  mistake does not find its `rescued` again: a known limit.

### The action Claude had planned

A mail can wait up to a day for a move that failed (#182). In the same
transaction as the correction:

| Correction | Claude's planned move | Its tag, still to write | A mute's archiving |
| --- | --- | --- | --- |
| Tag | dropped | done: the new tag is in the mailbox | kept |
| Phishing, set or cleared | dropped | kept | kept |
| Spam confirmed, or no longer | dropped | kept | kept |

- The user asked for the mute, and no correction says otherwise.
- Undo does not bring the dropped move back, as for a move by hand.
- When the mailbox refuses the tag, nothing changes, the planned move
  included.
- When its answer is lost, the mailbox may have the new tag and the index the
  former one. The next try sees a tag that is not its own and gives the move
  up, as it does today (`pending_relabelled`).
- A pass that is applying the planned action holds the lock of the mail. The
  correction waits for it, then applies to the result. For a confirmation, only
  the mails with a pending action are waited for.

### The tags Claude is about to write

Two places write a tag read before the correction:

- **`ProcessMail`**, between storing the mail and applying its action. It
  reads the row again under the lock, but still writes the tag of Claude's
  answer. It now writes the one of the row.
- **The label check**, which reads the rows, then writes up to 1,000 tags in
  one call. Once the call ends, well or not, each row is read again under the
  lock of its mail: when its tag changed meanwhile, the new one is written
  again. A tag written for one mail alone is read and written under that lock.
  Holding all the locks during the grouped call would be simpler, but a
  correction, or a move, could then wait for minutes. A tag correction also
  writes `touched_at`: a listing asked for before it cannot replace the tag,
  nor bring back one that was taken off.

Nothing else writes over a correction: reconciliation does not read tags, and
the label check never replaces a stored tag by that of the mailbox.

### Known senders

`IS_KNOWN` counts a sender when one of their mails was corrected away from
spam: its first tag was "Spam", its tag no longer is, it is not flagged as
phishing, and its verdict is not `confirmed`. As for a rescue:

- the corrected mail itself need not have passed DMARC;
- **the protection only covers mails that pass DMARC**: `decide` checks it on
  each new mail, and `PROTECT_KNOWN_SENDERS` still turns it off.

The mail being judged is left out, as in the two other conditions on mails.

A mail deleted from its mailbox leaves the index with its correction, and stops
counting. A rescue has the same limit.

### Deleting a tag

Its mails take another tag, or none, as today. The correction stays, with the
first tag as it was. When the new tag is that first one, the correction ends.
A first tag deleted since is shown as "a deleted tag".

A mail left without a tag this way can be sorted again by a full resync, by
Claude or from the mailbox. It is then no longer corrected, as in Mailbot.
Claude's answer never clears a phishing flag that is set, since the user may
have set it; it can flag again a mail whose flag the user cleared.

## Differences with Mailbot

| Case | Mailbot | Here |
| --- | --- | --- |
| Tag in dry-run | index only | mailbox too (decided in #23) |
| Mail in the trash | index only | mailbox too |
| Mail that had no tag | first correction forgotten, the second takes it for Claude's | remembered |
| Empty tag | accepted | refused |
| Taking back a tag | does not restore the phishing flag | restores it |
| Mail sent by the user | corrected | refused |
| Confirming spam | any mail, all counted as done | junk only, the changed ones named |
| Confirming by mistake | no way back but a move | Undo |
| Corrected, then confirmed as spam | sender still known | no longer |

## API

| Route | Body | Answer |
| --- | --- | --- |
| `PUT /api/v1/mails/{id}/tag` | `{tag, is_phishing?}` | 200 `{before: {tag, is_phishing}}` |
| `PUT /api/v1/mails/{id}/phishing` | `{phishing}` | 204 |
| `POST /api/v1/mails/confirm-spam` | `{ids, confirmed}`, 1 to 1,000 ids | 200 `{changed: [id]}` |

- `before` is what Undo sends back to the same route. `is_phishing` is for it:
  given, it is stored as such; left out, rule 3 applies.
- `tag: null` puts back "no tag". A mail that had none before its correction
  finds again exactly what it had, `unknown` included. A mail that had one,
  whose corrected tag was deleted since, is left without a tag, still
  corrected. On a mail that has a tag and was never corrected: 422. Known
  limit: such a mail without a tag, given its very first tag again, is no
  longer corrected, so Undo answers 422.
- 404 `not_found`: unknown mail, one missing from its mailbox, or one of an
  account being removed. The third route leaves such ids out.
- 409 `mail_sent`, new: the mail was sent by the user.
- 422 `unknown_tag`, new: no such tag, `unknown`, or `null` where it is not
  accepted.
- 503 `provider_unavailable`: the mailbox did not take the tag.
- Both mail answers (list and open mail) gain `spam_confirmed`, a boolean,
  true only while the mail is in the junk: a webmail can take a confirmed mail
  out without the verdict changing. The open mail gains `corrected`, `null` or
  `{from, by_claude}`: the first tag (`null` for none), and whether Claude had
  chosen it rather than the mailbox.
- No new event: `mails_changed` says it.

`sorted` becomes true for a mail that had no answer from Claude and is given a
tag; it leaves the filter "Not sorted" of its own accord.

## Storage

One migration:

- `mails.corrected_at`, a date, empty when the mail is not corrected;
- `mails.corrected_from`, the first tag, `unknown`, or empty when it had none.
  Never set without `corrected_at`;
- the audit table takes the actions `corrected`, `phishing_flagged`,
  `phishing_cleared`, `spam_confirmed` and `spam_unconfirmed`. Its list of
  codes is a `CHECK`, so the table is rebuilt, as in 0032.

One audit entry per mail changed, with the device: the tag before and after,
and the phishing flag in the same entry when the tag cleared it. Nothing is
audited when nothing changed.

## The screens

### Places

- **"Filed under"**, in the open mail: the tag becomes a button that opens the
  list of tags, the current one ticked. Under 600 px, a sheet. A mail without a
  tag has the button too. A sent mail keeps the plain text.
- **Below the tag, once corrected:** "Corrected by you. Claude had said: Spam."
  When the first tag came from the mailbox: "Corrected by you. Before: Spam."
  With no first tag: "Corrected by you. It had no tag."
- **The phishing warning** has a button, "Not phishing".
- **"…" menu of the open mail:** "Change tag", "Report as phishing" or "Not
  phishing", and "Confirm spam", disabled outside the junk and once confirmed.
- **"…" menu of a selection:** "Confirm spam" only, for those of the junk not
  confirmed yet.
- **In the open mail**, once confirmed, a line "Spam": "Confirmed by you."
- **Key:** `l`, "change the tag", on the open mail. Added to the `?` list.

Sizes on a phone: the buttons are 32 px high, with a touch area of 44 px.

### After the action

- The screen changes at once. A message says it, with Undo for 8 seconds
  (`z`):
  - "Tag: Work."; for a mail of the junk given another tag than "Spam", "Tag:
    Work. The mail stays in the junk."; for "Spam" outside the junk, "Tag:
    Spam. The mail was not moved.";
  - "No longer marked as phishing.", with "The mail stays in the junk." when it
    is there; or "Marked as phishing.";
  - "Spam confirmed. It stays in the junk."; with the number for several.
- The reader reads the facts again after a correction: the mail may now be
  shown as HTML, or no longer. Marked as phishing, its HTML goes at once.
- Undo sends back `before`, or the opposite request for the `changed` mails
  only.
- Refused: the screen goes back, and "The tag could not be changed." or its
  equivalent.
- Under a filter the mail no longer matches, or when spam is hidden, it leaves
  the list, except the open one, which stays until it is closed.
- A late answer opens and closes no mail, two quick corrections of a mail end
  on the last one, and the Undo of a later action stays first, as for the mute.

### Facts of the open mail in the list (#248)

The list keeps the open mail on screen when the filters no longer show it, and
its copy is never refreshed. The facts the reader reads are now given to that
copy. It covers the read state, the lock, the mute, the tag, the phishing flag
and the confirmation.

## Tests

- **Domain:** what a correction stores, from no tag, `unknown` and a tag;
  twice; back to the first; the phishing flag by tag, then given; the verdict
  of a confirmation and of its opposite, by place.
- **Application, tag:** written in the mailbox then in the index; in dry-run,
  locked, in the trash; the mail does not move; a mailbox out of reach or that
  refuses changes nothing, the planned action included; a mail found under
  another id; missing; sent; `unknown`, empty and deleted tags, and one deleted
  while the mailbox answers; `null` accepted and refused; the same tag again.
- **Application, planned action:** each line of the table, then the next pass,
  which moves nothing nor writes another tag; a correction between the insert
  and the action of `ProcessMail`, for Claude and for a mute; one asked while a
  try is running; an answer lost by the mailbox.
- **Label check:** a correction while a group is written, before and after its
  own write in the mailbox, the group failing too; one in the mail by mail
  retry; a listing older than the correction.
- **SQLite:** `spam_confirmed` outside the junk; the migration on existing
  rows; `IS_KNOWN`, each condition alone; the mail being judged left out;
  deleting a tag; the columns of a page and its query plan.
- **Decision:** a new spam from a sender corrected once stays in the inbox
  with DMARC, and goes to the junk without it.
- **HTTP:** the answers, each error, the limits, the contract.
- **Client:** each place and the key; each message; a refusal; what Undo
  sends; the filters; leaving the page before the answer; two quick
  corrections; the Undo of a later action; the facts of #248 for the three
  existing switches and the new ones.
- **End to end**, three browsers: correct and undo on a phone and a computer.
- **Real accounts** (Gmail and Outlook test mailboxes, invented mails only, on
  copies of the data, deleted afterwards): a tag and its undo, in the inbox,
  the junk and the trash, checked in the mailbox, dry-run too; a correction on
  a mail whose move is pending; a sender corrected, then a new mail from them.
  No real IMAP (#188).

## Documentation

README: the routes, what a correction does and does not do, known senders.
SQLite README: the two columns. Client README: the key, the menus. The
[style design](2026-12-24-ui-style-design.md): "confirm spam" no longer moves
the mail to the trash, and joins the menu of a selection.
