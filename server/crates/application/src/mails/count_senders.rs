use ports::{MailListQuery, RepositoryError, SenderCount};

use crate::Deps;

/// Counts the mails that [`ListMails`](super::ListMails) lists, by sender.
pub struct CountSenders(Deps);

impl CountSenders {
    pub fn new(deps: Deps) -> Self {
        CountSenders(deps)
    }

    pub async fn execute(&self, query: MailListQuery) -> Result<Vec<SenderCount>, RepositoryError> {
        self.0.mail_queries.senders(&query).await
    }
}
