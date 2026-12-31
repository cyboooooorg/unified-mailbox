//! Pure domain types and rules of Unified Mailbox.
//!
//! This crate performs no I/O and reads no global configuration: no
//! `tokio`, `sqlx`, `reqwest` or `axum`. The `layering` test in `app`
//! fails if one of them enters its dependency graph.
//!
//! - [`address`]: [`is_public_address`], which addresses are the internet's.
//! - [`attachment`]: the files of a mail, their names and their risk.
//! - [`account`]: accounts, their provider kind, mail addresses.
//! - [`connect`]: [`ConnectOutcome`], how a connection attempt ended.
//! - [`mail`]: mail metadata and where a mail sits ([`Location`]).
//! - [`tag`]: tags with a stable key derived once from the name.
//! - [`classification`]: what the classifier says about a mail.
//! - [`correction`]: [`Sorting`], what the user's own choice of a tag stores.
//! - [`device`]: paired devices, device names and pairing codes.
//! - [`job`]: jobs, their kind, status and progress.
//! - [`event`]: [`Event`], what the server pushes to the clients.
//! - [`moves`]: the moves the code may apply. [`Move`] has no `Delete`
//!   by design: nothing deletes a mail permanently.
//! - [`one_time_code`](mod@one_time_code): the sign-in code a mail carries.
//! - [`processing`]: processing modes and the codes of a processed mail.
//! - [`decision`]: [`decide`], the rule from a classification to a move.
//! - [`search`]: [`SearchText`], what the user searches the mails for.
//! - [`sender`]: trusted-sender patterns, the public domains and the
//!   known-sender threshold.
//! - [`settings`]: [`Language`], the user's language.
//! - [`audit`]: audit log entries: actor, resource, action and changes.
//! - [`budget`]: [`Cost`], [`Month`] and the monthly classifier [`Budget`].
//! - [`dmarc`]: [`dmarc::passed`], the DMARC rule behind "known sender".
//! - [`follow_up`]: [`FollowUpPolicy`], when a mail is to reply or waits for
//!   a reply.
//! - [`formatted`]: [`may_show_formatted`], which mails may show as HTML.
//! - [`backoff`]: the delays of the classifier gate after a failure.
//! - [`lock`]: [`lock_step`], the rule that mirrors a mail's lock
//!   between the mailbox and the server.
//! - [`reconcile`]: the rules that bring stored mails back in line with
//!   the mailbox after a change made in the webmail.
//! - [`prune`]: the rules that remove mails the provider no longer has
//!   from the index: the delay and the breaker.
//! - [`received`]: [`received_at`], the plausible reception date of a mail.
//! - [`history`]: [`HistoryState`], when an account's history pass is due.
//! - [`resync`]: [`ResyncState`], when an account's full resync runs.
//! - [`label_check`]: [`label_check_step`], what the label check does
//!   about the tag a mail carries in the mailbox.
//! - [`sync`]: [`SyncPolicy`], what the sync loop reads and how far back.
//! - [`content_id`](mod@content_id): the ids that tie a mail's HTML to its
//!   inline images.
//! - [`html_body`](mod@html_body): [`html_body()`], the HTML parts that make
//!   a mail's body.
//! - [`image`]: [`ImageKind`], an image told by its first bytes, and [`ImageSize`].
//!
//! Types are validated when built, so an invalid value cannot travel
//! further. Values are stable English codes and errors are codes with
//! fields, never sentences: the client translates them. Nothing here
//! derives `serde`; the HTTP layer converts to its own DTOs.

pub mod account;
pub mod address;
pub mod attachment;
pub mod audit;
pub mod backoff;
pub mod budget;
pub mod classification;
pub mod connect;
pub mod content_id;
pub mod correction;
pub mod decision;
pub mod device;
pub mod dmarc;
pub mod event;
pub mod follow_up;
pub mod formatted;
pub mod history;
pub mod html_body;
pub mod image;
pub mod job;
pub mod label_check;
pub mod lock;
pub mod mail;
pub mod moves;
pub mod one_time_code;
pub mod processing;
pub mod prune;
pub mod received;
pub mod reconcile;
pub mod resync;
pub mod search;
pub mod sender;
pub mod settings;
pub mod sync;
pub mod tag;

pub use account::*;
pub use address::*;
pub use attachment::*;
pub use audit::*;
pub use budget::*;
pub use classification::*;
pub use connect::*;
pub use content_id::*;
pub use correction::*;
pub use decision::*;
pub use device::*;
pub use event::*;
pub use follow_up::*;
pub use formatted::*;
pub use history::*;
pub use html_body::*;
pub use image::*;
pub use job::*;
pub use label_check::*;
pub use lock::*;
pub use mail::*;
pub use moves::*;
pub use one_time_code::*;
pub use processing::*;
pub use prune::*;
pub use received::*;
pub use reconcile::*;
pub use resync::*;
pub use search::*;
pub use sender::*;
pub use settings::*;
pub use sync::*;
pub use tag::*;
