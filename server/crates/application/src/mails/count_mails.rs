use ports::{MailCounts, MailListQuery, RepositoryError};

use crate::Deps;

/// Counts the mails that [`ListMails`](super::ListMails) lists, by tag.
pub struct CountMails(Deps);

impl CountMails {
    pub fn new(deps: Deps) -> Self {
        CountMails(deps)
    }

    pub async fn execute(&self, query: MailListQuery) -> Result<MailCounts, RepositoryError> {
        self.0.mail_queries.counts(&query).await
    }
}
