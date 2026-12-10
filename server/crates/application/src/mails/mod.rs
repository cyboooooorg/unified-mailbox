//! Mail use cases: what happens to a mail the server has not seen yet.

pub(crate) mod apply;
pub(crate) mod judge;
mod process_mail;

pub use process_mail::*;
