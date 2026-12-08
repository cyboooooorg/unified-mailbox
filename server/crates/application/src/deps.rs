use std::collections::BTreeSet;
use std::sync::Arc;

use domain::{AuditRetention, TagKey, TrustedPattern};

use crate::accounts::PendingAuthorizations;
use crate::classifier::ClassifierGate;
use crate::jobs::UnsavedJobEnds;
use crate::mail::MailConnectors;
use ports::{
    AccountRepository, AuditLog, ClassifierSpendRepository, Clock, DeviceRepository, EventBus,
    JobRepository, KnownSenders, SecretGenerator, SettingsRepository, Sleeper, TagRepository,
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
}
