//! What the clients read of the stored mails: a filtered list across every
//! account, and the folders it can be filtered on.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, Category, EmailAddress, FolderPath, FollowUpWindow, Location, MailId, Review,
    SearchText, TagKey,
};

use crate::RepositoryError;

/// The page size of the mail list when the client names none.
pub const MAIL_PAGE_DEFAULT: u16 = 50;
/// The largest page of the mail list.
pub const MAIL_PAGE_MAX: u16 = 200;
/// How many texts, and how many senders, one list is searched for.
pub const SEARCH_TEXTS_MAX: usize = 10;
/// How many mails of a conversation are read at once.
pub const CONVERSATION_MAX: u16 = 100;
/// How many names a listed conversation gives.
pub const PARTICIPANTS_MAX: usize = 3;
/// The characters of the text a listed mail carries.
pub const PREVIEW_MAX_CHARS: usize = 200;

/// A tag to keep, or the mails that have none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagFilter {
    Key(TagKey),
    /// Without a category, or with one the classifier could not name.
    Untagged,
}

/// Where a page starts: strictly after this mail, in the list's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MailPosition {
    pub received_at: DateTime<Utc>,
    pub id: MailId,
}

/// Which mails to list. `locations` and `folders` widen together, the
/// values of `accounts` and of `tags` widen among themselves, `sender` and
/// `from` widen together, and everything else narrows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailListQuery {
    /// Without a location nor a folder: everything but trash, sent and
    /// junk, or everything but trash when `waiting`. A `Location::Folder` belongs in `folders`.
    pub locations: Vec<Location>,
    /// User folders, their subfolders included, whatever the case.
    pub folders: Vec<(AccountId, FolderPath)>,
    pub accounts: Vec<AccountId>,
    pub tags: Vec<TagFilter>,
    /// Only the mails known to be unread.
    pub unread: bool,
    pub locked: bool,
    /// Only the mails of the muted conversations.
    pub muted: bool,
    /// Only the mails missing from their mailbox.
    pub gone: bool,
    /// Leaves out the `spam` tag and what is flagged as phishing.
    pub hide_spam: bool,
    /// Only what is flagged as phishing.
    pub phishing: bool,
    /// Only the mails with a tag: the opposite of [`TagFilter::Untagged`].
    pub tagged: bool,
    /// Only the mails without a tag that the classifier was asked about,
    /// or would have been within its budget.
    pub sort_failed: bool,
    /// Only the mails that wait for the user's answer, one for each
    /// conversation.
    pub to_reply: bool,
    /// Only the mails the user sent that wait for a reply. Without a location
    /// nor a folder, they are searched everywhere but in the trash.
    pub waiting: bool,
    /// Only the mails left out of the statistics, or only the others;
    /// `None` for both.
    pub left_out: Option<bool>,
    /// Only the mails of this address.
    pub sender: Option<EmailAddress>,
    /// The mails whose sender, name or address, has every word of one of
    /// these. A word finds those it starts, whatever the case and accents.
    pub from: Vec<SearchText>,
    /// Only the mails that have every word of each of these in their
    /// subject, sender, body or summary.
    pub text: Vec<SearchText>,
    /// Received at or after.
    pub since: Option<DateTime<Utc>>,
    /// Received strictly before.
    pub until: Option<DateTime<Utc>>,
    pub before: Option<MailPosition>,
    /// 1 to [`MAIL_PAGE_MAX`].
    pub limit: u16,
}

impl Default for MailListQuery {
    fn default() -> Self {
        MailListQuery {
            locations: Vec::new(),
            folders: Vec::new(),
            accounts: Vec::new(),
            tags: Vec::new(),
            unread: false,
            locked: false,
            muted: false,
            gone: false,
            hide_spam: false,
            phishing: false,
            tagged: false,
            sort_failed: false,
            to_reply: false,
            waiting: false,
            left_out: None,
            sender: None,
            from: Vec::new(),
            text: Vec::new(),
            since: None,
            until: None,
            before: None,
            limit: MAIL_PAGE_DEFAULT,
        }
    }
}

/// A mail as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailSummary {
    pub id: MailId,
    pub account: AccountId,
    pub received_at: DateTime<Utc>,
    pub sender: Option<EmailAddress>,
    pub sender_name: Option<String>,
    pub recipients: Vec<EmailAddress>,
    pub subject: String,
    pub location: Location,
    /// Sent by the user, wherever it sits.
    pub sent: bool,
    /// `None` when it was never classified.
    pub category: Option<Category>,
    pub is_phishing: bool,
    /// `None` when the server does not know.
    pub is_read: Option<bool>,
    pub locked: bool,
    /// Its conversation is muted.
    pub muted: bool,
    pub gone: bool,
    /// In the junk, and the user said that it is spam.
    pub spam_confirmed: bool,
    /// The user left it out of the statistics.
    pub left_out: bool,
    /// It waits for the user's answer.
    pub to_reply: bool,
    /// Sent by the user, it waits for a reply.
    pub waiting: bool,
    pub summary: Option<String>,
    /// The start of the text, at most [`PREVIEW_MAX_CHARS`] characters.
    pub preview: String,
}

/// One mail as its reader shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailDetail {
    pub mail: MailSummary,
    /// The mail passed DMARC.
    pub authenticated: bool,
    /// The classifier's reason.
    pub reason: Option<String>,
    /// When it went missing from its mailbox.
    pub gone_since: Option<DateTime<Utc>>,
    /// The stored text; `None` when none was stored.
    pub text: Option<String>,
    /// First seen in the junk folder.
    pub seen_in_junk: bool,
    pub review: Option<Review>,
    /// `None` when the user did not correct its tag.
    pub corrected: Option<Corrected>,
}

/// What a corrected mail was sorted into before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Corrected {
    /// `None` when it had no tag.
    pub from: Option<TagKey>,
    /// Claude had chosen that tag; the mailbox held it otherwise.
    pub by_claude: bool,
}

/// A page of the list: newest first, then the highest id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailListPage {
    pub items: Vec<MailSummary>,
    /// The mails that match, on every page.
    pub total: u64,
    /// `None` on the last page.
    pub next: Option<MailPosition>,
}

/// The mails of one conversation: an account and the thread id of its
/// provider. A mail without a thread id is alone in its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    /// The newest [`CONVERSATION_MAX`], oldest first.
    pub mails: Vec<MailSummary>,
    /// All of them, those not in `mails` included.
    pub total: u64,
}

/// A conversation as the grouped list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationSummary {
    /// Names the conversation: its oldest mail stored.
    pub id: MailId,
    /// Those that match the list's filters, newest first: at least one.
    pub mails: Vec<MailSummary>,
    /// All of its mails; as for the next two, those in the trash are left
    /// out unless they are in `mails`.
    pub count: u64,
    /// Who else wrote, by name or address: the last
    /// [`PARTICIPANTS_MAX`], in order of first appearance.
    pub participants: Vec<String>,
    /// One of its mails was sent by the user.
    pub user_wrote: bool,
}

/// A page of conversations, by their newest mail that matches: newest first,
/// then the highest id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversationListPage {
    pub items: Vec<ConversationSummary>,
    /// The conversations with a mail that matches, on every page.
    pub total: u64,
    /// `None` on the last page.
    pub next: Option<MailPosition>,
}

/// The mails that carry one tag, or none (`None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagCount {
    pub tag: Option<TagKey>,
    pub count: u64,
}

/// How many mails match a list's filters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailCounts {
    pub total: u64,
    /// The tags with a mail, most mails first, then by key. Adds up to
    /// `total`.
    pub tags: Vec<TagCount>,
}

/// How many mails one address sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenderCount {
    pub address: EmailAddress,
    /// The name on the newest of these mails, when it has one.
    pub name: Option<String>,
    pub count: u64,
}

/// A user folder that holds at least one mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailFolder {
    pub account: AccountId,
    pub path: FolderPath,
}

/// The reads of the mail screens. An account being removed never shows. The
/// window says when a mail is to reply, or waits for a reply.
#[async_trait]
pub trait MailQueries: Send + Sync {
    async fn list(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<MailListPage, RepositoryError>;

    /// The conversations of what [`list`](Self::list) gives for the same
    /// query; `before` and `limit` are about conversations.
    async fn conversations(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<ConversationListPage, RepositoryError>;

    /// Counts what [`list`](Self::list) gives for the same query, over all
    /// its pages: `before` and `limit` change nothing.
    async fn counts(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<MailCounts, RepositoryError>;

    /// Who sent what [`list`](Self::list) gives for the same query, over
    /// all its pages: most mails first, then by address. At most `limit`
    /// senders; `before` changes nothing. Leaves out the mails without a
    /// sender.
    async fn senders(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<Vec<SenderCount>, RepositoryError>;

    /// By account, then by path; the mails missing from their mailbox do
    /// not count.
    async fn folders(&self) -> Result<Vec<MailFolder>, RepositoryError>;

    /// `None` for an unknown mail, or one whose account is being removed.
    async fn detail(
        &self,
        id: MailId,
        window: &FollowUpWindow,
    ) -> Result<Option<MailDetail>, RepositoryError>;

    /// The conversation of a mail, those the user sent included. Leaves out
    /// what is in the trash, except the mail asked for. `None` as for
    /// [`detail`](Self::detail).
    async fn conversation(
        &self,
        id: MailId,
        window: &FollowUpWindow,
    ) -> Result<Option<Conversation>, RepositoryError>;
}
