//! Traits the application needs from the outside world (`MailProvider`,
//! `Classifier`, repositories, `Notifier`, `Clock`…), implemented by the
//! adapters. Depends only on `domain`.
//!
//! - [`classifier`]: [`Classifier`], classifies one mail.
//! - [`clock`]: [`Clock`], the current time.
//! - [`secrets`]: [`SecretGenerator`], random bytes for tokens and codes.
//! - [`devices`]: [`DeviceRepository`], paired devices and pairing codes.
//! - [`jobs`]: [`JobRepository`], long operations and their progress.
//! - [`events`]: [`EventBus`], events pushed to the clients.
//! - [`settings`]: [`SettingsRepository`], the user's settings.
//! - [`tags`]: [`TagRepository`], the tags mail is sorted into.

pub mod classifier;
pub mod clock;
pub mod devices;
pub mod events;
pub mod jobs;
pub mod secrets;
pub mod settings;
pub mod tags;

pub use classifier::*;
pub use clock::*;
pub use devices::*;
pub use events::*;
pub use jobs::*;
pub use secrets::*;
pub use settings::*;
pub use tags::*;
