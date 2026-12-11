//! The classifier in front of the port: pause with backoff after a
//! transient failure, and the monthly budget.

mod failures;
mod gate;
mod status;

pub use failures::{MAX_MAIL_TRIES, MailFailures, Verdict};
pub use gate::{ClassifierGate, GateError, Pause};
pub use status::{ClassifierStatus, ClassifierStatusView};
