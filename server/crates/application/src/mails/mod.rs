//! Mail use cases: what happens to a mail the server has not seen yet, and
//! what the user does with the others.

mod announced;
mod announced_corrections;
mod announced_moves;
pub(crate) mod apply;
mod attachment_links;
mod attachments;
mod conversation;
mod corrections;
mod count_mails;
mod count_senders;
mod get_mail;
mod index_history;
mod index_sent;
pub(crate) mod judge;
mod list_conversations;
mod list_mail_folders;
mod list_mails;
mod lock_mails;
mod mailbox;
mod mark_read;
mod move_mails;
mod mute;
mod open_view;
mod process_mail;
mod remote_loads;
mod settle;
mod token;
mod trust_sender;
mod views;

pub use announced::*;
pub use announced_corrections::*;
pub use announced_moves::*;
pub use attachment_links::*;
pub use attachments::*;
pub use conversation::*;
pub use corrections::*;
pub use count_mails::*;
pub use count_senders::*;
pub use get_mail::*;
pub use index_history::*;
pub use index_sent::*;
pub use list_conversations::*;
pub use list_mail_folders::*;
pub use list_mails::*;
pub use lock_mails::*;
pub use mark_read::*;
pub use move_mails::*;
pub use mute::*;
pub use open_view::*;
pub use process_mail::*;
pub use settle::*;
pub use token::LinkToken;
pub use trust_sender::*;
pub use views::*;

use domain::{JobId, JobStatus};
use futures_util::future::BoxFuture;

/// A job on mails, stored: `work` runs it to its end and must be spawned
/// by the caller.
pub struct MailJob {
    pub job_id: JobId,
    pub work: BoxFuture<'static, JobStatus>,
}
