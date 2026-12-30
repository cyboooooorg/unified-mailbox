# imap-mail

The mail adapter over IMAP, for Proton Mail through
[Proton Mail Bridge](https://proton.me/mail/bridge) and for any other IMAP
mailbox. It implements `ports::MailConnector` and the `MailProvider` it
opens.

It also implements `ports::PasswordConnector`, which checks a login before
an account is stored.

## Prerequisites

- A server that speaks IMAP4rev1 over TLS or `STARTTLS`, with `MOVE` (RFC
  6851) and preferably `UIDPLUS`.
- For Proton Mail: Bridge running on the same machine as the server, which
  needs a paid Proton plan. The user name and the password are those Bridge
  shows, not those of the Proton account.

The crate reads no file and no environment variable. The caller provides a
Tokio runtime.

## Usage

```rust
use imap_mail::TlsMode;

// let credentials = ImapSettings { host, port, tls: TlsMode::StartTls, … }.to_provider();
// let connector = ImapConnector::new(clock);
// let provider = connector.open(account, credentials, sink).await?;
// To connect an account: connector.connect(&login).await? gives the credentials.
assert_ne!(TlsMode::Tls, TlsMode::StartTls);
```

Keep one `ImapConnector`: it holds what must outlive an opened mailbox.
`open` makes no network call.

## Configuration

`ImapSettings` is stored as versioned JSON in the account's encrypted
credentials:

| Field | Meaning |
| --- | --- |
| `host`, `port` | the server; Bridge listens on `127.0.0.1`, port 1143 |
| `tls` | `Tls` (port 993) or `StartTls` (Bridge); never plain text |
| `username`, `password` | sent only once the connection is encrypted |
| `certificate` | SHA-256 of the only certificate accepted, for a self-signed one; `None`: the platform's verification |
| `authserv_id` | the server whose `Authentication-Results` headers are believed; on Bridge, `mail.protonmail.ch` when `None` |

Without `authserv_id` on another server, no mail passes DMARC: a known or
trusted sender gets no protection. Read the name at the start of the first
`Authentication-Results` header of a mail you received, and check that your
provider removes that header from incoming mail.

## Connections

- Each opened provider holds one connection, made at the first call. Calls
  wait for each other; two providers have two connections.
- A connection takes 15 seconds at most, a command 60.
- A command cut short closes the connection, and the next call opens another.
  No command is repeated.
- Only a tagged `OK` ends an answer. A lost connection is an error, never an
  empty mailbox.
- `ID` is never sent: Bridge limits the connections of a client that names
  itself.

## Connecting an account

`PasswordConnector::connect` checks, in 30 seconds at most: the fields, the
certificate, the login (sent once), Bridge's folders when it says it is
Bridge, and `MOVE`. It stores nothing.

- A certificate that is not accepted answers `CertificateUnknown` with its
  SHA-256, before any login. The user compares it, and the caller starts
  again with it in `certificate`.
- A refused login is final here, on Bridge too: the ten minutes below do not
  apply.
- When Bridge makes itself another certificate, its accounts become
  `Unavailable` (`imap_certificate_refused`): reconnect them to confirm the
  new one.

## Refused logins

A refused login is `Reconnect` (`imap_login_refused`) and names the
credentials. A code such as `[UNAVAILABLE]` makes it `Unavailable`
(`imap_login_unavailable`).

Bridge refuses an account it has not loaded yet, right after it starts, the
way it refuses a wrong password. There, the refusal is `Unavailable`
(`imap_bridge_login_refused`, again in a minute) until the same credentials
have been refused for 10 minutes. A provider does not try a refused login
twice: Bridge blocks logins after three.

## Ids

An id is `<uidvalidity>:<uid>:<folder>`. It changes at every move. The
`Message-ID` header is the key that follows a mail:

- `locate` tries the id, then looks for the key in every folder; a copy
  outside Sent is preferred.
- Several copies: `Failed` (`imap_key_ambiguous`), so that the mail is not
  taken for gone.
- A mail without a `Message-ID` that another client moves is seen as new.
- A mail flagged `\Deleted` counts as gone.
- When the key finds nothing and the folder of the id is gone or has another
  `UIDVALIDITY`, `locate` answers `Failed` (`imap_folder_renumbered`): Bridge
  sometimes fills its whole mailbox again, and the mail may be on its way.

## HTML of a mail

`fetch_html` reads the whole message, up to 16 MiB instead of the 2 MiB of
`fetch`, with `BODY.PEEK`: the mail stays unread. It joins the `text/html`
parts, each in its charset, without those with `Content-Disposition:
attachment` and without what an attached mail holds. A part with a file
name counts only when no part without one exists. A mail without HTML gives
`None`.
A message cut at the limit gives what it has, with `complete` `false`.

The HTML is raw, hostile data, returned as is and never logged. It is cut
at 16 MiB (`complete` is then `false`). Only the images the HTML refers to
by `cid:` come with it: PNG, GIF, JPEG, WebP or BMP told by their first
bytes, 3 MB each, 8 MB in all, 50 at most. The first 200 `Content-ID`s
of the mail are searched for in its first 10,000 `cid:`. One that breaks a limit, or
cannot be read, is left out; refused credentials or a mail gone fail the
call.

## Attachments

`attachments` reads `BODYSTRUCTURE` and lists the parts `domain::is_file`
takes, in the order of the mail. The identifier of a file is the number of
its section (RFC 3501): a mail that is one part only is section `1`, and an
attached mail is one file, not entered. A name is the `filename` of the
disposition, else the `name` of the type, with RFC 2231 and RFC 2047
decoded; an attached mail without one takes its subject. A size is that of
the body as written, three quarters of it for base64; for quoted-printable
it is marked unreliable.

The HTML is read only when an image has a `Content-ID`, to tell which
images it shows: 16 MiB in all, from 10 parts at most. When the server
refuses that read or its answer cannot be read, the images are listed as
files; a lost connection still fails the call.

`attachment` reads `BODYSTRUCTURE` again, then `BODY.PEEK[<section>]` of
that file alone, however far it is in the mail, which stays unread. The
identifier given is looked up in the structure and never put in a command.
The command asks for no more bytes than the limit can take once encoded: a
section that is cut gives `TooLarge`, never a truncated file. So does a
base64 file close to the limit written in lines under 60 characters. The
command has 2 minutes instead of 60 seconds.

### From the whole message

Proton Mail Bridge writes a `BODYSTRUCTURE` that is not valid IMAP (names in
raw UTF-8, escapes a quoted string does not have, an attached mail without
its envelope). Behind Bridge it is not asked for: both calls read the whole
message with `BODY.PEEK` and take the files from it, with the same numbers,
names and rules. Any other server whose structure cannot be read gets the
same treatment, on a new connection when the answer was not parsed.

A message is read up to the largest file in base64 plus 4 MiB, about 73 MB.
A longer one fails with `TooLarge`: none of its files can be listed or
read. At most two such messages are held at once, for all the accounts: a
third call waits, without its connection, until one ends. The parser does
not recurse and stops at 64 levels: a file nested deeper is not listed.

An answer whose parentheses nest more than 32 deep is refused before it is
parsed, and the message is read instead. The limit protects the process: the
`BODYSTRUCTURE` parser is recursive, and a mail of a few hundred nested
parts would overflow its stack. A `{5}` in the text of a status answer or
of a continuation request is not taken for a literal, as the parser reads
it there as text, and an answer with `[BADCHARSET` is refused. The limit
is meant for what a mail can put in an answer, not for a server that writes
invalid answers on purpose: the parser skips an attribute it cannot read
without heeding quotes or literals, and the limit does not follow it there.

## Moves

- One `UID MOVE` per call. The new id comes from `COPYUID`.
- A timeout, a lost connection, an unreadable answer or an `OK` without
  `COPYUID` leave the outcome unknown: `Unavailable`. The adapter never sends
  the move again; the caller asks `locate` first.
- A missing user folder or archive is made first, level by level. Junk and
  trash are not: `Rejected` (`imap_folder_missing`).
- The writes of one account go one at a time, in every session of the
  connector: two moves of one mail at once duplicate it on some servers.

## Walks

`locate` by key, `inventory`, `tagged` and `locked_ids` read every folder,
one after the other. They list the folders first, and check at the end that
nothing came in: a mail moved during the walk could be in neither of the two
folders read. If something did, the listings are not complete and `locate`
answers `Unavailable` (`imap_mailbox_changed`). A new mail is enough; the
next pass concludes. The inventory, which is longer, reads what changed
again, up to 5 times.

A shared folder the user may see but not open (`NOPERM`) is not part of the
mailbox.

## Folders

Archive, junk, sent, trash and drafts come from the `SPECIAL-USE`
attributes, else from usual names in English and French when a single
folder has one. Drafts and views (`\All`, `\Flagged`, `\Important`) are left
out.

Bridge is recognised by its greeting, and by its two roots `Folders` and
`Labels`. On Bridge, `Folders/A/B` is the folder `A/B`, and `Labels/` is left out: a
labelled mail also sits in a real folder.

## Tags and lock

| Server | Tag | Lock |
| --- | --- | --- |
| Bridge | label `Mailbot: <key>` | label `Mailbot: Verrouillé` |
| takes new keywords (`\*` in `PERMANENTFLAGS`), folder by folder | keyword `Mailbot-<key>` | keyword `MailbotLocked` |
| any other | none: writing does nothing, and the listings say they are not complete | none |

Bridge would accept a keyword, but keeps it to itself: Proton never sees it.
A label is matched with a mail by `X-Pm-Internal-Id`, which Bridge writes on
every message. The connector keeps that id and the `Message-ID` of each mail
in memory. The first pass after a start reads them all, 100 at a time.

A label is set with `UID COPY`, replaced with `UID MOVE`, and made when it is
missing. Taking a mail out of one needs `UID EXPUNGE`: Bridge then removes the
label, and the mail stays in its folder. That is the only `EXPUNGE` the
adapter sends, on that UID alone, and it takes a `ToolLabel`, which only a
label `Mailbot: …` of Bridge gives. No mail is ever deleted.

## DMARC

Only the `Authentication-Results` headers of `authserv_id` count, from the
top, up to the first of another server. They must hold exactly one `dmarc`
result: a pass, for the sender's own domain. Comments and quoted strings are
dropped first, because a sender can write some of them.

## Errors

`detail` is always a code: the text of the server is never kept.

| Event | Error |
| --- | --- |
| connection refused, dropped or closed by the server | `Unavailable` (`imap_unreachable`) |
| no answer in time | `Unavailable` (`imap_timeout`) |
| certificate refused | `Unavailable` (`imap_certificate_refused`) |
| no `STARTTLS` | `Rejected` (`imap_starttls_missing`) |
| `NO` | `Unavailable` (`imap_no`) |
| `NO` with `[NOPERM]` | `Rejected` (`imap_forbidden`) |
| the mailbox changed during a lookup | `Unavailable` (`imap_mailbox_changed`) |
| greeting of Bridge without its folders | `Unavailable` (`imap_bridge_unconfirmed`) |
| a lookup on a server that gives no `UIDNEXT` | `Failed` (`imap_uidnext_missing`) |
| `BAD` | `Failed` (`imap_bad`) |
| unreadable answer | `Failed` (`imap_response_unreadable`) |
| a move or a copy that may have been made | `Unavailable` (`imap_move_unconfirmed`) |
| the target folder is missing and is not made | `Rejected` (`imap_folder_missing`) |
| the key finds nothing, in a mailbox made anew | `Failed` (`imap_folder_renumbered`) |
| Bridge gives no id for the mail to label | `Failed` (`imap_internal_id_missing`) |
| no `UIDVALIDITY` | `Failed` (`imap_uidvalidity_missing`) |
| a message too long to take its files from | `TooLarge` |
| a `Message-ID` that cannot be searched | `Failed` (`imap_key_unsearchable`) |
| stored settings unreadable | `Reconnect` (`imap_credentials_unreadable`) |
| mail or folder gone, `UIDVALIDITY` changed | `NotFound` |

## Diagnostic

`examples/probe.rs` reads a mailbox through the adapter and prints counts,
places, tags and DMARC results, without any address, subject or body. It
writes nothing to the mailbox.

```bash
export IMAP_HOST=127.0.0.1 IMAP_PORT=1143 IMAP_TLS=starttls
export IMAP_USERNAME=ann@example.com
read -rs IMAP_PASSWORD && export IMAP_PASSWORD
IMAP_CERTIFICATE=$(openssl s_client -starttls imap -connect 127.0.0.1:1143 \
  </dev/null 2>/dev/null | openssl x509 -outform DER | sha256sum | cut -d' ' -f1)
export IMAP_CERTIFICATE
cargo run -p imap-mail --example probe
```

`IMAP_CERTIFICATE` and `IMAP_AUTHSERV_ID` are optional.

At `trace`, `async_imap` logs the login and the mails: an application must
filter that target out, as `app` does.

## Testing

The tests run the adapter against a server in memory (`src/fake.rs`) with
invented mails, and TLS against a loopback socket. No test reaches a real
server.
