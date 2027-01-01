//! [`MailProvider`]: one mailbox, whatever the provider.
//!
//! Gmail, Outlook and IMAP implement the same port. The application never
//! sees a provider's labels, folders or ids: it passes [`Location`]s,
//! [`Move`]s and [`ProviderMailId`]s, and each adapter maps them.
//!
//! No method deletes a mail: [`Move`] has no `Delete` variant, spam goes
//! to the provider's spam folder and confirmed spam to its trash.
//!
//! Errors carry codes in `detail`, never mail content or a secret.
//!
//! [`MailHtml`] is the raw HTML of a mail, hostile data: it is sanitized
//! before it is shown, and never logged.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, AttachmentId, DeclaredSize, EmailAddress, FolderPath, ImageKind, Inventoried,
    InventoryComplete, Located, Location, MailMeta, MessageKey, Move, ProviderMailId, TagKey,
};
use thiserror::Error;

use crate::devices::RepositoryError;
use crate::secret::Secret;

/// What an account needs to reach its mailbox, opaque to the application:
/// the adapter that issued it knows how to read it (for Gmail, the refresh
/// token). `Debug` never shows it.
#[derive(Clone)]
pub struct ProviderCredentials(Secret);

/// Whether both hold the same value: to tell refused credentials from
/// newer ones.
impl PartialEq for ProviderCredentials {
    fn eq(&self, other: &Self) -> bool {
        self.expose() == other.expose()
    }
}

impl Eq for ProviderCredentials {}

impl ProviderCredentials {
    pub fn new(secret: Secret) -> Self {
        Self(secret)
    }

    /// The credentials' value. Never log or store the result outside the
    /// credentials column.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl fmt::Debug for ProviderCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProviderCredentials(***)")
    }
}

/// Which part of the mailbox [`MailProvider::list`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListScope {
    Inbox,
    Junk,
    Sent,
}

/// One mail of a listing: enough to decide whether to fetch it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub id: ProviderMailId,
    /// The Message-ID, when the provider lists it without a fetch.
    pub key: Option<MessageKey>,
    /// The read state, `None` when the provider could not tell it (for
    /// Gmail: absent from a cut unread listing). The caller keeps what
    /// it stored.
    pub is_read: Option<bool>,
}

/// A listing, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub items: Vec<Listed>,
    /// `false` when the provider had more mail than `limit`: the caller
    /// must not conclude that a mail missing from `items` is gone. It
    /// covers presence only: the read state is per item
    /// ([`Listed::is_read`]).
    pub complete: bool,
}

/// What became of a lock sent to the mailbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockWritten {
    /// The mailbox holds the state asked for.
    Yes,
    /// The mailbox cannot hold it where the mail is (an IMAP folder that
    /// takes no keyword): nothing changed there.
    Unsupported,
}

/// The ids of the locked mails.
///
/// No `Default`: an empty default would read as a cut listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedIds {
    pub ids: Vec<ProviderMailId>,
    /// `false` when the provider cut the listing: a caller must not treat
    /// an id absent from `ids` as unlocked.
    pub complete: bool,
}

/// The mails under each tool label read: a key, and the mails that
/// carry it. A mail carrying several tags is in several sets.
///
/// One set per label, rather than keys per mail, holds each id once:
/// the listing reaches 1,000,000 ids at Gmail's guard.
///
/// No `Default`: an empty default would read as a complete listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tagged {
    /// One entry per tool label read, in reading order. Two labels
    /// whose keys differ only in case are two entries; the caller
    /// compares keys as `box_tag` does.
    pub keys: Vec<(String, HashSet<ProviderMailId>)>,
    /// `false` when the provider cut the listing: a mail absent from
    /// every set may carry a tag, and the caller concludes nothing for
    /// it.
    pub complete: bool,
}

/// Every mail of a mailbox, with what the provider could say of each.
///
/// No `Default`: an empty default would read as a complete inventory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub mails: Vec<Inventoried>,
    /// What the inventory covered: the caller concludes nothing about
    /// what it did not reach.
    pub complete: InventoryComplete,
}

/// A mail read in full.
#[derive(Clone, Debug)]
pub struct FetchedMail {
    pub meta: MailMeta,
    pub message_key: Option<MessageKey>,
    /// Plain text, whole. Mail content is untrusted data.
    pub body: String,
    /// The key of the tag the mail carries in the mailbox, as stored by
    /// the provider (`None` when it carries none). It may name a tag that
    /// no longer exists: the caller checks it.
    pub tag: Option<String>,
    /// Whether the mail carries a `List-Unsubscribe` header: a hint that
    /// it is a newsletter, shown to the classifier.
    pub has_unsubscribe: bool,
}

/// The most bytes of HTML kept of a mail.
pub const HTML_MAX_BYTES: usize = 16 * 1024 * 1024;
pub use domain::{INLINE_IMAGE_MAX_BYTES, INLINE_IMAGES_MAX, INLINE_IMAGES_MAX_BYTES};

/// The longest the inline images of one mail are read for; past it the mail
/// is returned with those already read. An image never costs the mail.
pub const INLINE_IMAGES_TIMEOUT: Duration = Duration::from_secs(10);

/// Cuts `html` to [`HTML_MAX_BYTES`], on a character boundary. Returns
/// whether it was whole.
pub fn cut_html(html: &mut String) -> bool {
    let whole = html.len() <= HTML_MAX_BYTES;
    if !whole {
        html.truncate(html.floor_char_boundary(HTML_MAX_BYTES));
    }
    whole
}

/// An image the HTML of a mail shows by `cid:`. Untrusted data.
#[derive(Clone, PartialEq, Eq)]
pub struct InlineImage {
    /// Without angle brackets.
    pub content_id: String,
    /// The file of the mail it is, as [`MailProvider::attachments`] names it;
    /// `None` when that is no valid identifier.
    pub file: Option<AttachmentId>,
    /// Told by the bytes.
    pub kind: ImageKind,
    pub bytes: Vec<u8>,
}

/// Sizes only: the content is the mail's.
impl fmt::Debug for InlineImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InlineImage")
            .field("kind", &self.kind)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// The HTML of a mail, raw and hostile: never shown before it is sanitized,
/// never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct MailHtml {
    pub html: String,
    /// The images the HTML refers to, within the limits.
    pub images: Vec<InlineImage>,
    /// `false` when the mail was cut.
    pub complete: bool,
}

/// Sizes only: the content is the mail's.
impl fmt::Debug for MailHtml {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailHtml")
            .field("html_bytes", &self.html.len())
            .field("images", &self.images)
            .field("complete", &self.complete)
            .finish()
    }
}

/// The inline images of one mail, within the limits, the same for every
/// adapter. One that breaks a limit is left out, not the mail.
#[derive(Debug, Default)]
pub struct InlineImages {
    images: Vec<InlineImage>,
    bytes: usize,
    requests: usize,
}

impl InlineImages {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an image of `size` bytes under `content_id` would be kept,
    /// if its bytes are an image: asked before it is read.
    pub fn accepts(&self, content_id: &str, size: usize) -> bool {
        self.images.len() < INLINE_IMAGES_MAX
            && size <= INLINE_IMAGE_MAX_BYTES
            && size <= INLINE_IMAGES_MAX_BYTES.saturating_sub(self.bytes)
            && self.images.iter().all(|i| i.content_id != content_id)
    }

    /// Keeps the image, which is `file` of the mail, if the limits allow and
    /// its bytes are an [`ImageKind`]. Returns whether it was kept.
    pub fn add(&mut self, content_id: &str, file: Option<AttachmentId>, bytes: Vec<u8>) -> bool {
        let Some(kind) = ImageKind::of(&bytes) else {
            return false;
        };
        if !self.accepts(content_id, bytes.len()) {
            return false;
        }
        self.bytes += bytes.len();
        self.images.push(InlineImage {
            content_id: content_id.to_owned(),
            file,
            kind,
            bytes,
        });
        true
    }

    /// [`Self::accepts`] for an image that takes a request to read: each
    /// yes counts, whatever comes of it, and at most
    /// [`INLINE_IMAGES_MAX`] are given, so that a mail cannot cause
    /// requests without end.
    pub fn may_request(&mut self, content_id: &str, size: usize) -> bool {
        let may = self.requests < INLINE_IMAGES_MAX && self.accepts(content_id, size);
        self.requests += usize::from(may);
        may
    }

    /// No more requests: the service is rate limiting or out.
    pub fn stop_requests(&mut self) {
        self.requests = INLINE_IMAGES_MAX;
    }

    pub fn into_vec(self) -> Vec<InlineImage> {
        self.images
    }
}

/// The files of a mail, in its order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedAttachments {
    pub files: Vec<ListedAttachment>,
    /// `false` when a limit of the adapter may have left files out.
    pub complete: bool,
}

/// One file of a mail, as its mailbox tells it: facts only, the rules are
/// the application's. Untrusted data.
#[derive(Clone, PartialEq, Eq)]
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

/// Neither the name nor the type: they are the mail's.
impl fmt::Debug for ListedAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListedAttachment")
            .field("id", &self.id)
            .field("size", &self.size)
            .field("in_html", &self.in_html)
            .field("cloud_link", &self.cloud_link)
            .finish_non_exhaustive()
    }
}

/// What a mailbox gives for one file.
#[derive(Clone, PartialEq, Eq)]
pub enum AttachmentContent {
    /// Decoded, within the limit asked for.
    Bytes(Vec<u8>),
    /// More bytes than asked for.
    TooLarge,
    /// The mail has no such file.
    Gone,
}

/// Sizes only: the content is the mail's.
impl fmt::Debug for AttachmentContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes(bytes) => write!(f, "Bytes({})", bytes.len()),
            Self::TooLarge => f.write_str("TooLarge"),
            Self::Gone => f.write_str("Gone"),
        }
    }
}

/// An account just connected through OAuth.
#[derive(Clone, Debug)]
pub struct ConnectedAccount {
    pub email: EmailAddress,
    pub credentials: ProviderCredentials,
}

/// Why a provider call failed. `detail` is a code for logs: it never
/// holds mail content or a secret.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum MailProviderError {
    /// The service's fault (network, rate limit, outage): try again
    /// later, not before `retry_at` when the service says when.
    #[error("mail provider unavailable: {detail}")]
    Unavailable {
        detail: String,
        retry_at: Option<DateTime<Utc>>,
    },
    /// The credentials no longer work: the user must connect the account
    /// again. The caller clears the account's credentials, only while they
    /// are still the `refused` ones.
    #[error("mail provider needs a reconnection: {detail}")]
    Reconnect {
        detail: String,
        /// The refused credentials, as last known to be stored: they may
        /// be newer than those the provider was opened with. `None` when
        /// the adapter cannot tell which ones failed, or when none were
        /// stored yet (a code exchange).
        refused: Option<ProviderCredentials>,
    },
    /// The mail, or what a call names, does not exist (any more).
    #[error("mail provider: not found")]
    NotFound,
    /// The provider refused the request as invalid: retrying will not
    /// help.
    #[error("mail provider rejected the request: {detail}")]
    Rejected { detail: String },
    /// The mail is too large to be read whole, where it must be: retrying
    /// will not help.
    #[error("mail provider: the mail is too large")]
    TooLarge,
    /// Anything else.
    #[error("mail provider failed: {detail}")]
    Failed { detail: String },
}

impl MailProviderError {
    /// Names `credentials` as the refused ones on a `Reconnect`; any other
    /// error is left as it is.
    pub fn refusing(self, credentials: &ProviderCredentials) -> Self {
        match self {
            Self::Reconnect { detail, .. } => Self::Reconnect {
                detail,
                refused: Some(credentials.clone()),
            },
            other => other,
        }
    }
}

/// Where a provider writes back credentials its service rotated, for the
/// next [`MailConnector::open`] to read.
#[async_trait]
pub trait CredentialsSink: Send + Sync {
    /// Replaces `previous` by `new`. `previous` is the last value known to
    /// be stored, which may be older than the last one held; `false` when
    /// something else is stored, and nothing is written.
    async fn store(
        &self,
        account: AccountId,
        previous: &ProviderCredentials,
        new: &ProviderCredentials,
    ) -> Result<bool, RepositoryError>;
}

/// Builds the [`MailProvider`] of an account from its credentials.
#[async_trait]
pub trait MailConnector: Send + Sync {
    /// `credentials` are those just read from the store; `sink` receives
    /// their replacement when the service rotates them. An adapter whose
    /// credentials never change ignores it.
    async fn open(
        &self,
        account: AccountId,
        credentials: ProviderCredentials,
        sink: Arc<dyn CredentialsSink>,
    ) -> Result<Arc<dyn MailProvider>, MailProviderError>;
}

/// The `Rejected` detail of [`OAuthConnector::exchange`] when the user
/// did not grant a required permission.
pub const SCOPE_MISSING: &str = "scope_missing";

/// Connects an account through OAuth with PKCE.
#[async_trait]
pub trait OAuthConnector: Send + Sync {
    /// The URL the user opens to grant access; `state` and
    /// `code_challenge` come from the caller.
    fn authorize_url(&self, state: &str, code_challenge: &str) -> String;

    /// Trades the authorization code for the account's address and
    /// credentials. A grant that lacks a required permission is
    /// `Rejected` with [`SCOPE_MISSING`].
    async fn exchange(
        &self,
        code: &str,
        code_verifier: &str,
    ) -> Result<ConnectedAccount, MailProviderError>;

    /// Withdraws the grant at the provider.
    async fn revoke(&self, credentials: &ProviderCredentials) -> Result<(), MailProviderError>;
}

/// How the connection to a mail server is encrypted. There is no
/// plain-text mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerTls {
    /// TLS from the first byte.
    Tls,
    /// Plain text upgraded with `STARTTLS` before the login.
    StartTls,
}

/// What the user gives to connect an account by password. `Debug` never
/// shows the password.
#[derive(Clone, Debug)]
pub struct PasswordLogin {
    pub host: String,
    pub port: u16,
    pub tls: ServerTls,
    pub username: String,
    pub password: Secret,
    /// The only certificate to accept, by its SHA-256 in hexadecimal, for a
    /// self-signed one the user confirmed. `None`: the usual verification.
    pub certificate: Option<String>,
    /// The server whose `Authentication-Results` headers are believed.
    pub authserv_id: Option<String>,
}

/// Why an account could not be connected by password. `detail` and `field`
/// are codes: they never hold what the server or the user wrote.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ConnectFailure {
    /// The server showed another certificate than the one to accept. No
    /// login was sent: the user may confirm this one.
    #[error("unknown certificate")]
    CertificateUnknown { fingerprint: String },
    #[error("login refused")]
    LoginRefused,
    /// The server lacks something the provider needs.
    #[error("server unsupported: {detail}")]
    Unsupported { detail: String },
    #[error("invalid field: {field}")]
    Invalid { field: &'static str },
    /// The server cannot be reached or used now.
    #[error("server unavailable: {detail}")]
    Unavailable { detail: String },
}

/// Connects an account with a user name and a password.
#[async_trait]
pub trait PasswordConnector: Send + Sync {
    /// Checks that the server can be used and accepts `login`, and returns
    /// the credentials to store. Sends the login once at most, and only
    /// over an encrypted connection.
    async fn connect(&self, login: &PasswordLogin) -> Result<ProviderCredentials, ConnectFailure>;
}

/// One mailbox.
#[async_trait]
pub trait MailProvider: Send + Sync {
    /// Lists the mail of `scope` received at or after `since`, newest
    /// first, at most `limit` of it. `since` applies here only:
    /// [`inventory`](Self::inventory) has none.
    async fn list(
        &self,
        scope: ListScope,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Listing, MailProviderError>;

    /// Reads one mail in full.
    async fn fetch(&self, id: &ProviderMailId) -> Result<FetchedMail, MailProviderError>;

    /// The HTML of a mail, raw, and the images it refers to by `cid:`;
    /// `None` when it has no HTML part. The mailbox is not changed.
    ///
    /// The HTML is cut at [`HTML_MAX_BYTES`] and the images follow the
    /// limits of [`InlineImages`]; one that cannot be read is left out, and
    /// after a rate limit or an outage no other is asked for. A
    /// refused credential or a mail gone fails the whole call.
    async fn fetch_html(&self, id: &ProviderMailId) -> Result<Option<MailHtml>, MailProviderError>;

    /// The files of a mail, in its order: the parts `domain::is_file` takes,
    /// the images of its text included. The mailbox is not changed.
    /// `NotFound` when the mail is not there.
    async fn attachments(
        &self,
        id: &ProviderMailId,
    ) -> Result<ListedAttachments, MailProviderError>;

    /// The content of one file, by an identifier
    /// [`attachments`](Self::attachments) gave: `TooLarge` past `max` bytes,
    /// `Gone` when the mail has no such file. The mailbox is not changed.
    /// `NotFound` when the mail is not there.
    async fn attachment(
        &self,
        id: &ProviderMailId,
        attachment: &AttachmentId,
        max: usize,
    ) -> Result<AttachmentContent, MailProviderError>;

    /// Where the mail is now, looked up by `id` and, on a provider where
    /// ids change (Outlook, IMAP: #27, #28), by the message `key`.
    /// `NotFound` when neither finds the mail. [`Located::id`] may differ
    /// from `id`, and the caller stores it.
    async fn locate(
        &self,
        id: &ProviderMailId,
        key: Option<&MessageKey>,
    ) -> Result<Located, MailProviderError>;

    /// Moves a mail. `from` is where the caller knows it sits (its stored
    /// location); an adapter need not read the mail first.
    ///
    /// After the move, [`fetch`](Self::fetch) reports `to` as the mail's
    /// location: the provider leaves the mail in the target place and in
    /// none of the places a location is read from, whatever `from` was.
    /// On a provider where a mail sits in one folder (Outlook, IMAP) it
    /// moves there. On a label-based one (Gmail) the move adds the
    /// target's label and removes the inbox, the spam and the label of
    /// `from` when it is a folder; the mail's other user labels stay. A
    /// move from the trash restores the mail first.
    ///
    /// Returns the mail's id after the move, which differs from `id` on
    /// providers that change it (Outlook, IMAP).
    async fn move_to(
        &self,
        id: &ProviderMailId,
        from: &Location,
        to: &Move,
    ) -> Result<ProviderMailId, MailProviderError>;

    /// Sets the mail's tag, replacing any other tag of the tool; `None`
    /// removes it.
    async fn set_tag(
        &self,
        id: &ProviderMailId,
        tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError>;

    /// Sets `tag` on every mail of `ids`, replacing any other tag of the
    /// tool on them, as `set_tag` does for one mail. All or nothing as far
    /// as the caller knows: an error says nothing about which mails were
    /// written, and the caller may retry them one by one. An
    /// implementation need not report an id the provider ignored (Gmail
    /// ignores a deleted mail where `set_tag` answers `NotFound`); the
    /// mail counts as written until the next sync. Empty `ids`:
    /// `Ok(())` with no call. The default loops over `set_tag` and stops
    /// at the first error.
    async fn set_tag_many(
        &self,
        ids: &[ProviderMailId],
        tag: &TagKey,
    ) -> Result<(), MailProviderError> {
        for id in ids {
            self.set_tag(id, Some(tag)).await?;
        }
        Ok(())
    }

    /// Locks or unlocks a mail: a locked mail is never moved by a rule or
    /// a classification.
    async fn set_locked(
        &self,
        id: &ProviderMailId,
        locked: bool,
    ) -> Result<LockWritten, MailProviderError>;

    /// Marks a mail read or unread.
    async fn set_read(&self, id: &ProviderMailId, read: bool) -> Result<(), MailProviderError>;

    /// The mails that carry a tool tag, live or not, wherever they are:
    /// inbox, archive, spam and trash; the caller tells live keys from
    /// the label of a deleted tag.
    ///
    /// `keys` are the keys of the live tags. An adapter may list only
    /// those (Outlook: it cannot enumerate the labels in use), or ignore
    /// them and list every tool label it has (Gmail).
    ///
    /// Every adapter lists per tool label (Gmail: a label; Outlook: a
    /// category; IMAP: a keyword or a folder) and returns one set per
    /// label read, the mails under it each once. A label with no mail
    /// may be left out or given an empty set: the caller reads both the
    /// same.
    ///
    /// A provider may cap the listing (Gmail: 1,000,000 ids per listing,
    /// the tag labels together); a listing cut by its cap is returned as
    /// far as it goes (the set being read when the cap is hit included)
    /// and logged as a warning, without mail ids, and `complete` is
    /// `false`: a mail absent from such a listing may carry
    /// a tag, and the caller concludes nothing for it.
    async fn tagged(&self, keys: &[TagKey]) -> Result<Tagged, MailProviderError>;

    /// The ids of the locked mails, wherever they are: inbox, archive,
    /// spam and trash.
    ///
    /// A provider may cap the listing (Gmail: 1,000,000 ids); a listing cut
    /// by its cap is returned as far as it goes with `complete: false`
    /// and logged as a warning, without mail ids. A caller must not treat
    /// an absent id as unlocked when the listing is not complete.
    async fn locked_ids(&self) -> Result<LockedIds, MailProviderError>;

    /// Every message id of the mailbox, spam and trash included, with
    /// its location and read state, at most `limit` per listing the
    /// provider makes. Nothing is fetched. `complete` says what the
    /// inventory covered; a caller only trusts a missing mail when
    /// `complete.present` is `true`. The Sent folder is part of the
    /// mailbox: a stored sent mail absent from a complete inventory is
    /// pruned like any other (#30). Outlook and IMAP list every folder
    /// (#27, #28).
    ///
    /// Drafts and chats are not part of the inventory (Gmail: every
    /// listing it makes excludes them, labelled or not, #31). A mail in
    /// the inventory with no folder or label of its own is taken as
    /// archived, so a draft or chat listed there would look archived. No stored mail is a draft
    /// or a chat, so the resync prune is unaffected.
    async fn inventory(&self, limit: usize) -> Result<Inventory, MailProviderError>;

    /// The user's folders.
    async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_debug_hides_the_value() {
        let c = ProviderCredentials::new(Secret::new("r-test".into()));
        let out = format!("{:?}", c);
        assert_eq!(out, "ProviderCredentials(***)");
        assert!(!out.contains("r-test"));
        assert_eq!(c.clone().expose(), "r-test");
    }

    #[test]
    fn refusing_names_the_credentials_of_a_reconnect_only() {
        let c = ProviderCredentials::new(Secret::new("r-test".into()));
        let refused = |refused| MailProviderError::Reconnect {
            detail: "x".into(),
            refused,
        };

        let named = refused(None).refusing(&c);

        assert_eq!(named, refused(Some(c.clone())));
        assert!(!format!("{named:?} {named}").contains("r-test"));
        assert_eq!(
            MailProviderError::NotFound.refusing(&c),
            MailProviderError::NotFound
        );
    }

    /// PNG bytes of `size` in all.
    fn png(size: usize) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(size, 0);
        bytes
    }

    #[test]
    fn an_image_is_kept_with_its_id_and_the_kind_of_its_bytes() {
        let mut images = InlineImages::new();
        let file = |id| AttachmentId::new(id).ok();
        assert!(images.add("a@b", file("1.2"), png(20)));
        assert!(!images.add("svg@b", None, b"<svg/>".to_vec()));
        assert!(!images.add("a@b", file("1.3"), png(20)), "one image per id");
        assert!(!images.accepts("a@b", 20));
        assert_eq!(
            images.into_vec(),
            [InlineImage {
                content_id: "a@b".into(),
                file: file("1.2"),
                kind: ImageKind::Png,
                bytes: png(20),
            }]
        );
    }

    #[test]
    fn an_image_past_its_limit_is_left_out() {
        let mut images = InlineImages::new();
        assert!(images.accepts("a", INLINE_IMAGE_MAX_BYTES));
        assert!(!images.accepts("a", INLINE_IMAGE_MAX_BYTES + 1));
        assert!(!images.add("a", None, png(INLINE_IMAGE_MAX_BYTES + 1)));
        assert!(images.add("b", None, png(INLINE_IMAGE_MAX_BYTES)));
    }

    #[test]
    fn the_images_of_a_mail_have_a_limit_in_all() {
        let mut images = InlineImages::new();
        assert!(images.add("a", None, png(3_000_000)));
        assert!(images.add("b", None, png(3_000_000)));
        assert!(!images.accepts("c", 2_000_001));
        assert!(!images.add("c", None, png(2_000_001)));
        // A smaller one still fits, up to the limit.
        assert!(images.accepts("d", 2_000_000));
        assert!(images.add("d", None, png(2_000_000)));
        assert!(!images.add("e", None, png(8)));
        assert_eq!(images.into_vec().len(), 3);
    }

    #[test]
    fn a_mail_has_a_limit_of_images() {
        let mut images = InlineImages::new();
        for i in 0..INLINE_IMAGES_MAX {
            assert!(images.add(&i.to_string(), None, png(8)), "{i}");
        }
        assert!(!images.accepts("more", 8));
        assert!(!images.add("more", None, png(8)));
        assert_eq!(images.into_vec().len(), 50);
    }

    #[test]
    fn a_mail_has_a_limit_of_image_requests() {
        let mut images = InlineImages::new();
        // Refused without a request: they do not count.
        assert!(!images.may_request("big", INLINE_IMAGE_MAX_BYTES + 1));
        for i in 0..INLINE_IMAGES_MAX {
            assert!(images.may_request(&i.to_string(), 8), "{i}");
        }
        assert!(!images.may_request("more", 8));
        // An image that needs no request is still kept.
        assert!(images.add("here", None, png(8)));
    }

    #[test]
    fn no_image_is_requested_once_stopped() {
        let mut images = InlineImages::new();
        images.stop_requests();
        assert!(!images.may_request("a", 8));
        assert!(images.add("here", None, png(8)));
    }

    #[test]
    fn html_is_cut_on_a_character_boundary() {
        let mut whole = "a".repeat(HTML_MAX_BYTES);
        assert!(cut_html(&mut whole));
        assert_eq!(whole.len(), HTML_MAX_BYTES);

        // The last character straddles the limit.
        let mut long = "a".repeat(HTML_MAX_BYTES - 1) + "é";
        assert!(!cut_html(&mut long));
        assert_eq!(long.len(), HTML_MAX_BYTES - 1);
    }

    #[test]
    fn a_file_of_a_mail_never_shows_in_debug() {
        let listed = ListedAttachment {
            id: AttachmentId::new("2").unwrap(),
            name: Some("secret name.pdf".into()),
            mime: "application/secret".into(),
            size: None,
            in_html: false,
            cloud_link: false,
        };
        assert!(!format!("{listed:?}").contains("secret"));
        let content = AttachmentContent::Bytes(b"secret words".to_vec());
        assert_eq!(format!("{content:?}"), "Bytes(12)");
    }

    #[test]
    fn the_html_of_a_mail_never_shows_in_debug() {
        let mail = MailHtml {
            html: "<p>secret words</p>".into(),
            images: vec![InlineImage {
                content_id: "secret-id@example.com".into(),
                file: AttachmentId::new("PRIVATE").ok(),
                kind: ImageKind::Png,
                bytes: png(11),
            }],
            complete: true,
        };
        assert_eq!(
            format!("{mail:?}"),
            "MailHtml { html_bytes: 19, images: [InlineImage { kind: Png, bytes: 11 }], \
             complete: true }"
        );
    }

    #[test]
    fn unavailable_error_shows_its_code() {
        let e = MailProviderError::Unavailable {
            detail: "x".into(),
            retry_at: None,
        };
        assert!(e.to_string().contains('x'));
    }
}
