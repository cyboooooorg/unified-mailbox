use ports::{MailFolder, RepositoryError};

use crate::Deps;

/// Lists the user folders that hold a mail, of every account.
pub struct ListMailFolders(Deps);

impl ListMailFolders {
    pub fn new(deps: Deps) -> Self {
        ListMailFolders(deps)
    }

    pub async fn execute(&self) -> Result<Vec<MailFolder>, RepositoryError> {
        self.0.mail_queries.folders().await
    }
}
