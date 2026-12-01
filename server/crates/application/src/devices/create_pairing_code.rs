use chrono::{DateTime, SecondsFormat, Utc};
use domain::{
    Actor, AuditAction, AuditEntry, Details, DeviceId, PAIRING_CODE_TTL, PairingCode, Resource,
};
use ports::{NewPairingCode, RepositoryError};

use super::{Deps, hash_pairing_code};

/// Issues a one-time pairing code, valid [`PAIRING_CODE_TTL`]. Only its
/// hash is stored; creating a code also deletes the used and expired ones.
pub struct CreatePairingCode(Deps);

/// A code to show once, to the person pairing a new device.
#[derive(Debug)]
pub struct CreatedPairingCode {
    pub code: PairingCode,
    pub expires_at: DateTime<Utc>,
}

impl CreatePairingCode {
    pub fn new(deps: Deps) -> Self {
        CreatePairingCode(deps)
    }

    /// `created_by` is the device that asked for the code, `None` from the
    /// server's `pair-code` subcommand. The write records a `created`
    /// audit entry for `actor` (the calling device, or `system`/`cli`)
    /// whose details hold only `expires_at`: never the code nor its hash.
    pub async fn execute(
        &self,
        actor: &Actor,
        created_by: Option<DeviceId>,
    ) -> Result<CreatedPairingCode, RepositoryError> {
        let mut bytes = [0u8; 5];
        self.0.secrets.fill(&mut bytes);
        let code = PairingCode::from_bytes(bytes);
        let now = self.0.clock.now();
        let expires_at = now + PAIRING_CODE_TTL;
        let entry = AuditEntry::new(now, actor, Resource::PairingCode, AuditAction::Created)
            .details(
                Details::new().with(
                    "expires_at",
                    expires_at
                        .to_rfc3339_opts(SecondsFormat::Millis, true)
                        .as_str(),
                ),
            );
        self.0
            .repo
            .insert_pairing_code(
                NewPairingCode {
                    code_hash: hash_pairing_code(&code),
                    created_at: now,
                    expires_at,
                    created_by,
                },
                &entry,
            )
            .await?;
        Ok(CreatedPairingCode { code, expires_at })
    }
}
