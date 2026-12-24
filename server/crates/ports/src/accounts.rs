//! `AccountRepository`: the connected mailboxes and their credentials.

use chrono::{DateTime, Utc};
use domain::{Account, AccountId, AuditEntry, EmailAddress, HistoryErrorCode, ProviderKind};

use crate::devices::RepositoryError;
use crate::mail_provider::ProviderCredentials;

/// The outcome of [`AccountRepository::upsert_connected`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upserted {
    /// A new account was inserted.
    Added(AccountId),
    /// The account existed; its credentials were replaced.
    Reconnected(AccountId),
    /// The account is being removed; nothing was written.
    Removing,
}

/// The outcome of [`AccountRepository::insert_connected`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertedAccount {
    Added(AccountId),
    /// An account has that address; nothing was written.
    Exists,
    /// The account with that address is being removed; nothing was written.
    Removing,
}

/// Why the credentials of an account could not be read.
#[derive(Debug, thiserror::Error)]
pub enum CredentialsError {
    /// The stored secret cannot be decrypted with the current key.
    #[error("secret_undecryptable")]
    Undecryptable,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// The credentials an account is marked for reconnection over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The provider refused these.
    Credentials(ProviderCredentials),
    /// The stored value could not be decrypted: there is none to name.
    Undecryptable,
}

/// The accounts of the user.
#[async_trait::async_trait]
pub trait AccountRepository: Send + Sync {
    /// Accounts not being removed, by id.
    async fn list(&self) -> Result<Vec<Account>, RepositoryError>;

    /// `None` for an unknown id or an account being removed.
    async fn get(&self, id: AccountId) -> Result<Option<Account>, RepositoryError>;

    /// Any account with that address, being removed or not.
    async fn find_by_email(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
    ) -> Result<Option<AccountId>, RepositoryError>;

    /// The accounts whose removal has started, by id, with their
    /// provider (the removal job revokes their grant).
    async fn removing(&self) -> Result<Vec<(AccountId, ProviderKind)>, RepositoryError>;

    /// One transaction: insert or update by (provider, email) keeping the
    /// id, clear `last_error`, write the encrypted credentials, write
    /// `audit` after setting its `resource_id` and `account_id` to the
    /// id and its action to `Reconnected` when the row existed.
    /// A row being removed: `Removing`, nothing written.
    async fn upsert_connected(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
        credentials: &ProviderCredentials,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<Upserted, RepositoryError>;

    /// Like [`upsert_connected`](Self::upsert_connected) for an address
    /// that has no account, and writes nothing when it has one. For a
    /// provider whose login does not prove the address: of two requests at
    /// once, the second must not replace the credentials of the first.
    async fn insert_connected(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
        credentials: &ProviderCredentials,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<InsertedAccount, RepositoryError>;

    /// Also for an account being removed (its job revokes the grant).
    async fn credentials(
        &self,
        id: AccountId,
    ) -> Result<Option<ProviderCredentials>, CredentialsError>;

    /// NULL credentials and `last_error = code`, with `audit`, and returns
    /// whether it did. A compare-and-set in one transaction, only while the
    /// row still holds what was refused: the same value, or for
    /// [`Refused::Undecryptable`] one that still cannot be decrypted.
    /// Anything else (a newer grant, NULL), an unknown id or an account
    /// being removed is left untouched, with no audit entry.
    async fn mark_for_reconnect(
        &self,
        id: AccountId,
        refused: &Refused,
        code: &str,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;

    /// Replaces the credentials `previous` by `new`, encrypted, and returns
    /// whether it did. A compare-and-set in one transaction: anything else
    /// than `previous` in the row (a newer grant, NULL, a value that cannot
    /// be decrypted), an unknown id or an account being removed is left
    /// untouched. No audit entry: this is token housekeeping, not an action
    /// of the user.
    async fn rotate_credentials(
        &self,
        id: AccountId,
        previous: &ProviderCredentials,
        new: &ProviderCredentials,
    ) -> Result<bool, RepositoryError>;

    /// Records a sync cycle's end: sets `last_sync_at` when `at` is
    /// `Some` and `last_error` to `last_error`, in one statement that
    /// leaves an account without credentials (a reconnect code stays)
    /// or being removed untouched. Returns whether `last_error` changed.
    async fn record_sync(
        &self,
        id: AccountId,
        at: Option<DateTime<Utc>>,
        last_error: Option<&str>,
    ) -> Result<bool, RepositoryError>;

    /// Sets `removing_at` with `audit`; false for an unknown id or one
    /// already being removed.
    async fn begin_removal(
        &self,
        id: AccountId,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;

    async fn count_mails(&self, id: AccountId) -> Result<u64, RepositoryError>;

    /// Deletes at most `limit` mails of the account in one transaction.
    async fn delete_mails(&self, id: AccountId, limit: u32) -> Result<u64, RepositoryError>;

    /// Deletes an account being removed; a no-op for any other id.
    async fn delete(&self, id: AccountId) -> Result<(), RepositoryError>;

    /// Previous value, `None` for an unknown or removing account. Writes
    /// `audit` with `changes {history_enabled: [old, new]}` only when the
    /// value changes. Switching on also clears `history.done_at` and
    /// `history.error`, even when the switch was already on, so the next
    /// pass runs at once; `run_at` and `indexed` are kept.
    async fn set_history(
        &self,
        id: AccountId,
        enabled: bool,
        audit: AuditEntry,
    ) -> Result<Option<bool>, RepositoryError>;

    /// Records the start of a history pass: `history.run_at = at`, the
    /// error cleared. `false` when the account is unknown or being removed.
    async fn start_history(
        &self,
        id: AccountId,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError>;

    /// Records the progress or the end of a history pass: `indexed` is
    /// added to the total, `history.done_at` is set only when `done_at` is
    /// `Some`, and `history.error` is set as given (`None` clears it).
    /// `false` when the account is unknown or being removed.
    async fn record_history(
        &self,
        id: AccountId,
        indexed: u64,
        done_at: Option<DateTime<Utc>>,
        error: Option<HistoryErrorCode>,
    ) -> Result<bool, RepositoryError>;

    /// Records the abort of a history pass: `indexed` is added to the
    /// total, `history.error` is set and `history.run_at` moves to `at`,
    /// the time of the failure, so the retry counts from it and not from
    /// the start of a pass that may have run for hours. `done_at` is kept.
    /// `false` when the account is unknown or being removed.
    async fn fail_history(
        &self,
        id: AccountId,
        indexed: u64,
        error: HistoryErrorCode,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError>;
}
