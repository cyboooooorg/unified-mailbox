//! `MailRepository`: the mail the server has processed.
//!
//! One use case writes it: it stores a mail with the classifier's answer
//! and the action planned for it ([`MailRepository::insert`]), then
//! records how the move ended ([`MailRepository::record_action`]). Both
//! take the audit entry of the change so the adapter writes it in the
//! same transaction.

use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, ActionOrigin, ActionStatus, AiOutcome, AuditEntry, Category, Classification,
    Location, MailId, MailMeta, MailUpdate, MessageKey, PlannedAction, ProviderMailId, Review,
    Stored, TagKey, ThreadId,
};

use crate::classifier::Billing;
use crate::devices::RepositoryError;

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
    /// Where the mail was when it was processed: Inbox or Junk, or Sent
    /// for a mail the user sent, stored without classification (#30).
    pub source: Location,
    /// `Some(Unknown)` for a refusal, `Some(Tag)` for an adopted or
    /// classified mail, `None` otherwise.
    pub category: Option<Category>,
    pub classification: Option<Classification>,
    /// When the classifier answered: set for a classified, refused or
    /// truncated mail (a refusal has no `classification`), `None` otherwise.
    pub classified_at: Option<DateTime<Utc>>,
    pub usage: Option<StoredUsage>,
    pub ai_outcome: AiOutcome,
    /// When a classification of the mail was last rejected or given up:
    /// set when `ai_outcome` is `Rejected` or `Failed`, `None` otherwise.
    pub ai_tried_at: Option<DateTime<Utc>>,
    pub action: Option<PlannedAction>,
    pub action_status: Option<ActionStatus>,
    /// Who asked for `action`; says nothing without one.
    pub action_origin: ActionOrigin,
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

/// The conversation of a stored mail, to mute it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailConversation {
    pub account: AccountId,
    /// `None` when the provider gave none.
    pub thread: Option<ThreadId>,
    pub subject: String,
}

/// A stored mail whose planned move was not applied yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingMail {
    pub id: MailId,
    pub provider_id: ProviderMailId,
    /// Finds the mail again when the provider gave it a new id.
    pub message_key: Option<MessageKey>,
    /// Where the mail was stored, to look it up again.
    pub location: Location,
    /// The tag it was sorted into; `None` when the user deleted it since.
    pub category: Option<TagKey>,
    pub action: PlannedAction,
    pub subject: String,
    /// The model that classified it, when one did.
    pub model: Option<String>,
    /// The tries that failed so far; 0 for a move never tried, or cut by a
    /// crash.
    pub attempts: u32,
    /// The lock the server holds: it can be ahead of the mailbox's.
    pub locked: bool,
    /// Who asked for `action`.
    pub origin: ActionOrigin,
    /// The conversation of the mail is muted now.
    pub muted: bool,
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

/// A stored mail's lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockState {
    pub id: MailId,
    pub account: AccountId,
    pub provider_id: ProviderMailId,
    pub message_key: Option<MessageKey>,
    pub subject: String,
    /// The lock the server holds.
    pub locked: bool,
    /// The lock last seen in the mailbox; the opposite of `locked` as long
    /// as a change made here is to be sent, whatever the mailbox holds.
    pub locked_remote: bool,
    /// The passes in which the mailbox refused, for now, to find the mail
    /// or to take its lock.
    pub lock_tries: u32,
    /// When the lock was last changed from here, or that change last taken
    /// by the mailbox; `None` when it never was.
    pub lock_changed_at: Option<DateTime<Utc>>,
    /// When the user last moved the mail from here.
    pub moved_at: Option<DateTime<Utc>>,
}

/// A stored mail as reconciliation reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileRow {
    pub id: MailId,
    pub stored: Stored,
    pub subject: String,
    /// When the server last moved the mail itself (`record_action`).
    pub touched_at: Option<DateTime<Utc>>,
}

/// A stored mail as the label check reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelRow {
    pub id: MailId,
    pub provider_id: ProviderMailId,
    pub message_key: Option<MessageKey>,
    pub location: Location,
    /// `None` when the mail was never classified.
    pub category: Option<Category>,
    pub subject: String,
    /// What happened the last time the classifier was asked about the
    /// mail; `None` for a mail stored before outcomes were recorded.
    pub ai_outcome: Option<AiOutcome>,
    /// When a classification of the mail was last rejected or given up;
    /// `None` when none was.
    pub ai_tried_at: Option<DateTime<Utc>>,
    /// When the mail was received.
    pub received_at: DateTime<Utc>,
    /// The conversation of the mail is muted.
    pub muted: bool,
}

/// A stored mail as the label check re-reads it just before it fetches a
/// mail to classify or writes a label: the live provider id, location
/// and category, whether the row is gone or has an action pending, and
/// when the server last acted on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelTarget {
    pub provider_id: ProviderMailId,
    pub location: Location,
    /// `None` when the mail was never classified.
    pub category: Option<Category>,
    /// The mail left the provider (`gone_since` is set).
    pub gone: bool,
    /// An action on the mail is still pending.
    pub pending: bool,
    /// The conversation of the mail is muted.
    pub muted: bool,
    /// When the server last recorded an action on the mail
    /// (`record_action`, never reconciliation); `None` when it never did.
    pub touched_at: Option<DateTime<Utc>>,
}

/// A stored mail as marking it read or unread needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadTarget {
    pub id: MailId,
    pub account: AccountId,
    pub provider_id: ProviderMailId,
    pub message_key: Option<MessageKey>,
    pub subject: String,
    /// `None`: unknown.
    pub is_read: Option<bool>,
    /// When the user asked for the last state written from here
    /// (`set_read`).
    pub read_asked_at: Option<DateTime<Utc>>,
}

/// The answer of a late classification, to store on a mail that has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredClassification {
    pub category: Category,
    /// `None` for a refusal.
    pub classification: Option<Classification>,
    pub classified_at: DateTime<Utc>,
    pub usage: Option<StoredUsage>,
    pub ai_outcome: AiOutcome,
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

    /// The ids among `ids` the account already stores.
    async fn known(
        &self,
        account: AccountId,
        ids: &[ProviderMailId],
    ) -> Result<HashSet<ProviderMailId>, RepositoryError>;

    /// The account's mails whose planned move is still pending, oldest
    /// first, without those deferred ([`defer_action`](Self::defer_action))
    /// to later than `now`.
    async fn pending(
        &self,
        account: AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<PendingMail>, RepositoryError>;

    /// The mail as [`pending`](Self::pending) gives it, deferred or not;
    /// `None` when it is not pending any more. Read again once the lock of
    /// the mail is held: the user may have moved it since.
    async fn pending_mail(&self, id: MailId) -> Result<Option<PendingMail>, RepositoryError>;

    /// Stores the mail and, in the same transaction, `audit`, whose
    /// `resource_id` the adapter sets to the new id.
    async fn insert(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Inserted, RepositoryError>;

    /// As [`insert`](Self::insert), for a mail decided on as if its
    /// conversation were not muted: `None`, and nothing written, when it
    /// is, read in the same transaction. A mail stored before the mute is then always seen by
    /// [`MoveRepository::archivable_in`](crate::MoveRepository::archivable_in),
    /// and one stored after never escapes it.
    async fn insert_unless_muted(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Option<Inserted>, RepositoryError>;

    /// `None` when the mail is not stored.
    async fn conversation(&self, id: MailId) -> Result<Option<MailConversation>, RepositoryError>;

    async fn is_muted(
        &self,
        account: AccountId,
        thread: &ThreadId,
    ) -> Result<bool, RepositoryError>;

    /// Mutes or unmutes the conversation, with `audit` in the same
    /// transaction. `false`, and nothing written, when it already was so or
    /// the account is gone.
    async fn set_muted(
        &self,
        account: AccountId,
        thread: &ThreadId,
        muted: bool,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;

    /// Records how the planned move ended, with `audit` in the same
    /// transaction.
    async fn record_action(
        &self,
        id: MailId,
        result: ActionResult,
        audit: Option<AuditEntry>,
    ) -> Result<(), RecordError>;

    /// Leaves the planned move pending after its failure number
    /// `attempts`, not to be tried before `retry_at`. Nothing else of the
    /// mail changes. `NotFound` when the mail is gone or no longer
    /// pending.
    async fn defer_action(
        &self,
        id: MailId,
        attempts: u32,
        retry_at: DateTime<Utc>,
    ) -> Result<(), RecordError>;

    /// The account's mails outside the trash that are locked here or in
    /// the mailbox, or whose provider id is in `box_ids`; and those of the
    /// trash whose two locks differ. Without the gone ones.
    async fn lock_states(
        &self,
        account: AccountId,
        box_ids: &[ProviderMailId],
    ) -> Result<Vec<LockState>, RepositoryError>;

    /// The mails of `ids` that are stored and not gone, in id order.
    async fn lock_targets(&self, ids: &[MailId]) -> Result<Vec<LockState>, RepositoryError>;

    /// Locks or unlocks the mails, as the user asked at `at`, all in one
    /// transaction. A mail already in that state, or gone, does not change
    /// and its entry is not written. Returns how many changed; those start
    /// with no refused pass, and with a `locked_remote` that differs: the
    /// mailbox may be taking an earlier request, or have taken one whose
    /// answer was lost, so the change is always to be sent.
    async fn set_locks(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<u64, RepositoryError>;

    /// Records that the mailbox took `locked` at `at`, whatever the server's
    /// own lock has become. The row starts with no refused pass. Nothing
    /// happens when it no longer exists.
    async fn lock_sent(
        &self,
        id: MailId,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError>;

    /// Sets both lock columns when they still read `expected` (locked,
    /// locked in the mailbox), and then writes `audit` in the same transaction. Returns whether the row
    /// changed: a lock set meanwhile leaves it alone. A row changed starts
    /// with no refused pass.
    async fn mirror_lock(
        &self,
        id: MailId,
        expected: (bool, bool),
        locked: bool,
        locked_remote: bool,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError>;

    /// Records that the mailbox refused the mail, for now, in `tries` passes
    /// ([`LockState::lock_tries`]). A mail gone meanwhile changes nothing.
    async fn lock_refused(&self, id: MailId, tries: u32) -> Result<(), RepositoryError>;

    /// The account's rows reconciliation looks at, newest first: not
    /// pending, and either listed in `listed` (queried in chunks of 500)
    /// or in `inbox` or `junk`, received at or after `since`, and not
    /// gone.
    async fn reconcile_rows(
        &self,
        account: AccountId,
        since: DateTime<Utc>,
        listed: &[ProviderMailId],
    ) -> Result<Vec<ReconcileRow>, RepositoryError>;

    /// The account's mails that are not pending, gone ones included, with
    /// an id greater than `after`, in id order, at most `limit`: one page
    /// of the inventory a full resync walks.
    async fn inventory_rows(
        &self,
        account: AccountId,
        after: Option<MailId>,
        limit: usize,
    ) -> Result<Vec<ReconcileRow>, RepositoryError>;

    /// Writes `update` in one statement when the row still matches
    /// `expected` (location with folder path, provider id, read state),
    /// is not pending, and was not touched by the server at or after
    /// `reconcile_from`. A review sets `review_at` to `at`; `gone` sets
    /// `gone_since` to `at` or clears it. It never sets `touched_at`.
    /// An update of the read state is not written either when the user set
    /// it (`set_read`) at or after `reconcile_from`.
    /// `audit` goes in the same transaction, only when a row changed.
    /// Returns whether it did.
    async fn reconcile(
        &self,
        id: MailId,
        expected: &Stored,
        update: &MailUpdate,
        reconcile_from: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError>;

    /// One page of the mails the label check looks at, in id order, at
    /// most `limit`, with an id greater than `after` and at most
    /// `up_to` (the pass's ceiling, see [`MailRepository::last_id`]):
    /// received at or after `since` (`None`: the whole index, no bound),
    /// outside the trash, not gone, not pending, not sent by the user
    /// (`source` Sent: never classified, nothing to bring back).
    async fn label_rows(
        &self,
        account: AccountId,
        since: Option<DateTime<Utc>>,
        after: Option<MailId>,
        up_to: MailId,
        limit: usize,
    ) -> Result<Vec<LabelRow>, RepositoryError>;

    /// The largest id among the account's rows, in any state; `None`
    /// when it has none. The label check reads it at the start of each
    /// pass, before its label listing, as that pass's ceiling: mails
    /// stored during the pass are left to the next pass (after a run's
    /// last pass, that run does not check them: `ProcessMail` labelled
    /// them).
    async fn last_id(&self, account: AccountId) -> Result<Option<MailId>, RepositoryError>;

    /// The rows of `ids`, by id; an unknown id has none. At most 1,000 ids.
    async fn read_targets(&self, ids: &[MailId]) -> Result<Vec<ReadTarget>, RepositoryError>;

    /// Stores the read state the user asked for at `asked_at` and the
    /// mailbox took at `at`: `reconcile` leaves
    /// it to a listing asked for later. Returns whether the state differs
    /// from the one stored; `audit` is written, in the same transaction,
    /// only then. False too when the row no longer exists.
    async fn set_read(
        &self,
        id: MailId,
        read: bool,
        asked_at: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;

    /// The current state of one row, for the label check to re-read
    /// before it fetches a mail to classify or writes a label: the check
    /// runs beside the account's incremental passes, without the account
    /// lock. Carries `touched_at`, for the check to leave a row the
    /// server acted on since its label listing. `None` when the row no
    /// longer exists.
    async fn label_target(&self, id: MailId) -> Result<Option<LabelTarget>, RepositoryError>;

    /// Sets the category to `key` when the stored one still equals
    /// `expected` (`None` for a mail never classified); a `None`
    /// `expected` also sets `ai_outcome` to `adopted`. `audit` goes in
    /// the same transaction, only when the row changed. Returns whether
    /// it did: a category changed meanwhile, or a row gone, returns
    /// `false`.
    async fn adopt_category(
        &self,
        id: MailId,
        expected: Option<Category>,
        key: TagKey,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError>;

    /// Stores `answer` on a mail that has no category yet (the columns
    /// `insert` writes for a classified mail; the tokens are added to the
    /// stored ones). `audit` goes in the same transaction, only when the
    /// row changed. Returns whether it did: `false` when the mail was
    /// categorised meanwhile or is gone.
    async fn store_classification(
        &self,
        id: MailId,
        answer: StoredClassification,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError>;

    /// Remembers that a classification of a mail that has no category
    /// yet was rejected or given up: sets `ai_outcome` to `outcome` and
    /// `ai_tried_at` to `at`, and adds the tokens of `usage` to the
    /// stored ones (the model and billing columns are left alone). Only
    /// [`AiOutcome::Rejected`] and [`AiOutcome::Failed`] are valid
    /// outcomes. No audit entry. Returns whether the row changed: `false`
    /// when the mail was categorised meanwhile or is gone.
    async fn remember_rejection(
        &self,
        id: MailId,
        outcome: AiOutcome,
        at: DateTime<Utc>,
        usage: Option<StoredUsage>,
    ) -> Result<bool, RepositoryError>;

    /// Removes the row when it is still gone since `expected_gone_since`,
    /// is not pending, and was not touched by the server at or after
    /// `reconcile_from`. In the same transaction, writes `audit` and adds
    /// 1 to the account's pruned total (the resync state's
    /// `pruned_total`). Returns whether it removed the row: `false`
    /// writes nothing.
    async fn prune(
        &self,
        id: MailId,
        expected_gone_since: DateTime<Utc>,
        reconcile_from: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;

    /// Rewrites the reception date of a row stored before `floor` or
    /// after `ceiling`. Returns whether the row changed. No audit entry: the date
    /// is not a user-visible action.
    async fn repair_received_at(
        &self,
        id: MailId,
        received_at: DateTime<Utc>,
        floor: DateTime<Utc>,
        ceiling: DateTime<Utc>,
    ) -> Result<bool, RepositoryError>;

    /// Sets `gone_since` to `at` when it is unset and the lock columns
    /// still read `expected_locked` (locked, locked in the mailbox).
    /// No audit entry. Returns whether the row changed.
    async fn mark_gone(
        &self,
        id: MailId,
        at: DateTime<Utc>,
        expected_locked: (bool, bool),
    ) -> Result<bool, RepositoryError>;
}
