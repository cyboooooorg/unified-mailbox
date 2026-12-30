//! What the user corrects in the sorting of a mail, and what they leave out
//! of the statistics.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{AccountId, AuditEntry, MailId, MessageKey, ProviderMailId, Sorting, TagKey};

use crate::RepositoryError;

/// A stored mail as correcting it needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorrectionSubject {
    pub id: MailId,
    pub account: AccountId,
    pub provider_id: ProviderMailId,
    pub message_key: Option<MessageKey>,
    pub subject: String,
    /// Sent by the user, wherever it sits.
    pub sent: bool,
    pub sorting: Sorting,
    /// An action is still to be applied: a pass may be doing so.
    pub pending: bool,
}

/// The answer of [`CorrectionRepository::correct_tag`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagCorrected {
    /// Written, over this sorting.
    Over(Sorting),
    /// There is no such tag any more, or the mail had one and none was asked
    /// for: nothing was written.
    TagRefused,
    /// The mail is not stored any more.
    MailGone,
}

/// Every correction drops, in the same transaction, the move Claude had
/// planned for the mail and had not applied; the archiving of a mute stays.
/// Leaving a mail out of the statistics is not one: it drops nothing.
#[async_trait]
pub trait CorrectionRepository: Send + Sync {
    /// The mails among `ids` that are stored and still in their mailbox, by
    /// id.
    async fn correction_subjects(
        &self,
        ids: &[MailId],
    ) -> Result<Vec<CorrectionSubject>, RepositoryError>;

    /// Stores what [`Sorting::choose`] says of the mail as it is now. The
    /// mailbox already holds the tag, so nothing is left to do of an action
    /// of Claude's. `audit` is written with the changes, when there are any;
    /// `at` is also when the server last wrote the label.
    async fn correct_tag(
        &self,
        id: MailId,
        tag: Option<&TagKey>,
        is_phishing: Option<bool>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<TagCorrected, RepositoryError>;

    /// Sets or clears the phishing flag. The tag of a pending action is still
    /// to be written. Returns whether the flag changed: nothing is written
    /// otherwise.
    async fn flag_phishing(
        &self,
        id: MailId,
        phishing: bool,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;

    /// Gives the verdict `confirmed`, dated `at`, to those of the mails that
    /// are in the junk, received, still in their mailbox and without it; or
    /// takes it back from those in the junk that have it. The tag of a
    /// pending action is still to be written. Returns the ones that changed,
    /// all in one transaction.
    async fn confirm_spam(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        confirmed: bool,
        at: DateTime<Utc>,
    ) -> Result<Vec<MailId>, RepositoryError>;

    /// Leaves these mails out of the statistics, or counts them again. A mail
    /// missing from its mailbox is marked too, since it still counts; one of the
    /// sent folder, already so, unknown, or of an account being removed is left
    /// alone. Returns the ones that changed, by id. `audit` is written once
    /// for each, with its id, its subject and its account, in the same
    /// transaction.
    async fn leave_out(
        &self,
        ids: &[MailId],
        left_out: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError>;

    /// With `settled`, says that nothing more is expected of these mails nor
    /// of the earlier ones of their conversations; otherwise takes that mark
    /// off these mails alone. One already so, unknown, or of an account being
    /// removed is left alone. Returns the ones that changed, by id, the
    /// earlier ones included. `audit` is written once for each changed mail of
    /// `ids`, with its id, its subject and its account, in the same
    /// transaction.
    async fn settle(
        &self,
        ids: &[MailId],
        settled: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError>;
}
