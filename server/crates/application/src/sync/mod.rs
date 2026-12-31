//! The sync loop: what it does for the mails of one account.
//!
//! - [`account`]: [`SyncAccount`], one pass on one account.
//! - [`all`]: [`SyncAll`], one cycle of incremental passes over every
//!   account.
//! - [`resync_all`]: [`ResyncAll`], one round of full passes, apart from
//!   the cycle.
//! - [`inventory`]: `InventoryReconcile`, every stored mail follows the
//!   mailbox's inventory (the full pass).
//! - [`label_check`]: `LabelCheck`, the mailbox labels follow the stored
//!   classifications (the full pass, after the inventory).
//! - `locate`: where the mailbox has one stored mail now.
//! - [`control`]: pause, manual sync and resync requests, and status.
//! - [`reconcile`]: `Reconcile`, the database follows the mailbox.
//! - [`resume`]: [`ResumePendingAction`], the actions a crash or a
//!   transient failure left pending.
//! - [`runtime`]: [`SyncRuntime`], the loops' in-memory state and the
//!   per-account pass locks.

/// The job kind of a requested sync.
pub const SYNC_JOB: &str = "sync";

pub mod account;
pub mod all;
pub mod control;
pub(crate) mod inventory;
pub(crate) mod label_check;
pub(crate) mod locate;
pub(crate) mod locks;
pub mod reconcile;
pub mod resume;
pub mod resync_all;
pub mod runtime;

pub use account::{
    FullPhase, PassKind, PassReport, ResyncCounts, ResyncReport, ResyncStatus, SyncAccount,
};
pub use all::{CycleReport, SyncAll};
pub use control::{
    GetSyncStatus, RequestResync, RequestSync, ResyncOptions, SetSyncPaused, SyncStatus, WATCH_TTL,
    WatchMails,
};
pub use label_check::LabelCounts;
pub use reconcile::{LOCATE_PER_PASS, ReconcileCounts};
pub use resume::{ResumeError, ResumePendingAction, Resumed};
pub use resync_all::{ResyncAll, RoundReport};
pub use runtime::{AccountGuard, ResyncJob, SyncRuntime};
