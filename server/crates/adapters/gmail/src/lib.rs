//! Mail provider adapter over the Gmail API.
//!
//! This part holds the configuration, the stored credentials, and the
//! HTTP core every call goes through: retries, error mapping, the 401 rule
//! and the per-account access-token cache.

mod config;
mod credentials;
mod error;
mod http;
mod labels;
mod message;
mod oauth;
mod provider;
mod token;

use std::fmt;
use std::sync::Arc;

use domain::AccountId;
use ports::{Clock, MailProviderError, ProviderCredentials};

pub use config::{
    DEFAULT_API_BASE, DEFAULT_AUTH_URL, DEFAULT_RETRY_DELAY, DEFAULT_REVOKE_URL, DEFAULT_TIMEOUT,
    DEFAULT_TOKEN_URL, GmailConfig, REDIRECT_PATH,
};
pub use credentials::StoredCredentials;
pub use error::ClientBuildError;
/// Re-exported so that `app` parses its URLs without its own `reqwest`.
pub use reqwest::Url;

use crate::credentials::Grant;
use crate::http::{Api, RequestSpec};

/// Opens Gmail mailboxes and connects Gmail accounts. Holds one HTTP
/// client and the access tokens of every account it serves.
pub struct GmailConnector {
    api: Api,
}

impl GmailConnector {
    /// Builds the HTTP client once, with the configured timeout.
    pub fn new(config: GmailConfig, clock: Arc<dyn Clock>) -> Result<Self, ClientBuildError> {
        Ok(Self {
            api: Api::new(config, clock)?,
        })
    }

    /// `GET users/me/profile` for `account`, through the full call path.
    /// For tests of the HTTP core only.
    #[doc(hidden)]
    pub async fn probe(
        &self,
        account: AccountId,
        credentials: &ProviderCredentials,
    ) -> Result<serde_json::Value, MailProviderError> {
        let grant = Grant::read(credentials.clone())?;
        self.api
            .send(
                account,
                &grant,
                RequestSpec::get("gmail/v1/users/me/profile"),
            )
            .await
    }
}

impl fmt::Debug for GmailConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let config = self.api.config();
        f.debug_struct("GmailConnector")
            .field("client_id", &config.client_id)
            .field("api_base", &config.api_base.as_str())
            .finish_non_exhaustive()
    }
}
