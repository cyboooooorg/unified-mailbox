//! Indexing an account's mail history (#31): one pass for one account,
//! with no Claude call and no write to the mailbox.

mod pass;

pub use pass::*;
