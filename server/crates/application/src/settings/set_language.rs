use domain::{Actor, AuditAction, AuditEntry, Event, Language, Resource};
use ports::RepositoryError;

use crate::Deps;

/// Chooses the language, for all devices.
pub struct SetLanguage(Deps);

impl SetLanguage {
    pub fn new(deps: Deps) -> Self {
        SetLanguage(deps)
    }

    /// The adapter decides whether the value changes (unset counts as
    /// different from any language) and writes the audit entry (by
    /// `actor`) with the change. Publishes [`Event::SettingsChanged`] only
    /// when it did; setting the stored language again writes and publishes
    /// nothing. A stored value that cannot be read (for example an unknown
    /// code) is replaced; a failed write returns the error and publishes
    /// nothing.
    pub async fn execute(&self, actor: &Actor, language: Language) -> Result<(), RepositoryError> {
        let now = self.0.clock.now();
        let audit = AuditEntry::new(now, actor, Resource::Setting, AuditAction::Updated)
            .resource_id("language");
        if self.0.settings.set_language(language, now, audit).await? {
            self.0.events.publish(Event::SettingsChanged);
        }
        Ok(())
    }
}
