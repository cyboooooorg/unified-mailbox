//! The label cache of one opened account, and the names of the tool's own
//! labels.
//!
//! Gmail addresses labels by id and shows names. The cache holds the
//! `labels.list` answer, behind an async lock, and reloads it at most once
//! per lookup that misses.

use domain::AccountId;
use ports::{MailProviderError, Secret};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::error::unreadable;
use crate::http::{Api, RequestSpec};

/// The label that locks a mail.
pub(crate) const LOCK_LABEL: &str = "Mailbot/Verrouillé";

const OWN_PREFIX: &str = "Mailbot/";
const OWN_ROOT: &str = "Mailbot";
const LABELS_PATH: &str = "gmail/v1/users/me/labels";

/// One Gmail label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Label {
    pub id: String,
    pub name: String,
    /// `type == "user"`: created by the user or the tool, not by Gmail.
    pub user: bool,
}

/// `Mailbot` itself or anything under `Mailbot/`, whatever the case: the
/// tool's own labels, never shown as folders.
pub(crate) fn is_own(name: &str) -> bool {
    name.eq_ignore_ascii_case(OWN_ROOT) || starts_with_prefix(name)
}

pub(crate) fn is_lock(name: &str) -> bool {
    name.to_lowercase() == LOCK_LABEL.to_lowercase()
}

/// The tag key of a `Mailbot/<key>` label; `None` for any other label and
/// for the lock.
pub(crate) fn tag_key(name: &str) -> Option<&str> {
    if !starts_with_prefix(name) || is_lock(name) {
        return None;
    }
    Some(&name[OWN_PREFIX.len()..]).filter(|key| !key.is_empty())
}

fn starts_with_prefix(name: &str) -> bool {
    name.get(..OWN_PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(OWN_PREFIX))
}

/// A system label id is all upper case (`INBOX`, `CATEGORY_UPDATES`);
/// user label ids look like `Label_7`.
pub(crate) fn is_system_id(id: &str) -> bool {
    !id.chars().any(|c| c.is_ascii_lowercase())
}

pub(crate) struct LabelCache {
    api: Api,
    account: AccountId,
    refresh: Secret,
    state: Mutex<Option<Vec<Label>>>,
}

impl LabelCache {
    pub(crate) fn new(api: Api, account: AccountId, refresh: Secret) -> Self {
        Self {
            api,
            account,
            refresh,
            state: Mutex::new(None),
        }
    }

    async fn fetch(&self) -> Result<Vec<Label>, MailProviderError> {
        let value = self
            .api
            .send(self.account, &self.refresh, RequestSpec::get(LABELS_PATH))
            .await?;
        let labels = value
            .get("labels")
            .and_then(Value::as_array)
            .ok_or_else(unreadable)?;
        Ok(labels
            .iter()
            .filter_map(|l| {
                Some(Label {
                    id: l.get("id")?.as_str()?.to_owned(),
                    name: l.get("name")?.as_str()?.to_owned(),
                    user: l.get("type").and_then(Value::as_str) == Some("user"),
                })
            })
            .collect())
    }

    /// The cached labels, loaded on first use or when `reload`; `true`
    /// when this call loaded them.
    async fn snapshot(&self, reload: bool) -> Result<(Vec<Label>, bool), MailProviderError> {
        let mut state = self.state.lock().await;
        let fresh = reload || state.is_none();
        if fresh {
            *state = Some(self.fetch().await?);
        }
        Ok((state.clone().unwrap_or_default(), fresh))
    }

    /// The labels, reloaded once when `complete` finds the cache wanting
    /// and it was not just loaded.
    async fn settled(
        &self,
        complete: impl Fn(&[Label]) -> bool,
    ) -> Result<Vec<Label>, MailProviderError> {
        let (labels, fresh) = self.snapshot(false).await?;
        if fresh || complete(&labels) {
            return Ok(labels);
        }
        Ok(self.snapshot(true).await?.0)
    }

    /// The id of the label named `name` (case-insensitive), if any.
    pub(crate) async fn id_of(&self, name: &str) -> Result<Option<String>, MailProviderError> {
        let find = |labels: &[Label]| {
            labels
                .iter()
                .find(|l| l.name.to_lowercase() == name.to_lowercase())
                .map(|l| l.id.clone())
        };
        let labels = self.settled(|labels| find(labels).is_some()).await?;
        Ok(find(&labels))
    }

    /// The name of the label with this id, if any.
    #[allow(dead_code)] // Used by the write methods (Task 7).
    pub(crate) async fn name_of(&self, id: &str) -> Result<Option<String>, MailProviderError> {
        Ok(self
            .labels_of(&[id])
            .await?
            .into_iter()
            .next()
            .map(|l| l.name))
    }

    /// The known labels among `ids`, with a single reload when one is
    /// unknown.
    pub(crate) async fn labels_of(&self, ids: &[&str]) -> Result<Vec<Label>, MailProviderError> {
        let labels = self
            .settled(|labels| ids.iter().all(|id| labels.iter().any(|l| l.id == *id)))
            .await?;
        Ok(labels
            .into_iter()
            .filter(|l| ids.contains(&l.id.as_str()))
            .collect())
    }

    /// The id of the label `name`, created when missing. The creation is
    /// never retried; on failure the list is reloaded in case a concurrent
    /// call created the label.
    #[allow(dead_code)] // Used by the write methods (Task 7).
    pub(crate) async fn ensure(&self, name: &str) -> Result<String, MailProviderError> {
        if let Some(id) = self.id_of(name).await? {
            return Ok(id);
        }
        let request = RequestSpec {
            method: Method::POST,
            path: LABELS_PATH.into(),
            query: Vec::new(),
            body: Some(json!({
                "name": name,
                "labelListVisibility": "labelShow",
                "messageListVisibility": "show",
            })),
            idempotent: false,
        };
        match self.api.send(self.account, &self.refresh, request).await {
            Ok(created) => {
                let id = created
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(unreadable)?
                    .to_owned();
                if let Some(labels) = self.state.lock().await.as_mut() {
                    labels.push(Label {
                        id: id.clone(),
                        name: name.to_owned(),
                        user: true,
                    });
                }
                Ok(id)
            }
            Err(error) => {
                let (labels, _) = self.snapshot(true).await.map_err(|_| error.clone())?;
                labels
                    .iter()
                    .find(|l| l.name.to_lowercase() == name.to_lowercase())
                    .map(|l| l.id.clone())
                    .ok_or(error)
            }
        }
    }

    /// The user labels (`type == "user"`).
    pub(crate) async fn user_labels(&self) -> Result<Vec<Label>, MailProviderError> {
        let (labels, _) = self.snapshot(false).await?;
        Ok(labels.into_iter().filter(|l| l.user).collect())
    }

    /// The `Mailbot/<key>` labels with their keys, in label-name order;
    /// the lock is not among them.
    pub(crate) async fn tag_labels(&self) -> Result<Vec<(Label, String)>, MailProviderError> {
        let mut tags: Vec<(Label, String)> = self
            .user_labels()
            .await?
            .into_iter()
            .filter_map(|l| tag_key(&l.name).map(str::to_owned).map(|key| (l, key)))
            .collect();
        tags.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        Ok(tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_labels_are_the_root_and_its_children() {
        for name in ["Mailbot", "mailbot", "Mailbot/news", "MAILBOT/x"] {
            assert!(is_own(name), "{name}");
        }
        for name in ["Clients/Mailbot", "Mailbots", "Mail", "Mailbõt/x", "é"] {
            assert!(!is_own(name), "{name}");
        }
    }

    #[test]
    fn tag_key_is_what_follows_the_prefix() {
        assert_eq!(tag_key("Mailbot/news"), Some("news"));
        assert_eq!(tag_key("mailbot/news"), Some("news"));
        assert_eq!(tag_key("Mailbot/"), None);
        assert_eq!(tag_key("Mailbot"), None);
        assert_eq!(tag_key("Clients/Mailbot/x"), None);
        assert_eq!(tag_key(LOCK_LABEL), None);
        assert_eq!(tag_key("mailbot/verrouillé"), None);
    }

    #[test]
    fn system_ids_are_upper_case() {
        assert!(is_system_id("INBOX"));
        assert!(is_system_id("CATEGORY_UPDATES"));
        assert!(!is_system_id("Label_7"));
    }
}
