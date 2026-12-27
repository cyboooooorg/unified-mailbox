//! Mail use cases: what happens to a mail the server has not seen yet.

mod announced;
pub(crate) mod apply;
mod index_history;
mod index_sent;
pub(crate) mod judge;
mod process_mail;

pub use announced::*;
pub use index_history::*;
pub use index_sent::*;
pub use process_mail::*;
