//! Where the mailbox has one stored mail now.

use domain::{AccountId, Located, MessageKey, ProviderMailId};
use ports::{MailProvider, MailProviderError, RepositoryError};

use crate::Deps;

/// [`MailProvider::locate`] for one stored row, its current id and key.
///
/// A provider may find the mail by its key under another id. When another
/// row of the account already holds that id, it is that row's mail, and
/// this one's is `NotFound`.
pub(crate) async fn locate_row(
    deps: &Deps,
    account: AccountId,
    provider: &dyn MailProvider,
    id: &ProviderMailId,
    key: Option<&MessageKey>,
) -> Result<Result<Located, MailProviderError>, RepositoryError> {
    let located = match provider.locate(id, key).await {
        Ok(located) => located,
        Err(error) => return Ok(Err(error)),
    };
    if &located.id != id {
        let new = std::slice::from_ref(&located.id);
        if deps.mails.known(account, new).await?.contains(&located.id) {
            return Ok(Err(MailProviderError::NotFound));
        }
    }
    Ok(Ok(located))
}
