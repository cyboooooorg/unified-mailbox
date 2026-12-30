use ports::{MailListPage, MailListQuery, RepositoryError};

use crate::Deps;

/// Reads a page of the mails of every account, newest first.
pub struct ListMails(Deps);

impl ListMails {
    pub fn new(deps: Deps) -> Self {
        ListMails(deps)
    }

    /// `query.limit` is already in 1..=`MAIL_PAGE_MAX`: the inbound adapter
    /// checks it.
    pub async fn execute(&self, query: MailListQuery) -> Result<MailListPage, RepositoryError> {
        let window = self.0.follow_up.window(self.0.clock.now());
        self.0.mail_queries.list(&query, &window).await
    }
}
