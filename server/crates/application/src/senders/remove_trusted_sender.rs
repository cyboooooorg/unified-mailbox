use domain::{Event, TrustedPattern};

use super::SenderUseCaseError;
use crate::Deps;

/// Stops trusting a stored pattern.
pub struct RemoveTrustedSender(Deps);

impl RemoveTrustedSender {
    pub fn new(deps: Deps) -> Self {
        RemoveTrustedSender(deps)
    }

    /// Checked in order: `raw` parses like in [`super::AddTrustedSender`]
    /// (`Invalid`), it is not in `TRUSTED_SENDERS` (`FromConfig`, even
    /// when a stored row repeats it), and it is stored (`NotFound`).
    /// Publishes [`Event::TrustedSendersChanged`] after the write only.
    pub async fn execute(&self, raw: &str) -> Result<(), SenderUseCaseError> {
        let pattern = TrustedPattern::parse(raw)?;
        if self.0.trusted_config.contains(&pattern) {
            return Err(SenderUseCaseError::FromConfig);
        }
        if !self.0.trusted_senders.delete(&pattern).await? {
            return Err(SenderUseCaseError::NotFound);
        }
        self.0.events.publish(Event::TrustedSendersChanged);
        Ok(())
    }
}
