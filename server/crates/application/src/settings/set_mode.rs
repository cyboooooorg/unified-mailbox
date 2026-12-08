use domain::{Actor, AuditAction, AuditEntry, Event, Mode, Resource};
use ports::RepositoryError;

use crate::Deps;

/// Why the mode could not be set.
#[derive(Debug, thiserror::Error)]
pub enum SetModeError {
    /// Going active needs an explicit confirmation.
    #[error("switching to active mode needs a confirmation")]
    ConfirmationRequired,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Chooses the mode, for all devices.
pub struct SetMode(Deps);

impl SetMode {
    pub fn new(deps: Deps) -> Self {
        SetMode(deps)
    }

    /// Going [`Mode::Active`] without `confirmed` is refused before any
    /// read or write, even when already active. The adapter decides
    /// whether the value changes (an unset mode counts as the default) and
    /// writes the audit entry (by `actor`). Publishes
    /// [`Event::SettingsChanged`] only when it did.
    pub async fn execute(
        &self,
        actor: &Actor,
        mode: Mode,
        confirmed: bool,
    ) -> Result<(), SetModeError> {
        if mode == Mode::Active && !confirmed {
            return Err(SetModeError::ConfirmationRequired);
        }
        let now = self.0.clock.now();
        let audit = AuditEntry::new(now, actor, Resource::Setting, AuditAction::Updated)
            .resource_id("mode");
        if self
            .0
            .settings
            .set_mode(mode, self.0.default_mode, now, audit)
            .await?
        {
            self.0.events.publish(Event::SettingsChanged);
        }
        Ok(())
    }
}
