//! Tag use cases: the categories mail is sorted into. The first start
//! seeds the default tags; the user then creates, edits and deletes them.

mod create_tag;
mod delete_tag;
mod list_tags;
mod seed_tags;
mod update_tag;

use domain::{Tag, TagError};
use ports::RepositoryError;

pub use create_tag::*;
pub use delete_tag::*;
pub use list_tags::*;
pub use seed_tags::*;
pub use update_tag::*;

/// A tag and the number of mails filed under it, trash excluded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagSummary {
    pub tag: Tag,
    pub mail_count: u64,
}

/// Why a tag use case failed.
#[derive(Debug, thiserror::Error)]
pub enum TagUseCaseError {
    /// The key is malformed, reserved or unknown.
    #[error("tag not found")]
    NotFound,
    #[error("tag_name_taken")]
    NameTaken,
    /// The tag cannot be deleted (`spam`).
    #[error("tag_protected")]
    Protected,
    /// The tag is listed in `ARCHIVE_CATEGORIES`.
    #[error("tag_in_use")]
    InUse,
    /// `move_to` is malformed, reserved, unknown or the deleted tag itself.
    #[error("invalid move_to")]
    InvalidMoveTo,
    #[error("{0}")]
    Invalid(TagError),
    #[error(transparent)]
    Repository(RepositoryError),
}

impl From<TagError> for TagUseCaseError {
    fn from(err: TagError) -> Self {
        TagUseCaseError::Invalid(err)
    }
}

impl From<ports::TagWriteError> for TagUseCaseError {
    fn from(err: ports::TagWriteError) -> Self {
        match err {
            ports::TagWriteError::NameTaken => TagUseCaseError::NameTaken,
            ports::TagWriteError::KeyTaken => {
                TagUseCaseError::Repository(RepositoryError("tag key already stored".into()))
            }
            ports::TagWriteError::Repository(err) => TagUseCaseError::Repository(err),
        }
    }
}

impl From<RepositoryError> for TagUseCaseError {
    fn from(err: RepositoryError) -> Self {
        TagUseCaseError::Repository(err)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use chrono::{TimeZone, Utc};
    use domain::{Event, TagError, TagKey};

    use super::*;
    use crate::Deps;
    use crate::testing::{
        FixedClock, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders, InMemorySettings,
        InMemoryTags, InMemoryTrustedSenders, RecordingBus, SeqSecrets,
    };

    struct Fixture {
        deps: Deps,
        tags: Arc<InMemoryTags>,
        bus: Arc<RecordingBus>,
    }

    fn fixture_over(tags: InMemoryTags) -> Fixture {
        let tags = Arc::new(tags);
        let bus = Arc::new(RecordingBus::new());
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(
                Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            )),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: bus.clone(),
            settings: Arc::new(InMemorySettings::new()),
            tags: tags.clone(),
            archive_tags: BTreeSet::from([key("newsletter")]),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(crate::testing::InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
        };
        Fixture { deps, tags, bus }
    }

    fn fixture() -> Fixture {
        fixture_over(InMemoryTags::with_defaults())
    }

    fn empty_fixture() -> Fixture {
        fixture_over(InMemoryTags::new())
    }

    fn key(raw: &str) -> TagKey {
        TagKey::from_stored(raw).unwrap()
    }

    fn changed(f: &Fixture) -> usize {
        f.bus
            .events()
            .iter()
            .filter(|e| matches!(e, Event::TagsChanged))
            .count()
    }

    impl Fixture {
        async fn list(&self) -> Vec<TagSummary> {
            ListTags::new(self.deps.clone()).execute().await.unwrap()
        }

        async fn create(&self, name: &str) -> Result<TagSummary, TagUseCaseError> {
            CreateTag::new(self.deps.clone())
                .execute(name, "An invented description", None)
                .await
        }

        async fn delete(&self, k: &str, move_to: Option<&str>) -> Result<(), TagUseCaseError> {
            DeleteTag::new(self.deps.clone()).execute(k, move_to).await
        }
    }

    #[tokio::test]
    async fn seed_creates_the_defaults_once() {
        let f = empty_fixture();
        let seed = SeedTags::new(f.deps.clone());
        assert!(seed.execute().await.unwrap());
        assert!(!seed.execute().await.unwrap());
        let keys: Vec<String> = f
            .list()
            .await
            .iter()
            .map(|s| s.tag.key.as_str().to_owned())
            .collect();
        assert_eq!(
            keys,
            [
                "important",
                "personal",
                "work",
                "transaction",
                "notification",
                "newsletter",
                "promotion",
                "spam"
            ]
        );
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn list_carries_mail_counts() {
        let f = fixture();
        f.tags.add_mails(&key("work"), 3);
        for s in f.list().await {
            let expected = if s.tag.key == key("work") { 3 } else { 0 };
            assert_eq!(s.mail_count, expected, "{}", s.tag.key.as_str());
        }
    }

    #[tokio::test]
    async fn create_derives_the_key_and_publishes() {
        let f = fixture();
        let created = f.create("Voyages d'été").await.unwrap();
        assert_eq!(created.tag.key.as_str(), "voyages-d-ete");
        assert_eq!(created.tag.color.as_str(), "#868e96");
        assert_eq!(created.mail_count, 0);
        assert!(matches!(f.bus.events().as_slice(), [Event::TagsChanged]));
        assert_eq!(f.list().await.len(), 9);
    }

    #[tokio::test]
    async fn create_skips_the_reserved_key() {
        let f = fixture();
        let created = f.create("Unknown").await.unwrap();
        assert_eq!(created.tag.key.as_str(), "unknown-2");
    }

    #[tokio::test]
    async fn create_suffixes_a_taken_key() {
        let f = fixture();
        assert_eq!(f.create("Travel").await.unwrap().tag.key.as_str(), "travel");
        assert_eq!(
            f.create("Travel!").await.unwrap().tag.key.as_str(),
            "travel-2"
        );
        assert!(matches!(
            f.create("TRAVEL").await,
            Err(TagUseCaseError::NameTaken)
        ));
        assert_eq!(f.create("Work").await.unwrap().tag.key.as_str(), "work-2");
    }

    #[tokio::test]
    async fn create_rejects_invalid_fields() {
        let f = fixture();
        let create = CreateTag::new(f.deps.clone());
        assert!(matches!(
            create.execute("  ", "A description", None).await,
            Err(TagUseCaseError::Invalid(TagError::NameEmpty))
        ));
        assert!(matches!(
            create.execute("Name", &"x".repeat(501), None).await,
            Err(TagUseCaseError::Invalid(TagError::DescriptionTooLong {
                max: 500
            }))
        ));
        assert!(matches!(
            create.execute("Name", "A description", Some("red")).await,
            Err(TagUseCaseError::Invalid(TagError::InvalidColor))
        ));
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn update_keeps_the_key_and_accepts_a_case_change() {
        let f = fixture();
        f.create("Travel").await.unwrap();
        let updated = UpdateTag::new(f.deps.clone())
            .execute("travel", Some("TRAVEL"), Some("Trips"), "#AABBCC")
            .await
            .unwrap();
        assert_eq!(updated.tag.key.as_str(), "travel");
        assert_eq!(updated.tag.name.unwrap().as_str(), "TRAVEL");
        assert_eq!(updated.tag.color.as_str(), "#aabbcc");
        assert_eq!(changed(&f), 2);
    }

    #[tokio::test]
    async fn update_to_another_tags_name_is_name_taken() {
        let f = fixture();
        f.create("Travel").await.unwrap();
        f.create("Sport").await.unwrap();
        let err = UpdateTag::new(f.deps.clone())
            .execute("sport", Some("travel"), Some("Trips"), "#aabbcc")
            .await;
        assert!(matches!(err, Err(TagUseCaseError::NameTaken)));
        assert_eq!(changed(&f), 2);
    }

    #[tokio::test]
    async fn update_resets_a_default() {
        let f = fixture();
        let update = UpdateTag::new(f.deps.clone());
        let named = update
            .execute("work", Some("Office"), None, "#1971c2")
            .await
            .unwrap();
        assert_eq!(named.tag.name.unwrap().as_str(), "Office");
        let reset = update.execute("work", None, None, "#1971c2").await.unwrap();
        assert!(reset.tag.name.is_none());
        assert_eq!(changed(&f), 2);
    }

    #[tokio::test]
    async fn update_user_tag_with_null_name_is_refused() {
        let f = fixture();
        f.create("Travel").await.unwrap();
        let err = UpdateTag::new(f.deps.clone())
            .execute("travel", None, Some("Trips"), "#aabbcc")
            .await;
        assert!(matches!(
            err,
            Err(TagUseCaseError::Invalid(TagError::TextRequired))
        ));
        assert_eq!(changed(&f), 1);
    }

    #[tokio::test]
    async fn update_missing_or_malformed_key_is_not_found() {
        let f = fixture();
        for k in ["nope", "Bad Key", "unknown"] {
            let err = UpdateTag::new(f.deps.clone())
                .execute(k, Some("Name"), Some("Text"), "#aabbcc")
                .await;
            assert!(matches!(err, Err(TagUseCaseError::NotFound)), "{k}");
        }
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn delete_spam_is_protected() {
        let f = fixture();
        assert!(matches!(
            f.delete("spam", None).await,
            Err(TagUseCaseError::Protected)
        ));
        assert!(f.bus.events().is_empty());
        assert_eq!(f.list().await.len(), 8);
    }

    #[tokio::test]
    async fn delete_archive_tag_is_in_use() {
        let f = fixture();
        assert!(matches!(
            f.delete("newsletter", None).await,
            Err(TagUseCaseError::InUse)
        ));
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn delete_missing_or_malformed_key_is_not_found() {
        let f = fixture();
        for k in ["nope", "Bad Key", "unknown"] {
            assert!(
                matches!(f.delete(k, None).await, Err(TagUseCaseError::NotFound)),
                "{k}"
            );
        }
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn delete_checks_run_in_order() {
        let f = fixture();
        assert!(matches!(
            f.delete("spam", Some("nope")).await,
            Err(TagUseCaseError::Protected)
        ));
        assert!(matches!(
            f.delete("newsletter", Some("nope")).await,
            Err(TagUseCaseError::InUse)
        ));
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn create_retries_when_the_key_was_taken_meanwhile() {
        let f = fixture();
        f.tags.fail_next_insert_with_key_taken();
        let created = f.create("Travel").await.unwrap();
        assert_eq!(created.tag.key.as_str(), "travel");
        assert_eq!(changed(&f), 1);
        assert_eq!(f.list().await.len(), 9);
    }

    #[tokio::test]
    async fn create_gives_up_after_three_key_clashes() {
        let f = fixture();
        for _ in 0..3 {
            f.tags.fail_next_insert_with_key_taken();
        }
        assert!(matches!(
            f.create("Travel").await,
            Err(TagUseCaseError::Repository(_))
        ));
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn a_deleted_default_key_is_not_reused() {
        let f = fixture();
        f.delete("work", None).await.unwrap();
        let created = f.create("Work").await.unwrap();
        assert_eq!(created.tag.key.as_str(), "work-2");
        assert!(!created.tag.is_default());
    }

    #[tokio::test]
    async fn update_returns_the_mail_count() {
        let f = fixture();
        f.tags.add_mails(&key("work"), 3);
        let updated = UpdateTag::new(f.deps.clone())
            .execute("work", Some("Office"), None, "#1971c2")
            .await
            .unwrap();
        assert_eq!(updated.mail_count, 3);
    }

    #[tokio::test]
    async fn delete_with_move_to_refiles() {
        let f = fixture();
        f.tags.add_mails(&key("promotion"), 2);
        f.delete("promotion", Some("work")).await.unwrap();
        assert_eq!(f.tags.mails_of(Some(&key("work"))), 2);
        assert_eq!(f.list().await.len(), 7);
        assert!(matches!(f.bus.events().as_slice(), [Event::TagsChanged]));
    }

    #[tokio::test]
    async fn delete_without_move_to_uncategorizes() {
        let f = fixture();
        f.tags.add_mails(&key("promotion"), 2);
        let before = f.tags.mails_of(None);
        f.delete("promotion", None).await.unwrap();
        assert_eq!(f.tags.mails_of(None), before + 2);
        assert!(matches!(f.bus.events().as_slice(), [Event::TagsChanged]));
    }

    #[tokio::test]
    async fn delete_move_to_itself_unknown_or_reserved_is_refused() {
        let f = fixture();
        f.tags.add_mails(&key("promotion"), 2);
        for target in ["promotion", "nope", "unknown"] {
            let err = f.delete("promotion", Some(target)).await;
            assert!(
                matches!(err, Err(TagUseCaseError::InvalidMoveTo)),
                "{target}"
            );
        }
        assert_eq!(f.list().await.len(), 8);
        assert_eq!(f.tags.mails_of(Some(&key("promotion"))), 2);
        assert!(f.bus.events().is_empty());
    }

    #[tokio::test]
    async fn failed_write_publishes_nothing() {
        let f = fixture();
        f.tags.fail_writes(true);
        assert!(matches!(
            f.create("Travel").await,
            Err(TagUseCaseError::Repository(_))
        ));
        assert!(matches!(
            f.delete("promotion", None).await,
            Err(TagUseCaseError::Repository(_))
        ));
        assert!(f.bus.events().is_empty());
    }
}
