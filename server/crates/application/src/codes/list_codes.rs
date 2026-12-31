use std::collections::HashSet;

use domain::shows_code;
use ports::RepositoryError;

use super::ReceivedCode;
use crate::Deps;

/// Lists the one-time codes just received, the newest first.
pub struct ListCodes(Deps);

impl ListCodes {
    pub fn new(deps: Deps) -> Self {
        ListCodes(deps)
    }

    /// Leaves out the code of a stored mail that Claude or the user took
    /// for dangerous or threw away since, and those of an account being
    /// removed.
    pub async fn execute(&self) -> Result<Vec<ReceivedCode>, RepositoryError> {
        let deps = &self.0;
        let accounts = deps.accounts.list().await?;
        let accounts: HashSet<_> = accounts.iter().map(|account| account.id).collect();
        let now = deps.clock.now();
        let window = deps.follow_up.window(now);
        let mut shown = Vec::new();
        for code in deps.codes.live(&accounts, now) {
            if let Some(id) = code.mail {
                let Some(detail) = deps.mail_queries.detail(id, &window).await? else {
                    continue;
                };
                let mail = detail.mail;
                if !shows_code(&mail.location, mail.is_phishing, mail.category.as_ref()) {
                    continue;
                }
            }
            shown.push(code);
        }
        Ok(shown)
    }
}
