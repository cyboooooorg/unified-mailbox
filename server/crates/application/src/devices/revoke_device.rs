use domain::{Actor, AuditAction, AuditEntry, DeviceId, Event, Resource};
use ports::RepositoryError;

use crate::Deps;

/// Revokes a device: its token stops working at its next request. The
/// device's row stays.
pub struct RevokeDevice(Deps);

impl RevokeDevice {
    pub fn new(deps: Deps) -> Self {
        RevokeDevice(deps)
    }

    /// Publishes [`Event::DeviceRevoked`] so the device's streams close.
    /// `false` (and no event) when the device is unknown or already revoked.
    /// A revocation records a `revoked` audit entry for `actor`; the
    /// repository completes it with the device's id and name.
    pub async fn execute(&self, actor: &Actor, id: DeviceId) -> Result<bool, RepositoryError> {
        let now = self.0.clock.now();
        let entry = AuditEntry::new(now, actor, Resource::Device, AuditAction::Revoked);
        let revoked = self.0.repo.revoke(id, now, entry).await?;
        if revoked {
            self.0.events.publish(Event::DeviceRevoked(id));
        }
        Ok(revoked)
    }
}
