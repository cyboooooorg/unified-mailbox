//! Storage of the server-wide settings.

use chrono::{DateTime, Utc};
use domain::{AuditEntry, Language};

use crate::devices::RepositoryError;

/// Settings chosen by the user, shared by all their devices.
#[async_trait::async_trait]
pub trait SettingsRepository: Send + Sync {
    /// `None` until a language was set.
    async fn language(&self) -> Result<Option<Language>, RepositoryError>;

    /// Replaces the language; `at` is when it was chosen. The adapter
    /// reads the stored code in the same transaction: when it equals
    /// `language` it writes nothing and returns `false`. Otherwise it
    /// stores the language and `audit` (completed with
    /// `language: [old code or null, new code]`) together and returns
    /// `true`. A stored value that cannot be read counts as different,
    /// its raw text being the "before".
    async fn set_language(
        &self,
        language: Language,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;
}
