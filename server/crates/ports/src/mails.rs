//! `MailRepository`: the mail the server has processed.
//!
//! One use case writes it: it stores a mail with the classifier's answer
//! and the action planned for it ([`MailRepository::insert`]), then
//! records how the move ended ([`MailRepository::record_action`]). Both
//! take the audit entry of the change so the adapter writes it in the
//! same transaction.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, ActionStatus, AiOutcome, AuditEntry, Category, Classification, Location, MailId,
    MailMeta, MessageKey, PlannedAction, ProviderMailId, Review,
};

use crate::classifier::Billing;
use crate::devices::RepositoryError;

/// The classifier's answer as stored, with the time it was given.
/// `classified_at` is also set for a refusal (the time of the answer).
#[derive(Clone, Debug, PartialEq)]
pub struct StoredClassification {
    pub classification: Classification,
    pub classified_at: DateTime<Utc>,
}

/// What the classifier call used and how it was billed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredUsage {
    pub model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub billing: Billing,
}

/// A mail to store, with the decision taken for it.
#[derive(Clone, Debug)]
pub struct NewMail {
    pub meta: MailMeta,
    pub message_key: Option<MessageKey>,
    /// Already cut to 50,000 characters.
    pub body: String,
    /// Where the mail was when it was processed: Inbox or Junk only.
    pub source: Location,
    /// `Some(Unknown)` for a refusal, `Some(Tag)` for an adopted or
    /// classified mail, `None` otherwise.
    pub category: Option<Category>,
    pub classification: Option<StoredClassification>,
    pub usage: Option<StoredUsage>,
    pub ai_outcome: AiOutcome,
    pub action: Option<PlannedAction>,
    pub action_status: Option<ActionStatus>,
}

/// The outcome of [`MailRepository::insert`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inserted {
    Stored(MailId),
    /// The account already has a mail with this provider id: nothing was
    /// written (a concurrent run stored it first).
    AlreadyKnown,
    /// The account was deleted meanwhile: nothing was written.
    AccountGone,
}

/// How a planned move ended, to record on the stored mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionResult {
    pub status: ActionStatus,
    /// Where the mail sits now.
    pub location: Location,
    /// The mail's id after the move: some providers change it.
    pub provider_id: ProviderMailId,
    pub review: Option<Review>,
    pub at: DateTime<Utc>,
}

/// Why [`MailRepository::record_action`] failed.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// The mail is not stored (any more).
    #[error("mail_not_found")]
    NotFound,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

#[async_trait]
pub trait MailRepository: Send + Sync {
    /// Whether the account already stores a mail with this provider id.
    async fn exists(
        &self,
        account: AccountId,
        id: &ProviderMailId,
    ) -> Result<bool, RepositoryError>;

    /// Stores the mail and, in the same transaction, `audit`, whose
    /// `resource_id` the adapter sets to the new id.
    async fn insert(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Inserted, RepositoryError>;

    /// Records how the planned move ended, with `audit` in the same
    /// transaction.
    async fn record_action(
        &self,
        id: MailId,
        result: ActionResult,
        audit: Option<AuditEntry>,
    ) -> Result<(), RecordError>;
}
