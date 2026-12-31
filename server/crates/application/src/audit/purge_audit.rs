use chrono::TimeDelta;
use domain::{Actor, AuditAction, AuditEntry, Details, Resource, SystemTask};
use ports::RepositoryError;

use crate::Deps;

/// Deletes the audit entries older than the retention, and records that it
/// did, in the same transaction. Run at startup and every 24 hours.
pub struct PurgeAudit(Deps);

impl PurgeAudit {
    pub fn new(deps: Deps) -> Self {
        PurgeAudit(deps)
    }

    /// Returns how many entries were deleted. The purge's own entry is
    /// written even when none was.
    pub async fn execute(&self) -> Result<u64, RepositoryError> {
        let days = self.0.audit_retention.days();
        let now = self.0.clock.now();
        let cutoff = now - TimeDelta::days(i64::from(days));
        let entry = AuditEntry::new(
            now,
            &Actor::system(SystemTask::AuditRetention),
            Resource::Audit,
            AuditAction::Purged,
        )
        .details(Details::new().with("retention_days", i64::from(days)));
        self.0.audit.purge_before(cutoff, entry).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use chrono::{TimeZone, Utc};
    use domain::AuditRetention;

    use super::*;
    use crate::testing::{
        FixedClock, InMemoryAudit, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders,
        InMemorySettings, InMemoryTags, InMemoryTrustedSenders, SeqSecrets,
    };

    #[tokio::test]
    async fn cutoff_is_now_minus_the_retention_and_the_entry_says_so() {
        let audit = Arc::new(InMemoryAudit::new());
        let now = Utc.with_ymd_and_hms(2026, 12, 1, 3, 0, 0).unwrap();
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(now)),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: Arc::new(crate::testing::RecordingBus::new()),
            settings: Arc::new(InMemorySettings::new()),
            tags: Arc::new(InMemoryTags::with_defaults()),
            archive_tags: BTreeSet::new(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: BTreeSet::new(),
            audit: audit.clone(),
            audit_retention: AuditRetention::new(7).unwrap(),
            classifier: crate::testing::idle_gate(),
            classifier_spend: Arc::new(crate::testing::InMemoryClassifierSpend::new()),
            mail: crate::mail::MailConnectors::default(),
            accounts: crate::testing::InMemoryAccounts::new(),
            pending: std::sync::Arc::new(crate::PendingAuthorizations::new()),
            sleeper: crate::testing::FakeSleeper::new(crate::testing::SleepMode::Never),
            mails: crate::testing::InMemoryMails::new(),
            moves: crate::testing::InMemoryMails::new(),
            corrections: crate::testing::InMemoryMails::new(),
            mail_queries: crate::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(crate::testing::PlainSanitizer),
            remote_images: crate::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: domain::Mode::DryRun,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: crate::testing::spam_policy(),
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: Default::default(),
            sync_state: crate::testing::InMemorySyncState::new(),
            resync: crate::testing::InMemoryResync::new(),
            sync_policy: crate::testing::sync_policy(),
            sync: Default::default(),
            waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            resync_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            history_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
        };
        let deleted = PurgeAudit::new(deps).execute().await.unwrap();
        assert_eq!(deleted, 0);
        assert_eq!(
            audit.cutoffs(),
            [Utc.with_ymd_and_hms(2026, 11, 24, 3, 0, 0).unwrap()]
        );
        let expected = AuditEntry::new(
            now,
            &Actor::system(SystemTask::AuditRetention),
            Resource::Audit,
            AuditAction::Purged,
        )
        .details(Details::new().with("retention_days", 7_i64));
        assert_eq!(audit.entries(), [expected]);
    }
}
