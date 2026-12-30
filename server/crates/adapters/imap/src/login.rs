//! Connecting an account with a password: the checks before anything is
//! stored.

use std::time::Duration;

use async_trait::async_trait;
use ports::{
    ConnectFailure, MailProviderError, PasswordConnector, PasswordLogin, ProviderCredentials,
    Secret, ServerTls,
};
use tokio::time::timeout;

use crate::connection::{Connection, DialError, LoginFailure};
use crate::error::is_temporary_refusal;
use crate::folders::Folders;
use crate::{ImapConnector, ImapSettings, TlsMode};

/// The time given to all the checks: a user is waiting.
const LIMIT: Duration = Duration::from_secs(30);

#[async_trait]
impl PasswordConnector for ImapConnector {
    async fn connect(&self, login: &PasswordLogin) -> Result<ProviderCredentials, ConnectFailure> {
        let settings = settings(login)?;
        timeout(LIMIT, self.check(&settings))
            .await
            .unwrap_or_else(|_| Err(unavailable("imap_timeout")))?;
        Ok(settings.to_provider())
    }
}

impl ImapConnector {
    async fn check(&self, settings: &ImapSettings) -> Result<(), ConnectFailure> {
        let greeted = self
            .dial
            .dial(settings)
            .await
            .map_err(|error| match error {
                DialError::Certificate(Some(shown)) => ConnectFailure::CertificateUnknown {
                    fingerprint: shown.to_string(),
                },
                error => failure(error.into()),
            })?;
        let password = settings.password.expose();
        let mut connection = Connection::login(greeted, &settings.username, password)
            .await
            .map_err(|error| match error {
                LoginFailure::Refused(text) if is_temporary_refusal(&text) => {
                    unavailable("imap_login_unavailable")
                }
                LoginFailure::Refused(_) => ConnectFailure::LoginRefused,
                LoginFailure::Other(error) => failure(error),
            })?;
        if connection.bridge {
            let folders = connection.folders().await.map_err(failure)?;
            if !Folders::are_of_bridge(&folders) {
                return Err(unavailable("imap_bridge_unconfirmed"));
            }
        }
        if !connection.can_move().await.map_err(failure)? {
            return Err(ConnectFailure::Unsupported {
                detail: "imap_move_missing".into(),
            });
        }
        Ok(())
    }
}

fn unavailable(detail: &str) -> ConnectFailure {
    ConnectFailure::Unavailable {
        detail: detail.into(),
    }
}

fn failure(error: MailProviderError) -> ConnectFailure {
    match error {
        MailProviderError::Rejected { detail } => ConnectFailure::Unsupported { detail },
        MailProviderError::Unavailable { detail, .. }
        | MailProviderError::Failed { detail }
        | MailProviderError::Reconnect { detail, .. } => ConnectFailure::Unavailable { detail },
        MailProviderError::NotFound => unavailable("imap_mailbox_changed"),
        // No check reads a mail.
        MailProviderError::TooLarge => unavailable("imap_message_too_large"),
    }
}

/// Reads the fields. A control character in one would end the command that
/// holds it.
fn settings(login: &PasswordLogin) -> Result<ImapSettings, ConnectFailure> {
    let invalid = |field| ConnectFailure::Invalid { field };
    let text = |field, value: &str| match value.trim() {
        value if value.is_empty() || value.contains(char::is_control) => Err(invalid(field)),
        value => Ok(value.to_owned()),
    };
    let host = text("host", &login.host)?;
    if host.contains(char::is_whitespace) {
        return Err(invalid("host"));
    }
    if login.port == 0 {
        return Err(invalid("port"));
    }
    let username = text("username", &login.username)?;
    let password = login.password.expose();
    if password.is_empty() || password.contains(char::is_control) {
        return Err(invalid("password"));
    }
    let certificate = login.certificate.as_deref().map(|text| text.trim().parse());
    let authserv_id = login.authserv_id.as_deref().map(str::trim);
    Ok(ImapSettings {
        host,
        port: login.port,
        tls: match login.tls {
            ServerTls::Tls => TlsMode::Tls,
            ServerTls::StartTls => TlsMode::StartTls,
        },
        username,
        password: Secret::new(password.to_owned()),
        certificate: certificate
            .transpose()
            .map_err(|_| invalid("certificate"))?,
        authserv_id: authserv_id
            .filter(|id| !id.is_empty())
            .map(|id| text("authserv_id", id))
            .transpose()?,
    })
}
