//! `SyncStateRepository`: how far each folder of an account is indexed.

use chrono::{DateTime, Utc};
use domain::{AccountId, ProviderMailId, SyncFolder};

use crate::devices::RepositoryError;

/// What the sync loop remembers about one folder of one account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncState {
    /// The window already fully indexed, in days; 0 before the first
    /// full listing.
    pub days: u32,
    /// The earliest `since` of a pass that deferred mails: the next
    /// listings start no later, so that they reach back to them.
    pub retry_from: Option<DateTime<Utc>>,
}

/// What a pass left of an inbox it listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxPass {
    /// Where the listing started.
    pub since: DateTime<Utc>,
    /// The listing was not cut.
    pub complete: bool,
    /// The listing covers every inbox mail the server indexes, not only
    /// the recent ones.
    pub whole: bool,
    /// Listed, and stored or gone from the mailbox when the pass ended.
    pub settled: Vec<ProviderMailId>,
    /// Listed, and not stored when the pass ended.
    pub left: Vec<ProviderMailId>,
}

/// The sync state of the synced folders, one row per account and folder.
#[async_trait::async_trait]
pub trait SyncStateRepository: Send + Sync {
    /// The default state (`0` days, no retry) when nothing is stored.
    async fn get(
        &self,
        account: AccountId,
        folder: SyncFolder,
    ) -> Result<SyncState, RepositoryError>;

    /// Stores the indexed window, keeping `retry_from`. A no-op for an
    /// account that no longer exists.
    async fn set_days(
        &self,
        account: AccountId,
        folder: SyncFolder,
        days: u32,
    ) -> Result<(), RepositoryError>;

    /// Stores or clears `retry_from`, keeping `days`. A no-op for an
    /// account that no longer exists.
    async fn set_retry_from(
        &self,
        account: AccountId,
        folder: SyncFolder,
        retry_from: Option<DateTime<Utc>>,
    ) -> Result<(), RepositoryError>;

    /// Records which mails of an inbox wait to be stored, after a pass.
    /// A mail recorded before that this listing should hold and does not
    /// (it is complete, and is whole or starts no later than the one that
    /// held the mail) left the inbox, or is too old by now: it no longer
    /// waits. One the listing does not
    /// reach still does. True when the number of mails waiting changed; a
    /// no-op for an account that no longer exists.
    async fn record_waiting(
        &self,
        account: AccountId,
        pass: &InboxPass,
    ) -> Result<bool, RepositoryError>;

    /// The inbox mails waiting in every account, except the accounts being
    /// removed.
    async fn waiting(&self) -> Result<u64, RepositoryError>;
}

/// Tells a long run that the server is stopping: it takes no new work
/// once [`stopped`](Self::stopped) is true, and finishes what is in
/// flight.
pub trait StopSignal: Send + Sync {
    fn stopped(&self) -> bool;
}

/// Wakes the sync loop before its next scheduled cycle: a manual sync was
/// requested, or the pause was lifted.
pub trait SyncWaker: Send + Sync {
    fn wake(&self);
}
