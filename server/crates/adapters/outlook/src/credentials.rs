//! The credentials an account stores for Outlook: the refresh token and the
//! scope it was granted, as versioned JSON inside `ProviderCredentials`.

use ports::{MailProviderError, ProviderCredentials, Secret};
use serde::Deserialize;
use serde_json::json;

const VERSION: u32 = 1;

/// What `ProviderCredentials` holds for an Outlook account:
/// `{"v":1,"refresh_token":"…","scope":"…"}`.
///
/// `Debug` never shows the refresh token.
#[derive(Clone, Debug)]
pub struct StoredCredentials {
    pub refresh_token: Secret,
    /// The scopes Microsoft granted, space-separated.
    pub scope: String,
}

#[derive(Deserialize)]
struct Raw {
    v: u32,
    refresh_token: String,
    scope: String,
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
            detail: "outlook_credentials_unreadable".into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn read(json: &str) -> Result<StoredCredentials, MailProviderError> {
        StoredCredentials::from_provider(&ProviderCredentials::new(Secret::new(json.into())))
    }

    #[test]
    fn stored_credentials_round_trip() {
        let stored = StoredCredentials {
            refresh_token: Secret::new("rt-test-not-real".into()),
            scope: "s1 s2".into(),
        };
        let provider = stored.to_provider();
        let value: serde_json::Value = serde_json::from_str(provider.expose()).unwrap();
        assert_eq!(
            value,
            json!({"v": 1, "refresh_token": "rt-test-not-real", "scope": "s1 s2"})
        );
        let back = StoredCredentials::from_provider(&provider).unwrap();
        assert_eq!(back.refresh_token.expose(), "rt-test-not-real");
        assert_eq!(back.scope, "s1 s2");
        assert!(!format!("{stored:?}").contains("rt-test"));
    }

    #[test]
    fn unreadable_credentials_ask_to_reconnect() {
        for bad in [
            "not json",
            "{}",
            r#"{"v":2,"refresh_token":"rt","scope":"s"}"#,
            r#"{"v":1,"scope":"s"}"#,
        ] {
            assert_eq!(
                read(bad).unwrap_err(),
                MailProviderError::Reconnect {
                    detail: "outlook_credentials_unreadable".into(),
                    refused: Some(ProviderCredentials::new(Secret::new(bad.into()))),
                },
                "{bad}"
            );
        }
    }
}
