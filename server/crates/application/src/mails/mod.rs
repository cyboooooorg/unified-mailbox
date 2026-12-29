//! Mail use cases: what happens to a mail the server has not seen yet, and
//! what the user does with the others.

mod announced;
pub(crate) mod apply;
mod count_mails;
mod count_senders;
mod get_mail;
mod index_history;
mod index_sent;
pub(crate) mod judge;
mod list_mail_folders;
mod list_mails;
mod mailbox;
mod mark_read;
mod open_view;
mod process_mail;
mod remote_loads;
mod views;

pub use announced::*;
pub use count_mails::*;
pub use count_senders::*;
pub use get_mail::*;
pub use index_history::*;
pub use index_sent::*;
pub use list_mail_folders::*;
pub use list_mails::*;
pub use mark_read::*;
pub use open_view::*;
pub use process_mail::*;
pub use views::*;
