# Muting conversations

Issue: #42. Builds on [moving mails](2026-12-29-move-mails-design.md), on
[locking mails](2026-12-29-lock-mails-design.md) and on the
[dry-run mode](2026-12-08-dry-run-design.md).

## Intent

Say "I no longer want to follow this conversation": what it left in the inbox
is archived, and what comes next goes straight to the archive, without Claude.

Goals:

- One action, from the open mail or the list, and one to take it back.
- No later mail of the conversation slips through: not the one that arrives
  while the user mutes, nor the one the mailbox refused to archive at first.
- A locked mail stays where it is.

Not here: snoozing (#246); the conversation view (#39); the search operator
(#38); muting a selection, or from a button of the row, which Mailbot does not
have either; muting a sender.

Two pull requests: the server, then the screens.

## Approaches

How the next mails reach the archive:

- **At their arrival, before Claude** (chosen). No call is paid, and the mail
  is archived once: put back in the inbox by hand, it stays there. As in
  Mailbot.
- **A sweep of the inbox at each pass.** Simpler, but Claude would have
  handled the mail first, and a mail put back by hand would leave again.
- **The mute of the mailbox itself.** Nothing common to Gmail, Outlook and
  IMAP.

How an archiving that failed at arrival is tried again:

- **The pending action, with its origin stored** (chosen). The retries, their
  delays and their crash recovery exist. Only the origin is missing: today
  every pending action counts as Claude's, which dry-run holds back.
- **A move job.** It is not tried again, and belongs to a user's request.

## What a muted conversation does

A conversation is an account and the thread id of its provider.

| Mail of the conversation | What happens |
| --- | --- |
| In the inbox when it is muted | archived |
| New, in the inbox | archived without Claude, not marked read |
| Locked | stays; a new one is sorted by Claude as usual |
| New, in the junk | handled as usual; if Claude's decision takes it out, it goes to the archive, not to the inbox |
| Sent by the user, in a folder, the archive or the trash | nothing |
| Put back in the inbox by hand, here or in a webmail | stays there |
| Old, found in the inbox by the indexing of the history | stays there |

All of it applies in dry-run (`ActionOrigin::Mute`), except the way out of the
junk, which stays Claude's decision. Replying does not end the mute.

## Rules

### Muting

1. The conversation is written in `muted_threads`, with one audit entry,
   `muted`, on the mail it was asked from. Nothing is written when it was
   muted already.
2. Then the mails of the conversation that are in the inbox, in their mailbox,
   not locked and not sent by the user are read, and archived by a `mails_move`
   job, the one of "Archive all": the lock is read again when the turn of each
   mail comes, a pending action is dropped, and Undo exists.

This order matters: a mail stored before step 1 is seen by step 2; one stored
after finds the conversation muted.

A mail the mailbox refuses stays in the inbox and counts in `failed`, as for
any move by hand. The conversation stays muted.

Muting again a muted conversation archives what is in the inbox. A request that
failed between the two steps can so be sent again.

### Unmuting

The conversation leaves `muted_threads`, with one audit entry, `unmuted`. No
mail moves: only Undo, right after muting, brings mails back.

### A new mail

`ProcessMail`, once the mail is read, asks whether its conversation is muted.
`muted_thread_move` then decides. When it archives:

- neither a tag of the mailbox nor Claude is looked at;
- the mail is stored with `ai_outcome = not_asked`, the action `archive`,
  `pending`, and the origin `mute`; then the move is applied under the lock of
  the mail, as today;
- `mails.locked` is read again under that lock: a mail locked meanwhile stays,
  and its action ends `failed`, as for Claude's (`pending_locked`);
- the audit entry is `moved`, by the system task `mute`.

**Muted while Claude reads the mail.** The insert checks `muted_threads` in
its own transaction. When the caller believed the conversation was not muted
and it is, nothing is written and the insert says so. The
caller, `ProcessMail` only, decides again: the mail keeps Claude's answer, and
is archived. Its tag is written in the mailbox too, unless dry-run.

**Out of the junk.** When Claude's decision is to move a junk mail to the
inbox and its conversation is muted, the target becomes the archive. This is
read at the decision, and again at each later try. The mail keeps the verdict
`rescued` it would have in the inbox, so it can still be shown formatted. A
mail already out of the junk, but not recorded so when the user mutes, goes on
to the archive at the next try, unless it is locked.

### Later tries

`ResumePendingAction` asks the mode with the stored origin. For the origin
`mute`:

- the action is given up when the conversation is no longer muted, when the
  mail is locked, here or in its mailbox, or when it left the inbox. The mail
  stays, without a tag;
- a mail without a tag is not a reason to give up, as it is for Claude's
  moves;
- a mail the user moved meanwhile keeps its place: the move by hand already
  drops the planned one.

### The label check

A full resync classifies the inbox mails that have no tag. It leaves out those
of a muted conversation: neither asked, nor counted as unclassified. The check
is made on the row read again just before the call. This includes the locked
and junk mails whose sorting by Claude failed. Once the conversation is unmuted,
the next full resync can classify them.

## Differences with Mailbot

| Case | Mailbot | Here |
| --- | --- | --- |
| Locked mail, when muting | archived | stays |
| Archiving that failed at arrival | never tried again | tried again |
| Mail arriving while the user mutes | can stay in the inbox | archived |
| Full resync | can send the mail to Claude | does not |
| Trusted sender's mail taken out of the junk | to the inbox | to the archive |
| Undo after muting | none | unmutes, mails back |

## Known limits

- **IMAP has no thread id.** The conversation comes from the headers
  `References` and `In-Reply-To`. A reply sent without them is a new
  conversation.
- **While Claude is paused, no new mail is read** (existing behavior of the
  sync): those of a muted conversation wait in the inbox like the others, and
  are archived when the pass resumes.
- A mail without a thread id cannot be muted.
- A mail that Claude's decision is moving from the junk to the inbox at the very
  moment the user mutes stays in the inbox: muting again archives it.

## API

| Route | Body | Answer |
| --- | --- | --- |
| `PUT /api/v1/mails/{id}/mute` | `{muted}` | 200 `{job_id, archiving}` |

- `archiving`: the ids of the mails the job archives. `job_id` is `null`, and
  `archiving` empty, when there is nothing to archive, and always when
  unmuting.
- 404 `not_found`: unknown mail, or account being removed. A mail missing from
  its mailbox can be muted: its conversation goes on.
- 409 `no_conversation`: the mail has no thread id.
- Undo is two calls: `{muted: false}`, then the existing
  `POST /api/v1/mails/moves/{job_id}/undo`.
- `muted`, a boolean, in the mails of the list and in the open mail.
- `muted=true`, a filter of `GET /mails`, `/mails/counts` and
  `/mails/senders`. As the others, it leaves out the trash, the junk and the
  sent mails unless their place is asked for.
- No new event: `mails_changed` says that a conversation was muted or unmuted.

## Storage

- `muted_threads` exists (migration 0001), and goes with its account. A row
  outlives the mails of its conversation, so that a late reply is still
  archived.
- `mails.action_origin`, `claude_decision` or `mute`, empty when there is no
  action. The existing rows that have an action take `claude_decision`.
- The audit table takes the actions `muted` and `unmuted`: its list of codes is
  a `CHECK`, so the table is rebuilt, as in 0016.
- The filter reads `muted_threads` joined to the index `mails_thread`.

## The screens

### Places

- **"…" menu of the open mail**, on a computer as on a phone: "Mute the
  conversation" or "Unmute the conversation". The menu of a selection does not
  have it.
- **Key:** `m`, on the open mail, otherwise on the current mail of the list.
  With a selection it does nothing. Added to the `?` list.
- **Row:** an icon (a crossed-out bell) next to the padlock, with its text for
  screen readers. It takes the place of "Not sorted", which would read as a
  fault.
- **Open mail:** a line "Conversation", "Muted: its next mails go straight to
  the archive, without Claude."
- **Filters panel:** a state "Muted", with its chip. It is also the way to
  find a muted conversation again.

No confirmation: Undo takes it back.

### After the action

- The icon and the menu of the mail change at once. The archived ones
  follow when the server has answered, the others of the conversation at the
  next refresh: the server does not name them.
- The mails in `archiving` move on screen as for "Archive": they leave the
  inbox, and the next mail opens on a computer.
- A message once the server has answered, with Undo for 8 seconds (`z`):
  "Conversation muted. 3 mails archived.", with one mail "1 mail archived.",
  with none "Conversation muted. Its next mails will be archived." When another
  action was done before the answer, its Undo stays first.
- When the job ends with failures: "2 mails could not be archived. The
  conversation is still muted.", still with Undo.
- After unmuting: "Conversation unmuted. Its next mails will be sorted as
  usual." without Undo: muting again would archive mails the user had put back
  in the inbox.
- Refused: the icon goes back, and "The conversation could not be muted." or
  "… unmuted."; for `no_conversation`, "This mail belongs to no known
  conversation."
- Undo unmutes first, then puts the mails back. If one of the two fails, the
  message says which.
- Under the filter "Muted", the mails of an unmuted conversation leave the
  list, except the open one, which stays until it is closed.

## Tests

- **Domain:** `muted_thread_move` exists; `Mute` in dry-run exists.
- **Application, muting:** the inbox mails archived; the locked, sent, gone
  and moved ones left; one locked while the job runs; one audit entry, none the
  second time; another conversation, and the same thread id in another account,
  untouched; muting again; unmuting moves nothing; Undo; no thread id; an
  account being removed; a mailbox out of reach leaves the conversation muted.
- **Application, arrival:** archived without a call to Claude, in dry-run too,
  still unread; a tag of the mailbox ignored; locked in the webmail, sorted as
  usual; locked between the insert and the move; muted while Claude answers,
  with the tag written, then not in dry-run; from the junk, to the archive; an
  old mail found by the history stays.
- **Application, later tries:** tried again after a failure, in dry-run too;
  given up once unmuted, locked on either side, or moved; Claude's pending
  moves unchanged; a rescue pending when the conversation is muted goes to the
  archive.
- **Label check:** not asked, not counted; asked again once unmuted; muted
  between the reading of the page and the call.
- **SQLite:** the insert that finds the conversation muted writes nothing; the
  migration on rows with and without an action; the filter, its counts and its
  query plan; the columns of a page.
- **HTTP:** the answers, 404 and 409, the filter, the contract.
- **Client:** the menu, the key, with a selection too; the row and the open
  mail; each message; a refusal; what Undo calls, in order; the filter.
- **End to end**, three browsers: mute and undo on a phone and a computer.
- **Real accounts** (Gmail and Outlook test mailboxes, invented mails only,
  on copies of the data): mute, undo, a new mail in a muted conversation, a
  locked one left in place, one put back in the inbox from the webmail,
  dry-run, checked in the mailbox. No real IMAP (#188).

## Documentation

README: the route, the filter, muted conversations in the sync and in dry-run.
SQLite README: the origin of an action, the insert. Client README: the key,
the menu, the filter.
