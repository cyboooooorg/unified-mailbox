//! SQLite adapter: opens the database, runs the migrations and encrypts
//! account secrets, and implements the repositories of the ports.

mod accounts;
mod audit;
mod classifier_spend;
mod corrections;
mod devices;
#[cfg(test)]
mod fts_tests;
mod jobs;
mod mail_queries;
mod mails;
mod moves;
mod resync;
#[cfg(test)]
mod schema_tests;
mod secret;
mod senders;
mod settings;
mod store;
mod sync_state;
mod tags;
pub mod time;

pub use secret::{KeyFileError, SecretError, SecretKey, decrypt, encrypt, load_or_create_key};
pub use store::{Store, StoreConfig, StoreError};
