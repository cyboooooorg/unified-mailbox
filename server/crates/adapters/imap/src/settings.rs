//! What an account stores to reach its IMAP server, as versioned JSON
//! inside `ProviderCredentials`.

use std::fmt;
use std::str::FromStr;

use ports::{MailProviderError, ProviderCredentials, Secret};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// How the connection is encrypted. There is no plain-text mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    /// TLS from the first byte (port 993).
    Tls,
    /// Plain text upgraded with `STARTTLS` before the login (Bridge).
    StartTls,
}

/// The SHA-256 of a server's certificate (DER), shown and stored as 64
/// hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint(pub(crate) [u8; 32]);

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

/// The text is not 64 hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadFingerprint;

impl FromStr for Fingerprint {
    type Err = BadFingerprint;

    /// Reads 64 hexadecimal digits, `:` between bytes accepted.
    fn from_str(text: &str) -> Result<Self, BadFingerprint> {
        let digits: Vec<u8> = text
            .chars()
            .filter(|c| *c != ':')
            .map(|c| c.to_digit(16).map(|d| d as u8).ok_or(BadFingerprint))
            .collect::<Result<_, _>>()?;
        if digits.len() != 64 {
            return Err(BadFingerprint);
        }
        let mut bytes = [0; 32];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            *byte = pair[0] << 4 | pair[1];
        }
        Ok(Self(bytes))
    }
}

/// How to reach one mailbox. `Debug` never shows the password.
#[derive(Clone, Debug)]
pub struct ImapSettings {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    pub username: String,
    pub password: Secret,
    /// Accept this certificate and no other, instead of the platform's
    /// verification: for a self-signed one, as Bridge's.
    pub certificate: Option<Fingerprint>,
    /// The server whose `Authentication-Results` headers are believed.
    pub authserv_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Raw {
    v: u32,
    host: String,
    port: u16,
    tls: TlsMode,
    username: String,
    password: String,
    certificate: Option<String>,
    authserv_id: Option<String>,
}

impl ImapSettings {
    /// The opaque value the application stores.
    pub fn to_provider(&self) -> ProviderCredentials {
        let raw = Raw {
            v: VERSION,
            host: self.host.clone(),
            port: self.port,
            tls: self.tls,
            username: self.username.clone(),
            password: self.password.expose().to_owned(),
            certificate: self.certificate.map(|c| c.to_string()),
            authserv_id: self.authserv_id.clone(),
        };
        let json = serde_json::to_string(&raw).expect("plain strings and numbers serialize");
        ProviderCredentials::new(Secret::new(json))
    }

    /// Reads stored settings back. Unreadable JSON, an unknown version or
    /// a malformed fingerprint means the account must be connected again.
    pub fn from_provider(credentials: &ProviderCredentials) -> Result<Self, MailProviderError> {
        let unreadable = || MailProviderError::Reconnect {
            detail: "imap_credentials_unreadable".into(),
            refused: Some(credentials.clone()),
        };
        // The serde error is dropped: it may quote the value.
        let raw: Raw = serde_json::from_str(credentials.expose()).map_err(|_| unreadable())?;
        if raw.v != VERSION {
            return Err(unreadable());
        }
        Ok(Self {
            host: raw.host,
            port: raw.port,
            tls: raw.tls,
            username: raw.username,
            password: Secret::new(raw.password),
            certificate: raw
                .certificate
                .map(|c| c.parse())
                .transpose()
                .map_err(|_| unreadable())?,
            authserv_id: raw.authserv_id.filter(|id| !id.trim().is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(json: &str) -> ProviderCredentials {
        ProviderCredentials::new(Secret::new(json.into()))
    }

    #[test]
    fn settings_round_trip_and_hide_the_password() {
        let settings = ImapSettings {
            host: "127.0.0.1".into(),
            port: 1143,
            tls: TlsMode::StartTls,
            username: "ann@example.com".into(),
            password: Secret::new("pw-test-not-real".into()),
            certificate: Some(Fingerprint([0xab; 32])),
            authserv_id: Some("mx.example.com".into()),
        };

        let back = ImapSettings::from_provider(&settings.to_provider()).unwrap();

        assert_eq!((back.host.as_str(), back.port), ("127.0.0.1", 1143));
        assert_eq!(back.tls, TlsMode::StartTls);
        assert_eq!(back.username, "ann@example.com");
        assert_eq!(back.password.expose(), "pw-test-not-real");
        assert_eq!(back.certificate, settings.certificate);
        assert_eq!(back.authserv_id.as_deref(), Some("mx.example.com"));
        assert!(!format!("{settings:?}").contains("pw-test"));
    }

    #[test]
    fn unreadable_settings_ask_to_reconnect_and_name_themselves() {
        let with = |v: u32, certificate: &str| {
            format!(
                r#"{{"v":{v},"host":"h","port":1,"tls":"tls","username":"u","password":"p","certificate":{certificate}}}"#
            )
        };
        assert!(ImapSettings::from_provider(&stored(&with(1, "null"))).is_ok());
        for bad in [
            "not json".to_owned(),
            "{}".into(),
            with(2, "null"),
            with(1, "\"ab\""),
        ] {
            assert_eq!(
                ImapSettings::from_provider(&stored(&bad)).unwrap_err(),
                MailProviderError::Reconnect {
                    detail: "imap_credentials_unreadable".into(),
                    refused: Some(stored(&bad)),
                },
                "{bad}"
            );
        }
    }

    #[test]
    fn fingerprint_reads_hex_with_or_without_colons() {
        let plain = "0f".repeat(32);
        let colons = vec!["0F"; 32].join(":");
        assert_eq!(plain.parse::<Fingerprint>().unwrap().to_string(), plain);
        assert_eq!(colons.parse::<Fingerprint>().unwrap().to_string(), plain);
        for bad in [
            String::new(),
            "0f".repeat(31),
            "0f".repeat(33),
            "zz".repeat(32),
        ] {
            assert_eq!(bad.parse::<Fingerprint>(), Err(BadFingerprint), "{bad}");
        }
    }

    #[test]
    fn a_blank_trusted_server_is_none() {
        let json = r#"{"v":1,"host":"h","port":1,"tls":"tls","username":"u","password":"p","certificate":null,"authserv_id":" "}"#;
        let settings = ImapSettings::from_provider(&stored(json)).unwrap();
        assert_eq!(settings.authserv_id, None);
    }
}
