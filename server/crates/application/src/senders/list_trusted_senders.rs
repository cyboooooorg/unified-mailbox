use domain::PatternSource;
use ports::RepositoryError;

use super::TrustedSenderSummary;
use crate::Deps;

/// Lists the trusted patterns: the configured ones, then the stored ones.
pub struct ListTrustedSenders(Deps);

impl ListTrustedSenders {
    pub fn new(deps: Deps) -> Self {
        ListTrustedSenders(deps)
    }

    /// Configured patterns first (sorted, no creation time), then the
    /// stored ones in repository order. A stored pattern that is also
    /// configured is listed once, as configured.
    pub async fn execute(&self) -> Result<Vec<TrustedSenderSummary>, RepositoryError> {
        let stored = self.0.trusted_senders.list().await?;
        let configured = self
            .0
            .trusted_config
            .iter()
            .map(|pattern| TrustedSenderSummary {
                pattern: pattern.clone(),
                source: PatternSource::Config,
                created_at: None,
            });
        let user = stored
            .into_iter()
            .filter(|s| !self.0.trusted_config.contains(&s.pattern))
            .map(|s| TrustedSenderSummary {
                pattern: s.pattern,
                source: PatternSource::User,
                created_at: Some(s.created_at),
            });
        Ok(configured.chain(user).collect())
    }
}
