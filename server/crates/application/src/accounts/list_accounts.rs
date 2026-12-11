use std::collections::HashMap;

use domain::{Account, AccountId, ProviderKind, PruneState};
use ports::RepositoryError;

use crate::Deps;

/// The accounts the client shows, and the providers it may connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountList {
    /// Accounts not being removed, by id.
    pub accounts: Vec<Account>,
    /// The last prune of each account that has one; no entry until its
    /// first run.
    pub prune: HashMap<AccountId, PruneState>,
    /// The provider kinds wired with an OAuth connector, sorted by code.
    pub connectable: Vec<ProviderKind>,
}

/// Lists the accounts and the providers a new account can use.
pub struct ListAccounts(Deps);

impl ListAccounts {
    pub fn new(deps: Deps) -> Self {
        ListAccounts(deps)
    }

    pub async fn execute(&self) -> Result<AccountList, RepositoryError> {
        let accounts = self.0.accounts.list().await?;
        let mut prune = HashMap::new();
        for account in &accounts {
            if let Some(state) = self.0.resync.get(account.id).await?.prune {
                prune.insert(account.id, state);
            }
        }
        Ok(AccountList {
            accounts,
            prune,
            connectable: self.0.mail.connectable(),
        })
    }
}
