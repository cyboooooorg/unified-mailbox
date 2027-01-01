//! Sender use cases: the trusted patterns (addresses and domains whose
//! mail is trusted) and the standing of a sender, trusted and known.

mod add_trusted_sender;
mod list_trusted_senders;
mod remove_trusted_sender;
mod sender_standing;

use chrono::{DateTime, Utc};
use domain::{PatternSource, TrustedPattern, TrustedPatternError, TrustedSet};
use ports::{RepositoryError, TrustedSenderWriteError};

pub use add_trusted_sender::*;
pub use list_trusted_senders::*;
pub use remove_trusted_sender::*;
pub use sender_standing::*;

use crate::Deps;

/// The configured patterns and the stored ones, read now.
pub(crate) async fn trusted_set(deps: &Deps) -> Result<TrustedSet, RepositoryError> {
    let stored = deps.trusted_senders.list().await?;
    Ok(TrustedSet::new(
        deps.trusted_config.iter().cloned(),
        stored.into_iter().map(|s| s.pattern),
    ))
}

/// A trusted pattern with where it comes from. `created_at` is `None` for
/// a pattern of the configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedSenderSummary {
    pub pattern: TrustedPattern,
    pub source: PatternSource,
    pub created_at: Option<DateTime<Utc>>,
}

/// Why a sender use case failed.
#[derive(Debug, thiserror::Error)]
pub enum SenderUseCaseError {
    #[error("{0}")]
    Invalid(TrustedPatternError),
    /// The pattern is already trusted, stored or configured.
    #[error("trusted_sender_exists")]
    Exists,
    /// The pattern comes from `TRUSTED_SENDERS`: it cannot be removed.
    #[error("trusted_sender_from_config")]
    FromConfig,
    #[error("trusted sender not found")]
    NotFound,
    #[error(transparent)]
    Repository(RepositoryError),
}

impl From<TrustedPatternError> for SenderUseCaseError {
    fn from(err: TrustedPatternError) -> Self {
        SenderUseCaseError::Invalid(err)
    }
}

impl From<TrustedSenderWriteError> for SenderUseCaseError {
    fn from(err: TrustedSenderWriteError) -> Self {
        match err {
            TrustedSenderWriteError::Exists => SenderUseCaseError::Exists,
            TrustedSenderWriteError::Repository(err) => SenderUseCaseError::Repository(err),
        }
    }
}

impl From<RepositoryError> for SenderUseCaseError {
    fn from(err: RepositoryError) -> Self {
        SenderUseCaseError::Repository(err)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use chrono::TimeZone;
    use domain::{
        AccountId, Actor, AuditAction, AuditEntry, DeviceId, DeviceName, EmailAddress, Event,
        ProviderMailId, Resource,
    };
    use ports::TrustedSenderRepository;

    use super::*;
    use crate::Deps;
    use crate::testing::{
        FixedClock, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders, InMemorySettings,
        InMemoryTags, InMemoryTrustedSenders, RecordingBus, SeqSecrets,
    };

    struct Fixture {
        deps: Deps,
        trusted: Arc<InMemoryTrustedSenders>,
        known: Arc<InMemoryKnownSenders>,
        bus: Arc<RecordingBus>,
    }

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    /// The entry a use case builds for `stored`.
    fn entry(action: AuditAction, stored: &str) -> AuditEntry {
        AuditEntry::new(at(), &actor(), Resource::TrustedSender, action)
            .resource_id(stored)
            .resource_label(stored)
    }

    fn pat(raw: &str) -> TrustedPattern {
        TrustedPattern::parse(raw).unwrap()
    }

    fn addr(raw: &str) -> EmailAddress {
        EmailAddress::parse(raw).unwrap()
    }

    fn fixture_with(config: &[&str], known: &[&str]) -> Fixture {
        let trusted = Arc::new(InMemoryTrustedSenders::new());
        let known = Arc::new(InMemoryKnownSenders::with(known));
        let bus = Arc::new(RecordingBus::new());
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(at())),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: bus.clone(),
            settings: Arc::new(InMemorySettings::new()),
            tags: Arc::new(InMemoryTags::new()),
            archive_tags: BTreeSet::new(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: trusted.clone(),
            known_senders: known.clone(),
            trusted_config: config.iter().map(|raw| pat(raw)).collect(),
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
            trusted,
            known,
            bus,
        }
    }

    fn fixture() -> Fixture {
        fixture_with(&[], &[])
    }

    fn changed(f: &Fixture) -> usize {
        f.bus
            .events()
            .iter()
            .filter(|e| matches!(e, Event::TrustedSendersChanged))
            .count()
    }

    impl Fixture {
        async fn add(&self, raw: &str) -> Result<TrustedSenderSummary, SenderUseCaseError> {
            AddTrustedSender::new(self.deps.clone())
                .execute(&actor(), raw)
                .await
        }

        async fn remove(&self, raw: &str) -> Result<(), SenderUseCaseError> {
            RemoveTrustedSender::new(self.deps.clone())
                .execute(&actor(), raw)
                .await
        }

        async fn list(&self) -> Vec<TrustedSenderSummary> {
            ListTrustedSenders::new(self.deps.clone())
                .execute()
                .await
                .unwrap()
        }

        async fn standing(&self, sender: &str) -> Standing {
            SenderStanding::new(self.deps.clone())
                .execute(&addr(sender), None)
                .await
                .unwrap()
        }

        async fn stored(&self) -> Vec<String> {
            self.trusted
                .list()
                .await
                .unwrap()
                .iter()
                .map(|s| s.pattern.as_str().to_owned())
                .collect()
        }
    }

    #[tokio::test]
    async fn add_normalizes_stores_and_publishes() {
        let f = fixture();
        let summary = f.add("@Example.COM").await.unwrap();
        assert_eq!(summary.pattern, pat("example.com"));
        assert_eq!(summary.source, PatternSource::User);
        assert_eq!(summary.created_at, Some(at()));
        assert_eq!(f.stored().await, ["example.com"]);
        assert_eq!(changed(&f), 1);
    }

    #[tokio::test]
    async fn add_refuses_invalid_and_public() {
        let f = fixture();
        assert!(matches!(
            f.add("com").await,
            Err(SenderUseCaseError::Invalid(
                TrustedPatternError::InvalidDomain
            ))
        ));
        assert!(matches!(
            f.add("gmail.com").await,
            Err(SenderUseCaseError::Invalid(
                TrustedPatternError::PublicDomain
            ))
        ));
        assert!(f.stored().await.is_empty());
        assert_eq!(changed(&f), 0);
    }

    #[tokio::test]
    async fn add_refuses_a_duplicate() {
        let f = fixture_with(&["example.org"], &[]);
        f.add("example.com").await.unwrap();
        assert!(matches!(
            f.add("example.com").await,
            Err(SenderUseCaseError::Exists)
        ));
        assert!(matches!(
            f.add("example.org").await,
            Err(SenderUseCaseError::Exists)
        ));
        assert_eq!(f.stored().await, ["example.com"]);
        assert_eq!(changed(&f), 1);
    }

    #[tokio::test]
    async fn remove_deletes_and_publishes() {
        let f = fixture();
        f.add("example.com").await.unwrap();
        f.remove("example.com").await.unwrap();
        assert!(f.stored().await.is_empty());
        assert_eq!(changed(&f), 2);
    }

    #[tokio::test]
    async fn remove_unknown_is_not_found() {
        let f = fixture();
        assert!(matches!(
            f.remove("example.com").await,
            Err(SenderUseCaseError::NotFound)
        ));
        assert_eq!(changed(&f), 0);
    }

    #[tokio::test]
    async fn remove_from_config_is_refused() {
        let f = fixture_with(&["example.org"], &[]);
        assert!(matches!(
            f.remove("example.org").await,
            Err(SenderUseCaseError::FromConfig)
        ));
        assert_eq!(changed(&f), 0);
    }

    #[tokio::test]
    async fn remove_refuses_an_invalid_pattern() {
        let f = fixture();
        assert!(matches!(
            f.remove("gmail.com").await,
            Err(SenderUseCaseError::Invalid(
                TrustedPatternError::PublicDomain
            ))
        ));
    }

    #[tokio::test]
    async fn remove_deletes_a_stored_row_that_no_longer_parses() {
        let f = fixture();
        f.trusted.insert_raw("gmail.com", at());
        f.remove("gmail.com").await.unwrap();
        assert_eq!(changed(&f), 1);
        assert!(matches!(
            f.remove("gmail.com").await,
            Err(SenderUseCaseError::Invalid(
                TrustedPatternError::PublicDomain
            ))
        ));
    }

    #[tokio::test]
    async fn add_and_remove_record_an_entry_for_the_actor() {
        let f = fixture();
        f.add("@Example.COM").await.unwrap();
        f.remove("example.com").await.unwrap();
        assert_eq!(
            f.trusted.audit_entries(),
            [
                entry(AuditAction::Added, "example.com"),
                entry(AuditAction::Removed, "example.com"),
            ]
        );
    }

    #[tokio::test]
    async fn remove_fallback_records_the_stored_text() {
        let f = fixture();
        f.trusted.insert_raw("gmail.com", at());
        f.remove(" @Gmail.com ").await.unwrap();
        assert_eq!(
            f.trusted.audit_entries(),
            [entry(AuditAction::Removed, "gmail.com")]
        );
    }

    #[tokio::test]
    async fn refused_writes_record_nothing() {
        let f = fixture_with(&["example.org"], &[]);
        f.add("example.com").await.unwrap();
        let _ = f.add("example.com").await; // Exists
        let _ = f.add("example.org").await; // Exists, from the config
        let _ = f.add("com").await; // Invalid
        let _ = f.remove("example.org").await; // FromConfig
        let _ = f.remove("other.example.net").await; // NotFound
        let _ = f.remove("gmail.com").await; // Invalid, no stored row
        assert_eq!(
            f.trusted.audit_entries(),
            [entry(AuditAction::Added, "example.com")]
        );
    }

    #[tokio::test]
    async fn remove_parses_like_add() {
        let f = fixture();
        f.add("example.com").await.unwrap();
        f.remove("@EXAMPLE.com").await.unwrap();
        assert!(f.stored().await.is_empty());
    }

    async fn config_and_stored_duplicate() -> Fixture {
        let f = fixture_with(&["example.org"], &[]);
        let e = entry(AuditAction::Added, "x");
        f.trusted
            .insert(&pat("example.com"), at(), &e)
            .await
            .unwrap();
        f.trusted
            .insert(&pat("example.org"), at(), &e)
            .await
            .unwrap();
        f
    }

    #[tokio::test]
    async fn list_puts_config_first_and_shows_a_duplicate_once() {
        let f = config_and_stored_duplicate().await;
        assert_eq!(
            f.list().await,
            [
                TrustedSenderSummary {
                    pattern: pat("example.org"),
                    source: PatternSource::Config,
                    created_at: None,
                },
                TrustedSenderSummary {
                    pattern: pat("example.com"),
                    source: PatternSource::User,
                    created_at: Some(at()),
                },
            ]
        );
    }

    #[tokio::test]
    async fn config_and_stored_duplicate_cannot_be_removed() {
        let f = config_and_stored_duplicate().await;
        assert!(matches!(
            f.remove("example.org").await,
            Err(SenderUseCaseError::FromConfig)
        ));
        assert_eq!(f.stored().await, ["example.com", "example.org"]);
        assert_eq!(changed(&f), 0);
    }

    #[tokio::test]
    async fn standing_reports_trusted_and_known() {
        let f = fixture_with(&["example.org"], &["papa@example.net"]);
        f.trusted
            .insert(
                &pat("friend@example.com"),
                at(),
                &entry(AuditAction::Added, "x"),
            )
            .await
            .unwrap();
        let s = f.standing("x@mail.example.org").await;
        assert!(s.trusted && !s.known);
        let s = f.standing("friend@example.com").await;
        assert!(s.trusted && !s.known);
        let s = f.standing("papa@example.net").await;
        assert!(!s.trusted && s.known);
        let s = f.standing("other@example.net").await;
        assert!(!s.trusted && !s.known);
    }

    #[tokio::test]
    async fn standing_queries_known_even_when_trusted() {
        let f = fixture_with(&["example.org"], &["x@example.org"]);
        let mail = ProviderMailId::new("m1").unwrap();
        let standing = SenderStanding::new(f.deps.clone())
            .execute(&addr("x@example.org"), Some((AccountId::new(7), &mail)))
            .await
            .unwrap();
        assert!(standing.trusted && standing.known);
        assert_eq!(f.known.excludes(), [Some((AccountId::new(7), mail))]);
    }

    #[tokio::test]
    async fn standing_sees_a_pattern_added_through_the_api() {
        let f = fixture();
        assert!(!f.standing("x@example.com").await.trusted);
        f.add("example.com").await.unwrap();
        assert!(f.standing("x@example.com").await.trusted);
    }
}
