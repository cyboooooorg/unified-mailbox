# Mail HTML Fetch Implementation Plan

> **For agentic workers:** steps use checkbox (`- [ ]`) syntax for tracking.
> Tests first. No review after each task: the end-of-branch agents review the
> whole branch (`CLAUDE.md`).

**Goal:** `MailProvider::fetch_html` returns the HTML of a mail and the inline
images it refers to, for Gmail, Outlook and IMAP.

**Architecture:** One new method on the port, two small pure helpers in
`domain` that the three adapters and later the sanitizer share. No route and no
use case yet: they come with the sanitized view.

**Tech Stack:** Rust, reqwest, async-imap, mail-parser, wiremock.

**Spec:** `docs/superpowers/specs/2026-12-27-mail-reader-design.md`, section
"The HTML from the mailboxes" (on branch `feat/mail-detail` until it is
merged).

## Global Constraints

- The mailbox is never changed: `BODY.PEEK` on IMAP, `GET` only elsewhere.
- The HTML is raw, hostile data: returned as is, never logged, not even in an
  error.
- Inline images: only those the HTML refers to by `cid:`; PNG, GIF, JPEG, WebP
  or BMP told by their first bytes; 3 MB (3,000,000 bytes) each, 8 MB
  (8,000,000 bytes) in all, 50 at most. One that breaks a limit, or that cannot
  be read, is left out, not the mail. A `Reconnect` or a mail gone still fails
  the whole call.
- An image never costs the mail: 50 image requests at most, failed ones
  included, none after a rate limit or an outage; each is a single attempt, and
  the image phase has 10 seconds, after which the mail keeps what was read.
- HTML: 16 MiB at most, cut on a character boundary, `complete` false when cut.
- The bodies the sync stores do not change.
- Invented data only; no real network in the tests.

## Review Focus

- A Latin-1 mail with accents: the declared charset is used (Tasks 2 to 4).
- An `.html` attachment, or the HTML of a forwarded mail attached whole
  (`message/rfc822`): not part of the mail (Tasks 2 and 4).
- A text-only mail over IMAP: `None`. `mail-parser` lists text parts as HTML
  bodies (Task 4).
- An image that is declared `application/octet-stream`, or whose bytes are an
  SVG under `image/png` (Tasks 1 to 4).
- A `cid:` written percent-encoded or in capitals (`CID:logo%40example`)
  (Task 1).

---

### Task 1: Shared types and rules

**Files:** create `server/crates/domain/src/image.rs`,
`server/crates/domain/src/content_id.rs`; modify `domain/src/lib.rs`,
`ports/src/mail_provider.rs`, and every other implementation of `MailProvider`
(`app/src/loops_e2e.rs`, `app/src/sync.rs`, `application/src/sync/account.rs`,
`application/src/testing.rs`).

**Produces:**

```rust
// domain
pub enum ImageKind { Png, Gif, Jpeg, Webp, Bmp }
impl ImageKind {
    /// From the first bytes, never from a declared type.
    pub fn of(bytes: &[u8]) -> Option<ImageKind>;
    pub fn mime(self) -> &'static str;   // image/png, image/gif, image/jpeg, image/webp, image/bmp
}
/// A `Content-ID` without its angle brackets and surrounding spaces; None when empty.
pub fn content_id(header: &str) -> Option<String>;
/// Whether the HTML writes `cid:` at all.
pub fn holds_cid(html: &str) -> bool;
/// Whether a `cid:` address names `content_id`: scheme in any case, then
/// equal as written or once percent-decoded. For the sanitizer.
pub fn cid_names(address: &str, content_id: &str) -> bool;
/// Those of the mail's Content-IDs (the first 200) that the HTML names.
pub fn referred_cids(html: &str, content_ids: &[String]) -> BTreeSet<String>;

// ports
pub const HTML_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const INLINE_IMAGE_MAX_BYTES: usize = 3_000_000;
pub const INLINE_IMAGES_MAX_BYTES: usize = 8_000_000;
pub const INLINE_IMAGES_MAX: usize = 50;
pub struct InlineImage { pub content_id: String, pub kind: ImageKind, pub bytes: Vec<u8> }
pub struct MailHtml { pub html: String, pub images: Vec<InlineImage>, pub complete: bool }
// trait MailProvider, no default body
/// The HTML of a mail, raw, and the images it refers to by `cid:`; `None`
/// when it has no HTML part. The mailbox is not changed.
async fn fetch_html(&self, id: &ProviderMailId) -> Result<Option<MailHtml>, MailProviderError>;
```

The scheme ignores case; an id keeps its case. The mail's ids are searched
for in the HTML, not the HTML's in the mail: an id may hold anything. At each
`cid:` (the first 10,000), an id is named when what follows is the id as
written, with `&` written `&amp;`, or once percent-decoded, and then a quote,
an escaped quote, a space, `<`, `>`, `)` or the end.
The rules on limits are the same for the
three adapters: write them once, in `ports`, as a collector
(`InlineImages::add(content_id, bytes) -> bool`, `into_vec`). `MailHtml` and
`InlineImage` have a `Debug` that shows sizes, never content.

- [ ] Tests: each kind by its signature; SVG, HTML, an empty slice and a cut
  `RIFF` without `WEBP` give `None`; `<a@b>`, ` a@b `, `<>`; `cid:a@b`,
  `CID:a%40b`, `https://…`; two references in `src` and in a CSS `url()`;
  `image(1).png`, `a&b@x`, `a%40x`; an id that starts another; the limits of
  200 ids and 10,000 `cid:`; the collector at each limit and one past it; the
  `Debug` output holds no content.
- [ ] See them fail, implement, see them pass.
- [ ] Commit, without the trait method:
  `feat(server): describe the HTML a mailbox gives`.

The method enters the trait with task 2. No commit may leave the build broken,
so tasks 2 to 4 make a single commit, at the end of task 4; run the tests of
each adapter as you go.

### Task 2: Gmail

**Files:** modify `adapters/gmail/src/provider.rs`,
`adapters/gmail/src/message.rs`; tests beside those of `fetch`.

One `GET` with `format=full`. Take each `text/html` part, in order, joined by
`\n`, decoded with its charset (`decode`). Which parts make the body is one
rule of `domain` (`html_body`), shared with IMAP: every part except inside a
`message/rfc822`, never one with `Content-Disposition: attachment`, and a part
with a file name only when no part without one exists. A part given apart that
answers 404 or has no readable `data` is skipped, `complete` false;
`NotFound` is only for the mail. A part
without `body.data` but with `body.attachmentId` is read from
`users/me/messages/{id}/attachments/{attachmentId}` (`data`, base64url). The
same for the images: any part with a `Content-ID` the HTML refers to, its
`body.size` checked before it is read.

- [ ] Tests: HTML and text parts, only the HTML comes back; two HTML parts;
  Latin-1; HTML delivered by `attachmentId`; a text-only mail gives `None`; an
  `.html` attachment and an attached mail are left out, a named part alone is
  not; an image referred to is
  read, one not referred to is **not requested**; one too large is not
  requested; an image that answers 404 is left out and the HTML stays; a 404 on
  the mail is `NotFound`.
- [ ] See them fail, implement, see them pass.

### Task 3: Outlook

**Files:** modify `adapters/outlook/src/provider.rs`,
`adapters/outlook/src/message.rs`; tests beside those of `fetch`.

`GET me/messages/{id}?$select=body` without `text_body`, so that
Graph sends HTML; `None` unless `body.contentType` is `html` (any case). Only
when the HTML holds `cid:`, list the attachments with their size and
`contentId` (`microsoft.graph.fileAttachment/contentId` in `$select`), then read
each one the HTML names (`contentBytes`, base64). Graph does list `contentId`
with that `$select`, and its `size` is about 200 bytes above the content
(checked on the real service). Do not trust `hasAttachments`: Graph
leaves inline ones out of it. Follow the pages of the list with the existing
helper.

- [ ] Tests: HTML; `contentType` `text` gives `None`; the `Prefer` header asks
  for immutable ids and not for text; without a `cid:` no attachment is
  requested; one referred to is read, the others not; one too large not
  requested; a 404 on an image leaves it out, on the mail is `NotFound`.
- [ ] See them fail, implement, see them pass.

### Task 4: IMAP

**Files:** modify `adapters/imap/src/provider.rs`,
`adapters/imap/src/message.rs`, and the fake server if it cannot answer a longer
partial fetch.

`BODY.PEEK[]<0.N>` with `N = HTML_MAX_BYTES + 1`, on the path of `fetch`
(`open`, then `one`); `complete` is false when more than `HTML_MAX_BYTES` came.
The sync keeps its 2 MiB. Walk the parts of the
message and keep those of kind HTML, with the body rule of task 2:
`mail-parser`'s `html_body` misses the HTML of
`alternative[text, mixed[text, html]]`, as Apple Mail sends it. Images: any
part with a `Content-ID` the HTML refers to, whatever its type is declared to
be.

- [ ] Tests: HTML and text alternative; a text-only mail gives `None`; Latin-1;
  an `.html` attachment and an attached mail left out, a named part alone not;
  two HTML parts joined; the Apple Mail shape; an image referred to
  comes back, one not referred to does not; a message past 2 MiB is whole; a cut
  message gives its HTML with `complete` false; the command sent is
  `BODY.PEEK` and the mail stays unread; an unknown UID is `NotFound`.
- [ ] See them fail, implement, see them pass.
- [ ] Document `fetch_html` where the README or the crate docs describe what
  each adapter reads.
- [ ] `mise run ci`.
- [ ] Commit: `feat(server): read the HTML of a mail from its mailbox`.
