use domain::{
    Actor, AuditAction, AuditEntry, AuditValue, Changes, Color, DEFAULT_TAGS, Event, Resource, Tag,
    TagDescription, TagKey, TagName,
};
use ports::{RepositoryError, TagWriteError};

use super::{TagSummary, TagUseCaseError};
use crate::Deps;

/// Attempts at deriving a free key when concurrent creates clash.
const MAX_ATTEMPTS: u32 = 3;

/// Creates a user tag.
pub struct CreateTag(Deps);

impl CreateTag {
    pub fn new(deps: Deps) -> Self {
        CreateTag(deps)
    }

    /// The key comes from the name (see [`TagKey::derive`]) and never
    /// changes. `color` defaults to grey. Publishes [`Event::TagsChanged`]
    /// after the write only. The tag and its audit entry (by `actor`) are
    /// written together.
    pub async fn execute(
        &self,
        actor: &Actor,
        name: &str,
        description: &str,
        color: Option<&str>,
    ) -> Result<TagSummary, TagUseCaseError> {
        let name = TagName::parse(name)?;
        let description = TagDescription::parse(description)?;
        let color = color.map_or_else(|| Ok(Color::default_color()), Color::parse)?;
        for attempt in 1..=MAX_ATTEMPTS {
            let live = self.0.tags.list().await?;
            // A default key is never given to a user tag, even after the
            // default was deleted: `is_default` goes by key.
            let key = TagKey::derive(name.as_str(), &|candidate| {
                live.iter().any(|t| t.key.as_str() == candidate)
                    || DEFAULT_TAGS.iter().any(|d| d.key == candidate)
            });
            let tag = Tag::new(
                key,
                Some(name.clone()),
                Some(description.clone()),
                color.clone(),
            )?;
            // One entry per attempt: it records the key that is stored.
            let now = self.0.clock.now();
            let audit = AuditEntry::new(now, actor, Resource::Tag, AuditAction::Created)
                .resource_id(tag.key.as_str())
                .resource_label(name.as_str())
                .changes(Changes::created([
                    ("name", AuditValue::from(name.as_str())),
                    ("description", AuditValue::from(description.as_str())),
                    ("color", AuditValue::from(color.as_str())),
                ]));
            match self.0.tags.insert(&tag, now, &audit).await {
                Ok(()) => {
                    self.0.events.publish(Event::TagsChanged);
                    return Ok(TagSummary { tag, mail_count: 0 });
                }
                // A concurrent create took the key: derive it again.
                Err(TagWriteError::KeyTaken) if attempt < MAX_ATTEMPTS => {}
                Err(TagWriteError::KeyTaken) => {
                    return Err(TagUseCaseError::Repository(RepositoryError(
                        "tag key already stored".into(),
                    )));
                }
                Err(err) => return Err(err.into()),
            }
        }
        unreachable!("the last attempt returns")
    }
}
