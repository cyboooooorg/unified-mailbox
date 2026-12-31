//! Storage of paired devices and of the pairing codes that enrol them.
//!
//! Tokens and codes reach the store only as hashes: the store never sees
//! a secret in clear.

use chrono::{DateTime, Utc};
use domain::{AuditEntry, Device, DeviceId, DeviceName};

/// A pairing code to store, by the hash of its normalized characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPairingCode {
    pub code_hash: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// The device that asked for the code; `None` when it comes from the
    /// server's `pair-code` subcommand (first device, recovery).
    pub created_by: Option<DeviceId>,
}

/// A device to store, by the hash of its bearer token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewDevice {
    pub name: DeviceName,
    pub token_hash: String,
    pub created_at: DateTime<Utc>,
}

/// Opaque storage failure: the HTTP layer maps it to 500.
#[derive(Debug, thiserror::Error)]
#[error("repository: {0}")]
pub struct RepositoryError(pub Box<dyn std::error::Error + Send + Sync>);

/// Paired devices and pairing codes.
#[async_trait::async_trait]
pub trait DeviceRepository: Send + Sync {
    /// Stores the code and `audit` in one transaction. Also deletes the
    /// codes that are used or expired at `code.created_at`.
    async fn insert_pairing_code(
        &self,
        code: NewPairingCode,
        audit: &AuditEntry,
    ) -> Result<(), RepositoryError>;

    /// In one transaction: marks the code used if it exists, is unused,
    /// `now < expires_at` and the device that made it, if any, is not
    /// revoked, then inserts the device and writes `audit`,
    /// with its actor id and resource id set to the new device's id.
    /// `None`, and nothing written, otherwise.
    async fn redeem_pairing_code(
        &self,
        code_hash: &str,
        now: DateTime<Utc>,
        device: NewDevice,
        audit: AuditEntry,
    ) -> Result<Option<Device>, RepositoryError>;

    /// Active (not revoked) devices only.
    async fn find_active_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<Device>, RepositoryError>;

    async fn touch_last_seen(&self, id: DeviceId, at: DateTime<Utc>)
    -> Result<(), RepositoryError>;

    /// Active devices, oldest `created_at` first, then by id.
    async fn list_active(&self) -> Result<Vec<Device>, RepositoryError>;

    /// Revokes the device and writes `audit` in one transaction, with its
    /// resource id set to the device's id and its resource label to the
    /// device's name. In the same transaction, deletes the unused pairing
    /// codes the device made. `false`, and nothing written, when the device is
    /// unknown or already revoked.
    async fn revoke(
        &self,
        id: DeviceId,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;
}
