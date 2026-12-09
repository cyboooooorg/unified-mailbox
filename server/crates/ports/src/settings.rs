//! Storage of the server-wide settings.

use chrono::{DateTime, Utc};
use domain::{AuditEntry, Language, Mode};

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

    /// `None` until a mode was stored.
    async fn mode(&self) -> Result<Option<Mode>, RepositoryError>;

    /// Stores `mode`; `default` is the mode in effect when none is
    /// stored. In one transaction, after reading the stored code:
    ///
    /// 1. it equals `mode.code()`: nothing is written, returns `false`;
    /// 2. nothing is stored and `mode == default`: the row alone is
    ///    written (no audit entry), returns `false`;
    /// 3. otherwise the row and `audit` (completed with
    ///    `mode: [before, after]`, `before` being the stored text, an
    ///    unreadable one included, or `default.code()`) are written
    ///    together, returns `true`.
    ///
    /// The returned flag tells whether the effective mode changed.
    async fn set_mode(
        &self,
        mode: Mode,
        default: Mode,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;

    /// Whether the automatic sync is paused; `false` until stored.
    async fn sync_paused(&self) -> Result<bool, RepositoryError>;

    /// Same contract as [`set_language`](Self::set_language): nothing is
    /// written and `false` returned when the stored value (`false` when
    /// absent) equals `paused`; otherwise the row and `audit` (completed
    /// with `autosync_paused: [before, after]`) are written together and
    /// the result is `true`.
    async fn set_sync_paused(
        &self,
        paused: bool,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;
}
