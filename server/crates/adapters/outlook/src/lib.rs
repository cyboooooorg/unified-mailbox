//! Mail provider adapter over Microsoft Graph.
//!
//! This part holds the configuration, the HTTP core every call goes
//! through (retries and error mapping), and the access tokens with the
//! rotation of the refresh token behind them.

// Removed once the provider uses every item (Task 9).
#![allow(dead_code)]

mod config;
mod credentials;
mod error;
mod http;
mod token;

pub use config::{OutlookConfig, REDIRECT_PATH};
pub use credentials::StoredCredentials;
pub use error::ClientBuildError;
/// Re-exported so that `app` parses its URLs without its own `reqwest`.
pub use reqwest::Url;
