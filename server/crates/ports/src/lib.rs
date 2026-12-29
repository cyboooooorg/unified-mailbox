//! Traits the application needs from the outside world (`MailProvider`,
//! `Classifier`, repositories, `Notifier`, `Clock`…), implemented by the
//! adapters. Depends only on `domain`.
//!
//! - [`accounts`]: [`AccountRepository`], the connected mailboxes and their
//!   credentials.
//! - [`audit`]: [`AuditLog`], the audit log's reads and purge.
//! - [`classifier`]: [`Classifier`], classifies one mail.
//! - [`classifier_spend`]: [`ClassifierSpendRepository`], the classifier's
//!   monthly spend.
//! - [`clock`]: [`Clock`], the current time.
//! - [`mail_queries`]: [`MailQueries`], the mails and folders as the clients
//!   list them.
//! - [`mails`]: [`MailRepository`], the mail processed and its decision.
//! - [`mail_provider`]: [`MailProvider`], one mailbox, with its connectors
//!   and errors.
//! - [`mail_sanitizer`]: [`MailSanitizer`], the HTML of a mail made safe to
//!   show.
//! - [`secret`]: [`Secret`], a credential that never shows in `Debug`.
//! - [`secrets`]: [`SecretGenerator`], random bytes for tokens and codes.
//! - [`devices`]: [`DeviceRepository`], paired devices and pairing codes.
//! - [`jobs`]: [`JobRepository`], long operations and their progress.
//! - [`events`]: [`EventBus`], events pushed to the clients.
//! - [`corrections`]: [`CorrectionRepository`], what the user corrects in the
//!   sorting of a mail.
//! - [`moves`]: [`MoveRepository`], the moves the user asked for, and what
//!   undoing them needs.
//! - [`remote_images`]: [`RemoteImages`], the images a mail points to on the
//!   internet.
//! - [`resync`]: [`ResyncRepository`], when each account's full resync ran.
//! - [`senders`]: [`TrustedSenderRepository`] and [`KnownSenders`], the
//!   trusted patterns and the senders the mailbox vouches for.
//! - [`settings`]: [`SettingsRepository`], the user's settings.
//! - [`sleeper`]: [`Sleeper`], a timer to race a call against.
//! - [`sync`]: [`SyncStateRepository`], how far each folder is indexed, and
//!   [`StopSignal`], the shutdown a sync pass watches.
//! - [`tags`]: [`TagRepository`], the tags mail is sorted into.

pub mod accounts;
pub mod audit;
pub mod classifier;
pub mod classifier_spend;
pub mod clock;
pub mod corrections;
pub mod devices;
pub mod events;
pub mod jobs;
pub mod mail_provider;
pub mod mail_queries;
pub mod mail_sanitizer;
pub mod mails;
pub mod moves;
pub mod remote_images;
pub mod resync;
pub mod secret;
pub mod secrets;
pub mod senders;
pub mod settings;
pub mod sleeper;
pub mod sync;
pub mod tags;

pub use accounts::*;
pub use audit::*;
pub use classifier::*;
pub use classifier_spend::*;
pub use clock::*;
pub use corrections::*;
pub use devices::*;
pub use events::*;
pub use jobs::*;
pub use mail_provider::*;
pub use mail_queries::*;
pub use mail_sanitizer::*;
pub use mails::*;
pub use moves::*;
pub use remote_images::*;
pub use resync::*;
pub use secret::*;
pub use secrets::*;
pub use senders::*;
pub use settings::*;
pub use sleeper::*;
pub use sync::*;
pub use tags::*;
