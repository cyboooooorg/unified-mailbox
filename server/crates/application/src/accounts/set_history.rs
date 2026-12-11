use domain::{Account, AccountId, Actor, AuditAction, AuditEntry, Event, PruneState, Resource};
use ports::RepositoryError;

use crate::Deps;

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// Unknown account, or one being removed.
    #[error("not_found")]
    NotFound,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Turns the import of an account's history on or off.
pub struct SetHistory(Deps);

impl SetHistory {
    pub fn new(deps: Deps) -> Self {
        SetHistory(deps)
    }

    /// Returns the account with the new value. Only a change writes an
    /// audit `updated` (`changes {history_enabled: [old, new]}`) and
    /// publishes [`Event::AccountsChanged`]; setting the current value
    /// again does neither. The account's last prune state comes with it.
    pub async fn execute(
        &self,
        account: AccountId,
        enabled: bool,
        actor: &Actor,
    ) -> Result<(Account, Option<PruneState>), HistoryError> {
        let deps = &self.0;
        let Some(mut found) = deps.accounts.get(account).await? else {
            return Err(HistoryError::NotFound);
        };
        let audit = AuditEntry::new(
            deps.clock.now(),
            actor,
            Resource::Account,
            AuditAction::Updated,
        )
        .resource_id(account.get().to_string())
        .resource_label(found.email.as_str())
        .account_id(account);
        let Some(previous) = deps.accounts.set_history(account, enabled, audit).await? else {
            return Err(HistoryError::NotFound);
        };
        if previous != enabled {
            deps.events.publish(Event::AccountsChanged);
        }
        found.history_enabled = enabled;
        let prune = deps.resync.get(account).await?.prune;
        Ok((found, prune))
    }
}
