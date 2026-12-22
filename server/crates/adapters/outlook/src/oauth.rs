//! OAuth with PKCE for Microsoft: the authorization URL, the code exchange
//! and the removal of a grant. The authorization code, the verifier,
//! `state`, the address and every token stay out of errors and logs.

use async_trait::async_trait;
use domain::EmailAddress;
use ports::{
    ConnectedAccount, MailProviderError, OAuthConnector, ProviderCredentials, SCOPE_MISSING,
};

use crate::http::RequestSpec;
use crate::{OutlookConnector, StoredCredentials};

/// What the consent screen asks for. `offline_access` brings the refresh
/// token; `Mail.Send` may be refused without stopping the connection.
const SCOPES: &str = "offline_access User.Read Mail.ReadWrite Mail.Send";

/// The one permission the adapter cannot work without.
const REQUIRED_SCOPE: &str = "mail.readwrite";

/// Microsoft names a granted scope alone or behind the resource's URL.
const RESOURCE_PREFIX: &str = "https://graph.microsoft.com/";

fn rejected(detail: &str) -> MailProviderError {
    MailProviderError::Rejected {
        detail: detail.into(),
    }
}

/// Whether the space-separated `granted` scopes hold [`REQUIRED_SCOPE`],
/// in any case.
fn grants_mail(granted: &str) -> bool {
    granted.split_whitespace().any(|scope| {
        let scope = scope.to_ascii_lowercase();
        scope.strip_prefix(RESOURCE_PREFIX).unwrap_or(&scope) == REQUIRED_SCOPE
    })
}

#[async_trait]
impl OAuthConnector for OutlookConnector {
    fn authorize_url(&self, state: &str, code_challenge: &str) -> String {
        let config = self.api.config();
        let mut url = config.authorize_url.clone();
        url.query_pairs_mut()
            .append_pair("client_id", &config.client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &config.redirect_uri)
            .append_pair("response_mode", "query")
            .append_pair("scope", SCOPES)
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
        if !grants_mail(&scope) {
            return Err(rejected(SCOPE_MISSING));
        }
        let refresh_token = token
            .refresh_token
            .ok_or_else(|| rejected("outlook_no_refresh_token"))?;
        let mut request = RequestSpec::get(&["me"]);
        request
            .query
            .push(("$select".into(), "mail,userPrincipalName".into()));
        let me = self
            .api
            .send_with_token(&token.access_token, request)
            .await
            .map_err(|error| match error {
                // The token was just granted: a 403 means a permission
                // is missing, whatever code Graph gives it.
                MailProviderError::Rejected { detail }
                    if detail.starts_with("outlook_http_403") =>
                {
                    MailProviderError::Reconnect {
                        detail: "outlook_insufficient_scope".into(),
                    }
                }
                other => other,
            })?;
        // `mail` is absent on some accounts; the principal name then holds
        // the address they sign in with.
        let email = ["mail", "userPrincipalName"]
            .iter()
            .find_map(|field| EmailAddress::parse(me.get(field)?.as_str()?).ok())
            .ok_or_else(|| rejected("outlook_address_missing"))?;
        Ok(ConnectedAccount {
            email,
            credentials: StoredCredentials {
                refresh_token,
                scope,
            }
            .to_provider(),
        })
    }

    /// Forgets the tokens held in memory, and calls nobody: Microsoft has
    /// no endpoint to revoke one delegated grant (`revokeSignInSessions`
    /// would sign the user out everywhere). The user withdraws the consent
    /// from their Microsoft account.
    async fn revoke(&self, credentials: &ProviderCredentials) -> Result<(), MailProviderError> {
        let stored = StoredCredentials::from_provider(credentials)?;
        self.api.forget(&stored.refresh_token).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use application::testing::{FixedClock, RecordingSink};
    use domain::AccountId;
    use ports::Secret;

    use super::*;
    use crate::OutlookConfig;
    use crate::http::tests::now;

    #[tokio::test]
    async fn revoke_forgets_the_grant_in_memory() {
        let config = OutlookConfig::new(
            "client-id-test".into(),
            Secret::new("cs-test-not-real".into()),
            "https://mailbox.example.com/oauth/microsoft/callback".into(),
        );
        let connector = OutlookConnector::new(config, Arc::new(FixedClock::new(now()))).unwrap();
        let account = AccountId::new(1);
        let credentials = StoredCredentials {
            refresh_token: Secret::new("rt-test-not-real".into()),
            scope: "Mail.ReadWrite".into(),
        }
        .to_provider();
        connector
            .api
            .adopt(account, credentials.clone(), Arc::new(RecordingSink::new()))
            .await
            .unwrap();

        connector.revoke(&credentials).await.unwrap();

        // Without a grant, no token request leaves: this test has no server.
        let error = connector
            .api
            .send(account, RequestSpec::get(&["me"]))
            .await
            .unwrap_err();
        assert_eq!(error, crate::error::unauthorized());
    }
}
