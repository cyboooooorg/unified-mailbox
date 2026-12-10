//! The sync loop: what it does for the mails of one account.
//!
//! - [`account`]: [`SyncAccount`], one pass on one account.
//! - [`all`]: [`SyncAll`], one cycle over every account.
//! - [`inventory`]: `InventoryReconcile`, every stored mail follows the
//!   mailbox's inventory (the full pass).
//! - [`label_check`]: `LabelCheck`, the mailbox labels follow the stored
//!   classifications (the full pass, after the inventory).
//! - [`control`]: pause, manual sync and resync requests, and status.
//! - [`reconcile`]: `Reconcile`, the database follows the mailbox.
//! - [`resume`]: [`ResumePendingAction`], the actions a crash left
//!   pending.
//! - [`runtime`]: [`SyncRuntime`], the loop's in-memory state.

/// The job kind of a requested sync.
pub const SYNC_JOB: &str = "sync";

pub mod account;
pub mod all;
pub mod control;
pub(crate) mod inventory;
// Wired into `SyncAccount` by the next commit.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod label_check;
pub(crate) mod locks;
pub mod reconcile;
pub mod resume;
pub mod runtime;

pub use account::{PassKind, PassReport, ResyncCounts, ResyncReport, ResyncStatus, SyncAccount};
pub use all::{CycleReport, SyncAll};
pub use control::{GetSyncStatus, RequestResync, RequestSync, SetSyncPaused, SyncStatus};
pub use label_check::LabelCounts;
pub use reconcile::{LOCATE_PER_PASS, ReconcileCounts};
pub use resume::{ResumeError, ResumePendingAction, Resumed};
pub use runtime::{ResyncJob, SyncRuntime};
