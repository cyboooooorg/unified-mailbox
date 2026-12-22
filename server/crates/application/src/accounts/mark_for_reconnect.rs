use domain::{AccountId, Actor, AuditAction, AuditEntry, Details, Event, Resource, SystemTask};
use ports::{Refused, RepositoryError};

use crate::Deps;

/// Marks an account whose credentials no longer work: called by the sync
/// on `MailProviderError::Reconnect` (with the error's code, such as
/// `gmail_invalid_grant`) and on undecryptable credentials
/// (`secret_undecryptable`). No route.
pub struct MarkForReconnect(Deps);

impl MarkForReconnect {
    pub fn new(deps: Deps) -> Self {
        MarkForReconnect(deps)
    }

    /// Drops the credentials and records `code` as the account's last
    /// error, with an audit `disconnected` by the `sync` system task.
    /// True only when the state changed: an unknown account, one being
    /// removed, one already marked or one that holds other credentials
    /// than the `refused` ones (reconnected since) is false, with no audit
    /// entry and no event.
    pub async fn execute(
        &self,
        account: AccountId,
        refused: &Refused,
        code: &str,
    ) -> Result<bool, RepositoryError> {
        let deps = &self.0;
        let Some(found) = deps.accounts.get(account).await? else {
            return Ok(false);
        };
        let audit = AuditEntry::new(
            deps.clock.now(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            AuditAction::Disconnected,
        )
        .resource_id(account.get().to_string())
        .resource_label(found.email.as_str())
        .account_id(account)
        .details(Details::new().with("code", code));
        let changed = deps
            .accounts
            .mark_for_reconnect(account, refused, code, audit)
            .await?;
        if changed {
            deps.events.publish(Event::AccountsChanged);
            tracing::info!(account = account.get(), code, "account needs reconnecting");
        } else {
            tracing::debug!(
                account = account.get(),
                code,
                "not marked: reconnected, already marked or being removed"
            );
        }
        Ok(changed)
    }
}
