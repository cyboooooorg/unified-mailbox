use domain::{Account, ProviderKind};
use ports::RepositoryError;

use crate::Deps;

/// The accounts the client shows, and the providers it may connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountList {
    /// Accounts not being removed, by id.
    pub accounts: Vec<Account>,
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
        Ok(AccountList {
            accounts: self.0.accounts.list().await?,
            connectable: self.0.mail.connectable(),
        })
    }
}
