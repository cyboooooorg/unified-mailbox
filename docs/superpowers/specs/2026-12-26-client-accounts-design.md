# Client: connect, reconnect and remove accounts

Issue: #193. Style: [UI style](2026-12-24-ui-style-design.md). Routes:
[accounts](2026-12-08-accounts-design.md) and
[IMAP adapter](2026-12-23-imap-adapter-design.md). No server change.

## Intent

The app connects its mailboxes itself: until now only `curl` could. It is
the first screen with forms, dialogs, server errors and a job to follow, so
the next screens reuse what it settles.

Not here: history indexing (#172), the in-app browser of the phone apps
(#58).

## Approaches

- **IMAP form on its own page** (chosen) rather than in a dialog. Seven
  fields and a phone keyboard do not fit a dialog, and a tap beside it would
  lose what was typed. The certificate, one short question, is a dialog.
- **Consent page in the same tab** (chosen) rather than a new window, which
  popup blockers stop and phones handle badly.
- **Result of the consent on its own route** (chosen) rather than passed to
  Settings: it survives a reload, and works without a paired device.

## Settings, Accounts

A section after Language, one row per account, oldest first: the address in
bold, then the provider and the last sync in `--mute`. The server stores
Proton Mail as `imap`, so its row says IMAP.

- `needs_reconnect`: the reason, and a Reconnect button (below the text on a
  phone). Otherwise Reconnect is in the "…" menu, never in both places.
- `connected` with a `last_error`: the account stays, with a sentence for
  each known code and a generic one for the others.
- "Connect an account" offers what `connectable` lists; `imap` gives two
  entries, Proton Mail and another mailbox.
- The list reloads on connect, on `accounts_changed`, and on `sync_changed`,
  since the last sync changes without an `accounts_changed`.

## Gmail and Outlook

`POST /accounts/connect` or `/accounts/{id}/reconnect`, then the browser goes
to `authorize_url`. The server returns it to `/accounts/oauth?result=…`:

- success on a paired device: Settings, with a message;
- failure: its reason and a button back to Settings;
- no paired device on this origin (the address is not the one of `BASE_URL`,
  or a phone's in-app browser): the result, and an invitation to close the
  page. The layout does not send this route to `/pair`.

An unknown or missing `result` counts as `failed`.

## IMAP and Proton Mail

`/settings/accounts/imap?kind=proton`, `?kind=other`, or `?account=<id>` to
reconnect.

- Proton Mail starts with `127.0.0.1`, 1143, STARTTLS, and says to use
  Bridge's own user name and password. Another mailbox starts with 993, TLS.
- Reconnecting asks for everything but the address: the server never returns
  the other settings. It asks which kind of mailbox it is, Proton Mail being
  preselected when `last_error` is `imap_bridge_login_refused`.
- `authserv_id` is under Advanced, for another mailbox only: Proton Mail
  does not need it. Reconnecting opens Advanced and asks for it again, since
  the server replaces every setting.
- Leaving the page drops the answer of a request still running. The server
  may connect the account all the same: the list then shows it.
- The fields keep their content after an error. The password is never stored
  by the client.

`certificate_unknown` opens a dialog: the fingerprint in groups of four, the
`openssl` command that prints it, and the fact that no password was sent. For
Bridge the command runs on the server's machine. For another mailbox the text
sends to the provider instead: run next to the server, the command would show
an interceptor's certificate as well. Cancel has the focus. Accepting sends the same form with
`certificate`. A later attempt to the same host and port sends it again, so
that a wrong password does not ask twice; another fingerprint asks again and
says that it changed.

## Removal

A dialog asks first, since it cannot be undone, and says that nothing is
deleted from the mailbox. The account leaves the list at once; a line then
follows the job, from `job` events and from `GET /jobs/{id}` when an end may
have been missed (just after the request, and on each reconnection).

- `succeeded`: the line goes, with a message.
- `failed`: the line stays and says that the removal resumes when the server
  restarts. The user can hide it: nothing tells the client when that other job
  ends (#211).
- `interrupted`: the line goes. The restarted server runs another job, which
  shows without an address.

Limit: a job does not say which account it removes. After a reload of the
page, a running removal shows without its address, and a failed one no longer
shows. Changing that needs the server
(#211).

## Tests

Plain modules in Node; the section, the form and the result page in the three
browser engines; end to end, the built app under its real CSP against the
fake server: layout on a small phone in French with large text, the
certificate, the removal. Real consents, a real Bridge, Safari and the phone
web views are not covered by them.
