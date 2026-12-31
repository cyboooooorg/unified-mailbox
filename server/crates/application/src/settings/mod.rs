//! Settings use cases: the language is one value for the whole server,
//! shared by all devices.

mod effective_language;
mod effective_mode;
mod get_language;
mod set_language;
mod set_mode;

pub use effective_language::*;
pub use effective_mode::*;
pub use get_language::*;
pub use set_language::*;
pub use set_mode::*;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{TimeZone, Utc};
    use domain::{Actor, Changes, DeviceId, DeviceName, Event, Language, Mode};

    use ports::SettingsRepository;

    use super::*;
    use crate::Deps;
    use crate::testing::{
        FixedClock, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders, InMemorySettings,
        InMemoryTags, InMemoryTrustedSenders, RecordingBus, SeqSecrets,
    };

    struct Fixture {
        deps: Deps,
        settings: Arc<InMemorySettings>,
        bus: Arc<RecordingBus>,
    }

    fn fixture() -> Fixture {
        fixture_with_default(Mode::DryRun)
    }

    fn fixture_with_default(default_mode: Mode) -> Fixture {
        let settings = Arc::new(InMemorySettings::new());
        let bus = Arc::new(RecordingBus::new());
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(
                Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            )),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: bus.clone(),
            settings: settings.clone(),
            tags: Arc::new(InMemoryTags::new()),
            archive_tags: Default::default(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(crate::testing::InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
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
            default_mode,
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
        Fixture {
            deps,
            settings,
            bus,
        }
    }

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    impl Fixture {
        async fn set(&self, language: Language) {
            SetLanguage::new(self.deps.clone())
                .execute(&actor(), language)
                .await
                .unwrap();
        }

        async fn get(&self) -> Option<Language> {
            GetLanguage::new(self.deps.clone()).execute().await.unwrap()
        }

        async fn effective(&self) -> Language {
            EffectiveLanguage::new(self.deps.clone())
                .execute()
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn get_returns_none_when_unset() {
        assert_eq!(fixture().get().await, None);
    }

    #[tokio::test]
    async fn set_stores_and_publishes() {
        let f = fixture();
        f.set(Language::Fr).await;
        assert_eq!(f.get().await, Some(Language::Fr));
        assert!(matches!(
            f.bus.events().as_slice(),
            [Event::SettingsChanged]
        ));
    }

    #[tokio::test]
    async fn set_same_value_publishes_and_records_nothing() {
        let f = fixture();
        f.set(Language::Fr).await;
        f.set(Language::Fr).await;
        assert_eq!(f.bus.events().len(), 1);
        assert_eq!(f.settings.set_count(), 1);
        assert_eq!(f.settings.audit_entries().len(), 1);
    }

    #[tokio::test]
    async fn effective_falls_back_to_default() {
        assert_eq!(fixture().effective().await, Language::En);
    }

    #[tokio::test]
    async fn effective_returns_the_stored_language() {
        let f = fixture();
        f.set(Language::Fr).await;
        assert_eq!(f.effective().await, Language::Fr);
    }

    #[tokio::test]
    async fn set_records_the_entry_of_the_acting_device() {
        let f = fixture();
        f.set(Language::Fr).await;
        let entries = f.settings.audit_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].resource_id.as_deref(), Some("language"));
        assert_eq!(entries[0].actor.id.as_deref(), Some("7"));
        assert_eq!(entries[0].changes.as_ref().unwrap().iter().count(), 1);
    }

    #[tokio::test]
    async fn set_fails_without_publishing_when_the_write_fails() {
        let f = fixture();
        f.settings.fail_writes();
        let result = SetLanguage::new(f.deps.clone())
            .execute(&actor(), Language::Fr)
            .await;
        assert!(result.is_err());
        assert!(f.bus.events().is_empty());
        assert_eq!(f.settings.set_count(), 0);
    }

    impl Fixture {
        async fn set_mode(&self, mode: Mode, confirmed: bool) -> Result<(), SetModeError> {
            SetMode::new(self.deps.clone())
                .execute(&actor(), mode, confirmed)
                .await
        }

        async fn effective_mode(&self) -> Mode {
            EffectiveMode::new(self.deps.clone())
                .execute()
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn effective_mode_is_the_default_until_stored() {
        assert_eq!(fixture().effective_mode().await, Mode::DryRun);
        assert_eq!(
            fixture_with_default(Mode::Active).effective_mode().await,
            Mode::Active
        );
    }

    #[tokio::test]
    async fn effective_mode_prefers_the_stored_one() {
        let f = fixture();
        f.settings.store_mode(Mode::Active);
        assert_eq!(f.effective_mode().await, Mode::Active);
        let f = fixture_with_default(Mode::Active);
        f.settings.store_mode(Mode::DryRun);
        assert_eq!(f.effective_mode().await, Mode::DryRun);
    }

    #[tokio::test]
    async fn going_active_without_confirmation_is_refused() {
        let f = fixture();
        let result = f.set_mode(Mode::Active, false).await;
        assert!(matches!(result, Err(SetModeError::ConfirmationRequired)));
        assert_eq!(f.settings.mode_set_count(), 0);
        assert!(f.bus.events().is_empty());
        assert!(f.settings.audit_entries().is_empty());
    }

    #[tokio::test]
    async fn going_active_when_already_active_still_needs_confirmation() {
        let f = fixture_with_default(Mode::Active);
        f.settings.store_mode(Mode::Active);
        let result = f.set_mode(Mode::Active, false).await;
        assert!(matches!(result, Err(SetModeError::ConfirmationRequired)));
        assert_eq!(f.settings.mode_set_count(), 0);
    }

    #[tokio::test]
    async fn going_active_with_confirmation_stores_and_publishes() {
        let f = fixture();
        f.set_mode(Mode::Active, true).await.unwrap();
        assert_eq!(f.effective_mode().await, Mode::Active);
        assert!(matches!(
            f.bus.events().as_slice(),
            [Event::SettingsChanged]
        ));
        let entries = f.settings.audit_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].resource_id.as_deref(), Some("mode"));
        assert_eq!(entries[0].actor.id.as_deref(), Some("7"));
    }

    #[tokio::test]
    async fn going_back_to_dry_run_needs_no_confirmation() {
        let f = fixture();
        f.settings.store_mode(Mode::Active);
        f.set_mode(Mode::DryRun, false).await.unwrap();
        assert_eq!(f.effective_mode().await, Mode::DryRun);
        assert_eq!(f.bus.events().len(), 1);
    }

    #[tokio::test]
    async fn first_choice_equal_to_default_publishes_nothing() {
        let f = fixture();
        f.set_mode(Mode::DryRun, false).await.unwrap();
        assert_eq!(f.settings.mode_set_count(), 1);
        assert!(f.bus.events().is_empty());
        assert!(f.settings.audit_entries().is_empty());
    }

    #[tokio::test]
    async fn first_choice_is_compared_with_the_configured_default() {
        let f = fixture_with_default(Mode::Active);
        f.set_mode(Mode::Active, true).await.unwrap();
        assert!(f.bus.events().is_empty());
        assert!(f.settings.audit_entries().is_empty());
        assert_eq!(f.settings.mode_set_count(), 1);
        f.set_mode(Mode::DryRun, false).await.unwrap();
        assert_eq!(f.bus.events().len(), 1);
        let entries = f.settings.audit_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].changes,
            Some(Changes::diff([("mode", "active".into(), "dry_run".into())]))
        );
    }

    #[tokio::test]
    async fn failed_write_publishes_nothing() {
        let f = fixture();
        f.settings.fail_writes();
        let result = f.set_mode(Mode::Active, true).await;
        assert!(matches!(result, Err(SetModeError::Repository(_))));
        assert!(f.bus.events().is_empty());
    }

    fn mode_entry() -> domain::AuditEntry {
        domain::AuditEntry::new(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            &actor(),
            domain::Resource::Setting,
            domain::AuditAction::Updated,
        )
        .resource_id("mode")
    }

    fn at() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    #[tokio::test]
    async fn fake_set_mode_equal_to_default_stores_without_entry() {
        let settings = InMemorySettings::new();
        let changed = settings
            .set_mode(Mode::DryRun, Mode::DryRun, at(), mode_entry())
            .await
            .unwrap();
        assert!(!changed);
        assert_eq!(settings.mode().await.unwrap(), Some(Mode::DryRun));
        assert!(settings.audit_entries().is_empty());
        assert_eq!(settings.mode_set_count(), 1);
    }

    #[tokio::test]
    async fn fake_set_mode_records_default_as_before() {
        let settings = InMemorySettings::new();
        let changed = settings
            .set_mode(Mode::Active, Mode::DryRun, at(), mode_entry())
            .await
            .unwrap();
        assert!(changed);
        assert_eq!(settings.mode().await.unwrap(), Some(Mode::Active));
        let entries = settings.audit_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].changes,
            Some(Changes::diff([("mode", "dry_run".into(), "active".into())]))
        );
        // The same mode again writes nothing.
        assert!(
            !settings
                .set_mode(Mode::Active, Mode::DryRun, at(), mode_entry())
                .await
                .unwrap()
        );
        assert_eq!(settings.mode_set_count(), 1);
    }

    #[tokio::test]
    async fn fake_unreadable_mode_is_replaced() {
        let settings = InMemorySettings::new();
        settings.store_raw_mode("live");
        assert!(settings.mode().await.is_err());
        let changed = settings
            .set_mode(Mode::DryRun, Mode::DryRun, at(), mode_entry())
            .await
            .unwrap();
        assert!(changed);
        assert_eq!(settings.mode().await.unwrap(), Some(Mode::DryRun));
        assert_eq!(
            settings.audit_entries()[0].changes,
            Some(Changes::diff([("mode", "live".into(), "dry_run".into())]))
        );
    }
}
