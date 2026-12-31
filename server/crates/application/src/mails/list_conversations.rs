use ports::{ConversationListPage, MailListQuery, RepositoryError};

use crate::Deps;

/// Reads a page of the conversations of the mails that
/// [`ListMails`](super::ListMails) lists.
pub struct ListConversations(Deps);

impl ListConversations {
    pub fn new(deps: Deps) -> Self {
        ListConversations(deps)
    }

    /// `query.limit` is as for [`ListMails`](super::ListMails).
    pub async fn execute(
        &self,
        query: MailListQuery,
    ) -> Result<ConversationListPage, RepositoryError> {
        let window = self.0.follow_up.window(self.0.clock.now());
        self.0.mail_queries.conversations(&query, &window).await
    }
}
