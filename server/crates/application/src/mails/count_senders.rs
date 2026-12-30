use ports::{MailListQuery, RepositoryError, SenderCount};

use crate::Deps;

/// Counts the mails that [`ListMails`](super::ListMails) lists, by sender.
pub struct CountSenders(Deps);

impl CountSenders {
    pub fn new(deps: Deps) -> Self {
        CountSenders(deps)
    }

    pub async fn execute(&self, query: MailListQuery) -> Result<Vec<SenderCount>, RepositoryError> {
        let window = self.0.follow_up.window(self.0.clock.now());
        self.0.mail_queries.senders(&query, &window).await
    }
}
