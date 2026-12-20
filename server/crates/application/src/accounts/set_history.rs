use domain::{Account, AccountId, Actor, AuditAction, AuditEntry, Event, PruneState, Resource};

use crate::history::{HistoryView, history_view};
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

    /// Returns the account as stored after the write (switching on
    /// resets `done_at` and `error`), its last prune state and its
    /// history view. Only a change writes an audit `updated`
    /// (`changes {history_enabled: [old, new]}`); switching on also
    /// publishes [`Event::AccountsChanged`] when it was already on, since
    /// `next_run_at` moved, and wakes the history task. Switching off
    /// wakes it once, on change only.
    pub async fn execute(
        &self,
        account: AccountId,
        enabled: bool,
        actor: &Actor,
    ) -> Result<(Account, Option<PruneState>, HistoryView), HistoryError> {
        let deps = &self.0;
        let Some(found) = deps.accounts.get(account).await? else {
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
        if previous != enabled || enabled {
            deps.events.publish(Event::AccountsChanged);
            deps.history_waker.wake();
        }
        let Some(stored) = deps.accounts.get(account).await? else {
            return Err(HistoryError::NotFound);
        };
        let prune = deps.resync.get(account).await?.prune;
        let view = history_view(deps, &stored);
        Ok((stored, prune, view))
    }
}
