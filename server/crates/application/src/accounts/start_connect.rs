use domain::{AccountId, Actor, ProviderKind};
use ports::RepositoryError;

use crate::Deps;

/// Why a connection could not start.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// No OAuth connector is wired for that provider.
    #[error("provider_not_configured")]
    ProviderNotConfigured,
    /// The provider connects with a password: see
    /// [`ConnectWithPassword`](super::ConnectWithPassword).
    #[error("provider_uses_password")]
    UsesPassword,
    /// Unknown account, or one being removed.
    #[error("not_found")]
    NotFound,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// The provider's authorization URL the user opens. Not `Debug`: it
/// carries the `state`, which is never logged.
pub struct AuthorizeUrl(pub String);

/// Starts the connection of a new account.
pub struct StartConnect(Deps);

impl StartConnect {
    pub fn new(deps: Deps) -> Self {
        StartConnect(deps)
    }

    /// Stores a pending authorization for `actor` and returns the URL to
    /// open. The account is known only at the callback, from the grant.
    pub async fn execute(
        &self,
        provider: ProviderKind,
        actor: &Actor,
    ) -> Result<AuthorizeUrl, ConnectError> {
        authorize(&self.0, provider, actor, None)
    }
}

/// Starts a new authorization for an existing account, whatever its
/// status: a user may refresh a grant before it breaks.
pub struct StartReconnect(Deps);

impl StartReconnect {
    pub fn new(deps: Deps) -> Self {
        StartReconnect(deps)
    }

    /// `NotFound` for an unknown account or one being removed. The pending
    /// entry remembers the account: the callback refuses another address.
    pub async fn execute(
        &self,
        account: AccountId,
        actor: &Actor,
    ) -> Result<AuthorizeUrl, ConnectError> {
        let found = self
            .0
            .accounts
            .get(account)
            .await?
            .ok_or(ConnectError::NotFound)?;
        authorize(&self.0, found.provider, actor, Some(account))
    }
}

fn authorize(
    deps: &Deps,
    provider: ProviderKind,
    actor: &Actor,
    reconnect: Option<AccountId>,
) -> Result<AuthorizeUrl, ConnectError> {
    let oauth = deps.mail.oauth(provider).ok_or_else(|| {
        if deps.mail.password(provider).is_some() {
            ConnectError::UsesPassword
        } else {
            ConnectError::ProviderNotConfigured
        }
    })?;
    let started = deps.pending.start(
        deps.clock.now(),
        deps.secrets.as_ref(),
        provider,
        actor.clone(),
        reconnect,
    );
    Ok(AuthorizeUrl(oauth.authorize_url(
        started.state.expose(),
        &started.code_challenge,
    )))
}
