use domain::default_tags;
use ports::RepositoryError;

use crate::Deps;

/// Creates the default tags on the first start.
pub struct SeedTags(Deps);

impl SeedTags {
    pub fn new(deps: Deps) -> Self {
        SeedTags(deps)
    }

    /// `true` when it seeded: only an empty tag table is filled, so a
    /// default the user deleted never comes back. Publishes no event: it
    /// runs before any client connects.
    pub async fn execute(&self) -> Result<bool, RepositoryError> {
        self.0
            .tags
            .seed_if_empty(&default_tags(), self.0.clock.now())
            .await
    }
}
