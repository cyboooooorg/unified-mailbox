//! Account use cases: connecting, reconnecting and removing mailboxes.
//!
//! - [`PendingAuthorizations`]: the in-memory store of OAuth authorizations
//!   started and not yet completed, keyed by `state`, with PKCE.

mod pending;

pub use pending::*;
