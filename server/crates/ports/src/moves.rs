//! The moves the user asked for, and what undoing them needs.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, AuditEntry, EmailAddress, JobId, Location, MailId, MessageKey, ProviderMailId,
    Reviewed, ThreadId, TrustedPattern, UserMove,
};

use crate::RepositoryError;

/// A stored mail as moving it needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveSubject {
    pub id: MailId,
    pub account: AccountId,
    pub provider_id: ProviderMailId,
    pub message_key: Option<MessageKey>,
    pub subject: String,
    pub location: Location,
    /// Sent by the user, wherever it sits.
    pub sent: bool,
    pub review: Reviewed,
}

/// What decides whether the sender of a mail may be trusted from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustSubject {
    pub account: AccountId,
    pub sender: Option<EmailAddress>,
    /// The mail passed DMARC.
    pub authenticated: bool,
    pub phishing: bool,
    /// Sent by the user, wherever it sits.
    pub sent: bool,
    /// In the junk, and not missing from its mailbox.
    pub in_junk: bool,
}

/// Where a mail was before its move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveOrigin {
    pub location: Location,
    pub review: Reviewed,
}

/// How the move of one mail ended, when it did not take place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveMissed {
    Skipped,
    Failed,
}

/// A mail that moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveDone {
    pub location: Location,
    /// The mail's id after the move: some providers change it.
    pub provider_id: ProviderMailId,
    pub review: Reviewed,
    pub at: DateTime<Utc>,
}

/// The answer of [`MoveRepository::open_undo`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoOpened {
    /// No job of that id moves mails.
    Unknown,
    AlreadyUndone,
    /// The mails moved, or being moved, by account then id.
    Opened(Vec<(AccountId, MailId)>),
}

/// The moves of each job, one row per mail, kept with the job. A row is
/// waiting, being moved, moved, skipped, failed, undone, or dropped by an
/// undo that came first.
#[async_trait]
pub trait MoveRepository: Send + Sync {
    /// Stores the mails `job` is to move, waiting; an unknown id is left
    /// out. Returns those stored, by account then id.
    async fn create(
        &self,
        job: JobId,
        to: UserMove,
        mails: &[MailId],
    ) -> Result<Vec<(AccountId, MailId)>, RepositoryError>;

    /// The mails of `sender` that "archive all" takes: in the inbox of any
    /// account, still in their mailbox, not locked, not sent by the user.
    async fn archivable_from(&self, sender: &EmailAddress) -> Result<Vec<MailId>, RepositoryError>;

    /// The mails of a conversation that muting it archives: those of
    /// [`archivable_from`](Self::archivable_from), by conversation.
    async fn archivable_in(
        &self,
        account: AccountId,
        thread: &ThreadId,
    ) -> Result<Vec<MailId>, RepositoryError>;

    /// `None` for an unknown mail.
    async fn trust_subject(&self, id: MailId) -> Result<Option<TrustSubject>, RepositoryError>;

    /// The mails that trusting `pattern` takes out of the junk of any
    /// account: of a sender it matches, passed DMARC, neither flagged as
    /// phishing nor reviewed, still in their mailbox, not locked, not sent
    /// by the user.
    async fn rescuable(&self, pattern: &TrustedPattern) -> Result<Vec<MailId>, RepositoryError>;

    /// Keeps with `job`, already created, the pattern it began to trust.
    async fn note_trusted(
        &self,
        job: JobId,
        pattern: &TrustedPattern,
    ) -> Result<(), RepositoryError>;

    /// The stored text of the pattern `job` began to trust, if any.
    async fn trusted_by(&self, job: JobId) -> Result<Option<String>, RepositoryError>;

    /// Takes a waiting mail to move it. In the same write, the move
    /// planned for it is dropped (its tag, still to write, is not) and the
    /// mail counts as touched at `at`, so that a listing asked for before
    /// changes nothing. `None` when the mail is not waiting any more, or
    /// is gone.
    async fn begin(
        &self,
        job: JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<MoveSubject>, RepositoryError>;

    /// Records that the mail `job` was moving stayed where it was.
    async fn missed(&self, job: JobId, id: MailId, how: MoveMissed) -> Result<(), RepositoryError>;

    /// Records the move on the mail and on its row, `origin` included,
    /// with `audit`, in one transaction.
    async fn moved(
        &self,
        job: JobId,
        id: MailId,
        origin: MoveOrigin,
        done: MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError>;

    /// Marks the job undone, once, and drops its waiting mails, in one
    /// transaction.
    async fn open_undo(&self, job: JobId, at: DateTime<Utc>)
    -> Result<UndoOpened, RepositoryError>;

    /// Takes a moved mail to put it back, with the same writes on the mail
    /// as [`begin`](Self::begin). `None` when it did not move, or is gone.
    async fn begin_undo(
        &self,
        job: JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<(MoveSubject, UserMove, MoveOrigin)>, RepositoryError>;

    /// Records that the mail is back, on the mail and on its row, with
    /// `audit`, in one transaction.
    async fn undone(
        &self,
        job: JobId,
        id: MailId,
        done: MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError>;
}
