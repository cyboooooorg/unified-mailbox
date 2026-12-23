use std::sync::Arc;

use domain::{
    AccountId, Actor, AuditAction, AuditEntry, Event, JobId, JobKind, JobStatus, ProviderKind,
    Resource,
};
use futures_util::future::BoxFuture;
use ports::{CredentialsError, RepositoryError};
use tracing::Instrument;

use super::finish_connect::revoke_best_effort;
use crate::Deps;
use crate::jobs::{JobError, Progress, StartJob};

/// The job kind of an account removal.
pub const REMOVAL_JOB: &str = "account_removal";

/// Mails deleted per transaction by a removal, so that other writes
/// interleave.
pub const REMOVAL_BATCH: u32 = 1_000;

/// A removal whose job is stored: `work` runs it to its end and must be
/// spawned by the caller.
pub struct RemovalStarted {
    pub job_id: JobId,
    pub work: BoxFuture<'static, JobStatus>,
}

#[derive(Debug, thiserror::Error)]
pub enum RemoveError {
    /// Unknown account, or its removal has already started.
    #[error("not_found")]
    NotFound,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Removes an account: hides it at once, then deletes it in a job.
pub struct RemoveAccount(Deps);

impl RemoveAccount {
    pub fn new(deps: Deps) -> Self {
        RemoveAccount(deps)
    }

    /// Marks the account as being removed (audit `removed`), publishes
    /// [`Event::AccountsChanged`] and starts an `account_removal` job.
    /// From here the account is gone for the client and every other use
    /// case. A failure to start the job leaves it hidden:
    /// [`ResumeRemovals`] restarts it at the next start.
    pub async fn execute(
        &self,
        account: AccountId,
        actor: &Actor,
    ) -> Result<RemovalStarted, RemoveError> {
        let deps = &self.0;
        let Some(found) = deps.accounts.get(account).await? else {
            return Err(RemoveError::NotFound);
        };
        let now = deps.clock.now();
        let audit = AuditEntry::new(now, actor, Resource::Account, AuditAction::Removed)
            .resource_id(account.get().to_string())
            .resource_label(found.email.as_str())
            .account_id(account);
        if !deps.accounts.begin_removal(account, now, audit).await? {
            return Err(RemoveError::NotFound);
        }
        deps.events.publish(Event::AccountsChanged);
        tracing::info!(account = account.get(), "account removal started");
        Ok(start_removal(deps, account, found.provider).await?)
    }
}

/// Restarts, at server start, the removals the previous process did not
/// finish. Run it after `RecoverJobs`.
pub struct ResumeRemovals(Deps);

impl ResumeRemovals {
    pub fn new(deps: Deps) -> Self {
        ResumeRemovals(deps)
    }

    /// One new `account_removal` job per account being removed; the
    /// caller spawns each work. No audit entry: the first one recorded
    /// the decision. A job that cannot be stored is logged and skipped:
    /// its account stays hidden until the next start.
    pub async fn execute(&self) -> Result<Vec<BoxFuture<'static, JobStatus>>, RepositoryError> {
        let deps = &self.0;
        let mut works = Vec::new();
        for (account, provider) in deps.accounts.removing().await? {
            match start_removal(deps, account, provider).await {
                Ok(started) => works.push(started.work),
                Err(err) => tracing::warn!(
                    account = account.get(),
                    error = %err,
                    "cannot resume the account removal"
                ),
            }
        }
        Ok(works)
    }
}

async fn start_removal(
    deps: &Deps,
    account: AccountId,
    provider: ProviderKind,
) -> Result<RemovalStarted, RepositoryError> {
    let kind = JobKind::new(REMOVAL_JOB).map_err(|err| RepositoryError(Box::new(err)))?;
    let handle = StartJob::new(deps.clone()).execute(kind, None).await?;
    let job_id = handle.id();
    let deps = deps.clone();
    let span = tracing::info_span!("account_removal", account = account.get());
    let work = async move {
        handle
            .run(move |progress| run_removal(deps, account, provider, progress))
            .await
    }
    .instrument(span);
    Ok(RemovalStarted {
        job_id,
        work: Box::pin(work),
    })
}

/// The removal job's work, safe to run again from the start:
///
/// 1. Revoke the grant, best effort: an error or a timeout is logged and
///    the removal goes on; no credentials, undecryptable ones or a
///    provider without OAuth any more mean no revocation. Revoking an
///    already revoked grant is harmless.
/// 2. Delete the mails, [`REMOVAL_BATCH`] per transaction.
/// 3. Delete the account and publish [`Event::AccountsChanged`].
///
/// A storage error fails the job; the account stays hidden.
async fn run_removal(
    deps: Deps,
    account: AccountId,
    provider: ProviderKind,
    progress: Arc<Progress>,
) -> Result<(), JobError> {
    match deps.accounts.credentials(account).await {
        Ok(Some(credentials)) => match deps.mail.oauth(provider) {
            Some(oauth) => {
                revoke_best_effort(&deps, oauth.as_ref(), &credentials, provider).await;
            }
            // Nothing was granted: the password goes with the account.
            None if deps.mail.password(provider).is_some() => {}
            None => tracing::warn!(
                provider = provider.as_code(),
                "provider not configured, grant not revoked"
            ),
        },
        Ok(None) => {}
        Err(CredentialsError::Undecryptable) => {
            tracing::info!(detail = "secret_undecryptable", "grant not revoked");
        }
        Err(CredentialsError::Repository(err)) => return Err(failed(&err)),
    }

    let total = deps
        .accounts
        .count_mails(account)
        .await
        .map_err(|e| failed(&e))?;
    progress.set_total(total).await;
    loop {
        let deleted = deps
            .accounts
            .delete_mails(account, REMOVAL_BATCH)
            .await
            .map_err(|e| failed(&e))?;
        if deleted == 0 {
            break;
        }
        progress.advance(deleted).await;
    }
    deps.accounts
        .delete(account)
        .await
        .map_err(|e| failed(&e))?;
    deps.events.publish(Event::AccountsChanged);
    tracing::info!("account removed");
    Ok(())
}

/// The job's error message: shown to the clients, so no detail of the
/// storage error; that one goes to the log.
fn failed(err: &RepositoryError) -> JobError {
    tracing::warn!(error = %err, "account removal failed");
    JobError("storage_error".to_owned())
}
