# Always accepting a sender from a mail

Issue: #92. Builds on [Moving mails, with undo](2026-12-29-move-mails-design.md)
and [Trusted senders](2026-11-30-senders-design.md). Style:
[UI style](2026-12-24-ui-style-design.md), "Actions".

## Intent

A legitimate sender sits in the junk. One action on one of its mails trusts
the sender and brings back its other mails, instead of rescuing them one by
one and typing the pattern by hand.

Goals:

- The user sees who will be trusted, often a whole domain, before it happens.
- A spoofed mail never helps its sender.
- One Undo takes back all of it.

Not here: a screen that lists and removes the trusted senders, choosing the
address instead of its domain, trusting from a selection.

Two pull requests: the server, then the screen.

## Approaches

- **Reuse the move job** (chosen). `GET` tells what would happen, `POST`
  trusts and starts a `mails_move` job. Undo, progress, failures and audit
  are there already.
- **All in the request, as Mailbot does.** One call, but slow with many
  mails, stopped by the first error, and nothing to undo.
- **The client chains the existing calls.** It would repeat the DMARC rule,
  and a lost connection would leave half of the work done.

## Rules

- **The pattern** is `TrustedPattern::for_sender`: the domain, or the address
  on a public webmail domain.
- **Already trusted** (stored, configured, or covered by a trusted parent
  domain) is no error: nothing is added, and the mails still come back.
- **The mail itself** comes back when it is in the junk, even locked or
  confirmed as spam: the user pointed at it. Elsewhere it does not move.
- **The other mails** come back, in every account, when they are in the junk,
  match the pattern, passed DMARC, and were not reviewed. Unlike Mailbot, not
  those flagged as phishing, nor the locked ones, those locked while the job
  runs included.
- **Refused** when the mail did not pass DMARC, has no sender, or is flagged
  as phishing: the From may be spoofed. Mailbot only hides its button on
  phishing. "Not spam" stays possible. Refused too on a mail the user sent.
- A mail its mailbox no longer has in the junk, moved from a webmail since,
  stays there: trusting a sender takes nothing out of the trash. One already
  in the inbox counts as moved, as for any move.
- A failure leaves that mail where it is, and the others go on.
- Applies in dry-run (`ActionOrigin::TrustSender`): the user asked for it.
- The pattern is stored first. If the job cannot start, it is removed again:
  a second try then starts afresh, its undo included.

Later mails need nothing more: `decide` reads the patterns for each mail.

## Undo

`POST /mails/moves/{job_id}/undo` also removes the pattern, when that job
added it, before the mails go back: if that fails, Undo can be asked again. A pattern trusted before stays. One
removed by hand meanwhile is no error. The job remembers the pattern
(`move_jobs.trusted`), so a client needs one call and cannot stop halfway.

## API

| Route | Answer |
| --- | --- |
| `GET /api/v1/mails/{id}/trust-sender` | `{pattern, kind, trusted, rescues_mail, others}` |
| `POST /api/v1/mails/{id}/trust-sender` | 202 `{job_id}`, a `mails_move` job, empty when no mail is to move |

- `kind`: `address` or `domain`. `trusted`: already so. `rescues_mail`: this
  mail would come back. `others`: how many others would.
- Both answer 404 for an unknown mail, 409 `mail_sent`, and 409
  `sender_not_verified` for a mail that failed DMARC, has no sender, or is
  flagged as phishing.
- Events: `trusted_senders_changed` when the pattern is added or removed;
  `job` and `mails_changed` as for any move.

## The screen

- "Always accept the sender" in the "…" menu of the open mail, after "Not
  spam". Disabled, never removed, on a mail that failed DMARC, is flagged as
  phishing, or was sent by the user. No key.
- It asks first: the title has the pattern ("Always accept @example.com?"),
  then what it means, and how many mails come back. When the sender is already
  trusted and no mail is to come back, it says so and offers nothing else.
- Afterwards, a message with Undo for 8 seconds, corrected with the failures
  when the job ends, as for the other moves.
- At 320 px wide and with the text at 200 %, a long domain wraps.

## Tests

- **Domain:** a pattern covering another.
- **Application:** each rule above, a case per reason a mail is left; undo with
  a pattern added, already there, and removed meanwhile.
- **SQLite:** the selection, one row per reason to be left out; the migration.
- **HTTP:** both routes, each refusal, no token, the contract.
- **Client, end to end:** the dialog, the disabled entry, Undo, a failure.
- **Real accounts** (Gmail and Outlook, invented mails): trust from the junk,
  a second mail that comes along, one that does not, Undo.
