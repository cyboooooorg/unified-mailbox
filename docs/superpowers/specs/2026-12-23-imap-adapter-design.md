# IMAP adapter (Proton Mail through Bridge, any IMAP mailbox)

Issue: #28 (phase #4, roadmap #60).
Related: #27 (Outlook adapter, the model), #29 (reconciliation,
`locate`), #30 (sent mail), #31 (history), #111 (`inventory`), #119 and
#165 (`Listed.is_read`), #122 (`set_tag_many`), #140 (two sessions at
once), #151 (reception date), #160 (`Tagged` per key), #175 (`refused`),
#182 (retry of an action), #51 (sending, SMTP), #113 (IDLE).

## Intent

Sort Proton Mail mailboxes, through Proton Mail Bridge running next to
the server, and any other IMAP mailbox. The adapter implements
`MailProvider` and `MailConnector`; the application does not change what
it does for the other providers. Mailbot has no IMAP code: this document
and the port's documentation are the reference for the tests.

The work ships as two pull requests:

- **PR 1, read** (`Refs #28`): the `imap` adapter crate with every read, a
  read-only diagnostic example, and no wiring in `app`. An account cannot
  be connected yet: its moves would fail for good. Every write returns
  `Rejected { detail: "imap_write_unsupported" }`.
- **PR 2, writes** (`Closes #28`): moves, tags, lock, read state, folder
  creation, the connection of an account, the wiring and the user
  documentation.

## Goals, non-goals

Goals: no permanent deletion; never two moves for one action; two sessions
at once on one account; no mail content or secret in a log or an error.

Non-goals: sending (#51), push (#113), OAuth over IMAP (Gmail and Outlook
have their own adapters), an account screen in the client.

## Approaches

1. **Tags on Proton.** Bridge advertises no `\*` in `PERMANENTFLAGS`, and
   its connector sends Proton only the seen, flagged and forwarded states:
   a keyword would never leave Bridge's local database.
   - **Picked:** Proton labels, which Bridge shows as `Labels/<name>`.
     Copying a mail there labels it and leaves it where it is.
   - **Rejected:** keywords everywhere (lost on Proton), folders per tag
     (would move the mail).
2. **DMARC.**
   - **Picked:** trust the `Authentication-Results` headers of one named
     server per account.
   - **Rejected:** the first header whatever its author, as Gmail and
     Outlook do: an IMAP server that adds none would let the sender's
     through. Verifying DKIM here: Bridge rebuilds the messages, so
     signatures no longer match.
3. **Server without `MOVE`.**
   - **Picked:** refuse the account at connection.
   - **Rejected:** `COPY`, `STORE \Deleted`, `EXPUNGE`. Cut in the middle
     it leaves a duplicate, a retry adds another, and it has to erase the
     original.
4. **Crate.**
   - **Picked:** `async-imap` 0.12 with `runtime-tokio`: it speaks over any
     async stream, has `UID MOVE`, and `COPYUID` reaches the caller through
     its unsolicited responses. `mail-parser` 1 for MIME.
   - **Rejected:** `imap` (3.x still alpha, blocking), `io-imap` (young API).

## Decisions

### Connection

- `ImapSettings { host, port, tls, username, password, certificate,
  authserv_id }`, stored as versioned JSON in the encrypted credentials
  column. No migration. Unreadable: `Reconnect`
  (`imap_credentials_unreadable`), naming them.
- `tls` is `tls` (implicit) or `starttls`. There is no plain-text mode, and
  a server that does not offer `STARTTLS` is refused before the password is
  sent.
- `certificate` is the SHA-256 of the server's certificate, for a
  self-signed one such as Bridge's. When set, that certificate and no other
  is accepted, whatever its name or issuer; the handshake signature is
  still verified. When absent, the platform's usual verification applies.
- One IMAP connection per opened provider, made at the first call and used
  by one command at a time. Two passes hold two providers, so two
  connections.
- The `ID` command is never sent. Bridge limits the number of connections
  per client only once a client has named itself.
- Reads use `EXAMINE` and `BODY.PEEK`: reading never marks a mail read.
  `SELECT` is used once per opened provider, on the inbox, to learn whether
  the server takes new keywords: some announce it only then.
- A command that times out, or a connection that drops, closes the
  connection: its state is unknown. The next call opens another. The
  adapter never repeats a command. A connection unused for 30 seconds is
  checked with `NOOP` before a call uses it.
- After the login, the adapter reads the answers itself. `async-imap`'s
  `LIST`, `SEARCH`, `FETCH` and `NOOP` take the end of the stream, or a
  refusal, for the end of the answer: a lost connection would read as an
  empty mailbox, and a complete inventory of nothing prunes every mail.
  Only a tagged `OK` ends an answer.

### Recognising Bridge

The greeting of Bridge's IMAP server holds `gluon session ID`. With
`STARTTLS` it comes in clear, where anyone on the way could write it, so the
list of folders, read over TLS, must confirm it: Bridge always has the roots
`Folders` and `Labels`, `\Noselect`. Without them every call is
`Unavailable` (`imap_bridge_unconfirmed`), also while Bridge has not made
them yet. An account on such a server is "Bridge" below.

### Login refusals

- A refused login is `Reconnect` (`imap_login_refused`), naming the
  credentials.
- Except on Bridge, which gives the same answer to a wrong password and to
  an account it has not loaded yet, right after it starts. There, a refusal
  is `Unavailable` (`imap_bridge_login_refused`, `retry_at` one minute
  later) until the same credentials have been refused for 10 minutes with
  no success in between; then it is `Reconnect`. The connector keeps the
  time of the first refusal per account, in memory. A connection that
  cannot be opened starts the ten minutes again: Bridge was stopped, and
  will load its accounts anew.
- An answer with the code `UNAVAILABLE`, `INUSE`, `LIMIT` or `SERVERBUG` is
  `Unavailable` everywhere.
- A provider whose login failed does not try again: it repeats the error.
  Bridge blocks logins after three refusals.

### Ids

- `ProviderMailId` is `<uidvalidity>:<uid>:<mailbox>`, the mailbox as the
  server names it. An id of another `UIDVALIDITY` names no mail.
- An id changes at every move, and for every mail of a folder whose
  `UIDVALIDITY` changes. The doc of `ProviderMailId` in `domain`, which says
  IMAP keeps ids, is corrected.
- The key is the `Message-ID` header, unfolded and trimmed. A blank one is
  none.
- `locate(id, key)`: by id; else by key, with `UID SEARCH HEADER` in every
  folder of the mailbox, keeping exact matches only (the search matches
  substrings). On Bridge, by key in the adapter's index instead: Bridge
  reads every message whole to search a header.
  - A copy outside Sent is preferred.
  - One candidate: `Located`. Several: `Failed` (`imap_key_ambiguous`).
    None: `NotFound`, or `Failed` (`imap_folder_renumbered`), see "A Bridge
    that fills its mailbox again".
- A mail without a `Message-ID` that another client moves is seen as a new
  mail: nothing links the two.
- A mail flagged `\Deleted` is treated as absent everywhere: another client
  deleted it and has not expunged it yet.

### Folders

- Roles come from the `SPECIAL-USE` attributes. A role no attribute gives
  is looked up by name, whatever the case, in a fixed list (English and
  French); it is taken only when exactly one folder matches.
- `INBOX` is the inbox. A subfolder of junk, trash or sent takes its
  parent's location.
- Left out: `\Drafts`, `\All`, `\Flagged`, `\Important`, `\Noselect`.
- On Bridge, `Folders/A/B` is the folder `A/B`, and everything under
  `Labels/` is left out: a labelled mail also sits in a real folder.
- When every other folder sits under `INBOX`, that prefix is dropped from
  the paths.
- Names are decoded from modified UTF-7; a `/` inside a name becomes `∕`
  (U+2215), as in the Outlook adapter.
- Without a junk or sent folder, its listing is empty.
- The folders and the labels read are kept for one minute, for `list` and
  `fetch` only. What may conclude that a mail or a lock is gone lists the
  folders again.
- A `NO` to `EXAMINE` does not say that the folder is gone: a server in
  trouble answers it too. The folder is gone when a new list no longer has
  it; else the error is `Unavailable`. With the code `NOPERM`, it is a
  shared folder the user may see but not open: it is left out of the
  mailbox, or it would stop every pass of the account.
- **Walks.** `locate` by key, `inventory`, `tagged` and `locked_ids` read
  the folders one after the other. A mail moved meanwhile from a folder not
  read yet to one already read is seen in neither. So at the end the folders
  are listed and opened again (Bridge lists them in another order each time,
  so the order does not count): if the list, a `UIDVALIDITY` or a `UIDNEXT`
  changed, the walk is not complete, and `locate` answers `Unavailable`
  (`imap_mailbox_changed`) instead of `NotFound`, `imap_key_ambiguous` or a
  copy in Sent alone. New mail does the same; the next pass concludes.
  - The inventory is long on a large mailbox, where a new mail may always
    come before its end. It reads again only what changed, at most 5 times.
  - A server that gives no `UIDNEXT` is never complete. There, `locate`
    answers `Failed` (`imap_uidnext_missing`) instead of `NotFound`: an
    `Unavailable` would stop every pass at the first deleted mail.

### Tags and lock

- Bridge: the labels `Mailbot: <key>` and `Mailbot: Verrouillé`, the names
  the Outlook adapter uses, whatever the case.
- A server whose `PERMANENTFLAGS` holds `\*`: the keywords `Mailbot-<key>`
  and `MailbotLocked`. No tag key makes the second one.
- Any other server: none. The mail is sorted, the tag shows in the app
  only, and `tagged` answers `complete: false`, so that nothing is
  concluded from an absent tag; `locked_ids` does the same.
- A mail read in a folder does not say which labels it carries on Bridge.
  The adapter matches the two by `X-Pm-Internal-Id`, which Bridge writes on
  every message. The connector keeps, per account and folder, the internal
  id and the `Message-ID` by UID, and reads only the UIDs it lacks, 100 at a
  time. Each batch is kept, so that a first reading cut short goes on where
  it stopped. The index is locked to copy a folder out and in, never while
  waiting for the server.

### Reading a mail

- `received_at` is `INTERNALDATE` through `domain::received_at`; the `Date`
  header is never used.
- The thread is the first id of `References`, else of `In-Reply-To`, else
  the mail's own `Message-ID`. Ids ending in `@protonmail.internalid`, which
  Bridge may add, are skipped.
- The body is the `text/plain` parts, else the HTML parts as text.
  Attachments are not read. Only the first 2 MiB of a message are fetched:
  the text comes before the attachments.
- `is_read` is `Some(\Seen)`, in a listing too.

### DMARC

- `authserv_id` names the trusted server; `mail.protonmail.ch` when absent
  on Bridge, nothing elsewhere.
- Proton writes one header per method, so the first header is not enough.
  Taken: the `Authentication-Results` headers whose server is the trusted
  one, from the top, up to the first header of another server.
- Each is parsed as RFC 8601 says: comments dropped, quoted strings inert,
  a method only at the start of a clause. The envelope sender is written by
  the sender and must not be able to spell `dmarc=pass`.
- The mail passes when these headers hold exactly one `dmarc` result, it is
  `pass`, and its `header.from` is the sender's domain. Anything else does
  not pass.
- Known limit: when the trusted server neither adds a result nor removes a
  forged header carrying its own name, which RFC 8601 section 5 asks it to
  do, the forged one is believed.

### Listings

- `list` searches by day (`SINCE`, one day earlier to cover time zones),
  keeps the mails at or after `since` by `INTERNALDATE`, newest first.
- `inventory(limit)` reads each folder of the mailbox, at most `limit` mails
  per folder. A cut folder, or a walk that is not complete, clears the three
  completeness flags.
- `tagged` and `locked_ids` stop at 1,000,000 ids, as the other adapters.

### Errors

| Event | Error |
| --- | --- |
| connection refused, dropped, `BYE` | `Unavailable` (`imap_unreachable`) |
| no answer in time (15 s to connect, 60 s per command) | `Unavailable` (`imap_timeout`) |
| certificate refused | `Unavailable` (`imap_certificate_refused`) |
| no `STARTTLS` offered | `Rejected` (`imap_starttls_missing`) |
| login refused | see "Login refusals" |
| mail or folder of an id gone, other `UIDVALIDITY` | `NotFound` |
| `NO` | `Unavailable` (`imap_no`) |
| the mailbox changed during a lookup | `Unavailable` (`imap_mailbox_changed`) |
| folder that may not be opened (`NOPERM`) | left out of the mailbox |
| `BAD` | `Failed` (`imap_bad`) |
| unreadable answer | `Failed` (`imap_response_unreadable`) |
| move or copy whose outcome is unknown | `Unavailable` (`imap_move_unconfirmed`) |
| target folder that is not made | `Rejected` (`imap_folder_missing`) |

The text of a server's answer is never logged nor put in `detail`.
`async-imap` writes what it receives to the `log` crate at the `trace` level:
`app` turns that off, whatever `RUST_LOG` says.

## PR 2, writes

### Moves

- **`move_to`** opens the source with `SELECT`, reads the mail there (a
  server answers `OK` to a move of nothing) and does nothing when it is
  already in the target place. Else it sends one `UID MOVE`.
- The new id comes from `COPYUID`, for that UID alone.
- **The outcome is unknown** after a timeout, a lost connection, an
  unreadable answer, or an `OK` without `COPYUID`
  (`imap_move_unconfirmed`): all are `Unavailable`. The application then
  asks `locate`, and a retry reads the mail first. The adapter never sends a
  move again. Tried on Bridge: a move of a UID that is gone answers `OK`,
  with no `COPYUID`.
- **The writes of one account go one at a time**, whatever the session, and
  a session opens its folder again after a write of another. Tried with two
  sessions moving the same mail at once: Dovecot kept two copies, and Bridge
  left the mail in no folder, only in All Mail.
- Another client that moves the same mail at the same instant is not
  covered: nothing in IMAP prevents it.
- Bridge may show a mail in its former folder again for a moment, when the
  event of an earlier move comes late from Proton. The key finds it.
- `NO` is `Unavailable`. Bridge moves in two calls to Proton: it may answer
  `NO` to a move that Proton did.
- A mail without a `Message-ID` on a server without `COPYUID` cannot be
  followed: its move is done, and the application records it as failed.

### Folders

- The target folder is made before the move when it is missing: a user
  folder (`Folders/…` on Bridge) level by level, and `Archive`. It is
  subscribed to, best effort. `TRYCREATE` is a `NO` like another: the folders
  are read again at the next try.
- Junk and trash are never made: `Rejected` (`imap_folder_missing`). So is a
  name the server cannot hold, or an `Archive` that would be the second
  folder with such a name.
- A refused `CREATE` is an error only when the folder is still missing after
  it.

### Tags and lock

- **Keywords:** `UID STORE`, the new keyword first, then the others off. On
  a server, or in a folder, that takes none, writing does nothing and
  succeeds: the sorting goes on.
- **Bridge, a new tag:** `UID COPY` into the label, made when missing.
- **Bridge, another tag:** `UID MOVE` from one label to the other, then any
  other tag label is taken off.
- **`EXPUNGE`** is sent in one case: to take a mail out of a `Mailbot: …`
  label on Bridge. `UID STORE \Deleted`, then `UID EXPUNGE` on that UID
  alone. Bridge removes the label and keeps the mail; it erases only from
  Trash and Drafts. The command takes a type that only the list of folders
  makes, for a tool label. A test asserts that no other path sends it.
- A removal cut between the two commands leaves the mail flagged `\Deleted`
  in the label. The next write of a tag or of the lock on that mail finishes
  it.
- After any write the folder is opened again before it is read.

### A Bridge that fills its mailbox again

Tried on Bridge with the fake API (`/refresh` of the trial bench, 150
mails). When Proton asks for a refresh, Bridge closes every session, refuses
the logins (`no such user`) for a moment, then serves a new mailbox while it
fills it: 64 mails of 149 at the first look. Every folder has another
`UIDVALIDITY`. A mail comes with all its labels.

- **Picked:** `locate` answers `Failed` (`imap_folder_renumbered`), not
  `NotFound`, when the key finds nothing and the folder of the id is gone or
  has another `UIDVALIDITY`. An incremental pass then marks nothing as gone,
  and a pending action waits. Only the inventory concludes, with its breaker
  and its 12 hours.
- **Rejected:** detecting the refill and suspending the account. Nothing
  tells when it is over.
- `tagged` and `locked_ids` also check that nothing came into the labels
  during the walk.
- Cost: a mail deleted for good at that moment is seen at the next
  inventory only.
- Limits: a mail without a `Message-ID` is not protected. A lock whose mail
  arrives between the listing and the lookup is taken as removed until the
  next pass.

### Connecting an account

- Port `PasswordConnector::connect(login)`: checks the login and returns the
  credentials to store. Nothing is stored by the adapter.
- In order: the fields, the certificate, `STARTTLS`, the login, Bridge's
  folders when it says it is Bridge, then `MOVE` in the capabilities. The
  whole takes 30 seconds at most, with one login only: Bridge blocks logins
  after three refusals.
- `POST /api/v1/accounts/imap`: `email`, `host`, `port`, `tls` (`tls` or
  `starttls`), `username`, `password`, and optionally `certificate` and
  `authserv_id`. `POST /api/v1/accounts/{id}/reconnect/imap` takes the same
  without `email`. Everything is given again: refused credentials are
  erased.
- Both answer `200` with a `status`: `connected` or `reconnected` with
  `account_id`, or `certificate_unknown` with `fingerprint`. The last one is
  a step, not an error: nothing was sent to the server, and the client asks
  the user, then sends the request again with `certificate`. A certificate
  other than the one given answers the same.
- A control character in the address or in a field is refused: it would end
  the command that holds it.
- Errors: `login_refused` (422), `server_unsupported` (422, no `STARTTLS`
  (`imap_starttls_missing`) or no `MOVE` (`imap_move_missing`)), `provider_unavailable` (503), `account_exists` and
  `account_removing` (409), `invalid_request` (422).
- **An address already connected** is `account_exists`. IMAP does not prove
  the address, unlike OAuth: a typing error would replace another account's
  credentials. Checked before the server is reached, and again by the
  write itself (`insert_connected`, one transaction): of two requests at
  once, the second replaces nothing.
- Reconnecting to another mailbox under the same address cannot be told: the
  breaker of the inventory is the only protection.
- `connectable` lists `imap`, always wired and without a variable. The OAuth
  routes answer `provider_uses_password` (422) for it.
- Removing an IMAP account has no grant to revoke, and says nothing of it.

### Logs

`app` drops every record of `async_imap`, whatever `RUST_LOG` says: at
`trace` they hold the login and the mails.

## Tests

- Protocol tests run the adapter against a scripted server over an in-memory
  stream, with invented mails; TLS tests over a loopback socket.
- No automatic test reaches a real server.
- Manual trials use `um-test-tools`: a disposable Dovecot, and the real
  Proton Mail Bridge against Proton's own fake API
  (`go-proton-api/server`). Not proved by these: the behaviour of Proton's
  servers, and the exact layout of their `Authentication-Results` headers
  (the fake API rewrites `Message-ID` and drops these).
