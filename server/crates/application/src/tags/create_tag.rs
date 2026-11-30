use domain::{Color, Event, Tag, TagDescription, TagKey, TagName};

use super::{TagSummary, TagUseCaseError};
use crate::Deps;

/// Creates a user tag.
pub struct CreateTag(Deps);

impl CreateTag {
    pub fn new(deps: Deps) -> Self {
        CreateTag(deps)
    }

    /// The key comes from the name (see [`TagKey::derive`]) and never
    /// changes. `color` defaults to grey. Publishes [`Event::TagsChanged`]
    /// after the write only.
    pub async fn execute(
        &self,
        name: &str,
        description: &str,
        color: Option<&str>,
    ) -> Result<TagSummary, TagUseCaseError> {
        let name = TagName::parse(name)?;
        let description = TagDescription::parse(description)?;
        let color = color.map_or_else(|| Ok(Color::default_color()), Color::parse)?;
        let live = self.0.tags.list().await?;
        let key = TagKey::derive(name.as_str(), &|candidate| {
            live.iter().any(|t| t.key.as_str() == candidate)
        });
        let tag = Tag::new(key, Some(name), Some(description), color)?;
        self.0.tags.insert(&tag, self.0.clock.now()).await?;
        self.0.events.publish(Event::TagsChanged);
        Ok(TagSummary { tag, mail_count: 0 })
    }
}
