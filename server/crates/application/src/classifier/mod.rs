//! The classifier in front of the port: pause with backoff after a
//! transient failure, and the monthly budget.

mod gate;

pub use gate::{ClassifierGate, GateError};
