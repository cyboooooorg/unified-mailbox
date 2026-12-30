# Attachments, server part: implementation plan

> **For agentic workers:** steps use checkbox (`- [ ]`) syntax for tracking.
> Tests first. No review after each task: the end-of-branch agents review the
> whole branch (`CLAUDE.md`).

**Goal:** list the attachments of a mail and download one through a temporary
link, for Gmail, Outlook and IMAP.

**Architecture:** Pure rules in `domain`; two methods on `MailProvider`; three
use cases over an in-memory store of prepared files; three routes in `http`.
The adapters tell facts, the use cases apply the rules.

**Tech Stack:** Rust, axum, reqwest, async-imap, mail-parser, wiremock.

**Spec:** `docs/superpowers/specs/2026-12-30-attachments-design.md`

## Global Constraints

- Nothing on disk, no migration, no audit entry. A file name, a subject or a
  mail's content never goes to a log or an error.
- The mailbox is never changed: `BODY.PEEK` on IMAP, `GET` only elsewhere.
- 50,000,000 bytes a file; 100,000,000 bytes of files in memory; 2 reads at
  once; 2 minutes a read; links of 5 minutes.
- `domain` has no I/O; `application` only `domain`, `ports` and the crates it
  already has (`async_lock::Semaphore`, `deps.sleeper`).
- Test data is invented. Comments and docs in English.
- Checks of a task: `cargo fmt --all`, `cargo clippy -p <crate> --all-targets
  -- -D warnings`, `cargo test -p <crate>`, from `server/`.
- One commit a task, scope of the crate, footer `Refs: #37`.

## What Gmail gives (seen on 2026-12-30, real API, invented mails)

- An attached mail is a `message/rfc822` part with a `filename` (its subject and
  `.eml` when it had none), a size and an `attachmentId` that gives its whole
  source. Its own parts are under it: `parts_of` already leaves them out.
- A nameless part comes with an empty `filename`; a nameless calendar comes as
  `invite.ics`.
- A mail that is only a file has it as root, with an empty `partId`.
- Every one of them, even 12 bytes of text, came with an `attachmentId`.

## Review Focus

- A name with a direction override, `été \u{202e}fdp.exe`: shown as
  `été fdp.exe`, with a warning (task 1).
- A mail flagged as phishing between the link and the download: the file is
  refused unless the link was confirmed (task 2).
- A mailbox that declares 10 bytes and sends 60 MB: stopped at the limit, not
  held whole when the transport can be cut (tasks 3 to 5).
- An IMAP file name in RFC 2231 pieces or RFC 2047 words: decoded (task 5).
- Two devices, or one twice, asking for the same file at once: two links, both
  work (task 2).

---

### Task 1: the rules (`domain`)

**Files:** create `crates/domain/src/attachment.rs`; modify `lib.rs`,
`image.rs`.

**Produces:**

```rust
pub const ATTACHMENT_MAX_BYTES: usize = 50_000_000;

/// Opaque to the client: 1 to 1,024 characters, no control character.
/// `Debug` may print it.
pub struct AttachmentId(String); // new(impl Into<String>) -> Result<_, AttachmentIdError>, as_str()

pub struct PartFacts<'a> {
    pub mime: &'a str,
    pub named: bool,
    /// `Content-Disposition: attachment`.
    pub attachment: bool,
}
/// Whether a part is a file of the mail, not its text nor a container.
/// Images of the text are not told apart here.
pub fn is_file(part: &PartFacts<'_>) -> bool;

/// Whether the formatted view can show the image, by its declared type and size.
pub fn view_shows(mime: &str, size: Option<u64>) -> bool; // calls ImageKind::of_mime

pub fn attachment_name(declared: Option<&str>, mime: &str) -> String;

#[derive(Clone, Copy)]
pub struct DeclaredSize { pub bytes: u64, /** False when it tells little. */ pub reliable: bool }
/// More than 5 % over the limit, for a reliable size only.
pub fn surely_too_large(size: Option<DeclaredSize>) -> bool;

pub enum AttachmentWarning { DangerousMail, RiskyType }
/// `name` is the cleaned one.
pub fn attachment_warning(dangerous: bool, name: &str, mime: &str) -> Option<AttachmentWarning>;

impl ImageKind { pub fn of_mime(mime: &str) -> Option<ImageKind>; } // also image/jpg, any case
```

`INLINE_IMAGE_MAX_BYTES` moves from `ports` to `domain`; `ports` re-exports it.

- [ ] Tests, then code, for `is_file`:
  `multipart/mixed` no, even named; nameless `text/plain`, `text/html`,
  `text/x-amp-html` no; the same marked `attachment` or named, yes; nameless
  `text/calendar`, `application/pdf`, `message/rfc822`, `image/png` yes; types
  in capitals and with parameters (`TEXT/PLAIN; charset=utf-8`) read the same.
- [ ] `attachment_name`:

  | Declared | Type | Name |
  | --- | --- | --- |
  | `facture.pdf` | any | `facture.pdf` |
  | `été \u{202e}fdp.exe` | any | `été fdp.exe` |
  | `a\r\nb\0.txt` | any | `ab.txt` |
  | `../../etc/x:y\z.sh` | any | `_.._etc_x_y_z.sh` |
  | ` x.exe. . ` | any | `x.exe` |
  | none, empty, or `...` | `application/pdf` | `attachment.pdf` |
  | none | `text/calendar` | `invite.ics` |
  | none | `message/rfc822` | `attachment.eml` |
  | none | `application/x-unknown` | `attachment` |
  | `Re: devis` | `message/rfc822` | `Re_ devis.eml` |
  | 300 `a` then `.pdf` | any | 146 `a` then `.pdf` |
  | 300 `a` without a dot | any | 150 `a` |

  The direction characters removed: `U+061C`, `U+200E`, `U+200F`, `U+202A` to
  `U+202E`, `U+2066` to `U+2069`; also `U+200B` and `U+FEFF`, invisible. An
  extension kept by the cut has 16 characters at most, dot excluded. Default
  extensions: pdf, png, gif, jpg, webp, bmp, txt, html, csv, zip, ics, eml.
- [ ] `attachment_warning`: a dangerous mail wins over a risky type; each
  extension of the spec's two lists, in capitals too (one test over a table
  copied from the spec, not from the constant); `facture.pdf.exe` risky,
  `exe.pdf`, `photos.zip`, `exe` (no dot) not; types `application/x-msdownload`,
  `application/x-msdos-program`, `application/x-sh`, `application/java-archive`,
  `application/vnd.android.package-archive`, `application/x-ms-installer`,
  `application/hta`, `text/html`, `application/xhtml+xml`, `image/svg+xml`,
  `text/javascript`, `application/javascript` risky under the name `a.txt`.
- [ ] `surely_too_large`: 52,500,000 reliable no, 52,500,001 yes; unreliable
  200,000,000 no; none no.
- [ ] `view_shows`: `image/png` of 3,000,000 yes, 3,000,001 no, without a size
  yes; `image/svg+xml`, `image/heic`, `application/pdf` no.
- [ ] Commit `feat(domain): tell the attachments of a mail and their risk`.

### Task 2: port, fake and use cases (`ports`, `application`)

**Files:** modify `crates/ports/src/mail_provider.rs`, `lib.rs`;
create `crates/application/src/mails/attachments.rs` (list, prepare, read) and
`attachment_links.rs` (the store); modify `mails/mod.rs`, `deps.rs`,
`testing.rs`, every other `impl MailProvider` (`app/src/loops_e2e.rs`,
`app/src/sync.rs`, `application/src/sync/account.rs`), the three adapters
(stubs returning `Failed { detail: "attachments_not_read" }`, replaced by tasks
3 to 5), and `app` where `Deps` is built.

**Produces:**

```rust
// ports
pub struct ListedAttachment {
    pub id: AttachmentId,
    /// As the mail declares it, decoded, not cleaned.
    pub name: Option<String>,
    pub mime: String,
    pub size: Option<DeclaredSize>,
    /// The HTML of the mail refers to it by `cid:`.
    pub in_html: bool,
    /// A link to a file kept elsewhere: it has no content.
    pub cloud_link: bool,
}
pub enum AttachmentContent { Bytes(Vec<u8>), TooLarge, Gone }
// on MailProvider; NotFound is the mail's
async fn attachments(&self, id: &ProviderMailId) -> Result<Vec<ListedAttachment>, MailProviderError>;
async fn attachment(&self, id: &ProviderMailId, attachment: &AttachmentId, max: usize)
    -> Result<AttachmentContent, MailProviderError>;

// application
pub enum Download { Yes, TooLarge, CloudLink }
pub struct MailAttachment { pub id: AttachmentId, pub name: String, pub size: Option<u64>,
    pub warning: Option<AttachmentWarning>, pub download: Download }
ListAttachments::new(deps).execute(id: MailId) -> Result<Vec<MailAttachment>, AttachmentError>
PrepareAttachment::new(deps).execute(id: MailId, device: DeviceId, attachment: &AttachmentId, confirmed: bool)
    -> Result<PreparedAttachment, AttachmentError>
pub struct PreparedAttachment { pub token: LinkToken, pub expires_at: DateTime<Utc> }
ReadAttachment::new(deps).execute(token: &str) -> Result<Option<Arc<AttachmentFile>>, RepositoryError>
pub struct AttachmentFile { pub name: String, pub bytes: Vec<u8> } // Debug: sizes only
pub enum AttachmentError { NotFound, Missing, UnknownAttachment, CloudLink, TooLarge,
    ConfirmationRequired(AttachmentWarning), Refused, Unavailable, Repository(RepositoryError) }
AttachmentLinks::drop_expired(&self, now: DateTime<Utc>) // called on time by `app`
```

The token of `views.rs` (generation, hash, silent `Debug`) moves to a shared
private module used by both stores; `ViewToken` keeps its name. The
locate-and-retry of `open_view.rs::fetch` becomes a helper of `mailbox.rs`
shared by the three reads.

- [ ] `FakeMailProvider`: `set_attachments(id, Vec<(ListedAttachment, Vec<u8>)>)`,
  moved by `change_id` as `html` is, counted in `calls`; `attachment` honours
  `max`.
- [ ] Tests of the list: order kept; names cleaned; an image `in_html` hidden in
  a formatted mail, listed in a junk one, a phishing one, when it is an SVG and
  when it is over 3,000,000 bytes; warnings; `download` for each case; mail
  unknown `NotFound`; mail `gone` is `Missing` without a call to the mailbox;
  mail moved since the last pass found through `locate`; provider `Unavailable`
  and `Reconnect` as `open_view` tests them, the account marked.
- [ ] Tests of the preparation, in the spec's order of refusals: unknown
  attachment, cloud link, too large by its declared size (content not asked
  for), warning without `confirmed` (content not asked for, for both warnings),
  confirmed works, content larger than declared is `TooLarge`, content gone is
  `UnknownAttachment`. A third preparation waits for one of the first two. A
  read past 2 minutes (`FakeSleeper`) is `Unavailable` and frees its place.
- [ ] Tests of the store and the read: a link works twice, not after 5 minutes;
  not for a revoked device; not for a mail turned phishing, unless confirmed;
  an unknown token gives nothing; the oldest file leaves past 100,000,000 bytes
  and an `Arc` already given stays readable; `drop_expired` frees the bytes
  (`Weak` no longer upgrades); two links to one file both work.
- [ ] `app`: a task calls `drop_expired` every 30 seconds, aborted at the stop
  like `purge`.
- [ ] Commit `feat(app): list and prepare the attachments of a mail`.

### Task 3: Gmail

**Files:** `crates/adapters/gmail/src/{provider,message,http}.rs`,
`tests/read.rs`, `README.md`.

- [ ] List from `format=full` and `parts_of`, through `is_file`. Identifier: the
  `partId`, `root` when empty. Size: `size_of`, reliable. `in_html` from
  `html_parts`, including those Gmail gives apart, read as `fetch_html` does;
  when the HTML cannot be read, `false`.
  Tests: the tree above, whose attached mail is one file; `root`; an image
  referred by the HTML and one not; a part without `attachmentId` but with
  `data` is listed and read.
- [ ] Content: read the mail again, find the part, then `attachments.get` with
  its fresh id. No such part: `Gone`. Decoded bytes over `max`: `TooLarge`,
  the response cut at `max * 4 / 3` plus 64 KiB as it arrives.
  Tests: the `attachmentId` differs between the two reads; an answer longer than
  the cut stops early; 404 on the mail is `NotFound`; 429 then success.
- [ ] README section, commit `feat(gmail): read the attachments of a mail`.

### Task 4: Outlook

**Files:** `crates/adapters/outlook/src/{provider,message,http}.rs`,
`tests/read.rs`, `README.md`.

- [ ] List: the body (`$select=body`) only when an attachment has a `contentId`;
  `/attachments` with `$select=id,name,size,contentType,isInline,
  microsoft.graph.fileAttachment/contentId`, all pages up to
  `ATTACHMENTS_LIMIT`. By `@odata.type`: `fileAttachment` a file,
  `itemAttachment` a `message/rfc822`, `referenceAttachment` a `cloud_link`.
  `isInline` is not trusted. Size reliable, as Graph gives it.
  Tests: the three types, two pages, an inline image referred and one not.
- [ ] Content: `GET .../attachments/{id}/$value` as raw bytes, streamed and cut
  past `max`, with the same token, retry and error handling as `send`. A 404
  is `Gone` when the mail is still there, else `NotFound`.
  Tests: an identifier with `/`, `+` and `=` is escaped in the path; the cut;
  a 401 refreshes the token once; both 404.
- [ ] README section, commit `feat(outlook): read the attachments of a mail`.

### Task 5: IMAP

**Files:** `crates/adapters/imap/src/{provider,connection,fake}.rs`, create
`src/structure.rs`; tests in `provider_tests.rs`; `README.md`.

- [ ] `structure.rs`: from the parsed `BODYSTRUCTURE` to parts with a section
  number, type, name, disposition, content id, encoding and encoded size. A
  single-part mail is section `1`; a `message/rfc822` is one part, not entered;
  a `multipart` nested in another numbers as RFC 3501 says. Names: RFC 2231
  (pieces, charset) and RFC 2047, decoded by `mail-parser` on headers rebuilt
  from the parameters; `filename`, else the `name` of the type.
  Size: base64 three quarters of the encoded one, reliable; quoted-printable
  as encoded, not reliable; others as encoded, reliable.
- [ ] List: `UID FETCH <uid> (BODYSTRUCTURE)`, then the HTML section only when an
  image has a content id. The identifier is the section.
- [ ] Content: `BODY.PEEK[<section>]<0.n>`, `n` the most encoded bytes that `max`
  allows for the encoding, plus one; decoded; `TooLarge` past `max`. The section
  given by the client is one of the structure read again, never put as it is in
  a command. The command may last 2 minutes, not `COMMAND_TIMEOUT`.
- [ ] The fake server answers `BODYSTRUCTURE` and `BODY.PEEK[<section>]<0.n>` of
  the mails it holds.
  Tests: a mail with text, HTML, an inline image, a PDF in base64, an attached
  mail, a quoted-printable text file; the names; a mail that is only a file; an
  unknown section and `1] BODY[` are `Gone` without a command; the mail is not
  marked as read; a file past the first 16 MiB of the message is read.
- [ ] README section, commit `feat(imap): read the attachments of a mail`.

### Task 6: routes and contract (`http`, `api`)

**Files:** create `crates/http/src/attachments.rs`, `tests/attachments.rs`;
modify `lib.rs`, `error.rs`; regenerate `api/openapi.json` (`mise run openapi`)
and the client's types (`npm run` script that `check:contract` names).

```rust
struct AttachmentDto { id: String, name: String, size: Option<u64>,
    warning: Option<AttachmentWarningDto>, download: AttachmentDownloadDto }
enum AttachmentWarningDto { DangerousMail, RiskyType }      // snake_case
enum AttachmentDownloadDto { Yes, TooLarge, CloudLink }     // snake_case
struct NewAttachmentLinkDto { attachment_id: String, #[serde(default)] confirmed: bool }
struct AttachmentLinkDto { url: String, expires_at: DateTime<Utc> }
```

- [ ] New error codes: `attachment_not_found` 404, `attachment_too_large` 413,
  `attachment_not_downloadable` 409. The others exist. An `attachment_id` that
  is not an `AttachmentId` is `attachment_not_found`.
- [ ] Tests: the three routes of the spec; the first two refuse a request
  without a bearer token; each refusal and its code; the download without a
  bearer token, its bytes and every header of the spec; the name `été "1".pdf`
  gives `attachment; filename="_t_ _1_.pdf"; filename*=UTF-8''%C3%A9t%C3%A9%20%221%22.pdf`;
  an unknown, doubled or missing `t` is an empty 404; the token is in no log
  line (as the views test it).
- [ ] Commit `feat(api): list the attachments of a mail and download one`.

### Task 7: real mailboxes, then the end of the branch

- [ ] On Gmail and Outlook throwaway accounts, Dovecot and Bridge
  (`um-test-tools`): invented mails with a PDF, an attached mail, an accented
  name, an inline image and a file of 20 MB; list, download, compare the bytes.
- [ ] `mise run ci`, the end-of-branch agents, the pull request (`Refs #37`: the
  screen closes it).
