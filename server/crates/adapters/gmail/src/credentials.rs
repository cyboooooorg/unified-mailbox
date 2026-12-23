//! The credentials an account stores for Gmail: the refresh token and the
//! scope it was granted, as versioned JSON inside `ProviderCredentials`.

use ports::{MailProviderError, ProviderCredentials, Secret};
use serde::Deserialize;
use serde_json::json;

const VERSION: u32 = 1;

/// What `ProviderCredentials` holds for a Gmail account:
/// `{"v":1,"refresh_token":"…","scope":"…"}`.
///
/// `Debug` never shows the refresh token.
#[derive(Clone, Debug)]
pub struct StoredCredentials {
    pub refresh_token: Secret,
    /// The scopes Google granted, space-separated.
    pub scope: String,
}

#[derive(Deserialize)]
struct Raw {
    v: u32,
    refresh_token: String,
    scope: String,
}

/// The grant an account was opened with. No `Debug`: nothing in it is for
/// a log.
#[derive(Clone)]
pub(crate) struct Grant {
    pub(crate) refresh_token: Secret,
    /// The stored value it was read from. Google never rotates it, so it is
    /// the one a refusal names.
    pub(crate) credentials: ProviderCredentials,
}

impl Grant {
    pub(crate) fn read(credentials: ProviderCredentials) -> Result<Self, MailProviderError> {
        let stored = StoredCredentials::from_provider(&credentials)?;
        Ok(Self {
            refresh_token: stored.refresh_token,
            credentials,
        })
    }
}

impl StoredCredentials {
    /// The opaque value the application stores.
    pub fn to_provider(&self) -> ProviderCredentials {
        let value = json!({
            "v": VERSION,
            "refresh_token": self.refresh_token.expose(),
            "scope": self.scope,
        });
        ProviderCredentials::new(Secret::new(value.to_string()))
    }

    /// Reads stored credentials back. Unreadable JSON or an unknown
    /// version means the account must be connected again.
    pub fn from_provider(credentials: &ProviderCredentials) -> Result<Self, MailProviderError> {
        let unreadable = || MailProviderError::Reconnect {
            detail: "gmail_credentials_unreadable".into(),
            refused: Some(credentials.clone()),
        };
        // The serde error is dropped: it may quote the value.
        let raw: Raw = serde_json::from_str(credentials.expose()).map_err(|_| unreadable())?;
        if raw.v != VERSION {
            return Err(unreadable());
        }
        Ok(Self {
            refresh_token: Secret::new(raw.refresh_token),
            scope: raw.scope,
        })
    }
}
