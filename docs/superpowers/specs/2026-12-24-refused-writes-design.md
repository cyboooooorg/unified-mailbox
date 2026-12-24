# Writes a server always refuses

Issue: #191.

## Problem

An adapter answers `Unavailable` when the provider may accept later. IMAP does
so for a plain `NO`, which Proton Mail Bridge answers when Proton is out of
reach. When a server always refuses one write that way:

- the label check of a resync ends at that mail, resumes there at the next
  pass, and never checks the mails after it: the resync never ends;
- the lock mirror ends its pass at that mail, before the locks after it and
  the steps that follow.

A pending move already has a limit (`action_retry_delay`, #182).

## Approaches

1. **Count the passes blocked on one mail** (chosen by the owner). After five,
   the mail counts as failed and the walk goes on. A long outage can skip a few
   mails; the next resync takes them back. Needs a migration.
2. Try the mails after it, and conclude from one that passes. Nothing to store,
   but the last mail, or a whole folder that refuses, still blocks.

## Rules

`BLOCKED_PASSES` (`domain`) is 5. Only an `Unavailable` without `retry_at`
counts: with one, the provider says when to come back, and a `Reconnect` waits
for the user. Both end the pass as before.

### Label check

- The run stores the mail its last blocked pass stopped at, and how many
  passes in a row stopped there (`BlockedMail`). Another mail starts again
  from 1. A new run starts without one.
- Before the limit, the pass ends as today: nothing is counted, and the next
  pass resumes before the mail.
- A group write names no mail, so its first one stands for it. When the next
  pass is refused there too, the group is written one mail at a time, and the
  refused mail is counted itself: a mail refused once is never left in the
  place of another.
- At the limit, the mail counts `label_failed`, is marked like any failed write
  (not written again during the run) and the walk goes on. The next one refused
  is blocked for the first time and ends the pass: when the provider is down,
  one mail is left out every five passes, not all of them.
- A mail to classify that the provider will not give counts the same way: its
  fetch blocks the check just as well.
- A provider out of reach usually fails the tag listing first, which ends the
  pass before any write and counts nothing.

### Lock mirror

- Each mail stores the passes that refused it (`lock_tries`), whether the push
  of its lock or, for a lock removed in the mailbox, the lookup that comes
  first. The mirror has no run of its own to store them. A lock mirrored sets
  the count to 0.
- Before the limit, the pass ends as today. From the limit on, a refusal is
  logged (`lock_refused`), shows as `locks_failed`, and the mirror goes on with
  the next mail.
- The mail is still tried at every pass: a lock is the user's own request, and
  nothing else would send it.

## Limits

- Many refused mails are slow to clear, since each one takes five passes. At
  one pass a minute, a hundred of them hold the check for about eight hours.
- A mail in a folder that takes no keywords is written, without effect, at each
  pass: while another mail blocks the check, it counts `labeled` each time.
- Lookups left out still use the 50 lookups of a pass: fifty of them hold back
  the unlocks of the mails after them.
- A tag or lock listing that is always refused still ends every pass: nothing
  can be compared without it.

## Storage

Migration 0024: `resync.label_blocked_mail` and `resync.label_blocked_passes`,
`mails.lock_tries`.

The API does not change.
