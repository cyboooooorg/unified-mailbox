//! Use cases of Unified Mailbox, one per action. Depends only on `domain`
//! and `ports`: adapters are injected by `app`.
//!
//! - [`accounts`]: listing accounts and connecting or reconnecting one
//!   through OAuth, with the in-memory store of authorizations in flight.
//! - [`audit`]: reading and purging the audit log.
//! - [`classifier`]: the gate in front of the classifier port: pause with
//!   backoff and the monthly budget.
//! - [`codes`]: the one-time codes just received, in memory.
//! - [`devices`]: pairing codes, pairing, bearer token authentication,
//!   listing and revocation of devices.
//! - [`history`]: indexing an account's mail history, one pass at a time.
//! - [`jobs`]: long operations tracked with their progress, and the event
//!   stream that carries them to the clients.
//! - [`mail`]: the mail connectors wired in the process, by provider kind.
//! - [`mails`]: processing a new mail, from fetch to stored decision.
//! - [`senders`]: the trusted senders and the standing of a sender.
//! - [`settings`]: the language setting, shared by all devices.
//! - [`sync`]: the sync loop: one pass on one account, the resumption of
//!   actions a crash or a transient failure left pending, and the loop's in-memory state.
//! - [`tags`]: the tags mail is sorted into.
//! - `testing` (tests, or the `testing` feature): in-memory doubles of the
//!   ports, for tests only.

pub mod accounts;
pub mod audit;
pub mod classifier;
pub mod codes;
mod deps;
pub mod devices;
pub mod history;
pub mod jobs;
pub mod mail;
pub mod mails;
pub mod senders;
pub mod settings;
pub mod sync;
pub mod tags;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use accounts::*;
pub use audit::*;
pub use classifier::*;
pub use codes::*;
pub use deps::Deps;
pub use devices::*;
pub use history::*;
pub use jobs::*;
pub use mail::{MailConnectorEntry, MailConnectors};
pub use mails::*;
pub use senders::*;
pub use settings::*;
pub use tags::*;
