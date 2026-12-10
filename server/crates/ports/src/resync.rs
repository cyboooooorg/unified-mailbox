//! `ResyncRepository`: the stored state of each account's full resync.

use chrono::{DateTime, Utc};
use domain::{AccountId, MailId, ResyncState};

use crate::devices::RepositoryError;

/// Persists when a full resync was asked for, started and finished.
#[async_trait::async_trait]
pub trait ResyncRepository: Send + Sync {
    /// The state of the account; the default one when nothing is stored.
    async fn get(&self, account: AccountId) -> Result<ResyncState, RepositoryError>;

    /// Records a request at `at`. `classify` is kept once true: an
    /// automatic request never lowers a manual one.
    async fn request(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
        classify: bool,
    ) -> Result<(), RepositoryError>;

    /// Marks a run as started at `at`, with no label check cursor,
    /// unless one is already in progress (its cursor is kept).
    async fn start(&self, account: AccountId, at: DateTime<Utc>) -> Result<(), RepositoryError>;

    /// Records that the run's inventory is complete, at `at`: only when
    /// a run is in progress (`started_at` set), else nothing changes.
    async fn inventoried(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError>;

    /// Records that the label check of the run in progress handled
    /// every mail up to `after`: only when a run is in progress
    /// (`started_at` set), else nothing changes.
    async fn label_progress(
        &self,
        account: AccountId,
        after: MailId,
    ) -> Result<(), RepositoryError>;

    /// Ends the run begun at `started_at`: records it as the last one,
    /// clears the run's markers and the label check cursor, and clears
    /// the request and its `classify` only when it was made at or before
    /// `started_at` (a request made during the run stays).
    async fn done(
        &self,
        account: AccountId,
        started_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError>;
}
