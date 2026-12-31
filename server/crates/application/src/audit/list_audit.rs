use ports::{AuditPage, AuditQuery, RepositoryError};

use crate::Deps;

/// Reads a page of the audit log, newest first.
pub struct ListAudit(Deps);

impl ListAudit {
    pub fn new(deps: Deps) -> Self {
        ListAudit(deps)
    }

    /// `query.limit` is already in 1..=`AUDIT_PAGE_MAX`: the inbound adapter
    /// checks it.
    pub async fn execute(&self, query: AuditQuery) -> Result<AuditPage, RepositoryError> {
        self.0.audit.list(&query).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use chrono::{TimeZone, Utc};
    use domain::{Actor, AuditAction, AuditEntry, AuditRecord, AuditRetention, Resource};
    use ports::AuditPage;

    use super::*;
    use crate::testing::{
        FixedClock, InMemoryAudit, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders,
        InMemorySettings, InMemoryTags, InMemoryTrustedSenders, SeqSecrets,
    };

    #[tokio::test]
    async fn passes_the_query_and_returns_the_page() {
        let audit = Arc::new(InMemoryAudit::new());
        let at = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let record = AuditRecord {
            id: 9,
            entry: AuditEntry::new(
                at,
                &Actor::system(domain::SystemTask::Cli),
                Resource::Tag,
                AuditAction::Created,
            ),
        };
        let page = AuditPage {
            items: vec![record],
            next_before: Some(9),
        };
        audit.set_page(page.clone());
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(at)),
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
            audit_retention: AuditRetention::DEFAULT,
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
        let query = AuditQuery {
            actor: None,
            actor_id: None,
            resource: Some(Resource::Tag),
            resource_id: None,
            action: None,
            account_id: None,
            since: None,
            until: None,
            q: Some("x".into()),
            before: Some(20),
            limit: 5,
        };
        let got = ListAudit::new(deps).execute(query.clone()).await.unwrap();
        assert_eq!(got, page);
        assert_eq!(audit.last_query(), Some(query));
    }
}
