use ports::RepositoryError;

use super::TagSummary;
use crate::Deps;

/// Lists the tags, in display order, with their mail counts.
pub struct ListTags(Deps);

impl ListTags {
    pub fn new(deps: Deps) -> Self {
        ListTags(deps)
    }

    pub async fn execute(&self) -> Result<Vec<TagSummary>, RepositoryError> {
        let tags = self.0.tags.list().await?;
        let counts = self.0.tags.mail_counts().await?;
        Ok(tags
            .into_iter()
            .map(|tag| TagSummary {
                mail_count: counts.get(&tag.key).copied().unwrap_or(0),
                tag,
            })
            .collect())
    }
}
