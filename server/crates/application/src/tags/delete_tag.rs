use domain::{Actor, AuditAction, AuditEntry, Event, Resource, TagKey};
use ports::TagDeleted;

use super::TagUseCaseError;
use crate::Deps;

/// Deletes a tag and re-files its mails.
pub struct DeleteTag(Deps);

impl DeleteTag {
    pub fn new(deps: Deps) -> Self {
        DeleteTag(deps)
    }

    /// The mails of the tag go to `move_to`, or lose their category.
    /// Checked in order: the tag exists (`NotFound`), it can be deleted
    /// (`Protected`), it is not in `ARCHIVE_CATEGORIES` (`InUse`), and
    /// `move_to` is another existing tag (`InvalidMoveTo`). Publishes
    /// [`Event::TagsChanged`] after the write only. The entry (by `actor`)
    /// is written with the delete.
    pub async fn execute(
        &self,
        actor: &Actor,
        key: &str,
        move_to: Option<&str>,
    ) -> Result<(), TagUseCaseError> {
        let key = TagKey::from_stored(key).map_err(|_| TagUseCaseError::NotFound)?;
        let tag = self
            .0
            .tags
            .find(&key)
            .await?
            .ok_or(TagUseCaseError::NotFound)?;
        if !tag.can_delete() {
            return Err(TagUseCaseError::Protected);
        }
        if self.0.archive_tags.contains(&key) {
            return Err(TagUseCaseError::InUse);
        }
        let target = match move_to {
            None => None,
            Some(raw) => {
                let target =
                    TagKey::from_stored(raw).map_err(|_| TagUseCaseError::InvalidMoveTo)?;
                if target == key || self.0.tags.find(&target).await?.is_none() {
                    return Err(TagUseCaseError::InvalidMoveTo);
                }
                Some(target)
            }
        };
        let mut audit = AuditEntry::new(
            self.0.clock.now(),
            actor,
            Resource::Tag,
            AuditAction::Deleted,
        )
        .resource_id(key.as_str());
        if let Some(name) = &tag.name {
            audit = audit.resource_label(name.as_str());
        }
        match self.0.tags.delete(&key, target.as_ref(), audit).await? {
            TagDeleted::Deleted => {}
            TagDeleted::NotFound => return Err(TagUseCaseError::NotFound),
            TagDeleted::MoveToMissing => return Err(TagUseCaseError::InvalidMoveTo),
        }
        self.0.events.publish(Event::TagsChanged);
        Ok(())
    }
}
