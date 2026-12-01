use domain::{Event, PatternSource, TrustedPattern};

use super::{SenderUseCaseError, TrustedSenderSummary};
use crate::Deps;

/// Trusts an address or a domain.
pub struct AddTrustedSender(Deps);

impl AddTrustedSender {
    pub fn new(deps: Deps) -> Self {
        AddTrustedSender(deps)
    }

    /// `raw` is parsed like any pattern (see [`TrustedPattern::parse`]):
    /// `Invalid` when it is not one, `Exists` when it is already trusted,
    /// stored or configured. Publishes [`Event::TrustedSendersChanged`]
    /// after the write only.
    pub async fn execute(&self, raw: &str) -> Result<TrustedSenderSummary, SenderUseCaseError> {
        let pattern = TrustedPattern::parse(raw)?;
        if self.0.trusted_config.contains(&pattern) {
            return Err(SenderUseCaseError::Exists);
        }
        let created_at = self.0.clock.now();
        self.0.trusted_senders.insert(&pattern, created_at).await?;
        self.0.events.publish(Event::TrustedSendersChanged);
        Ok(TrustedSenderSummary {
            pattern,
            source: PatternSource::User,
            created_at: Some(created_at),
        })
    }
}
