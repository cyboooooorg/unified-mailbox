//! Mail provider adapter over Microsoft Graph.
//!
//! This part holds the configuration, the HTTP core every call goes
//! through (retries and error mapping), the access tokens with the
//! rotation of the refresh token behind them, the OAuth connection of an
//! account, the mail folders, the reading of one mail (`fetch`,
//! `fetch_html`, `locate`), the listings (`list`, `inventory`, `tagged`,
//! `locked_ids`) and the writes on a mail: its tag, lock, read state and
//! folder. Nothing is ever deleted: the trash is a folder moved to.

mod categories;
mod config;
mod credentials;
mod error;
mod folders;
mod http;
mod message;
mod oauth;
mod provider;
mod token;

use std::fmt;
use std::sync::Arc;

use ports::Clock;

pub use config::{OutlookConfig, REDIRECT_PATH};
pub use credentials::StoredCredentials;
pub use error::ClientBuildError;
/// Re-exported so that `app` parses its URLs without its own `reqwest`.
pub use reqwest::Url;

use crate::http::Api;

/// Connects Outlook accounts. Holds one HTTP client and the access tokens
/// of every account it serves.
pub struct OutlookConnector {
    api: Api,
}

impl OutlookConnector {
    /// Builds the HTTP client once, with the configured timeout.
    pub fn new(config: OutlookConfig, clock: Arc<dyn Clock>) -> Result<Self, ClientBuildError> {
        Ok(Self {
            api: Api::new(config, clock)?,
        })
    }
}

/// Shows nothing of the configuration or the tokens.
impl fmt::Debug for OutlookConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutlookConnector").finish_non_exhaustive()
    }
}
