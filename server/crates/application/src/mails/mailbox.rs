//! Reaching the mailbox of an account for something the user asked.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use domain::{AccountId, MailId};
use futures_util::future::join_all;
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

/// Mails of one account that may find the mailbox out of reach, in a row,
/// before a job leaves its other mails: one failure may be the mail's own,
/// and each costs a timeout when the server is down.
pub(crate) const UNREACHABLE_IN_A_ROW: u32 = 3;

/// Runs `step` on each mail, the accounts side by side and the mails of one
/// account in turn. A mailbox that cannot be opened, must be reconnected,
/// asks to wait or was out of reach [`UNREACHABLE_IN_A_ROW`] times is not
/// called any more: `step` gets `None` for its mails left. Only a storage
/// error stops the run, once each account is done with its current mail: a
/// move cut in the middle would never be recorded.
pub(crate) async fn for_each<F, Fut>(
    deps: &Deps,
    mails: Vec<(AccountId, MailId)>,
    step: F,
) -> Result<(), RepositoryError>
where
    F: Fn(Option<Arc<dyn MailProvider>>, MailId) -> Fut + Sync,
    Fut: Future<Output = Result<(), MailboxError>> + Send,
{
    let mut accounts: BTreeMap<i64, Vec<MailId>> = BTreeMap::new();
    for (account, id) in mails {
        accounts.entry(account.get()).or_default().push(id);
    }
    let (step, stopped) = (&step, &AtomicBool::new(false));
    let run = accounts.into_iter().map(|(account, ids)| async move {
        let mut provider = match open(deps, AccountId::new(account)).await {
            Ok(provider) => Some(provider),
            Err(MailboxError::Repository(error)) => {
                stopped.store(true, Ordering::Relaxed);
                return Err(error);
            }
            Err(_) => None,
        };
        let mut unreachable = 0;
        for id in ids {
            if stopped.load(Ordering::Relaxed) {
                break;
            }
            match step(provider.clone(), id).await {
                Err(MailboxError::Unavailable { over }) => {
                    unreachable += 1;
                    if over || unreachable == UNREACHABLE_IN_A_ROW {
                        provider = None;
                    }
                }
                Err(MailboxError::Repository(error)) => {
                    stopped.store(true, Ordering::Relaxed);
                    return Err(error);
                }
                Ok(()) | Err(_) => unreachable = 0,
            }
        }
        Ok(())
    });
    join_all(run).await.into_iter().collect()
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
