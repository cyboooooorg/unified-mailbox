use std::sync::Arc;

use domain::{
    AccountId, Actor, AuditAction, AuditEntry, EmailAddress, Event, ProviderKind, Resource,
};
use ports::{ConnectFailure, PasswordConnector, PasswordLogin, RepositoryError, Upserted};

use crate::Deps;

/// Why an account could not be connected with a password.
#[derive(Debug, thiserror::Error)]
pub enum PasswordConnectError {
    /// No password connector is wired for that provider.
    #[error("provider_not_configured")]
    ProviderNotConfigured,
    #[error("invalid_email")]
    InvalidEmail,
    /// The address is already connected: reconnect that account instead.
    #[error("account_exists")]
    AccountExists,
    /// The account with that address is being removed.
    #[error("account_removing")]
    AccountRemoving,
    /// Unknown account, one being removed, or one that does not connect
    /// with a password.
    #[error("not_found")]
    NotFound,
    /// The server or the login cannot be used. Never
    /// `CertificateUnknown`: see [`PasswordConnected`].
    #[error(transparent)]
    Refused(ConnectFailure),
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Where a connection with a password stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasswordConnected {
    Connected(AccountId),
    Reconnected(AccountId),
    /// Nothing was sent to the server and nothing is stored: ask the user
    /// whether this certificate is the right one, then start again with it.
    CertificateUnknown {
        fingerprint: String,
    },
}

/// Connects a new account with a user name and a password.
pub struct ConnectWithPassword(Deps);

impl ConnectWithPassword {
    pub fn new(deps: Deps) -> Self {
        ConnectWithPassword(deps)
    }

    /// Checks the login on the server, then stores the account.
    ///
    /// Unlike an OAuth grant, a login does not prove the address: one that
    /// is already connected is refused, so that a typing error never
    /// replaces another account's credentials.
    pub async fn execute(
        &self,
        provider: ProviderKind,
        email: &str,
        login: &PasswordLogin,
        actor: &Actor,
    ) -> Result<PasswordConnected, PasswordConnectError> {
        let deps = &self.0;
        let connector = deps
            .mail
            .password(provider)
            .ok_or(PasswordConnectError::ProviderNotConfigured)?;
        let email = EmailAddress::parse(email).map_err(|_| PasswordConnectError::InvalidEmail)?;
        if email.as_str().contains(char::is_control) {
            return Err(PasswordConnectError::InvalidEmail);
        }
        self.free(provider, &email).await?;
        connect(
            deps,
            provider,
            &email,
            connector,
            login,
            actor,
            async || {
                // Another request may have connected it meanwhile.
                self.free(provider, &email).await
            },
        )
        .await
    }

    async fn free(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
    ) -> Result<(), PasswordConnectError> {
        let accounts = &self.0.accounts;
        match accounts.find_by_email(provider, email).await? {
            None => Ok(()),
            Some(id) if accounts.get(id).await?.is_some() => {
                Err(PasswordConnectError::AccountExists)
            }
            Some(_) => Err(PasswordConnectError::AccountRemoving),
        }
    }
}

/// Gives an existing account a new login, whatever its status.
pub struct ReconnectWithPassword(Deps);

impl ReconnectWithPassword {
    pub fn new(deps: Deps) -> Self {
        ReconnectWithPassword(deps)
    }

    /// Checks the login on the server, then replaces the stored one.
    pub async fn execute(
        &self,
        account: AccountId,
        login: &PasswordLogin,
        actor: &Actor,
    ) -> Result<PasswordConnected, PasswordConnectError> {
        let deps = &self.0;
        let found = deps.accounts.get(account).await?;
        let found = found.ok_or(PasswordConnectError::NotFound)?;
        let connector = deps
            .mail
            .password(found.provider)
            .ok_or(PasswordConnectError::NotFound)?;
        connect(
            deps,
            found.provider,
            &found.email,
            connector,
            login,
            actor,
            async || match deps.accounts.get(account).await? {
                Some(_) => Ok(()),
                // Removed meanwhile: writing would add it again.
                None => Err(PasswordConnectError::NotFound),
            },
        )
        .await
    }
}

/// `still_allowed` runs between the server's answer, which may take long,
/// and the write.
async fn connect(
    deps: &Deps,
    provider: ProviderKind,
    email: &EmailAddress,
    connector: Arc<dyn PasswordConnector>,
    login: &PasswordLogin,
    actor: &Actor,
    still_allowed: impl AsyncFnOnce() -> Result<(), PasswordConnectError>,
) -> Result<PasswordConnected, PasswordConnectError> {
    let credentials = match connector.connect(login).await {
        Ok(credentials) => credentials,
        Err(ConnectFailure::CertificateUnknown { fingerprint }) => {
            tracing::info!(
                provider = provider.as_code(),
                "connection needs the certificate confirmed"
            );
            return Ok(PasswordConnected::CertificateUnknown { fingerprint });
        }
        Err(failure) => {
            tracing::info!(
                provider = provider.as_code(),
                reason = %failure,
                "connection refused"
            );
            return Err(PasswordConnectError::Refused(failure));
        }
    };
    still_allowed().await?;
    let now = deps.clock.now();
    // The repository sets the id and turns the action into `Reconnected`
    // when the account existed.
    let audit = AuditEntry::new(now, actor, Resource::Account, AuditAction::Added)
        .resource_label(email.as_str());
    let upserted = deps
        .accounts
        .upsert_connected(provider, email, &credentials, now, audit)
        .await?;
    let (id, connected) = match upserted {
        Upserted::Added(id) => (id, PasswordConnected::Connected(id)),
        Upserted::Reconnected(id) => (id, PasswordConnected::Reconnected(id)),
        Upserted::Removing => return Err(PasswordConnectError::AccountRemoving),
    };
    deps.events.publish(Event::AccountsChanged);
    tracing::info!(
        provider = provider.as_code(),
        account = id.get(),
        "connection finished"
    );
    Ok(connected)
}
