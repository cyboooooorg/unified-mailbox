//! Configuration of the Gmail adapter, read once by `app`.

use std::time::Duration;

use ports::Secret;
use reqwest::Url;

/// Where Google sends the user back after the consent screen, appended to
/// the server's public base URL by `app`.
pub const REDIRECT_PATH: &str = "/oauth/google/callback";

/// The Gmail API origin.
pub const DEFAULT_API_BASE: &str = "https://gmail.googleapis.com/";
/// Google's OAuth consent screen.
pub const DEFAULT_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Google's OAuth token endpoint (code exchange and refresh).
pub const DEFAULT_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Google's OAuth revocation endpoint.
pub const DEFAULT_REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";

/// How long one request may take before it is abandoned.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The first wait before a retry when Google gives no `Retry-After`; the
/// second wait is twice it.
pub const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Everything the adapter needs, passed down as values.
///
/// `Debug` never shows the client secret: `Secret` prints `Secret(***)`.
#[derive(Clone, Debug)]
pub struct GmailConfig {
    /// The OAuth client of the Google Cloud project.
    pub client_id: String,
    pub client_secret: Secret,
    /// The full callback URL registered with the OAuth client.
    pub redirect_uri: String,
    pub api_base: Url,
    pub auth_url: Url,
    pub token_url: Url,
    pub revoke_url: Url,
    pub timeout: Duration,
    /// Overridden only by tests, so that retries do not sleep.
    pub retry_delay: Duration,
    /// Overridden only by tests: [`ports::INLINE_IMAGES_TIMEOUT`].
    pub images_timeout: Duration,
}

impl GmailConfig {
    /// A configuration with Google's URLs and the default timings.
    pub fn new(client_id: String, client_secret: Secret, redirect_uri: String) -> Self {
        Self {
            client_id,
            client_secret,
            redirect_uri,
            api_base: parse(DEFAULT_API_BASE),
            auth_url: parse(DEFAULT_AUTH_URL),
            token_url: parse(DEFAULT_TOKEN_URL),
            revoke_url: parse(DEFAULT_REVOKE_URL),
            timeout: DEFAULT_TIMEOUT,
            retry_delay: DEFAULT_RETRY_DELAY,
            images_timeout: ports::INLINE_IMAGES_TIMEOUT,
        }
    }
}

fn parse(url: &str) -> Url {
    // The constants above are valid URLs; a unit test parses each.
    Url::parse(url).expect("built-in Google URL")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_urls_parse() {
        for url in [
            DEFAULT_API_BASE,
            DEFAULT_AUTH_URL,
            DEFAULT_TOKEN_URL,
            DEFAULT_REVOKE_URL,
        ] {
            assert!(Url::parse(url).is_ok(), "{url}");
        }
    }
}
