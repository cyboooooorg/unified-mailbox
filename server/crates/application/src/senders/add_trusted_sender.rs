use domain::{Actor, AuditAction, AuditEntry, Event, PatternSource, Resource, TrustedPattern};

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
    /// stored or configured. The write records an `added` audit entry
    /// for `actor`. Publishes [`Event::TrustedSendersChanged`]
    /// after the write only.
    pub async fn execute(
        &self,
        actor: &Actor,
        raw: &str,
    ) -> Result<TrustedSenderSummary, SenderUseCaseError> {
        let pattern = TrustedPattern::parse(raw)?;
        if self.0.trusted_config.contains(&pattern) {
            return Err(SenderUseCaseError::Exists);
        }
        let created_at = self.0.clock.now();
        let entry = AuditEntry::new(
            created_at,
            actor,
            Resource::TrustedSender,
            AuditAction::Added,
        )
        .resource_id(pattern.as_str())
        .resource_label(pattern.as_str());
        self.0
            .trusted_senders
            .insert(&pattern, created_at, &entry)
            .await?;
        self.0.events.publish(Event::TrustedSendersChanged);
        Ok(TrustedSenderSummary {
            pattern,
            source: PatternSource::User,
            created_at: Some(created_at),
        })
    }
}
