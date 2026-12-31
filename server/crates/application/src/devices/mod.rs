//! Device use cases: a paired device holds a bearer token, stored only as
//! its hash; a new device pairs with a one-time code.

use crate::Deps;

mod authenticate_device;
mod create_pairing_code;
mod device_is_active;
mod list_devices;
mod pair_device;
mod revoke_device;
mod token;

pub use authenticate_device::*;
pub use create_pairing_code::*;
pub use device_is_active::*;
pub use list_devices::*;
pub use pair_device::*;
pub use revoke_device::*;
pub use token::*;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{TimeDelta, TimeZone, Utc};
    use domain::{
        Actor, ActorKind, AuditAction, AuditEntry, Details, Device, DeviceId, DeviceName,
        DeviceNameError, Resource, SystemTask,
    };

    use super::*;
    use crate::testing::{
        FixedClock, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders, InMemorySettings,
        InMemoryTags, InMemoryTrustedSenders, RecordingBus, SeqSecrets,
    };

    struct Fixture {
        deps: Deps,
        repo: Arc<InMemoryDevices>,
        clock: Arc<FixedClock>,
        bus: Arc<RecordingBus>,
    }

    fn fixture() -> Fixture {
        let repo = Arc::new(InMemoryDevices::new());
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        ));
        let bus = Arc::new(RecordingBus::new());
        let deps = Deps {
            repo: repo.clone(),
            clock: clock.clone(),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: bus.clone(),
            settings: Arc::new(InMemorySettings::new()),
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
        Fixture {
            deps,
            repo,
            clock,
            bus,
        }
    }

    fn cli() -> Actor {
        Actor::system(SystemTask::Cli)
    }

    fn caller() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    /// Every entry, as text, to look for a secret in it.
    fn entries_text(entries: &[AuditEntry]) -> String {
        format!("{entries:?}")
    }

    impl Fixture {
        async fn create(&self, actor: &Actor, by: Option<DeviceId>) -> CreatedPairingCode {
            CreatePairingCode::new(self.deps.clone())
                .execute(actor, by)
                .await
                .unwrap()
        }

        async fn code(&self) -> String {
            let created = self.create(&cli(), None).await;
            created.code.to_string().to_lowercase()
        }

        async fn pair(&self, code: &str, name: &str) -> Result<PairedDevice, PairError> {
            PairDevice::new(self.deps.clone()).execute(code, name).await
        }

        async fn pair_new(&self, name: &str) -> PairedDevice {
            let code = self.code().await;
            self.pair(&code, name).await.unwrap()
        }

        async fn authenticate_device(&self, token: &str) -> Option<Device> {
            AuthenticateDevice::new(self.deps.clone())
                .execute(token)
                .await
                .unwrap()
        }

        async fn authenticate(&self, token: &str) -> Option<DeviceId> {
            self.authenticate_device(token)
                .await
                .map(|device| device.id)
        }

        async fn revoke(&self, id: DeviceId) -> bool {
            self.revoke_as(&caller(), id).await
        }

        async fn revoke_as(&self, actor: &Actor, id: DeviceId) -> bool {
            RevokeDevice::new(self.deps.clone())
                .execute(actor, id)
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn authenticated_device_carries_its_name() {
        let f = fixture();
        let paired = f.pair_new("Test phone").await;
        let device = f.authenticate_device(paired.token.as_str()).await.unwrap();
        assert_eq!(device.name.as_str(), "Test phone");
    }

    #[tokio::test]
    async fn pair_then_authenticate() {
        let f = fixture();
        let paired = f.pair_new("Phone").await;
        assert_eq!(paired.device.name.as_str(), "Phone");
        assert_eq!(
            f.authenticate(paired.token.as_str()).await,
            Some(paired.device.id)
        );
    }

    #[tokio::test]
    async fn created_code_expires_after_ttl() {
        let f = fixture();
        let created = f.create(&cli(), None).await;
        assert_eq!(
            created.expires_at,
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 10, 0).unwrap()
        );
    }

    #[tokio::test]
    async fn token_shape() {
        let f = fixture();
        let token = f.pair_new("Phone").await.token;
        assert!(token.as_str().starts_with("um_"));
        assert_eq!(token.as_str().len(), 46);
        assert!(looks_like_token(token.as_str()));
        assert!(!looks_like_token("um_short"));
    }

    #[test]
    fn looks_like_token_rejects_wrong_prefix_or_alphabet() {
        let body = "A".repeat(43);
        assert!(looks_like_token(&format!("um_{body}")));
        assert!(!looks_like_token(&format!("xx_{body}")));
        assert!(!looks_like_token(&format!("um_{}+", "A".repeat(42))));
        assert!(!looks_like_token(&format!("um_{body}A")));
    }

    #[test]
    fn hashes_are_lowercase_hex_sha256() {
        // SHA-256 of the empty string and of "abc", well-known vectors.
        assert_eq!(
            hash_token(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let code = domain::PairingCode::parse("04hm-asw9").unwrap();
        assert_eq!(hash_pairing_code(&code), hash_token("04HMASW9"));
    }

    #[tokio::test]
    async fn token_not_stored_in_clear() {
        let f = fixture();
        let token = f.pair_new("Phone").await.token;
        assert_eq!(
            f.repo.stored_token_hashes(),
            vec![hash_token(token.as_str())]
        );
        assert_eq!(format!("{token:?}"), "DeviceToken(..)");
    }

    #[tokio::test]
    async fn code_valid_until_ttl() {
        let f = fixture();
        let code = f.code().await;
        f.clock
            .advance(TimeDelta::minutes(9) + TimeDelta::seconds(59));
        assert!(f.pair(&code, "Phone").await.is_ok());

        let code = f.code().await;
        f.clock.advance(TimeDelta::minutes(10));
        assert!(matches!(
            f.pair(&code, "Phone").await,
            Err(PairError::InvalidCode)
        ));
    }

    #[tokio::test]
    async fn code_single_use() {
        let f = fixture();
        let code = f.code().await;
        f.pair(&code, "Phone").await.unwrap();
        assert!(matches!(
            f.pair(&code, "Tablet").await,
            Err(PairError::InvalidCode)
        ));
    }

    #[tokio::test]
    async fn unknown_and_malformed_code() {
        let f = fixture();
        f.code().await;
        for code in ["0000-0000", "nope"] {
            assert!(
                matches!(f.pair(code, "Phone").await, Err(PairError::InvalidCode)),
                "{code}"
            );
        }
    }

    #[tokio::test]
    async fn invalid_name_wins() {
        let f = fixture();
        assert!(matches!(
            f.pair("nope", "  ").await,
            Err(PairError::InvalidName(DeviceNameError::Empty))
        ));
    }

    #[tokio::test]
    async fn revoked_device_does_not_authenticate() {
        let f = fixture();
        let paired = f.pair_new("Phone").await;
        assert!(f.revoke(paired.device.id).await);
        assert_eq!(f.authenticate(paired.token.as_str()).await, None);
        assert!(!f.revoke(paired.device.id).await);
        assert!(!f.revoke(DeviceId::new(999)).await);
    }

    #[tokio::test]
    async fn revoke_publishes_device_revoked() {
        let f = fixture();
        let paired = f.pair_new("Phone").await;
        f.revoke(paired.device.id).await;
        assert!(matches!(
            f.bus.events().as_slice(),
            [_, domain::Event::DeviceRevoked(id)] if *id == paired.device.id
        ));
    }

    #[tokio::test]
    async fn pair_publishes_device_paired() {
        let f = fixture();
        let paired = f.pair_new("Phone").await;
        assert!(matches!(
            f.bus.events().as_slice(),
            [domain::Event::DevicePaired(id)] if *id == paired.device.id
        ));
    }

    #[tokio::test]
    async fn refused_pairing_publishes_nothing() {
        let f = fixture();
        let code = f.code().await;
        assert!(f.pair(&code, "  ").await.is_err()); // invalid name
        assert!(f.pair("0000-0000", "Phone").await.is_err()); // unknown code
        assert!(f.pair("nope", "Phone").await.is_err()); // malformed code
        let old = f.code().await;
        f.clock.advance(TimeDelta::minutes(10));
        assert!(f.pair(&old, "Phone").await.is_err()); // expired code
        assert!(f.bus.events().is_empty());
        let code = f.code().await;
        f.pair(&code, "Phone").await.unwrap();
        assert!(f.pair(&code, "Tablet").await.is_err()); // used code
        assert_eq!(f.bus.events().len(), 1);
    }

    #[tokio::test]
    async fn revoke_unknown_publishes_nothing() {
        let f = fixture();
        assert!(!f.revoke(DeviceId::new(999)).await);
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn revocation_voids_the_codes_the_device_made() {
        let f = fixture();
        let maker = f.pair_new("Phone").await.device.id;
        let other = f.pair_new("Tablet").await.device.id;
        let of_maker = f.create(&caller(), Some(maker)).await.code.to_string();
        let of_other = f.create(&caller(), Some(other)).await.code.to_string();
        let of_cli = f.code().await;
        assert!(!f.revoke(DeviceId::new(999)).await);
        assert!(f.revoke(maker).await);
        assert!(matches!(
            f.pair(&of_maker, "Watch").await,
            Err(PairError::InvalidCode)
        ));
        assert!(f.pair(&of_other, "Watch").await.is_ok());
        assert!(f.pair(&of_cli, "Laptop").await.is_ok());
    }

    #[tokio::test]
    async fn a_code_stored_after_the_revocation_of_its_maker_is_refused() {
        let f = fixture();
        let maker = f.pair_new("Phone").await.device.id;
        assert!(f.revoke(maker).await);
        let code = f.create(&caller(), Some(maker)).await.code.to_string();
        assert!(matches!(
            f.pair(&code, "Watch").await,
            Err(PairError::InvalidCode)
        ));
    }

    #[tokio::test]
    async fn last_seen_throttled() {
        let f = fixture();
        let token = f.pair_new("Phone").await.token;
        f.authenticate(token.as_str()).await;
        f.authenticate(token.as_str()).await;
        assert_eq!(f.repo.touch_count(), 1);
        f.clock.advance(TimeDelta::seconds(59));
        f.authenticate(token.as_str()).await;
        assert_eq!(f.repo.touch_count(), 1);
        f.clock.advance(TimeDelta::seconds(1));
        f.authenticate(token.as_str()).await;
        assert_eq!(f.repo.touch_count(), 2);
    }

    #[tokio::test]
    async fn failed_last_seen_write_does_not_fail_authentication() {
        let f = fixture();
        let paired = f.pair_new("Phone").await;
        f.repo.fail_touch(true);
        assert_eq!(
            f.authenticate(paired.token.as_str()).await,
            Some(paired.device.id)
        );
        assert_eq!(f.repo.touch_count(), 1);
    }

    #[tokio::test]
    async fn list_returns_active_only() {
        let f = fixture();
        let first = f.pair_new("Phone").await;
        let second = f.pair_new("Tablet").await;
        f.revoke(first.device.id).await;
        let listed = ListDevices::new(f.deps.clone()).execute().await.unwrap();
        let ids: Vec<_> = listed.iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![second.device.id]);
    }

    #[tokio::test]
    async fn device_is_active_only_while_paired_and_not_revoked() {
        let f = fixture();
        let first = f.pair_new("Phone").await;
        let second = f.pair_new("Tablet").await;
        f.revoke(first.device.id).await;
        let is_active = DeviceIsActive::new(f.deps.clone());
        assert!(is_active.execute(second.device.id).await.unwrap());
        assert!(!is_active.execute(first.device.id).await.unwrap());
        assert!(!is_active.execute(DeviceId::new(999)).await.unwrap());
        f.repo.fail_reads(true);
        assert!(is_active.execute(second.device.id).await.is_err());
    }

    #[tokio::test]
    async fn malformed_token_skips_lookup() {
        let f = fixture();
        f.pair_new("Phone").await;
        assert_eq!(f.authenticate("Bearer x").await, None);
        assert_eq!(f.repo.touch_count(), 0);
        assert_eq!(f.repo.lookup_count(), 0);
    }

    #[test]
    fn pair_error_messages_hide_secrets() {
        assert_eq!(PairError::InvalidCode.to_string(), "invalid_pairing_code");
    }

    fn code_entry(actor: &Actor, expires_at: &str) -> AuditEntry {
        AuditEntry::new(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            actor,
            Resource::PairingCode,
            AuditAction::Created,
        )
        .details(Details::new().with("expires_at", expires_at))
    }

    #[tokio::test]
    async fn create_code_records_the_cli_or_the_calling_device() {
        let f = fixture();
        f.create(&cli(), None).await;
        f.create(&caller(), Some(DeviceId::new(7))).await;
        let expires = "2026-01-01T00:10:00.000Z";
        assert_eq!(
            f.repo.audit_entries(),
            [code_entry(&cli(), expires), code_entry(&caller(), expires)]
        );
        let cli = &f.repo.audit_entries()[0].actor;
        assert_eq!(cli.kind, ActorKind::System);
        assert_eq!(cli.id.as_deref(), Some("cli"));
    }

    #[tokio::test]
    async fn pair_records_the_new_device_as_actor_and_resource() {
        let f = fixture();
        let paired = f.pair_new("Phone").await;
        let entries = f.repo.audit_entries();
        assert_eq!(entries.len(), 2);
        let id = paired.device.id.get().to_string();
        let expected = AuditEntry::new(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            &Actor {
                kind: ActorKind::Device,
                id: Some(id.clone()),
                label: Some("Phone".into()),
                detail: None,
            },
            Resource::Device,
            AuditAction::Paired,
        )
        .resource_id(id)
        .resource_label("Phone");
        assert_eq!(entries[1], expected);
    }

    #[tokio::test]
    async fn code_and_pair_entries_hold_no_secret() {
        let f = fixture();
        let created = f.create(&caller(), Some(DeviceId::new(7))).await;
        let paired = f.pair(&created.code.to_string(), "Phone").await.unwrap();
        let text = entries_text(&f.repo.audit_entries());
        assert_eq!(f.repo.audit_entries().len(), 2);
        let code = created.code.as_str();
        for secret in [
            code.to_owned(),
            code.to_lowercase(),
            created.code.to_string(),
            created.code.to_string().to_lowercase(),
            hash_pairing_code(&created.code),
            paired.token.as_str().to_owned(),
            hash_token(paired.token.as_str()),
        ] {
            assert!(!text.contains(&secret), "{secret} in {text}");
        }
    }

    #[tokio::test]
    async fn refused_pairing_records_nothing() {
        let f = fixture();
        let code = f.code().await;
        let _ = f.pair(&code, "  ").await; // invalid name
        let _ = f.pair("0000-0000", "Phone").await; // unknown code
        let _ = f.pair("nope", "Phone").await; // malformed code
        f.pair(&code, "Phone").await.unwrap();
        let _ = f.pair(&code, "Tablet").await; // used code
        let actions: Vec<_> = f.repo.audit_entries().iter().map(|e| e.action).collect();
        assert_eq!(actions, [AuditAction::Created, AuditAction::Paired]);
    }

    #[tokio::test]
    async fn revoke_records_the_caller_and_the_device_name() {
        let f = fixture();
        let paired = f.pair_new("Tablet").await;
        assert!(f.revoke(paired.device.id).await);
        assert!(!f.revoke(paired.device.id).await);
        assert!(!f.revoke(DeviceId::new(999)).await);
        let entries = f.repo.audit_entries();
        assert_eq!(entries.len(), 3);
        let id = paired.device.id.get().to_string();
        assert_eq!(
            entries[2],
            AuditEntry::new(
                Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
                &caller(),
                Resource::Device,
                AuditAction::Revoked,
            )
            .resource_id(id)
            .resource_label("Tablet")
        );
    }

    #[tokio::test]
    async fn self_revoke_records_the_device_as_both() {
        let f = fixture();
        let paired = f.pair_new("Phone").await;
        let me = Actor::device(paired.device.id, &paired.device.name);
        assert!(f.revoke_as(&me, paired.device.id).await);
        let entry = f.repo.audit_entries().pop().unwrap();
        assert_eq!(entry.actor.id, entry.resource_id);
        assert_eq!(entry.actor.label, entry.resource_label);
    }
}
