//! `TrustedSenderRepository` and `KnownSenders`: the senders the user
//! trusts, and the senders the mailbox has already vouched for.

use chrono::{DateTime, Utc};
use domain::{AccountId, EmailAddress, ProviderMailId, TrustedPattern};

use crate::devices::RepositoryError;

/// A trusted pattern as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredPattern {
    pub pattern: TrustedPattern,
    pub created_at: DateTime<Utc>,
}

/// Why a trusted pattern could not be written.
#[derive(Debug, thiserror::Error)]
pub enum TrustedSenderWriteError {
    /// The pattern is already stored.
    #[error("trusted_sender_exists")]
    Exists,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// The patterns the user added: addresses and domains whose mail is
/// trusted.
#[async_trait::async_trait]
pub trait TrustedSenderRepository: Send + Sync {
    /// Every stored pattern, by creation time then pattern. A stored row
    /// that no longer parses is a `RepositoryError` naming it.
    async fn list(&self) -> Result<Vec<StoredPattern>, RepositoryError>;

    /// `Exists` when the pattern is already stored.
    async fn insert(
        &self,
        pattern: &TrustedPattern,
        at: DateTime<Utc>,
    ) -> Result<(), TrustedSenderWriteError>;

    /// `Ok(false)` when the pattern was not stored.
    async fn delete(&self, pattern: &TrustedPattern) -> Result<bool, RepositoryError>;
}

/// Whether the mailbox itself vouches for a sender.
#[async_trait::async_trait]
pub trait KnownSenders: Send + Sync {
    /// True when the user wrote to `sender`, rescued one of its mails, or
    /// it has at least `KNOWN_MIN_MAILS` legitimate mails (DMARC passed,
    /// classified, neither spam nor unknown nor phishing, not in junk).
    /// `exclude` leaves out the mail being judged: the mail's own
    /// `(account, provider id)`.
    async fn is_known(
        &self,
        sender: &EmailAddress,
        exclude: Option<(AccountId, &ProviderMailId)>,
    ) -> Result<bool, RepositoryError>;
}
