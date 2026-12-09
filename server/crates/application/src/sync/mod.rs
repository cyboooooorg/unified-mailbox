//! The sync loop: what it does for the mails of one account.
//!
//! - [`account`]: [`SyncAccount`], one pass on one account.
//! - [`resume`]: [`ResumePendingAction`], the actions a crash left
//!   pending.
//! - [`runtime`]: [`SyncRuntime`], the loop's in-memory state.

pub mod account;
pub mod resume;
pub mod runtime;

pub use account::{PassReport, SyncAccount};
pub use resume::{ResumeError, ResumePendingAction, Resumed};
pub use runtime::SyncRuntime;
