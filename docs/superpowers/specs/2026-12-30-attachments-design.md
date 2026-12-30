# Attachments

Issue: #37. It completes the [mail reader](2026-12-27-mail-reader-design.md)
and follows the [UI style](2026-12-24-ui-style-design.md).

## Intent

See the files of an open mail and download the ones wanted, on a computer and
on a phone, from Gmail, Outlook and IMAP mailboxes. Nothing is written on the
server's disk.

Failures to avoid: a program run by mistake, a file name that hides what the
file is, a mail that opens more slowly because it has files, a server that
runs out of memory, a file of the mail that the app does not mention.

Not here: attaching files to a mail (compose), a preview in the app, "download
all", a paperclip in the lists, a search operator, scanning for viruses.

## Approaches

- **How the file reaches the device.** A link does not carry the bearer token.
  - **A temporary link** (chosen by the owner). The app asks for a link to one
    file; the browser downloads it with its own progress and folder.
  - **Through the app.** It receives the whole file, then saves it. Simpler,
    but the file is held in the phone's memory, without progress, and saving is
    less reliable on an iPhone.
- **When the mailbox is read** (our call).
  - **When the link is asked for.** The server reads the file into memory, then
    answers with the link. A failure (mailbox out of reach, mail gone, file too
    large) shows in the app, as for the formatted view.
  - **When the browser follows the link.** Less memory held, but a failure is a
    broken download outside the app, with no reason given. Gmail gives a file
    as one JSON answer, so it could not be streamed anyway.

## What was checked

- Mailbot (`app/main.py:739-798`) has no test on attachments. Its behavior is
  read from the code. Kept: the list read on demand, the confirmation enforced
  by the server, the response headers, Gmail's part id as identifier. The
  deviations are listed at the end.
- Gmail's `attachmentId` changes at each read of the mail; its `partId` does
  not. An Outlook attachment id does not change while the mail stays in place.
- The IMAP adapter reads 16 MiB of a message at most, from its start: it cannot
  give a file that comes later.

Checked on 2026-12-30, on a throwaway account: Gmail gives an attached mail
(`message/rfc822`) an `attachmentId`, like any file. Its source need not be cut
from the raw message (`format=raw`).

Checked while the screen was built: Chromium, Firefox and WebKit accept a
download started after an awaited request, so "Download" needs no second touch.
An iPhone is still to be tried by hand (#207).

## What an attachment is

A pure rule in `domain`, the same for the three adapters. A part of the mail is
an attachment unless it is:

- a `multipart/*` container;
- part of the text: a nameless `text/*` part that is not marked `attachment`,
  other than `text/calendar`;
- an image shown in the text: the mail may show formatted, its HTML refers to
  the image's `Content-ID` (`domain::referred_cids`), the image is of a kind
  and a size the view accepts (`domain::ImageKind`, `INLINE_IMAGE_MAX_BYTES`),
  and the view has room for every such image of the mail
  (`domain::view_has_room`): 50 images and 8,000,000 bytes in all, each of a
  known size. Past that, none is left out, since nothing tells which the view
  keeps. Any other image is an attachment: one that nothing refers to, an SVG
  or a HEIC, every image of a dangerous mail, or when the HTML cannot be read.

The list is decided from what the mail declares, so an image may still be
hidden though the view does not show it: one whose bytes are not what its type
says, one over the pixel limits of the view, one the mailbox did not give in
time for the view, or one left without room by the images written into the
HTML (`data:`), which share the 8,000,000 bytes.

The adapters tell which images the HTML refers to; whether the mail may show
formatted is known by the use case. While the reader shows the plain text, the
images of the formatted view stay out of the list: they are one touch away.

An attached mail is one attachment, an `.eml` file; what it holds is not
listed. An Outlook cloud link (`referenceAttachment`) is listed but cannot be
downloaded: Graph does not give its content.

Each attachment has:

- an **identifier**, opaque to the client: the part id for Gmail, the
  attachment id for Outlook, the section number for IMAP;
- a **name**, cleaned (below);
- a **size** in bytes, or none when the mailbox does not tell it. It is an
  estimate: IMAP gives the encoded size, brought back to three quarters for
  base64, and Outlook counts some overhead;
- a **warning**: `dangerous_mail`, `risky_type` or none. The first wins;
- whether it can be **downloaded**: `yes`, `too_large` or `cloud_link`.

### Name

Cleaned once, in `domain`, before the warning is decided and before anything is
shown:

- control characters and the characters that change the direction of the text
  are removed (`U+202E` makes `exe.pdf` of `fdp.exe`);
- `/`, `\` and `:` become `_`;
- spaces and dots at both ends are removed: Windows ignores them at the end,
  so `x.exe.` is a program;
- 150 characters at most, cut before the extension, which is kept;
- an empty name becomes `attachment`, with an extension for the usual types
  (`invite.ics` for a calendar, `.eml` for a mail, whose name is its subject).

### Warning

`dangerous_mail`: `domain::may_show_formatted` is false, the rule that already
keeps the formatted view away: a mail in junk or flagged as phishing, always;
one seen in junk or tagged spam, unless it was rescued.

`risky_type`: the last extension of the name, in any case, is one of the
following, or the type declared by the mail is a program, HTML or SVG.

- From Mailbot: `exe scr com bat cmd pif msi msp jar js jse vbs vbe wsf wsh ps1
hta lnk reg iso img vhd dll cpl docm xlsm pptm html htm svg apk dmg app sh`.
- Added: `appx msix appinstaller vhdx url scf inf chm xhtml xht mht mhtml dotm
xlsb xlam xltm ppam ppsm potm one deb rpm run command pkg py`.

Archives (`zip`, `7z`, `rar`) have no warning: they are too common for one to be
read.

## Limits

- 50 MB (50,000,000 bytes) a file. The real size decides, while the content is
  read. The declared one only spares a useless read: a file is `too_large` in
  the list when it is more than 5 % over the limit, since the size is an
  estimate, and never for an IMAP part in quoted-printable, whose encoded size
  tells little. So a file shown as available may, rarely, be refused.
- Two files are read at once; a third waits.
- The list is waited for 2 minutes at most, and so is the file: a link takes
  one then the other, and the wait for a place in between.
- 100 MB of files kept in memory; the oldest leave first. A download under way
  ends normally.
- A link lives 5 minutes and may be used several times: a browser may ask
  twice. The file is dropped from memory on time, not at the next request.
- A restart forgets the links.

These are constants, not settings.

## Server

### Port and adapters

Two methods on `MailProvider`: the attachments of a mail, and the content of
one by its identifier, with the most bytes accepted. A mail moved since the
last pass is located again, as for the HTML (`open_view.rs`, `fetch`).

A mailbox too large to read a mail whole, where it must, says so
(`MailProviderError::TooLarge`): the list and the link answer
`attachment_too_large`.

- **Gmail:** the part tree of `format=full`, then `attachments.get` with the
  `attachmentId` of a fresh read. A mail that is only a file has an empty part
  id: it still needs an identifier.
- **Outlook:** the body and the list of attachments, all its pages, then
  `/$value`, read as raw bytes and cut at the limit. An attached event or
  contact is listed as Graph names it. 1,000 attachments at most are listed.
- **IMAP:** `BODYSTRUCTURE`, the HTML part when an image has a `Content-ID`,
  then `BODY.PEEK[<section>]`. The file alone is read, and never marked as
  read. Encodings: base64, quoted-printable, none. The HTML is read from 10
  parts at most, 16 MiB in all.
  - Behind Proton Mail Bridge, whose `BODYSTRUCTURE` is not standard, and on any
    server whose structure cannot be read, the adapter reads the whole message
    and takes the list and the file from it: 73 MB at most, two messages at
    once, else `attachment_too_large`. A file past the 64 levels or the 10,000
    parts of the parser (`mail-parser`) is then not listed.
  - An answer holds 32 nested parentheses at most: deeper ones crash the parser
    of the IMAP library.

### API

| Route                                        | Answer                                                     |
| -------------------------------------------- | ---------------------------------------------------------- |
| `GET /api/v1/mails/{id}/attachments`         | the list, in the order of the mail                         |
| `POST /api/v1/mails/{id}/attachment-links`   | `{ attachment_id, confirmed }` gives `{ url, expires_at }` |
| `GET /api/v1/attachments/download?t=<token>` | the file                                                   |

The first two take the bearer token. The identifier is in the body, since an
Outlook one may hold any character.

The second reads the list again: the name, the size and the warning are never
taken from the client. In order: mail unknown, `404`; mail gone from its
mailbox, `409 mail_missing`; mail too large to be read whole, `413
attachment_too_large`, as on the list; attachment unknown, `404 attachment_not_found`;
cloud link, `409 attachment_not_downloadable`; too large, `413
attachment_too_large`; a warning without `confirmed`, `409
confirmation_required`; mailbox out of reach or refusing, as for the view.

The third has the token as only authentication, like the views: 32 random
bytes, kept as a hash. Any refusal is an empty `404`: unknown or expired token,
device revoked, or a mail that became dangerous since, unless the warning
confirmed for the link was `dangerous_mail`. Confirming another warning, or
none that was asked for, says nothing of the mail.

Its headers: `Content-Type: application/octet-stream` whatever the mail
declares, `Content-Disposition: attachment` with the name in ASCII and in
`filename*`, `Content-Length`, `X-Content-Type-Options: nosniff`,
`Content-Security-Policy: default-src 'none'; sandbox`, `Cache-Control:
no-store`, `Referrer-Policy: no-referrer`, `Cross-Origin-Resource-Policy:
same-origin`.

Nothing goes to the audit log, as for reading a mail. The application log tells
the mail and the size, never the file name.

## Client

Between the facts of the mail and the row of tools above its text:

```text
2 attachments
  facture-1284.pdf          184 kB   [Download]
! macro-suivi.xlsm           52 kB   [Download]
  May contain code
  photos.zip                 61 MB
  Too large to be downloaded here (over 50 MB): open it in its mailbox.
```

- The list is asked for when the mail opens, beside the view: neither waits
  for the other. Nothing shows while it loads, nor for a mail without
  attachments. When it comes after the text and the reader has scrolled, the
  text does not move under their eyes.
- A mail known as gone is not asked for.
- The whole name shows, on several lines if needed: the extension is never cut.
- The warning is an icon and words, never a colour alone. It shows too on a
  file that cannot be downloaded here, before the reason. A cloud link shows no
  size: the mail only knows that of the link.
- "Download" reads "Preparing…" until the link comes, then the browser takes
  over. A failure says why in the app, and the button comes back.
- A file with a warning opens a dialog first: its name, the reason, "Only open
  it if you are sure of the sender.", then "Cancel", which has the focus, and
  "Download anyway".
- A list that could not be read says so, with "Retry". The text of the mail is
  not affected.
- An answer that comes after another mail was opened is dropped.

## Delivery

1. The server: the rules, the port, the three adapters, the routes and the
   contract.
2. The screen.

## Deviations from Mailbot

- 50 MB instead of 150 MB, checked while the content is read, not after.
- The risk is decided on a cleaned name, and on the declared type too.
- Nameless parts are listed. An image is hidden only when the formatted view
  can show it.
- A cloud link is listed as such; in Mailbot its download fails.
- The confirmation comes before the file is read, not after.
- File names do not go to the log.
- Embedded images are not counted next to the list.

## Left to the builder

The names of the types, how the 2 reads at once are held, whether the store of
links shares code with `MailViews`, and the exact words of the messages in both
languages.
