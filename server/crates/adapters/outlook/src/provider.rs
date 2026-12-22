//! `MailConnector` and `MailProvider` for Outlook.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{AccountId, FolderPath, Located, Location, MessageKey, Move, ProviderMailId, TagKey};
use ports::{
    CredentialsSink, FetchedMail, Inventory, ListScope, Listing, LockedIds, MailConnector,
    MailProvider, MailProviderError, ProviderCredentials, Tagged,
};

use crate::OutlookConnector;
use crate::folders::FolderCache;

#[async_trait]
impl MailConnector for OutlookConnector {
    /// Hands the credentials and the sink to the token cache; no network
    /// call.
    async fn open(
        &self,
        account: AccountId,
        credentials: ProviderCredentials,
        sink: Arc<dyn CredentialsSink>,
    ) -> Result<Arc<dyn MailProvider>, MailProviderError> {
        self.api.adopt(account, credentials, sink).await?;
        Ok(Arc::new(OutlookProvider {
            folders: FolderCache::new(self.api.clone(), account),
        }))
    }
}

/// One Outlook mailbox, opened for one account. Shares the connector's
/// HTTP client and token cache; owns its folder map.
pub(crate) struct OutlookProvider {
    folders: FolderCache,
}

/// What every operation not written yet answers.
fn unsupported<T>() -> Result<T, MailProviderError> {
    Err(MailProviderError::Rejected {
        detail: "outlook_write_unsupported".into(),
    })
}

#[async_trait]
impl MailProvider for OutlookProvider {
    async fn list(
        &self,
        _scope: ListScope,
        _since: DateTime<Utc>,
        _limit: usize,
    ) -> Result<Listing, MailProviderError> {
        unsupported()
    }

    async fn fetch(&self, _id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
        unsupported()
    }

    async fn locate(
        &self,
        _id: &ProviderMailId,
        _key: Option<&MessageKey>,
    ) -> Result<Located, MailProviderError> {
        unsupported()
    }

    async fn move_to(
        &self,
        _id: &ProviderMailId,
        _from: &Location,
        _to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        unsupported()
    }

    async fn set_tag(
        &self,
        _id: &ProviderMailId,
        _tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError> {
        unsupported()
    }

    async fn set_locked(
        &self,
        _id: &ProviderMailId,
        _locked: bool,
    ) -> Result<(), MailProviderError> {
        unsupported()
    }

    async fn set_read(&self, _id: &ProviderMailId, _read: bool) -> Result<(), MailProviderError> {
        unsupported()
    }

    async fn tagged(&self, _keys: &[TagKey]) -> Result<Tagged, MailProviderError> {
        unsupported()
    }

    async fn locked_ids(&self) -> Result<LockedIds, MailProviderError> {
        unsupported()
    }

    async fn inventory(&self, _limit: usize) -> Result<Inventory, MailProviderError> {
        unsupported()
    }

    /// The user's folders, read anew, sorted without regard to case. The
    /// well-known folders and what is under junk, trash, sent or an
    /// excluded folder are not among them.
    async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError> {
        Ok(self.folders.reload().await?.folders())
    }
}
