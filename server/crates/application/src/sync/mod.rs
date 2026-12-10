//! The sync loop: what it does for the mails of one account.
//!
//! - [`account`]: [`SyncAccount`], one pass on one account.
//! - [`all`]: [`SyncAll`], one cycle over every account.
//! - [`control`]: pause, manual sync request and status.
//! - [`reconcile`]: `Reconcile`, the database follows the mailbox.
//! - [`resume`]: [`ResumePendingAction`], the actions a crash left
//!   pending.
//! - [`runtime`]: [`SyncRuntime`], the loop's in-memory state.

/// The job kind of a requested sync.
pub const SYNC_JOB: &str = "sync";

pub mod account;
// Until the full sync pass calls it.
pub mod all;
pub mod control;
#[allow(dead_code)]
pub(crate) mod inventory;
pub(crate) mod locks;
pub mod reconcile;
pub mod resume;
pub mod runtime;

pub use account::{PassReport, SyncAccount};
pub use all::{CycleReport, SyncAll};
pub use control::{GetSyncStatus, RequestSync, SetSyncPaused, SyncStatus};
pub use reconcile::{LOCATE_PER_PASS, ReconcileCounts};
pub use resume::{ResumeError, ResumePendingAction, Resumed};
pub use runtime::SyncRuntime;
