# imap-mail

The mail adapter over IMAP, for Proton Mail through
[Proton Mail Bridge](https://proton.me/mail/bridge) and for any other IMAP
mailbox. It implements `ports::MailConnector` and the `MailProvider` it
opens.

This is the reading half (#28): `list`, `fetch`, `locate`, `inventory`,
`tagged`, `locked_ids` and `folders`. Every write answers `Rejected`
(`imap_write_unsupported`), and `app` does not offer the provider yet.

## Prerequisites

- A server that speaks IMAP4rev1 over TLS or `STARTTLS`.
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
| takes new keywords (`\*` in `PERMANENTFLAGS`) | keyword `Mailbot-<key>` | keyword `MailbotLocked` |
| any other | none: the listings say they are not complete | none |

Bridge would accept a keyword, but keeps it to itself: Proton never sees it.
A label is matched with a mail by `X-Pm-Internal-Id`, which Bridge writes on
every message. The connector keeps that id and the `Message-ID` of each mail
in memory. The first pass after a start reads them all, 100 at a time.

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
| the mailbox changed during a lookup | `Unavailable` (`imap_mailbox_changed`) |
| greeting of Bridge without its folders | `Unavailable` (`imap_bridge_unconfirmed`) |
| a lookup on a server that gives no `UIDNEXT` | `Failed` (`imap_uidnext_missing`) |
| `BAD` | `Failed` (`imap_bad`) |
| unreadable answer | `Failed` (`imap_response_unreadable`) |
| no `UIDVALIDITY` | `Failed` (`imap_uidvalidity_missing`) |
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

## Testing

The tests run the adapter against a server in memory (`src/fake.rs`) with
invented mails, and TLS against a loopback socket. No test reaches a real
server.
