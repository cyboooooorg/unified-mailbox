//! `ResyncRepository`: the stored state of each account's full resync.

use chrono::{DateTime, Utc};
use domain::{AccountId, AuditEntry, LabelCheckpoint, PruneState, ResyncState};

use crate::devices::RepositoryError;

/// Persists when a full resync was asked for, started and finished.
#[async_trait::async_trait]
pub trait ResyncRepository: Send + Sync {
    /// The state of the account; the default one when nothing is stored.
    /// Its `prune` is `Some` once a run wrote one ([`Self::pruned`]),
    /// with the account's pruned total.
    async fn get(&self, account: AccountId) -> Result<ResyncState, RepositoryError>;

    /// Records a request at `at`. `classify` and `sync_labels` are each
    /// kept once true: an automatic request never lowers a manual one.
    /// `sync_labels` asks the run to check the labels of the whole
    /// index, not only the sync window.
    async fn request(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
        classify: bool,
        sync_labels: bool,
    ) -> Result<(), RepositoryError>;

    /// Marks a run as started at `at`, with no label check cursor or
    /// failure mark, unless one is already in progress (they are kept).
    /// A new run takes the request's `sync_labels` as its own `run_sync_labels`
    /// and resets the request's flag: a sync requested later waits for
    /// the next run. A run in progress changes no flag. Returns the
    /// run's `run_sync_labels` (false when the account has no row). The
    /// prune state is left alone.
    async fn start(&self, account: AccountId, at: DateTime<Utc>) -> Result<bool, RepositoryError>;

    /// Records that the run's inventory is complete, at `at`: only when
    /// a run is in progress (`started_at` set), else nothing changes.
    async fn inventoried(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError>;

    /// Stores the label check's cursor, stall, abandon, walked mark,
    /// failure mark and blocked mail of the run in progress in one write: only when a run
    /// is in progress (`started_at` set), else nothing changes. A `None`
    /// field keeps what is stored; `failed: Some(ids)` replaces the whole
    /// failure mark; an abandon already stored is never replaced.
    async fn label_checkpoint(
        &self,
        account: AccountId,
        checkpoint: &LabelCheckpoint,
    ) -> Result<(), RepositoryError>;

    /// Clears `label_stalled_since` of every account, never the
    /// abandon: called when the user lifts the sync pause, so the first
    /// round after a long pause does not end a check that had just
    /// started waiting.
    async fn clear_label_stalls(&self) -> Result<(), RepositoryError>;

    /// Ends the run begun at `started_at`: records it as the last one,
    /// clears the run's markers, the label check cursor, walked
    /// mark, failure mark, stall and abandon, writes `audit` (when
    /// given) in the same transaction, and clears the request and its `classify` only when it was made at or
    /// before `started_at` (a request made during the run stays), and
    /// clears `run_sync_labels`. It never touches `sync_labels`: the
    /// flag of a request still waiting moved out at `start` or was set
    /// since. The prune state is left alone.
    async fn done(
        &self,
        account: AccountId,
        started_at: DateTime<Utc>,
        audit: Option<AuditEntry>,
    ) -> Result<(), RepositoryError>;

    /// Records how the run's prune ended: status, time, kept, missing,
    /// removed and waiting. Never the pruned total (the removals count
    /// it), never `state.accepted`: the stored confirmation is cleared
    /// only when `clear_accepted`, else kept.
    async fn pruned(
        &self,
        account: AccountId,
        state: &PruneState,
        clear_accepted: bool,
    ) -> Result<(), RepositoryError>;

    /// The user confirms the suspended prune: when the stored prune is
    /// `suspended` with `expected_missing` missing mails, stores that
    /// number as accepted and writes `audit` in the same transaction.
    /// Returns whether it did: `false` writes nothing.
    async fn accept_prune(
        &self,
        account: AccountId,
        expected_missing: u64,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError>;
}
