//! `MailConnector` and the read side of `MailProvider` for Gmail.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{AccountId, FolderPath, Location, Move, ProviderMailId, TagKey};
use ports::{
    FetchedMail, ListScope, Listed, Listing, MailConnector, MailProvider, MailProviderError,
    ProviderCredentials, Secret,
};
use serde_json::Value;

use crate::http::{Api, RequestSpec};
use crate::labels::{LOCK_LABEL, LabelCache, is_own, is_system_id};
use crate::{GmailConnector, StoredCredentials, message};

/// Gmail's page size limit for `messages.list`.
const PAGE_SIZE: usize = 500;
/// How many ids `tagged` and `locked_ids` read per label.
const LABEL_LIMIT: usize = 100_000;
const MESSAGES_PATH: &str = "gmail/v1/users/me/messages";

fn not_implemented() -> MailProviderError {
    MailProviderError::Failed {
        detail: "gmail_not_implemented".into(),
    }
}

#[async_trait]
impl MailConnector for GmailConnector {
    /// Reads the credentials; no network call.
    async fn open(
        &self,
        account: AccountId,
        credentials: ProviderCredentials,
    ) -> Result<Arc<dyn MailProvider>, MailProviderError> {
        let stored = StoredCredentials::from_provider(&credentials)?;
        Ok(Arc::new(GmailProvider::new(
            self.api.clone(),
            account,
            stored.refresh_token,
        )))
    }
}

/// One Gmail mailbox, opened for one account. Shares the connector's HTTP
/// client and token cache; owns its label cache.
pub(crate) struct GmailProvider {
    pub(crate) api: Api,
    pub(crate) account: AccountId,
    pub(crate) refresh: Secret,
    pub(crate) labels: LabelCache,
}

/// What a `messages.list` call filters on.
#[derive(Default)]
struct ListQuery {
    q: Option<String>,
    label_id: Option<String>,
    include_spam_trash: bool,
}

impl GmailProvider {
    fn new(api: Api, account: AccountId, refresh: Secret) -> Self {
        let labels = LabelCache::new(api.clone(), account, refresh.clone());
        Self {
            api,
            account,
            refresh,
            labels,
        }
    }

    pub(crate) async fn send(&self, request: RequestSpec) -> Result<Value, MailProviderError> {
        self.api.send(self.account, &self.refresh, request).await
    }

    /// The ids matching `query`, newest first, at most `limit`, and
    /// whether that is all of them.
    async fn list_ids(
        &self,
        query: &ListQuery,
        limit: usize,
    ) -> Result<(Vec<String>, bool), MailProviderError> {
        let mut ids: Vec<String> = Vec::new();
        if limit == 0 {
            return Ok((ids, false));
        }
        let mut token: Option<String> = None;
        loop {
            let remaining = limit - ids.len();
            let mut request = RequestSpec::get(MESSAGES_PATH);
            request
                .query
                .push(("maxResults".into(), remaining.min(PAGE_SIZE).to_string()));
            if let Some(q) = &query.q {
                request.query.push(("q".into(), q.clone()));
            }
            if let Some(label) = &query.label_id {
                request.query.push(("labelIds".into(), label.clone()));
            }
            if query.include_spam_trash {
                request
                    .query
                    .push(("includeSpamTrash".into(), "true".into()));
            }
            if let Some(token) = token.take() {
                request.query.push(("pageToken".into(), token));
            }
            let page = self.send(request).await?;
            let found = page
                .get("messages")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            ids.extend(
                found
                    .iter()
                    .filter_map(|m| m.get("id")?.as_str().map(str::to_owned)),
            );
            token = page
                .get("nextPageToken")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            if ids.len() > limit {
                ids.truncate(limit);
                return Ok((ids, false));
            }
            if token.is_none() {
                return Ok((ids, true));
            }
            if ids.len() == limit {
                return Ok((ids, false));
            }
        }
    }

    /// A listing of `query`, with the read state from a second listing
    /// of the unread ones.
    async fn listing(&self, query: ListQuery, limit: usize) -> Result<Listing, MailProviderError> {
        let (ids, complete) = self.list_ids(&query, limit).await?;
        let unread_query = ListQuery {
            q: Some(match &query.q {
                Some(q) => format!("{q} is:unread"),
                None => "is:unread".to_owned(),
            }),
            label_id: None,
            include_spam_trash: query.include_spam_trash,
        };
        let (unread, _) = self.list_ids(&unread_query, limit).await?;
        let unread: HashSet<&str> = unread.iter().map(String::as_str).collect();
        let items = ids
            .iter()
            .filter_map(|id| {
                Some(Listed {
                    id: ProviderMailId::new(id.as_str()).ok()?,
                    key: None,
                    is_read: !unread.contains(id.as_str()),
                })
            })
            .collect();
        Ok(Listing { items, complete })
    }

    async fn ids_of_label(&self, label_id: &str) -> Result<Vec<String>, MailProviderError> {
        let query = ListQuery {
            q: None,
            label_id: Some(label_id.to_owned()),
            include_spam_trash: true,
        };
        Ok(self.list_ids(&query, LABEL_LIMIT).await?.0)
    }
}

#[async_trait]
impl MailProvider for GmailProvider {
    async fn list(
        &self,
        scope: ListScope,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Listing, MailProviderError> {
        let scope_query = match scope {
            ListScope::Inbox => "in:inbox",
            ListScope::Junk => "in:spam",
            ListScope::Sent => "in:sent",
        };
        let query = ListQuery {
            q: Some(format!("{scope_query} after:{}", since.timestamp())),
            label_id: None,
            include_spam_trash: scope == ListScope::Junk,
        };
        self.listing(query, limit).await
    }

    async fn fetch(&self, id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
        // The id goes into the URL path: Gmail's are hexadecimal.
        let id_text = id.as_str();
        if !id_text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(MailProviderError::NotFound);
        }
        let mut request = RequestSpec::get(format!("{MESSAGES_PATH}/{id_text}"));
        request.query.push(("format".into(), "full".into()));
        let value = self.send(request).await?;
        let label_ids: Vec<&str> = value
            .get("labelIds")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let user_ids: Vec<&str> = label_ids
            .iter()
            .copied()
            .filter(|l| !is_system_id(l))
            .collect();
        let labels = self.labels.labels_of(&user_ids).await?;
        message::parse(self.account, id, &value, &labels)
    }

    async fn move_to(
        &self,
        _id: &ProviderMailId,
        _from: &Location,
        _to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        Err(not_implemented())
    }

    async fn set_tag(
        &self,
        _id: &ProviderMailId,
        _tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError> {
        Err(not_implemented())
    }

    async fn set_locked(
        &self,
        _id: &ProviderMailId,
        _locked: bool,
    ) -> Result<(), MailProviderError> {
        Err(not_implemented())
    }

    async fn set_read(&self, _id: &ProviderMailId, _read: bool) -> Result<(), MailProviderError> {
        Err(not_implemented())
    }

    async fn tagged(
        &self,
        _keys: &[TagKey],
    ) -> Result<Vec<(ProviderMailId, String)>, MailProviderError> {
        let mut seen = HashSet::new();
        let mut tagged = Vec::new();
        for (label, key) in self.labels.tag_labels().await? {
            for id in self.ids_of_label(&label.id).await? {
                if let Ok(mail_id) = ProviderMailId::new(id.as_str())
                    && seen.insert(id)
                {
                    tagged.push((mail_id, key.clone()));
                }
            }
        }
        Ok(tagged)
    }

    async fn locked_ids(&self) -> Result<Vec<ProviderMailId>, MailProviderError> {
        let Some(lock) = self.labels.id_of(LOCK_LABEL).await? else {
            return Ok(Vec::new());
        };
        Ok(self
            .ids_of_label(&lock)
            .await?
            .into_iter()
            .filter_map(|id| ProviderMailId::new(id).ok())
            .collect())
    }

    async fn present(&self, limit: usize) -> Result<Listing, MailProviderError> {
        let query = ListQuery {
            q: None,
            label_id: None,
            include_spam_trash: true,
        };
        self.listing(query, limit).await
    }

    async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError> {
        let mut names: Vec<String> = self
            .labels
            .user_labels()
            .await?
            .into_iter()
            .map(|l| l.name)
            .filter(|name| !is_own(name))
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        Ok(names
            .iter()
            .filter_map(|name| FolderPath::parse(name).ok())
            .collect())
    }
}
