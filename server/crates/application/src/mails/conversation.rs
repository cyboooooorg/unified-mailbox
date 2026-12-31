use domain::MailId;
use ports::{Conversation, RepositoryError};

use crate::Deps;

/// Reads the conversation of a mail from the index; the mailbox is not
/// asked.
pub struct GetConversation(Deps);

impl GetConversation {
    pub fn new(deps: Deps) -> Self {
        GetConversation(deps)
    }

    /// `None` for a mail `MailQueries::conversation` does not give.
    pub async fn execute(&self, id: MailId) -> Result<Option<Conversation>, RepositoryError> {
        let window = self.0.follow_up.window(self.0.clock.now());
        self.0.mail_queries.conversation(id, &window).await
    }
}
