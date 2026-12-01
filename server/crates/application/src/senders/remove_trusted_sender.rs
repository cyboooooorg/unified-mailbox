use domain::{Actor, AuditAction, AuditEntry, Event, Resource, TrustedPattern};

use super::SenderUseCaseError;
use crate::Deps;

/// Stops trusting a stored pattern.
pub struct RemoveTrustedSender(Deps);

impl RemoveTrustedSender {
    pub fn new(deps: Deps) -> Self {
        RemoveTrustedSender(deps)
    }

    fn entry(&self, actor: &Actor, stored: &str) -> AuditEntry {
        AuditEntry::new(
            self.0.clock.now(),
            actor,
            Resource::TrustedSender,
            AuditAction::Removed,
        )
        .resource_id(stored)
        .resource_label(stored)
    }

    /// Checked in order: `raw` parses like in [`super::AddTrustedSender`]
    /// (`Invalid`), it is not in `TRUSTED_SENDERS` (`FromConfig`, even
    /// when a stored row repeats it), and it is stored (`NotFound`).
    /// When `raw` no longer parses (a row stored under older rules, such
    /// as a domain now public), its normalized text is deleted as is: if a
    /// row went, that is a success, otherwise `Invalid`.
    /// A row that went records a `removed` audit entry for `actor`, with
    /// the stored text as resource id and label.
    /// Publishes [`Event::TrustedSendersChanged`] after the write only.
    pub async fn execute(&self, actor: &Actor, raw: &str) -> Result<(), SenderUseCaseError> {
        let pattern = match TrustedPattern::parse(raw) {
            Ok(pattern) => pattern,
            Err(err) => {
                let lowered = raw.trim().to_lowercase();
                let text = match lowered.strip_prefix('@') {
                    Some(rest) if !rest.contains('@') => rest,
                    _ => lowered.as_str(),
                };
                if self
                    .0
                    .trusted_senders
                    .delete(text, &self.entry(actor, text))
                    .await?
                {
                    self.0.events.publish(Event::TrustedSendersChanged);
                    return Ok(());
                }
                return Err(err.into());
            }
        };
        if self.0.trusted_config.contains(&pattern) {
            return Err(SenderUseCaseError::FromConfig);
        }
        let entry = self.entry(actor, pattern.as_str());
        if !self
            .0
            .trusted_senders
            .delete(pattern.as_str(), &entry)
            .await?
        {
            return Err(SenderUseCaseError::NotFound);
        }
        self.0.events.publish(Event::TrustedSendersChanged);
        Ok(())
    }
}
