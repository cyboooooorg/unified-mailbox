//! Configuration of the Outlook adapter, read once by `app`.

use std::time::Duration;

use ports::Secret;
use reqwest::Url;

/// Where Microsoft sends the user back after the consent screen, appended
/// to the server's public base URL by `app`.
pub const REDIRECT_PATH: &str = "/oauth/microsoft/callback";

/// The Graph API, with the trailing slash that paths are appended to.
const DEFAULT_API_BASE: &str = "https://graph.microsoft.com/v1.0/";
/// Microsoft's OAuth consent screen, for work and personal accounts.
const DEFAULT_AUTHORIZE_URL: &str =
    "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
/// Microsoft's OAuth token endpoint (code exchange and refresh).
const DEFAULT_TOKEN_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";

/// How long one request may take before it is abandoned.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The first wait before a retry when Microsoft gives no `Retry-After`;
/// the second wait is twice it.
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Everything the adapter needs, passed down as values.
///
/// `Debug` never shows the client secret: `Secret` prints `Secret(***)`.
#[derive(Clone, Debug)]
pub struct OutlookConfig {
    /// The application (client) id of the Entra app registration.
    pub client_id: String,
    pub client_secret: Secret,
    /// The full callback URL registered with the application.
    pub redirect_uri: String,
    pub api_base: Url,
    pub authorize_url: Url,
    pub token_url: Url,
    pub timeout: Duration,
    /// Overridden only by tests, so that retries do not sleep.
    pub retry_delay: Duration,
    /// Overridden only by tests: [`ports::INLINE_IMAGES_TIMEOUT`].
    pub images_timeout: Duration,
}

impl OutlookConfig {
    /// A configuration with Microsoft's URLs and the default timings.
    pub fn new(client_id: String, client_secret: Secret, redirect_uri: String) -> Self {
        Self {
            client_id,
            client_secret,
            redirect_uri,
            api_base: parse(DEFAULT_API_BASE),
            authorize_url: parse(DEFAULT_AUTHORIZE_URL),
            token_url: parse(DEFAULT_TOKEN_URL),
            timeout: DEFAULT_TIMEOUT,
            retry_delay: DEFAULT_RETRY_DELAY,
            images_timeout: ports::INLINE_IMAGES_TIMEOUT,
        }
    }
}

fn parse(url: &str) -> Url {
    // The constants above are valid URLs; a unit test checks each.
    Url::parse(url).expect("built-in Microsoft URL")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> OutlookConfig {
        OutlookConfig::new(
            "client-id-test".into(),
            Secret::new("cs-test-not-real".into()),
            "https://mailbox.example.com/oauth/microsoft/callback".into(),
        )
    }

    #[test]
    fn built_in_values() {
        let config = config();
        // The trailing slash matters: paths are appended to the base.
        assert_eq!(
            config.api_base.as_str(),
            "https://graph.microsoft.com/v1.0/"
        );
        assert_eq!(
            config.authorize_url.as_str(),
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
        );
        assert_eq!(
            config.token_url.as_str(),
            "https://login.microsoftonline.com/common/oauth2/v2.0/token"
        );
        assert_eq!(config.timeout, Duration::from_secs(30));
        assert_eq!(config.retry_delay, Duration::from_secs(1));
    }

    #[test]
    fn debug_hides_the_client_secret() {
        let shown = format!("{:?}", config());
        assert!(shown.contains("client-id-test"));
        assert!(!shown.contains("cs-test-not-real"));
    }
}
