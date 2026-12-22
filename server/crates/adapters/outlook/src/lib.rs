//! Mail provider adapter over Microsoft Graph.
//!
//! This part holds the configuration and the HTTP core every call goes
//! through: retries and error mapping.

// Removed once the provider uses every item (Task 9).
#![allow(dead_code)]

mod config;
mod error;
mod http;

pub use config::{OutlookConfig, REDIRECT_PATH};
pub use error::ClientBuildError;
/// Re-exported so that `app` parses its URLs without its own `reqwest`.
pub use reqwest::Url;
