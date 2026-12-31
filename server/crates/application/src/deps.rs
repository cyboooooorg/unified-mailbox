use std::collections::BTreeSet;
use std::sync::Arc;

use domain::{
    AccountId, AuditRetention, ClassifierIdentity, FollowUpPolicy, Mode, ProviderMailId,
    SpamPolicy, SyncPolicy, TagKey, TrustedPattern,
};

use crate::accounts::PendingAuthorizations;
use crate::classifier::{ClassifierGate, MailFailures};
use crate::codes::ReceivedCodes;
use crate::jobs::UnsavedJobEnds;
use crate::mail::MailConnectors;
use crate::mails::{AttachmentLinks, MailViews};
use crate::sync::SyncRuntime;
use ports::{
    AccountRepository, AuditLog, ClassifierSpendRepository, Clock, CorrectionRepository,
    DeviceRepository, EventBus, JobRepository, KnownSenders, MailQueries, MailRepository,
    MailSanitizer, MoveRepository, RemoteImages, ResyncRepository, SecretGenerator,
    SettingsRepository, Sleeper, SyncStateRepository, SyncWaker, TagRepository,
    TrustedSenderRepository,
};

/// What the use cases need, injected by `app`.
#[derive(Clone)]
pub struct Deps {
    pub repo: Arc<dyn DeviceRepository>,
    pub clock: Arc<dyn Clock>,
    pub secrets: Arc<dyn SecretGenerator>,
    pub jobs: Arc<dyn JobRepository>,
    pub events: Arc<dyn EventBus>,
    pub settings: Arc<dyn SettingsRepository>,
    pub tags: Arc<dyn TagRepository>,
    /// `ARCHIVE_CATEGORIES`: a tag listed there cannot be deleted.
    pub archive_tags: BTreeSet<TagKey>,
    pub trusted_senders: Arc<dyn TrustedSenderRepository>,
    pub known_senders: Arc<dyn KnownSenders>,
    /// `TRUSTED_SENDERS`: patterns trusted whatever is stored.
    pub trusted_config: BTreeSet<TrustedPattern>,
    /// Job ends not written yet, shared by every use case of the process.
    pub job_ends: Arc<UnsavedJobEnds>,
    pub audit: Arc<dyn AuditLog>,
    /// How long audit entries are kept.
    pub audit_retention: AuditRetention,
    /// Classifies mails through the pause and the monthly budget.
    pub classifier: Arc<ClassifierGate>,
    /// The classifier's spend per month, for the budget readings.
    pub classifier_spend: Arc<dyn ClassifierSpendRepository>,
    /// The mail connectors, by provider kind.
    pub mail: MailConnectors,
    /// The connected mailboxes and their credentials.
    pub accounts: Arc<dyn AccountRepository>,
    /// OAuth authorizations in flight, shared by every use case.
    pub pending: Arc<PendingAuthorizations>,
    /// The timer the use cases race a call against.
    pub sleeper: Arc<dyn Sleeper>,
    /// The mails processed, with the decision taken for each.
    pub mails: Arc<dyn MailRepository>,
    /// The moves the user asked for, kept for Undo.
    pub moves: Arc<dyn MoveRepository>,
    /// The corrections the user makes to the sorting of a mail.
    pub corrections: Arc<dyn CorrectionRepository>,
    /// The mails and folders as the clients list them.
    pub mail_queries: Arc<dyn MailQueries>,
    /// Makes the HTML of a mail safe to show.
    pub sanitizer: Arc<dyn MailSanitizer>,
    /// Fetches the images a mail points to on the internet.
    pub remote_images: Arc<dyn RemoteImages>,
    /// The sanitized mails being read, shared by every use case.
    pub views: Arc<MailViews>,
    /// The files of mails ready to be downloaded, shared by every use case.
    pub attachments: Arc<AttachmentLinks>,
    /// The one-time codes just received, shared by every use case.
    pub codes: Arc<ReceivedCodes>,
    /// The mode when none is stored, from `DRY_RUN`. Use cases read the
    /// current mode per call through `EffectiveMode`, not this field.
    pub default_mode: Mode,
    /// `SPAM_THRESHOLD`, `ARCHIVE_CATEGORIES` and the known-sender
    /// protection: what `decide` applies. Its `archive` is the same set as
    /// `archive_tags`.
    pub spam_policy: SpamPolicy,
    /// `REPLY_DAYS` and `FOLLOWUP_DAYS`: when a mail is to reply or waits.
    pub follow_up: FollowUpPolicy,
    /// Which engine and model classify, recorded in the audit log.
    pub classifier_identity: ClassifierIdentity,
    /// Classification failures per mail, in memory, shared by every run.
    pub mail_failures: Arc<MailFailures<(AccountId, ProviderMailId)>>,
    /// How far each folder of each account is indexed.
    pub sync_state: Arc<dyn SyncStateRepository>,
    /// When each account's full resync was asked for, started and done.
    pub resync: Arc<dyn ResyncRepository>,
    /// `POLL_INTERVAL`, `BACKFILL_DAYS`, `JUNK_DAYS`, `INDEX_DAYS` and
    /// `INDEX_PER_CYCLE`: what the sync loop reads.
    pub sync_policy: SyncPolicy,
    /// The sync loop's in-memory state, shared by every pass.
    pub sync: Arc<SyncRuntime>,
    /// Wakes the sync loop out of its wait.
    pub waker: Arc<dyn SyncWaker>,
    /// Wakes the resync loop out of its wait.
    pub resync_waker: Arc<dyn SyncWaker>,
    /// Wakes the history task out of its wait.
    pub history_waker: Arc<dyn SyncWaker>,
}
