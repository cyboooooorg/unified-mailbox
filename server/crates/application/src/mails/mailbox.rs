//! Reaching the mailbox of an account for something the user asked.

use std::sync::Arc;

use domain::AccountId;
use ports::{CredentialsError, MailProvider, MailProviderError, Refused, RepositoryError};

use super::apply::ends_pass;
use crate::Deps;
use crate::accounts::{AccountCredentialsSink, MarkForReconnect};

/// Why the mailbox did not do it.
#[derive(Debug)]
pub(crate) enum MailboxError {
    /// The account no longer exists, or is being removed.
    Gone,
    /// The mailbox no longer has the mail.
    Missing,
    /// The mailbox cannot be reached, or its account must be reconnected.
    /// `over`: for its other mails too, as [`ends_pass`] tells.
    Unavailable {
        over: bool,
    },
    /// The mailbox answered, and refused.
    Refused,
    Repository(RepositoryError),
}

impl From<RepositoryError> for MailboxError {
    fn from(error: RepositoryError) -> Self {
        MailboxError::Repository(error)
    }
}

/// Opens the mailbox of `account`.
pub(crate) async fn open(
    deps: &Deps,
    id: AccountId,
) -> Result<Arc<dyn MailProvider>, MailboxError> {
    // An account being removed is gone for the user.
    let account = deps.accounts.get(id).await?;
    let account = account.ok_or(MailboxError::Gone)?;
    let credentials = match deps.accounts.credentials(id).await {
        Ok(Some(credentials)) => credentials,
        Ok(None) => return Err(MailboxError::Unavailable { over: true }),
        Err(CredentialsError::Undecryptable) => {
            MarkForReconnect::new(deps.clone())
                .execute(id, &Refused::Undecryptable, "secret_undecryptable")
                .await?;
            return Err(MailboxError::Unavailable { over: true });
        }
        Err(CredentialsError::Repository(error)) => return Err(error.into()),
    };
    let entry = deps.mail.get(account.provider);
    let entry = entry.ok_or(MailboxError::Unavailable { over: true })?;
    let sink = Arc::new(AccountCredentialsSink(deps.accounts.clone()));
    match entry.connector.open(id, credentials, sink).await {
        Ok(provider) => Ok(provider),
        Err(error) => Err(refusal(deps, id, error).await?),
    }
}

/// What `error` means for the user. An account whose credentials were
/// refused is marked for a reconnection, as a pass does.
pub(crate) async fn refusal(
    deps: &Deps,
    account: AccountId,
    error: MailProviderError,
) -> Result<MailboxError, RepositoryError> {
    tracing::warn!(account = account.get(), %error, "the mailbox did not do what the user asked");
    let over = ends_pass(&error);
    Ok(match error {
        MailProviderError::NotFound => MailboxError::Missing,
        MailProviderError::Unavailable { .. } => MailboxError::Unavailable { over },
        MailProviderError::Reconnect { detail, refused } => {
            if let Some(refused) = refused {
                MarkForReconnect::new(deps.clone())
                    .execute(account, &Refused::Credentials(refused), &detail)
                    .await?;
            }
            MailboxError::Unavailable { over }
        }
        MailProviderError::Rejected { .. } | MailProviderError::Failed { .. } => {
            MailboxError::Refused
        }
    })
}
