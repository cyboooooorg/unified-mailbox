use ports::{MailCounts, MailListQuery, RepositoryError};

use crate::Deps;

/// Counts the mails that [`ListMails`](super::ListMails) lists, by tag.
pub struct CountMails(Deps);

impl CountMails {
    pub fn new(deps: Deps) -> Self {
        CountMails(deps)
    }

    pub async fn execute(&self, query: MailListQuery) -> Result<MailCounts, RepositoryError> {
        let window = self.0.follow_up.window(self.0.clock.now());
        self.0.mail_queries.counts(&query, &window).await
    }
}
