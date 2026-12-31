use std::sync::Arc;

use domain::{AccountId, AiOutcome, Location, MailId, ProviderMailId};
use ports::{Inserted, MailProvider, NewMail};

use super::process_mail::{BODY_MAX_CHARS, ProcessError};
use crate::Deps;

/// One sent mail to index, as the sync found it in the Sent folder.
pub struct SentMailToIndex {
    pub account: AccountId,
    /// The account's mailbox.
    pub provider: Arc<dyn MailProvider>,
    pub id: ProviderMailId,
}

/// What became of a sent mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Indexed {
    Stored(MailId),
    /// Stored already: nothing was fetched.
    AlreadyKnown,
    /// The fetched mail is in the inbox or junk: their pass stores it.
    NotSent,
    /// The account was removed meanwhile: nothing was written.
    AccountGone,
}

/// Stores a mail the user sent, read and unclassified, so the thread view
/// and the known-sender check can see it (#30).
///
/// It reads no tag, mode or language and calls no classifier: a sent mail
/// is never asked about, never moved and never audited, so nothing but
/// the mail itself is needed. The tag the provider carries is ignored: no
/// category is adopted from it.
pub struct IndexSentMail(Deps);

impl IndexSentMail {
    pub fn new(deps: Deps) -> Self {
        IndexSentMail(deps)
    }

    pub async fn execute(&self, mail: SentMailToIndex) -> Result<Indexed, ProcessError> {
        let deps = &self.0;
        if deps
            .mails
            .exists(mail.account, &mail.id)
            .await
            .map_err(ProcessError::Storage)?
        {
            return Ok(Indexed::AlreadyKnown);
        }
        let fetched = mail
            .provider
            .fetch(&mail.id)
            .await
            .map_err(ProcessError::Provider)?;
        // The folder passes own these: they classify and decide.
        if matches!(fetched.meta.location, Location::Inbox | Location::Junk) {
            return Ok(Indexed::NotSent);
        }
        let mut meta = fetched.meta;
        meta.is_read = Some(true);
        let new = NewMail {
            meta,
            message_key: fetched.message_key,
            body: fetched.body.chars().take(BODY_MAX_CHARS).collect(),
            source: Location::Sent,
            category: None,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::NotAsked,
            ai_tried_at: None,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        };
        if deps
            .sync
            .is_moving(new.meta.account, new.message_key.as_ref())
        {
            return Ok(Indexed::AlreadyKnown);
        }
        Ok(
            match deps
                .mails
                .insert(new, None)
                .await
                .map_err(ProcessError::Storage)?
            {
                Inserted::Stored(id) => Indexed::Stored(id),
                Inserted::AlreadyKnown => Indexed::AlreadyKnown,
                Inserted::AccountGone => Indexed::AccountGone,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use chrono::{DateTime, TimeZone, Utc};
    use domain::{Budget, EmailAddress, FolderPath, Mode, SpamConfidence, SpamPolicy, TagKey};
    use ports::{FetchedMail, MailProviderError};

    use super::*;
    use crate::testing::{
        FakeMailProvider, FakeSleeper, FixedClock, InMemoryAccounts, InMemoryAudit,
        InMemoryClassifierSpend, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders,
        InMemoryMails, InMemorySettings, InMemoryTags, InMemoryTrustedSenders, RecordingBus,
        ScriptedClassifier, SeqSecrets, SleepMode,
    };

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
    }

    fn pid(raw: &str) -> ProviderMailId {
        ProviderMailId::new(raw).unwrap()
    }

    fn sent(id: &str, location: Location) -> FetchedMail {
        FetchedMail {
            meta: domain::MailMeta {
                account: AccountId::new(1),
                provider_id: pid(id),
                thread: Some(domain::ThreadId::new("t-1").unwrap()),
                received_at: t0(),
                sender: Some(EmailAddress::parse("me@example.test").unwrap()),
                sender_name: Some("Me".to_owned()),
                recipients: vec![EmailAddress::parse("friend@example.test").unwrap()],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: Some("Invoices".to_owned()),
            has_unsubscribe: false,
        }
    }

    struct Fixture {
        provider: Arc<FakeMailProvider>,
        classifier: Arc<ScriptedClassifier>,
        mails: Arc<InMemoryMails>,
        audit: Arc<InMemoryAudit>,
        deps: Deps,
    }

    fn fixture_for(mail: FetchedMail) -> Fixture {
        let provider = FakeMailProvider::new();
        provider.insert(mail);
        let classifier = Arc::new(ScriptedClassifier::new());
        let mails = InMemoryMails::new();
        let clock = Arc::new(FixedClock::new(t0()));
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let audit = Arc::new(InMemoryAudit::new());
        let gate = Arc::new(crate::ClassifierGate::new(
            classifier.clone(),
            clock.clone(),
            spend.clone(),
            Arc::new(RecordingBus::new()),
            Budget::Unlimited,
        ));
        let archive: BTreeSet<TagKey> = BTreeSet::new();
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: clock.clone(),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: Arc::new(RecordingBus::new()),
            settings: Arc::new(InMemorySettings::new()),
            tags: Arc::new(InMemoryTags::with_defaults()),
            archive_tags: archive.clone(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: audit.clone(),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: gate,
            classifier_spend: spend,
            mail: crate::mail::MailConnectors::default(),
            accounts: InMemoryAccounts::new(),
            pending: Arc::new(crate::PendingAuthorizations::new()),
            sleeper: FakeSleeper::new(SleepMode::Never),
            mails: mails.clone(),
            moves: mails.clone(),
            corrections: mails.clone(),
            mail_queries: crate::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(crate::testing::PlainSanitizer),
            remote_images: crate::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: Mode::Active,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: SpamPolicy {
                threshold: SpamConfidence::new(90).unwrap(),
                archive,
                protect_known_senders: true,
            },
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: Arc::new(crate::MailFailures::new()),
            sync_state: crate::testing::InMemorySyncState::new(),
            resync: crate::testing::InMemoryResync::new(),
            sync_policy: crate::testing::sync_policy(),
            sync: Default::default(),
            waker: Arc::new(crate::testing::RecordingWaker::new()),
            resync_waker: Arc::new(crate::testing::RecordingWaker::new()),
            history_waker: Arc::new(crate::testing::RecordingWaker::new()),
        };
        Fixture {
            provider,
            classifier,
            mails,
            audit,
            deps,
        }
    }

    impl Fixture {
        async fn index(&self) -> Result<Indexed, ProcessError> {
            IndexSentMail::new(self.deps.clone())
                .execute(SentMailToIndex {
                    account: AccountId::new(1),
                    provider: self.provider.clone(),
                    id: pid("m1"),
                })
                .await
        }
    }

    #[tokio::test]
    async fn stores_a_sent_mail_without_classification() {
        let f = fixture_for(sent("m1", Location::Sent));
        assert!(matches!(f.index().await.unwrap(), Indexed::Stored(_)));
        let rows = f.mails.rows();
        assert_eq!(rows.len(), 1);
        let new = &rows[0].1;
        assert_eq!(new.source, Location::Sent);
        assert_eq!(new.meta.location, Location::Sent);
        assert_eq!(new.meta.is_read, Some(true));
        assert_eq!(new.meta.thread.as_ref().map(|t| t.as_str()), Some("t-1"));
        assert_eq!(
            new.meta.recipients,
            vec![EmailAddress::parse("friend@example.test").unwrap()]
        );
        assert_eq!(new.category, None);
        assert_eq!(new.classification, None);
        assert_eq!(new.action, None);
        assert_eq!(new.action_status, None);
        assert_eq!(new.ai_outcome, AiOutcome::NotAsked);
        assert_eq!(new.classified_at, None);
        assert_eq!(new.ai_tried_at, None);
        assert!(new.usage.is_none());
        assert!(f.mails.audit().is_empty());
        assert!(f.audit.entries().is_empty());
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn labelled_sent_mail_keeps_its_location() {
        let label = Location::Folder(FolderPath::parse("Projects").unwrap());
        let f = fixture_for(sent("m1", label.clone()));
        assert!(matches!(f.index().await.unwrap(), Indexed::Stored(_)));
        let rows = f.mails.rows();
        assert_eq!(rows[0].1.meta.location, label);
        assert_eq!(rows[0].1.source, Location::Sent);
    }

    #[tokio::test]
    async fn a_mail_being_moved_is_not_stored_again() {
        let key = domain::MessageKey::new("<m1@example.test>").unwrap();
        let mut mail = sent("m1", Location::Sent);
        mail.message_key = Some(key.clone());
        let account = AccountId::new(1);
        let f = fixture_for(mail);
        let moving = f.deps.sync.moving(account, key);
        assert_eq!(f.index().await.unwrap(), Indexed::AlreadyKnown);
        assert!(f.mails.rows().is_empty());
        drop(moving);
        assert!(matches!(f.index().await.unwrap(), Indexed::Stored(_)));
    }

    #[tokio::test]
    async fn known_mail_is_not_fetched() {
        let f = fixture_for(sent("m1", Location::Sent));
        f.index().await.unwrap();
        let calls = f.provider.calls().len();
        assert_eq!(f.index().await.unwrap(), Indexed::AlreadyKnown);
        assert_eq!(f.provider.calls().len(), calls);
        assert_eq!(f.mails.rows().len(), 1);
    }

    #[tokio::test]
    async fn inbox_or_junk_mail_is_not_sent() {
        for location in [Location::Inbox, Location::Junk] {
            let f = fixture_for(sent("m1", location));
            assert_eq!(f.index().await.unwrap(), Indexed::NotSent);
            assert!(f.mails.rows().is_empty());
        }
    }

    #[tokio::test]
    async fn fetch_error_is_returned() {
        let f = fixture_for(sent("m1", Location::Sent));
        f.provider.fail_next(MailProviderError::Unavailable {
            detail: "down".to_owned(),
            retry_at: None,
        });
        assert!(matches!(
            f.index().await,
            Err(ProcessError::Provider(
                MailProviderError::Unavailable { .. }
            ))
        ));
        assert!(f.mails.rows().is_empty());
    }

    #[tokio::test]
    async fn long_body_is_cut() {
        let mut mail = sent("m1", Location::Sent);
        mail.body = "a".repeat(BODY_MAX_CHARS + 10);
        let f = fixture_for(mail);
        f.index().await.unwrap();
        assert_eq!(f.mails.rows()[0].1.body.chars().count(), BODY_MAX_CHARS);
    }

    #[tokio::test]
    async fn removed_account_is_gone() {
        let f = fixture_for(sent("m1", Location::Sent));
        f.mails.gone(AccountId::new(1));
        assert_eq!(f.index().await.unwrap(), Indexed::AccountGone);
        assert!(f.mails.rows().is_empty());
    }
}
