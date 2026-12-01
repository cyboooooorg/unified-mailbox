use domain::{
    Actor, AuditAction, AuditEntry, Color, Event, Resource, Tag, TagDescription, TagKey, TagName,
};
use ports::TagUpdate;

use super::{TagSummary, TagUseCaseError};
use crate::Deps;

/// Replaces the name, description and colour of a tag.
pub struct UpdateTag(Deps);

impl UpdateTag {
    pub fn new(deps: Deps) -> Self {
        UpdateTag(deps)
    }

    /// The key stays. `None` for the name or the description is only
    /// accepted on a default tag (it falls back to the built-in text);
    /// a user tag gets `Invalid(TextRequired)`. Publishes
    /// [`Event::TagsChanged`] after the write only. The entry (by `actor`)
    /// is written with the change; a tag that already has these values is
    /// returned as stored, with no entry and no event.
    pub async fn execute(
        &self,
        actor: &Actor,
        key: &str,
        name: Option<&str>,
        description: Option<&str>,
        color: &str,
    ) -> Result<TagSummary, TagUseCaseError> {
        let key = TagKey::from_stored(key).map_err(|_| TagUseCaseError::NotFound)?;
        if self.0.tags.find(&key).await?.is_none() {
            return Err(TagUseCaseError::NotFound);
        }
        let name = name.map(TagName::parse).transpose()?;
        let description = description.map(TagDescription::parse).transpose()?;
        let tag = Tag::new(key, name, description, Color::parse(color)?)?;
        // Read before the write: once it is saved, a failing read must not
        // turn into a 500. A count a moment old is acceptable.
        let mail_count = self
            .0
            .tags
            .mail_counts()
            .await?
            .get(&tag.key)
            .copied()
            .unwrap_or(0);
        let mut audit = AuditEntry::new(
            self.0.clock.now(),
            actor,
            Resource::Tag,
            AuditAction::Updated,
        )
        .resource_id(tag.key.as_str());
        if let Some(name) = &tag.name {
            audit = audit.resource_label(name.as_str());
        }
        match self.0.tags.update(&tag, audit).await? {
            TagUpdate::Updated => self.0.events.publish(Event::TagsChanged),
            TagUpdate::Unchanged => {}
            TagUpdate::NotFound => return Err(TagUseCaseError::NotFound),
        }
        Ok(TagSummary { tag, mail_count })
    }
}
