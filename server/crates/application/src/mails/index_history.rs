use std::sync::Arc;

use domain::{AccountId, AiOutcome, Category, Location, MailId, ProviderMailId, SyncFolder};
use ports::{Inserted, MailProvider, NewMail};

use super::process_mail::{BODY_MAX_CHARS, ProcessError, adopted};
use crate::Deps;

/// One mail of the account's history, as the history pass listed it.
pub struct HistoryMailToIndex {
    pub account: AccountId,
    /// The account's mailbox.
    pub provider: Arc<dyn MailProvider>,
    pub id: ProviderMailId,
}

/// What became of a history mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryIndexed {
    Stored(MailId),
    /// Stored already, before or while it was fetched.
    AlreadyKnown,
    /// Not history: sent, junk or trash mail, a mail the account sent
    /// itself, or an inbox mail inside the sync window, which the sync
    /// passes own.
    Skipped,
    /// The account was removed meanwhile: nothing was written.
    AccountGone,
}

/// Stores one mail of the account's history without asking Claude (#31).
///
/// The mail keeps the location the provider reports and the read state it
/// has. A tag it carries is adopted when it is still live, as the sync
/// does; no other category is given. Nothing is moved, nothing is audited.
///
/// A mail whose sender is the account's own address is skipped: Gmail
/// locates a sent mail that carries a user label in that label, so
/// `Location::Sent` alone does not catch it (aliases are not caught).
pub struct IndexHistoryMail(Deps);

impl IndexHistoryMail {
    pub fn new(deps: Deps) -> Self {
        IndexHistoryMail(deps)
    }

    pub async fn execute(&self, mail: HistoryMailToIndex) -> Result<HistoryIndexed, ProcessError> {
        let deps = &self.0;
        if deps
            .mails
            .exists(mail.account, &mail.id)
            .await
            .map_err(ProcessError::Storage)?
        {
            return Ok(HistoryIndexed::AlreadyKnown);
        }
        let fetched = mail
            .provider
            .fetch(&mail.id)
            .await
            .map_err(ProcessError::Provider)?;
        // Sent has its own pass, junk and trash are not history.
        if matches!(
            fetched.meta.location,
            Location::Sent | Location::Junk | Location::Trash
        ) {
            return Ok(HistoryIndexed::Skipped);
        }
        // The sync passes classify and decide for the inbox window, also
        // for a mail they deferred: never store it from here.
        if fetched.meta.location == Location::Inbox
            && fetched.meta.received_at
                >= deps.clock.now() - deps.sync_policy.window(SyncFolder::Inbox)
        {
            return Ok(HistoryIndexed::Skipped);
        }
        // A sent mail that Gmail located in one of its labels.
        let Some(account) = deps
            .accounts
            .get(mail.account)
            .await
            .map_err(ProcessError::Storage)?
        else {
            return Ok(HistoryIndexed::AccountGone);
        };
        if fetched.meta.sender.as_ref() == Some(&account.email) {
            return Ok(HistoryIndexed::Skipped);
        }
        let tags = deps.tags.list().await.map_err(ProcessError::Storage)?;
        let category = adopted(fetched.tag.as_deref(), &tags).map(Category::Tag);
        let ai_outcome = if category.is_some() {
            AiOutcome::Adopted
        } else {
            AiOutcome::NotAsked
        };
        let new = NewMail {
            meta: fetched.meta,
            message_key: fetched.message_key,
            body: fetched.body.chars().take(BODY_MAX_CHARS).collect(),
            source: Location::Inbox,
            category,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome,
            ai_tried_at: None,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        };
        if deps
            .sync
            .is_moving(new.meta.account, new.message_key.as_ref())
        {
            return Ok(HistoryIndexed::AlreadyKnown);
        }
        Ok(
            match deps
                .mails
                .insert(new, None)
                .await
                .map_err(ProcessError::Storage)?
            {
                Inserted::Stored(id) => HistoryIndexed::Stored(id),
                Inserted::AlreadyKnown => HistoryIndexed::AlreadyKnown,
                Inserted::AccountGone => HistoryIndexed::AccountGone,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use chrono::TimeDelta;
    use chrono::{DateTime, TimeZone, Utc};
    use domain::{
        Budget, Category, EmailAddress, FolderPath, Mode, SpamConfidence, SpamPolicy, TagKey,
    };
    use ports::{FetchedMail, MailProviderError};

    use super::*;
    use crate::testing::{
        FakeMailProvider, FakeSleeper, FixedClock, InMemoryAccounts, InMemoryAudit,
        InMemoryClassifierSpend, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders,
        InMemoryMails, InMemorySettings, InMemoryTags, InMemoryTrustedSenders, RecordingBus,
        ScriptedClassifier, SeqSecrets, SleepMode,
    };

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap()
    }

    fn pid(raw: &str) -> ProviderMailId {
        ProviderMailId::new(raw).unwrap()
    }

    fn mail(id: &str, location: Location) -> FetchedMail {
        FetchedMail {
            meta: domain::MailMeta {
                account: AccountId::new(1),
                provider_id: pid(id),
                thread: Some(domain::ThreadId::new("t-1").unwrap()),
                received_at: t0(),
                sender: Some(EmailAddress::parse("sender@example.test").unwrap()),
                sender_name: Some("Sender".to_owned()),
                recipients: vec![EmailAddress::parse("rcpt@example.test").unwrap()],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: None,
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
        let accounts = InMemoryAccounts::new();
        futures_util::FutureExt::now_or_never(crate::sync::account::tests::connect(
            &accounts,
            "me@example.test",
        ))
        .expect("the in-memory repository answers at once");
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
            accounts,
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
        async fn index(&self) -> Result<HistoryIndexed, ProcessError> {
            IndexHistoryMail::new(self.deps.clone())
                .execute(HistoryMailToIndex {
                    account: AccountId::new(1),
                    provider: self.provider.clone(),
                    id: pid("m1"),
                })
                .await
        }
    }

    fn tagged(location: Location, tag: &str) -> FetchedMail {
        let mut m = mail("m1", location);
        m.tag = Some(tag.to_owned());
        m
    }

    fn stored(r: HistoryIndexed) -> bool {
        matches!(r, HistoryIndexed::Stored(_))
    }

    #[tokio::test]
    async fn stores_an_archived_mail_without_classification() {
        let mut m = mail("m1", Location::Archive);
        m.meta.is_read = Some(false);
        let f = fixture_for(m);
        assert!(stored(f.index().await.unwrap()));
        let rows = f.mails.rows();
        assert_eq!(rows.len(), 1);
        let new = &rows[0].1;
        assert_eq!(new.source, Location::Inbox);
        assert_eq!(new.meta.location, Location::Archive);
        assert_eq!(new.meta.is_read, Some(false));
        assert_eq!(new.ai_outcome, AiOutcome::NotAsked);
        assert_eq!(new.category, None);
        assert_eq!(new.classification, None);
        assert_eq!(new.action, None);
        assert_eq!(new.action_status, None);
        assert!(f.mails.audit().is_empty());
        assert!(f.audit.entries().is_empty());
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn folder_mail_keeps_its_folder() {
        let label = Location::Folder(FolderPath::parse("Travel").unwrap());
        let f = fixture_for(mail("m1", label.clone()));
        assert!(stored(f.index().await.unwrap()));
        let rows = f.mails.rows();
        assert_eq!(rows[0].1.meta.location, label);
        assert_eq!(rows[0].1.source, Location::Inbox);
    }

    #[tokio::test]
    async fn adopts_a_live_tag() {
        let f = fixture_for(tagged(Location::Archive, " Work "));
        assert!(stored(f.index().await.unwrap()));
        let new = &f.mails.rows()[0].1;
        assert_eq!(
            new.category,
            Some(Category::Tag(TagKey::from_stored("work").unwrap()))
        );
        assert_eq!(new.ai_outcome, AiOutcome::Adopted);
        assert_eq!(new.classification, None);
        assert!(new.usage.is_none());
        assert_eq!(new.action, None);
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn ignores_a_dead_tag() {
        let f = fixture_for(tagged(Location::Archive, "oldtag"));
        assert!(stored(f.index().await.unwrap()));
        let new = &f.mails.rows()[0].1;
        assert_eq!(new.category, None);
        assert_eq!(new.ai_outcome, AiOutcome::NotAsked);
    }

    #[tokio::test]
    async fn stores_an_old_inbox_mail() {
        let window = crate::testing::sync_policy().window(domain::SyncFolder::Inbox);
        let mut m = mail("m1", Location::Inbox);
        m.meta.received_at = t0() - window - TimeDelta::days(1);
        let f = fixture_for(m);
        assert!(stored(f.index().await.unwrap()));
        let new = &f.mails.rows()[0].1;
        assert_eq!(new.meta.location, Location::Inbox);
        assert_eq!(new.source, Location::Inbox);
    }

    /// Muting archives what the server knows; history moves nothing.
    #[tokio::test]
    async fn an_old_inbox_mail_of_a_muted_conversation_stays() {
        let window = crate::testing::sync_policy().window(domain::SyncFolder::Inbox);
        let mut m = mail("m1", Location::Inbox);
        m.meta.received_at = t0() - window - TimeDelta::days(1);
        m.meta.thread = Some(domain::ThreadId::new("t1").unwrap());
        let f = fixture_for(m);
        f.mails.mute(AccountId::new(1), "t1", true);
        assert!(stored(f.index().await.unwrap()));
        let new = &f.mails.rows()[0].1;
        assert_eq!(new.meta.location, Location::Inbox);
        assert_eq!(new.action, None);
        let calls = f.provider.calls();
        assert!(calls.iter().all(|call| !call.starts_with("move_to")));
    }

    #[tokio::test]
    async fn skips_an_inbox_mail_inside_the_window() {
        let mut m = mail("m1", Location::Inbox);
        m.meta.received_at = t0() - TimeDelta::hours(1);
        let f = fixture_for(m);
        assert_eq!(f.index().await.unwrap(), HistoryIndexed::Skipped);
        assert!(f.mails.rows().is_empty());
    }

    #[tokio::test]
    async fn skips_sent_junk_and_trash() {
        for location in [Location::Sent, Location::Junk, Location::Trash] {
            let f = fixture_for(mail("m1", location));
            assert_eq!(f.index().await.unwrap(), HistoryIndexed::Skipped);
            assert!(f.mails.rows().is_empty());
        }
    }

    #[tokio::test]
    async fn skips_a_labelled_mail_the_account_sent() {
        let label = Location::Folder(FolderPath::parse("Travel").unwrap());
        for sender in ["me@example.test", " Me@Example.TEST "] {
            let mut m = mail("m1", label.clone());
            m.meta.sender = Some(EmailAddress::parse(sender).unwrap());
            let f = fixture_for(m);
            assert_eq!(f.index().await.unwrap(), HistoryIndexed::Skipped);
            assert!(f.mails.rows().is_empty());
        }
    }

    #[tokio::test]
    async fn stores_a_labelled_mail_from_someone_else() {
        let label = Location::Folder(FolderPath::parse("Travel").unwrap());
        let mut m = mail("m1", label);
        m.meta.sender = Some(EmailAddress::parse("other@example.test").unwrap());
        let f = fixture_for(m);
        assert!(stored(f.index().await.unwrap()));
    }

    #[tokio::test]
    async fn inbox_mail_received_at_the_window_edge_is_skipped() {
        let window = crate::testing::sync_policy().window(domain::SyncFolder::Inbox);
        let mut m = mail("m1", Location::Inbox);
        m.meta.received_at = t0() - window;
        let f = fixture_for(m);
        assert_eq!(f.index().await.unwrap(), HistoryIndexed::Skipped);
        assert!(f.mails.rows().is_empty());
    }

    #[tokio::test]
    async fn a_mail_being_moved_is_not_stored_again() {
        let key = domain::MessageKey::new("<m1@example.test>").unwrap();
        let mut m = mail("m1", Location::Archive);
        m.message_key = Some(key.clone());
        let account = AccountId::new(1);
        let f = fixture_for(m);
        let moving = f.deps.sync.moving(account, key);
        assert_eq!(f.index().await.unwrap(), HistoryIndexed::AlreadyKnown);
        assert!(f.mails.rows().is_empty());
        drop(moving);
        f.index().await.unwrap();
        assert_eq!(f.mails.rows().len(), 1);
    }

    #[tokio::test]
    async fn known_mail_is_not_fetched() {
        let f = fixture_for(mail("m1", Location::Archive));
        f.index().await.unwrap();
        let calls = f.provider.calls().len();
        assert_eq!(f.index().await.unwrap(), HistoryIndexed::AlreadyKnown);
        assert_eq!(f.provider.calls().len(), calls);
        assert_eq!(f.mails.rows().len(), 1);
    }

    #[tokio::test]
    async fn a_mail_stored_meanwhile_is_known() {
        let f = fixture_for(mail("m1", Location::Archive));
        f.mails.already_known_on_insert();
        assert_eq!(f.index().await.unwrap(), HistoryIndexed::AlreadyKnown);
        assert!(f.mails.rows().is_empty());
    }

    #[tokio::test]
    async fn fetch_error_is_returned() {
        let f = fixture_for(mail("m1", Location::Archive));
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
        let mut m = mail("m1", Location::Archive);
        m.body = "a".repeat(BODY_MAX_CHARS + 10);
        let f = fixture_for(m);
        f.index().await.unwrap();
        assert_eq!(f.mails.rows()[0].1.body.chars().count(), BODY_MAX_CHARS);
    }

    #[tokio::test]
    async fn removed_account_is_gone() {
        let f = fixture_for(mail("m1", Location::Archive));
        f.mails.gone(AccountId::new(1));
        assert_eq!(f.index().await.unwrap(), HistoryIndexed::AccountGone);
        assert!(f.mails.rows().is_empty());
    }
}
