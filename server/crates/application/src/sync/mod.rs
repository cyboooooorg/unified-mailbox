//! The sync loop: what it does for the mails of one account.
//!
//! - [`account`]: [`SyncAccount`], one pass on one account.
//! - [`all`]: [`SyncAll`], one cycle over every account.
//! - [`resume`]: [`ResumePendingAction`], the actions a crash left
//!   pending.
//! - [`runtime`]: [`SyncRuntime`], the loop's in-memory state.

pub mod account;
pub mod all;
pub mod resume;
pub mod runtime;

pub use account::{PassReport, SyncAccount};
pub use all::{CycleReport, SyncAll};
pub use resume::{ResumeError, ResumePendingAction, Resumed};
pub use runtime::SyncRuntime;
