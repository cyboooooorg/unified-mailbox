//! `MailConnector` and `MailProvider` for Outlook.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{AccountId, FolderPath, Located, Location, MessageKey, Move, ProviderMailId, TagKey};
use ports::{
    CredentialsSink, FetchedMail, Inventory, ListScope, Listing, LockedIds, MailConnector,
    MailProvider, MailProviderError, ProviderCredentials, Tagged,
};

use serde_json::Value;

use crate::OutlookConnector;
use crate::error::unreadable;
use crate::folders::{FolderCache, Place};
use crate::http::{Api, RequestSpec};
use crate::message;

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
            api: self.api.clone(),
            account,
        }))
    }
}

/// One Outlook mailbox, opened for one account. Shares the connector's
/// HTTP client and token cache; owns its folder map.
pub(crate) struct OutlookProvider {
    api: Api,
    account: AccountId,
    folders: FolderCache,
}

/// What `fetch` reads of a mail: Mailbot's fields and the folder.
const FETCH_SELECT: &str = "subject,from,toRecipients,receivedDateTime,body,\
internetMessageHeaders,isRead,internetMessageId,categories,conversationId,\
parentFolderId";

/// What every operation not written yet answers.
fn unsupported<T>() -> Result<T, MailProviderError> {
    Err(MailProviderError::Rejected {
        detail: "outlook_write_unsupported".into(),
    })
}

/// The folder id of a message.
fn folder_of(message: &Value) -> Result<&str, MailProviderError> {
    message["parentFolderId"].as_str().ok_or_else(unreadable)
}

fn folder_unknown() -> MailProviderError {
    MailProviderError::Rejected {
        detail: "outlook_folder_unknown".into(),
    }
}

impl OutlookProvider {
    /// The location of a mail in `folder`; `NotFound` when the folder is
    /// excluded.
    async fn location_of(&self, folder: &str) -> Result<Location, MailProviderError> {
        match self.folders.place(folder).await? {
            Some(Place::At(location)) => Ok(location),
            Some(Place::Excluded) => Err(MailProviderError::NotFound),
            None => Err(folder_unknown()),
        }
    }

    /// The mail carrying `key`, drafts and excluded folders aside. A mail
    /// sent to oneself exists twice, so a copy outside Sent is preferred.
    /// One candidate in an unknown folder rejects the lookup: it cannot be
    /// told which copy it is. `NotFound` means no candidate, never a
    /// lookup Graph would not run.
    async fn locate_by_key(&self, key: &MessageKey) -> Result<Located, MailProviderError> {
        let mut request = RequestSpec::get(&["me", "messages"]);
        let quoted = key.as_str().replace('\'', "''");
        request.query = vec![
            ("$filter".into(), format!("internetMessageId eq '{quoted}'")),
            ("$select".into(), "id,parentFolderId,isDraft".into()),
        ];
        let mut items = Vec::new();
        self.api
            .each_item(self.account, request, usize::MAX, |item| {
                items.push(item.clone());
            })
            .await
            .map_err(|error| match error {
                MailProviderError::Rejected { detail }
                    if detail.starts_with("outlook_http_400") =>
                {
                    MailProviderError::Failed {
                        detail: "outlook_key_filter_refused".into(),
                    }
                }
                MailProviderError::NotFound => unreadable(),
                error => error,
            })?;

        // Graph pages by offset: the same mail may be listed twice.
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for item in &items {
            if item["isDraft"].as_bool() == Some(true) {
                continue;
            }
            let id = item["id"]
                .as_str()
                .and_then(|id| ProviderMailId::new(id).ok())
                .ok_or_else(unreadable)?;
            if !seen.insert(id.clone()) {
                continue;
            }
            match self.folders.place(folder_of(item)?).await? {
                Some(Place::At(location)) => candidates.push(Located { id, location }),
                Some(Place::Excluded) => {}
                None => return Err(folder_unknown()),
            }
        }
        if candidates.iter().any(|c| c.location != Location::Sent) {
            candidates.retain(|c| c.location != Location::Sent);
        }
        match candidates.len() {
            0 => Err(MailProviderError::NotFound),
            1 => Ok(candidates.remove(0)),
            _ => Err(MailProviderError::Failed {
                detail: "outlook_key_ambiguous".into(),
            }),
        }
    }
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

    /// A mail in an excluded folder (a draft, for one) is `NotFound`.
    async fn fetch(&self, id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
        let mut request = RequestSpec::get(&["me", "messages", id.as_str()]);
        request.query.push(("$select".into(), FETCH_SELECT.into()));
        request.text_body = true;
        let message = self.api.send(self.account, request).await?;
        let location = self.location_of(folder_of(&message)?).await?;
        Ok(message::parse(
            self.account,
            id,
            &message,
            location,
            self.api.now(),
        ))
    }

    /// By id; by `key` when Graph no longer knows the id.
    async fn locate(
        &self,
        id: &ProviderMailId,
        key: Option<&MessageKey>,
    ) -> Result<Located, MailProviderError> {
        let mut request = RequestSpec::get(&["me", "messages", id.as_str()]);
        request
            .query
            .push(("$select".into(), "id,parentFolderId".into()));
        match (self.api.send(self.account, request).await, key) {
            (Ok(message), _) => Ok(Located {
                location: self.location_of(folder_of(&message)?).await?,
                id: id.clone(),
            }),
            (Err(MailProviderError::NotFound), Some(key)) => self.locate_by_key(key).await,
            (Err(error), _) => Err(error),
        }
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
