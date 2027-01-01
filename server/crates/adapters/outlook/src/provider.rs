//! `MailConnector` and `MailProvider` for Outlook.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use domain::{
    AccountId, AttachmentId, FolderPath, Inventoried, InventoryComplete, Located, Location,
    MessageKey, Move, ProviderMailId, TagKey,
};
use ports::{
    AttachmentContent, CredentialsSink, FetchedMail, InlineImages, Inventory, ListScope, Listed,
    ListedAttachments, Listing, LockWritten, LockedIds, MailConnector, MailHtml, MailProvider,
    MailProviderError, ProviderCredentials, Tagged,
};
use reqwest::Method;
use serde_json::{Value, json};

use crate::OutlookConnector;
use crate::categories::{LOCK_CATEGORY, category_of, with_lock, with_tag};
use crate::error::{Failure, is_missing_destination, unreadable};
use crate::folders::{FolderCache, Place, path_key};
use crate::http::{Api, Replay, RequestSpec};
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
            listing_limit: LISTING_LIMIT,
        }))
    }
}

/// One Outlook mailbox, opened for one account. Shares the connector's
/// HTTP client and token cache; owns its folder map.
pub(crate) struct OutlookProvider {
    api: Api,
    account: AccountId,
    folders: FolderCache,
    /// [`LISTING_LIMIT`], smaller in tests.
    listing_limit: usize,
}

/// The most ids one `tagged` (all keys together) or `locked_ids` call
/// reads, as Gmail's guard.
const LISTING_LIMIT: usize = 1_000_000;

/// The most attachments of one mail looked at, for its files or its inline
/// images.
const ATTACHMENTS_LIMIT: usize = 1_000;

/// The largest page asked of a message listing.
const PAGE_SIZE: usize = 1_000;

/// What `fetch` reads of a mail: Mailbot's fields and the folder.
const FETCH_SELECT: &str = "subject,from,toRecipients,receivedDateTime,body,\
internetMessageHeaders,isRead,internetMessageId,categories,conversationId,\
parentFolderId";

/// Whether a mail at `from` is already where `to` sends it. Folder paths
/// compare as they are resolved, case ignored.
fn is_there(from: &Location, to: &Move) -> bool {
    match (from, to) {
        (Location::Inbox, Move::Inbox)
        | (Location::Archive, Move::Archive)
        | (Location::Junk, Move::Junk)
        | (Location::Trash, Move::Trash) => true,
        (Location::Folder(at), Move::Folder(to)) => path_key(at.levels()) == path_key(to.levels()),
        _ => false,
    }
}

/// Sets the properties in `body` on a mail.
fn patch_of(id: &ProviderMailId, body: Value) -> RequestSpec {
    let mut request = RequestSpec::get(&["me", "messages", id.as_str()]);
    request.method = Method::PATCH;
    request.body = Some(body);
    request
}

/// The id of a listed message.
fn id_of(message: &Value) -> Result<ProviderMailId, MailProviderError> {
    message["id"]
        .as_str()
        .and_then(|id| ProviderMailId::new(id).ok())
        .ok_or_else(unreadable)
}

/// The `$filter` of the mails carrying `category`, its quotes doubled.
fn category_filter(category: &str) -> String {
    let quoted = category.replace('\'', "''");
    format!("categories/any(c:c eq '{quoted}')")
}

/// The categories of a message. An answer without the whole list is
/// refused: writing from a part of it would erase the user's categories.
fn categories_of(message: &Value) -> Result<Vec<String>, MailProviderError> {
    message["categories"]
        .as_array()
        .and_then(|names| {
            names
                .iter()
                .map(|name| name.as_str().map(str::to_owned))
                .collect()
        })
        .ok_or_else(unreadable)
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
    /// Hands the id of each mail carrying `category` to `on_id`, reading
    /// at most `limit` items. Returns how many were read and whether that
    /// was all of them.
    async fn each_in_category(
        &self,
        category: &str,
        limit: usize,
        mut on_id: impl FnMut(ProviderMailId) + Send,
    ) -> Result<(usize, bool), MailProviderError> {
        let mut request = RequestSpec::get(&["me", "messages"]);
        request.query = vec![
            ("$filter".into(), category_filter(category)),
            ("$select".into(), "id".into()),
            ("$top".into(), PAGE_SIZE.to_string()),
        ];
        let mut read = 0;
        let mut bad = None;
        let complete = self
            .api
            .each_item(self.account, request, limit, |item| {
                read += 1;
                match id_of(item) {
                    Ok(id) => on_id(id),
                    Err(error) => bad = Some(error),
                }
            })
            .await?;
        match bad {
            Some(error) => Err(error),
            None => Ok((read, complete)),
        }
    }

    /// The HTML of `mail`, cut to [`ports::HTML_MAX_BYTES`], and whether it
    /// is whole; `None` without one.
    async fn html(
        &self,
        mail: &ProviderMailId,
    ) -> Result<Option<(String, bool)>, MailProviderError> {
        let mut request = RequestSpec::get(&["me", "messages", mail.as_str()]);
        request.query.push(("$select".into(), "body".into()));
        let mut message = self.api.send(self.account, request).await?;
        Ok(message::take_html(&mut message).map(|mut html| {
            let complete = ports::cut_html(&mut html);
            (html, complete)
        }))
    }

    /// The `Content-ID`s that the HTML of `mail` refers to. None when the
    /// HTML cannot be read: a refused credential or a mail gone fails.
    async fn referred_by_html(
        &self,
        mail: &ProviderMailId,
        cids: &[String],
    ) -> Result<BTreeSet<String>, MailProviderError> {
        match self.html(mail).await {
            Ok(Some((html, _))) => Ok(domain::referred_cids(&html, cids)),
            Err(error @ (MailProviderError::Reconnect { .. } | MailProviderError::NotFound)) => {
                Err(error)
            }
            Ok(None) | Err(_) => Ok(BTreeSet::new()),
        }
    }

    /// Reads into `images` the attachments of `mail` that `html` names,
    /// within the limits. Graph leaves inline ones out of `hasAttachments`:
    /// they are listed whatever it says. Each request is a single attempt
    /// that waits for nothing. Only a refused credential or a mail gone
    /// fails.
    async fn read_images(
        &self,
        mail: &ProviderMailId,
        html: &str,
        images: &mut InlineImages,
    ) -> Result<(), MailProviderError> {
        if !domain::holds_cid(html) {
            return Ok(());
        }
        let path = ["me", "messages", mail.as_str(), "attachments"];
        let mut request = RequestSpec::get(&path);
        request.replay = Replay::Never;
        request.query.push((
            "$select".into(),
            // `contentId` is a file attachment's: without the type Graph
            // answers 400.
            "id,size,microsoft.graph.fileAttachment/contentId".into(),
        ));
        let mut found = Vec::new();
        let listed = self
            .api
            .each_item(self.account, request, ATTACHMENTS_LIMIT, |item| {
                let cid = item["contentId"].as_str().and_then(domain::content_id);
                if let (Some(cid), Some(id)) = (cid, item["id"].as_str()) {
                    // About 200 bytes above the content (seen on the real
                    // service): an image just under the limit is left out.
                    let size = item["size"].as_u64().unwrap_or(0);
                    let size = usize::try_from(size).unwrap_or(usize::MAX);
                    found.push((id.to_owned(), cid, size));
                }
            })
            .await;
        // On any other failure the mail is shown without what could not be
        // listed.
        match listed {
            Err(error @ (MailProviderError::Reconnect { .. } | MailProviderError::NotFound)) => {
                return Err(error);
            }
            Err(MailProviderError::Unavailable { .. }) => images.stop_requests(),
            Ok(_) | Err(_) => {}
        }
        let cids: Vec<String> = found.iter().map(|(_, cid, _)| cid.clone()).collect();
        let referred = domain::referred_cids(html, &cids);
        for (id, cid, size) in found {
            if !referred.contains(&cid) {
                continue;
            }
            if !images.may_request(&cid, size) {
                continue;
            }
            let mut segments = path.to_vec();
            segments.push(&id);
            let mut request = RequestSpec::get(&segments);
            request.replay = Replay::Never;
            match self.api.send(self.account, request).await {
                Ok(attachment) => {
                    if let Some(bytes) = message::content_of(&attachment) {
                        images.add(&cid, AttachmentId::new(id.as_str()).ok(), bytes);
                    }
                }
                Err(error @ MailProviderError::Reconnect { .. }) => return Err(error),
                Err(MailProviderError::Unavailable { .. }) => images.stop_requests(),
                Err(_) => {}
            }
        }
        Ok(())
    }

    fn log_listing_cut(&self) {
        tracing::warn!(
            account = self.account.get(),
            limit = self.listing_limit,
            "outlook_category_listing_cut"
        );
    }

    /// Reads the categories of a mail and writes what `change` makes of
    /// them, when it differs. The `PATCH` replaces the whole list, so it is
    /// never sent again as it is: a retry reads the list first.
    async fn recategorize(
        &self,
        id: &ProviderMailId,
        change: impl Fn(&[String]) -> Vec<String> + Send + Sync,
    ) -> Result<(), MailProviderError> {
        let mut read = RequestSpec::get(&["me", "messages", id.as_str()]);
        read.query.push(("$select".into(), "categories".into()));
        let (read, change) = (&read, &change);
        self.api
            .retrying(|| async move {
                let message = self.api.attempt(self.account, read).await?;
                let held = categories_of(&message).map_err(Failure::Final)?;
                let wanted = change(&held);
                if wanted != held {
                    let write = patch_of(id, json!({ "categories": wanted }));
                    self.api.attempt(self.account, &write).await?;
                }
                Ok(())
            })
            .await
    }

    /// Sends a mail to the folder `destination`, a well-known name or an id.
    async fn post_move(
        &self,
        id: &ProviderMailId,
        destination: &str,
    ) -> Result<ProviderMailId, MailProviderError> {
        let request = RequestSpec::post(
            &["me", "messages", id.as_str(), "move"],
            json!({ "destinationId": destination }),
        );
        id_of(&self.api.send(self.account, request).await?)
    }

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
            let id = id_of(item)?;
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
        scope: ListScope,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Listing, MailProviderError> {
        let folder = match scope {
            ListScope::Inbox => "inbox",
            ListScope::Junk => "junkemail",
            ListScope::Sent => "sentitems",
        };
        let since = since.to_rfc3339_opts(SecondsFormat::Secs, true);
        let mut request = RequestSpec::get(&["me", "mailFolders", folder, "messages"]);
        request.query = vec![
            ("$filter".into(), format!("receivedDateTime ge {since}")),
            ("$orderby".into(), "receivedDateTime desc".into()),
            ("$select".into(), "id,isRead,internetMessageId".into()),
            ("$top".into(), limit.min(PAGE_SIZE).to_string()),
        ];
        // Graph pages by offset: the same mail may be listed twice.
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        let mut bad = None;
        let complete = self
            .api
            .each_item(self.account, request, limit, |item| match id_of(item) {
                Ok(id) => {
                    if seen.insert(id.clone()) {
                        items.push(Listed {
                            id,
                            key: message::message_key(item),
                            is_read: item["isRead"].as_bool(),
                        });
                    }
                }
                Err(error) => bad = Some(error),
            })
            .await?;
        match bad {
            Some(error) => Err(error),
            None => Ok(Listing { items, complete }),
        }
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

    async fn fetch_html(&self, id: &ProviderMailId) -> Result<Option<MailHtml>, MailProviderError> {
        let Some((html, complete)) = self.html(id).await? else {
            return Ok(None);
        };
        // An image never costs the mail: past the time given, the mail keeps
        // the images already read.
        let mut images = InlineImages::new();
        let timeout = self.api.config().images_timeout;
        let read = self.read_images(id, &html, &mut images);
        if let Ok(read) = tokio::time::timeout(timeout, read).await {
            read?;
        }
        Ok(Some(MailHtml {
            html,
            images: images.into_vec(),
            complete,
        }))
    }

    /// The body is read only when a file has a `Content-ID`. `isInline` is
    /// not trusted.
    async fn attachments(
        &self,
        id: &ProviderMailId,
    ) -> Result<ListedAttachments, MailProviderError> {
        let mut request = RequestSpec::get(&["me", "messages", id.as_str(), "attachments"]);
        request.query.push((
            "$select".into(),
            // `contentId` is a file attachment's: without the type Graph
            // answers 400.
            "id,name,size,contentType,isInline,microsoft.graph.fileAttachment/contentId".into(),
        ));
        let mut entries = Vec::new();
        let complete = self
            .api
            .each_item(self.account, request, ATTACHMENTS_LIMIT, |item| {
                let cid = item["contentId"].as_str().and_then(domain::content_id);
                entries.push((message::listed(item), cid));
            })
            .await?;
        let cids: Vec<String> = entries.iter().filter_map(|(_, cid)| cid.clone()).collect();
        let referred = if cids.is_empty() {
            BTreeSet::new()
        } else {
            self.referred_by_html(id, &cids).await?
        };
        let files = entries.into_iter().map(|(file, cid)| {
            let mut file = file?;
            file.in_html = cid.is_some_and(|cid| referred.contains(&cid));
            Ok(file)
        });
        Ok(ListedAttachments {
            files: files.collect::<Result<_, MailProviderError>>()?,
            complete,
        })
    }

    /// The raw bytes of `/$value`: those of a file, the MIME of an item.
    async fn attachment(
        &self,
        id: &ProviderMailId,
        attachment: &AttachmentId,
        max: usize,
    ) -> Result<AttachmentContent, MailProviderError> {
        let request = RequestSpec::get(&[
            "me",
            "messages",
            id.as_str(),
            "attachments",
            attachment.as_str(),
            "$value",
        ]);
        match self.api.download(self.account, request, max).await {
            Ok(Some(bytes)) => Ok(AttachmentContent::Bytes(bytes)),
            Ok(None) => Ok(AttachmentContent::TooLarge),
            Err(MailProviderError::NotFound) => {
                // The same answer for the file and for the mail.
                let mut request = RequestSpec::get(&["me", "messages", id.as_str()]);
                request.query.push(("$select".into(), "id".into()));
                self.api.send(self.account, request).await?;
                Ok(AttachmentContent::Gone)
            }
            Err(error) => Err(error),
        }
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

    /// The mail is not read first: `from` says where it is. Trash is a move
    /// to the deleted items, never a deletion.
    async fn move_to(
        &self,
        id: &ProviderMailId,
        from: &Location,
        to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        if is_there(from, to) {
            return Ok(id.clone());
        }
        let path = match to {
            Move::Inbox => return self.post_move(id, "inbox").await,
            Move::Archive => return self.post_move(id, "archive").await,
            Move::Junk => return self.post_move(id, "junkemail").await,
            Move::Trash => return self.post_move(id, "deleteditems").await,
            Move::Folder(path) => path,
        };
        let destination = self.folders.ensure(path).await?;
        match self.post_move(id, &destination).await {
            // The id the map held is no folder's any more.
            Err(error) if is_missing_destination(&error) => {
                self.folders.reload().await?;
                let destination = self.folders.ensure(path).await?;
                self.post_move(id, &destination).await
            }
            moved => moved,
        }
    }

    async fn set_tag(
        &self,
        id: &ProviderMailId,
        tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError> {
        self.recategorize(id, |held| with_tag(held, tag)).await
    }

    async fn set_locked(
        &self,
        id: &ProviderMailId,
        locked: bool,
    ) -> Result<LockWritten, MailProviderError> {
        self.recategorize(id, |held| with_lock(held, locked))
            .await?;
        Ok(LockWritten::Yes)
    }

    async fn set_read(&self, id: &ProviderMailId, read: bool) -> Result<(), MailProviderError> {
        // Replayable: the same value is written again.
        let request = patch_of(id, json!({ "isRead": read }));
        self.api.send(self.account, request).await?;
        Ok(())
    }

    /// One listing per key, on its category. The guard covers all the
    /// keys together: once cut, the remaining keys are not listed.
    async fn tagged(&self, keys: &[TagKey]) -> Result<Tagged, MailProviderError> {
        let mut tagged = Vec::new();
        let mut complete = true;
        let mut left = self.listing_limit;
        for key in keys {
            let mut ids = HashSet::new();
            let (read, all) = self
                .each_in_category(&category_of(key), left, |id| {
                    ids.insert(id);
                })
                .await?;
            left -= read;
            tagged.push((key.as_str().to_owned(), ids));
            if !all {
                complete = false;
                break;
            }
        }
        if !complete {
            self.log_listing_cut();
        }
        Ok(Tagged {
            keys: tagged,
            complete,
        })
    }

    async fn locked_ids(&self) -> Result<LockedIds, MailProviderError> {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        let (_, complete) = self
            .each_in_category(LOCK_CATEGORY, self.listing_limit, |id| {
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            })
            .await?;
        if !complete {
            self.log_listing_cut();
        }
        Ok(LockedIds { ids, complete })
    }

    /// Every mail of the mailbox, drafts and excluded folders aside, with
    /// a folder map read for this listing and once more when a mail is in
    /// a folder it lacks. A mail in a folder still unknown is listed
    /// without a location, and the other locations stay reliable. `limit`
    /// counts the items read, dropped ones
    /// included.
    async fn inventory(&self, limit: usize) -> Result<Inventory, MailProviderError> {
        let map = self.folders.reload().await?;
        let mut request = RequestSpec::get(&["me", "messages"]);
        // No `$filter` nor `$orderby`: Graph may refuse them as too costly
        // on a large mailbox.
        request.query = vec![
            (
                "$select".into(),
                "id,isRead,internetMessageId,parentFolderId,isDraft".into(),
            ),
            ("$top".into(), PAGE_SIZE.to_string()),
        ];
        let mut seen = HashSet::new();
        let mut mails = Vec::new();
        // The folder of each mail the map could not place.
        let mut unplaced: Vec<(ProviderMailId, String)> = Vec::new();
        let mut bad = None;
        let present = self
            .api
            .each_item(self.account, request, limit, |item| {
                if item["isDraft"].as_bool() == Some(true) {
                    return;
                }
                let (id, folder) = match (id_of(item), folder_of(item)) {
                    (Ok(id), Ok(folder)) => (id, folder),
                    (Err(error), _) | (_, Err(error)) => {
                        bad = Some(error);
                        return;
                    }
                };
                if !seen.insert(id.clone()) {
                    return;
                }
                let location = match map.place(folder) {
                    Some(Place::At(location)) => Some(location.clone()),
                    Some(Place::Excluded) => return,
                    None => {
                        unplaced.push((id.clone(), folder.to_owned()));
                        None
                    }
                };
                mails.push(Inventoried {
                    provider_id: id,
                    key: message::message_key(item),
                    location,
                    is_read: item["isRead"].as_bool(),
                });
            })
            .await?;
        if let Some(error) = bad {
            return Err(error);
        }

        let mut unknown = 0u64;
        if !unplaced.is_empty() {
            let map = self.folders.reload().await?;
            let mut found = HashMap::new();
            for (id, folder) in unplaced {
                match map.place(&folder) {
                    Some(place) => {
                        found.insert(id, place.clone());
                    }
                    // `location: None` says so for this mail alone.
                    None => unknown += 1,
                }
            }
            mails.retain_mut(|mail| match found.get(&mail.provider_id) {
                Some(Place::At(location)) => {
                    mail.location = Some(location.clone());
                    true
                }
                Some(Place::Excluded) => false,
                None => true,
            });
        }
        if unknown > 0 {
            tracing::warn!(
                account = self.account.get(),
                mails = unknown,
                "outlook_inventory_folder_unknown"
            );
        }
        Ok(Inventory {
            mails,
            complete: InventoryComplete {
                present,
                locations: present,
                read: present,
            },
        })
    }

    /// The user's folders, read anew, sorted without regard to case. The
    /// well-known folders and what is under junk, trash, sent or an
    /// excluded folder are not among them.
    async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError> {
        Ok(self.folders.reload().await?.folders())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Mutex;

    use application::testing::{FixedClock, RecordingSink};
    use ports::Secret;
    use tracing::subscriber::DefaultGuard;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::StoredCredentials;
    use crate::http::tests::{config, now};

    const MESSAGES_PATH: &str = "/v1.0/me/messages";

    #[derive(Clone, Default)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
        type Writer = LogBuffer;

        fn make_writer(&'a self) -> LogBuffer {
            self.clone()
        }
    }

    impl LogBuffer {
        /// Captures this thread's warnings. Every test that reaches the
        /// cut warning captures it, so that none registers its callsite
        /// without a subscriber.
        fn capture(&self) -> DefaultGuard {
            let subscriber = tracing_subscriber::fmt()
                .with_writer(self.clone())
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .finish();
            tracing::subscriber::set_default(subscriber)
        }

        /// One cut warning, without any of the mail ids.
        fn assert_one_cut_warning(&self) {
            let logs = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
            assert_eq!(
                logs.matches("outlook_category_listing_cut").count(),
                1,
                "{logs}"
            );
            assert!(!logs.contains("mail-"), "no mail id in the log: {logs}");
        }
    }

    /// A provider whose listing guard is 3 ids.
    async fn guarded(server: &MockServer) -> OutlookProvider {
        Mock::given(method("POST"))
            .and(path("/v1.0/token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token": "at-test", "expires_in": 3600})),
            )
            .mount(server)
            .await;
        let api = Api::new(config(server), Arc::new(FixedClock::new(now()))).unwrap();
        let account = AccountId::new(1);
        let credentials = StoredCredentials {
            refresh_token: Secret::new("rt-test-not-real".into()),
            scope: "Mail.ReadWrite".into(),
        }
        .to_provider();
        api.adopt(account, credentials, Arc::new(RecordingSink::new()))
            .await
            .unwrap();
        OutlookProvider {
            folders: FolderCache::new(api.clone(), account),
            api,
            account,
            listing_limit: 3,
        }
    }

    async fn mount_category(server: &MockServer, category: &str, ids: &[&str]) {
        let items: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
        Mock::given(method("GET"))
            .and(path(MESSAGES_PATH))
            .and(query_param(
                "$filter",
                format!("categories/any(c:c eq '{category}')"),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": items })))
            .mount(server)
            .await;
    }

    fn set(ids: &[&str]) -> HashSet<ProviderMailId> {
        ids.iter()
            .map(|id| ProviderMailId::new(*id).unwrap())
            .collect()
    }

    fn keys(names: &[&str]) -> Vec<TagKey> {
        names
            .iter()
            .map(|name| TagKey::derive(name, &|_| false))
            .collect()
    }

    #[test]
    fn tagged_doubles_quotes() {
        assert_eq!(
            category_filter("Mailbot: o'brien's"),
            "categories/any(c:c eq 'Mailbot: o''brien''s')"
        );
    }

    #[tokio::test]
    async fn tagged_stops_at_the_listing_guard() {
        let logs = LogBuffer::default();
        let _guard = logs.capture();
        let server = MockServer::start().await;
        mount_category(&server, "Mailbot: one", &["mail-a", "mail-b"]).await;
        mount_category(&server, "Mailbot: two", &["mail-a", "mail-c"]).await;
        mount_category(&server, "Mailbot: three", &["mail-d"]).await;
        let provider = guarded(&server).await;

        let tagged = provider
            .tagged(&keys(&["one", "two", "three"]))
            .await
            .unwrap();

        assert_eq!(
            tagged.keys,
            [
                ("one".to_owned(), set(&["mail-a", "mail-b"])),
                ("two".to_owned(), set(&["mail-a"])),
            ]
        );
        assert!(!tagged.complete);
        let listed = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == MESSAGES_PATH)
            .count();
        assert_eq!(listed, 2);
        logs.assert_one_cut_warning();
    }

    #[tokio::test]
    async fn an_unknown_folder_is_logged_once_without_ids() {
        let logs = LogBuffer::default();
        let _guard = logs.capture();
        let server = MockServer::start().await;
        let provider = guarded(&server).await;
        let empty = json!({"value": []});
        Mock::given(path("/v1.0/me/mailFolders/msgfolderroot/childFolders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(empty))
            .mount(&server)
            .await;
        let items: Vec<Value> = ["mail-a", "mail-b"]
            .iter()
            .map(|id| json!({"id": id, "parentFolderId": "folder-x"}))
            .collect();
        Mock::given(path(MESSAGES_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": items })))
            .mount(&server)
            .await;

        provider.inventory(10).await.unwrap();

        let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        assert_eq!(logs.matches("outlook_inventory_folder_unknown").count(), 1);
        assert!(logs.contains("mails=2"), "{logs}");
        for id in ["mail-", "folder-x"] {
            assert!(!logs.contains(id), "no id in the log: {logs}");
        }
    }

    #[tokio::test]
    async fn locked_ids_stops_at_the_listing_guard() {
        let logs = LogBuffer::default();
        let _guard = logs.capture();
        let server = MockServer::start().await;
        let ids = ["mail-a", "mail-b", "mail-c", "mail-d"];
        mount_category(&server, LOCK_CATEGORY, &ids).await;
        let provider = guarded(&server).await;

        let locked = provider.locked_ids().await.unwrap();

        assert_eq!(locked.ids.len(), 3);
        assert!(!locked.complete);
        logs.assert_one_cut_warning();
    }
}
