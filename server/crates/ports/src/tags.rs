//! `TagRepository`: the categories mail is sorted into.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use domain::{AuditEntry, Tag, TagKey};

use crate::devices::RepositoryError;

/// Why a tag could not be written.
#[derive(Debug, thiserror::Error)]
pub enum TagWriteError {
    /// Another tag has the same name, compared case-insensitively.
    #[error("tag_name_taken")]
    NameTaken,
    /// Another tag has the same key (a concurrent create derived it too).
    #[error("tag_key_taken")]
    KeyTaken,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// The outcome of [`TagRepository::delete`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagDeleted {
    Deleted,
    /// The key does not exist; nothing changed.
    NotFound,
    /// `move_to` does not exist (any more); nothing changed.
    MoveToMissing,
}

/// The outcome of [`TagRepository::update`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagUpdate {
    Updated,
    /// The stored tag already has these values: nothing was written, not
    /// even an audit entry.
    Unchanged,
    /// The key does not exist; nothing changed.
    NotFound,
}

/// The tags of the user, in display order.
#[async_trait::async_trait]
pub trait TagRepository: Send + Sync {
    /// Every tag, by position.
    async fn list(&self) -> Result<Vec<Tag>, RepositoryError>;

    async fn find(&self, key: &TagKey) -> Result<Option<Tag>, RepositoryError>;

    /// Appends the tag at the end (max position + 1) and writes `audit`,
    /// in one transaction. A folded-name clash is `NameTaken`.
    async fn insert(
        &self,
        tag: &Tag,
        at: DateTime<Utc>,
        audit: &AuditEntry,
    ) -> Result<(), TagWriteError>;

    /// Replaces name, description and colour. The row is read in the
    /// transaction: the entry gets `changes` from the fields that differ,
    /// and no difference is `Unchanged` (no `UPDATE`, no entry). A clash
    /// with another tag's name is `NameTaken`.
    async fn update(&self, tag: &Tag, audit: AuditEntry) -> Result<TagUpdate, TagWriteError>;

    /// Deletes the tag and, in the same transaction, sets the category of
    /// its mails to `move_to`, or NULL, and writes `audit` with `details`
    /// (`move_to`, `mails_refiled`). `move_to` is checked inside the
    /// transaction: when it does not exist, nothing changes
    /// (`MoveToMissing`).
    async fn delete(
        &self,
        key: &TagKey,
        move_to: Option<&TagKey>,
        audit: AuditEntry,
    ) -> Result<TagDeleted, RepositoryError>;

    /// Inserts `tags` with positions 1.. when the table is empty, in one
    /// transaction; `Ok(true)` when it seeded.
    async fn seed_if_empty(&self, tags: &[Tag], at: DateTime<Utc>)
    -> Result<bool, RepositoryError>;

    /// Mails per live tag key, those in the trash (`location = 'trash'`)
    /// excluded; a tag with no mail is absent from the map.
    async fn mail_counts(&self) -> Result<HashMap<TagKey, u64>, RepositoryError>;
}
