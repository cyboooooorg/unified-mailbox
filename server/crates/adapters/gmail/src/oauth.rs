//! OAuth with PKCE for Gmail: the authorization URL, the code exchange
//! and the revocation. The authorization code, the verifier, `state` and
//! every token stay out of errors and logs.

use async_trait::async_trait;
use domain::EmailAddress;
use ports::{
    ConnectedAccount, MailProviderError, OAuthConnector, ProviderCredentials, SCOPE_MISSING,
};

use crate::http::RequestSpec;
use crate::{GmailConnector, StoredCredentials};

/// The one scope the adapter asks for and needs.
const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

fn rejected(detail: &str) -> MailProviderError {
    MailProviderError::Rejected {
        detail: detail.into(),
    }
}

#[async_trait]
impl OAuthConnector for GmailConnector {
    fn authorize_url(&self, state: &str, code_challenge: &str) -> String {
        let config = self.api.config();
        let mut url = config.auth_url.clone();
        url.query_pairs_mut()
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &config.redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent")
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256");
        url.into()
    }

    async fn exchange(
        &self,
        code: &str,
        code_verifier: &str,
    ) -> Result<ConnectedAccount, MailProviderError> {
        let config = self.api.config();
        let token = self
            .api
            .exchange_code(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", code_verifier),
                ("client_id", &config.client_id),
                ("client_secret", config.client_secret.expose()),
                ("redirect_uri", &config.redirect_uri),
            ])
            .await?;
        let scope = token.scope.unwrap_or_default();
        if !scope.split_whitespace().any(|s| s == SCOPE) {
            return Err(rejected(SCOPE_MISSING));
        }
        let refresh_token = token
            .refresh_token
            .ok_or_else(|| rejected("gmail_no_refresh_token"))?;
        let profile = self
            .api
            .send_with_token(
                &token.access_token,
                RequestSpec::get("gmail/v1/users/me/profile"),
            )
            .await?;
        let email = profile
            .get("emailAddress")
            .and_then(|v| v.as_str())
            .and_then(|raw| EmailAddress::parse(raw).ok())
            .ok_or_else(|| MailProviderError::Failed {
                detail: "gmail_profile_unreadable".into(),
            })?;
        Ok(ConnectedAccount {
            email,
            credentials: StoredCredentials {
                refresh_token,
                scope,
            }
            .to_provider(),
        })
    }

    async fn revoke(&self, credentials: &ProviderCredentials) -> Result<(), MailProviderError> {
        let stored = StoredCredentials::from_provider(credentials)?;
        self.api.revoke(&stored.refresh_token).await
    }
}
