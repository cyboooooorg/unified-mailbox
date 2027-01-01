//! `MailConnector` and the read side of `MailProvider` for Gmail.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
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

use crate::credentials::Grant;
use crate::error::unreadable;
use crate::http::{Api, RequestSpec};
use crate::labels::{LOCK_LABEL, Label, LabelCache, is_own, is_system_id};
use crate::message::Content;
use crate::{GmailConnector, message};

/// The most HTML parts of one mail asked for apart; past it the mail is
/// cut.
const HTML_REQUESTS_MAX: usize = 50;
/// Gmail's page size limit for `messages.list`.
const PAGE_SIZE: usize = 500;
/// How many ids `tagged` (all its labels together) and `locked_ids`
/// read per listing; past it the listing is cut and a warning logged.
/// At 5 quota units per page of 500, a listing costs about 10,000 units
/// at the guard. `tagged` holds each id once, in a set per tag label:
/// about 110 MB at peak at the guard (measured by
/// `tests/listing_memory.rs`).
const LISTING_LIMIT: usize = 1_000_000;
/// Gmail's `batchModify` limit of ids per call.
const BATCH_LIMIT: usize = 1_000;
/// The search every inventory listing carries: drafts and chats are not
/// mail, and the history pass would read them as archived mail.
const INVENTORY_QUERY: &str = "-in:drafts -in:chats";
const MESSAGES_PATH: &str = "gmail/v1/users/me/messages";
/// What Gmail puts around the base64 of a part it gives apart, and more.
const PART_ENVELOPE_BYTES: usize = 64 * 1024;

/// The base64url `data` of an `attachments.get` answer.
fn data_of(mut answer: Value) -> Result<String, MailProviderError> {
    match answer.get_mut("data").map(Value::take) {
        Some(Value::String(data)) => Ok(data),
        _ => Err(unreadable()),
    }
}

/// The content of a file from its base64url `data`.
fn decoded(data: &str, max: usize) -> Result<AttachmentContent, MailProviderError> {
    let bytes = message::bytes_of(data).ok_or_else(unreadable)?;
    Ok(if bytes.len() > max {
        AttachmentContent::TooLarge
    } else {
        AttachmentContent::Bytes(bytes)
    })
}

/// The ids go into URL paths: Gmail's are hexadecimal, anything else is
/// no mail of this mailbox.
fn path_id(id: &ProviderMailId) -> Result<&str, MailProviderError> {
    let text = id.as_str();
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Ok(text)
    } else {
        Err(MailProviderError::NotFound)
    }
}

#[async_trait]
impl MailConnector for GmailConnector {
    /// Reads the credentials; no network call. A Google refresh
    /// token does not change when it is used: the sink is ignored.
    async fn open(
        &self,
        account: AccountId,
        credentials: ProviderCredentials,
        _sink: Arc<dyn CredentialsSink>,
    ) -> Result<Arc<dyn MailProvider>, MailProviderError> {
        let grant = Grant::read(credentials)?;
        Ok(Arc::new(GmailProvider::new(
            self.api.clone(),
            account,
            grant,
        )))
    }
}

/// One Gmail mailbox, opened for one account. Shares the connector's HTTP
/// client and token cache; owns its label cache.
pub(crate) struct GmailProvider {
    pub(crate) api: Api,
    pub(crate) account: AccountId,
    pub(crate) grant: Grant,
    pub(crate) labels: LabelCache,
}

/// What a `messages.list` call filters on.
#[derive(Default)]
struct ListQuery {
    q: Option<String>,
    label_id: Option<String>,
    include_spam_trash: bool,
}

/// Records that `id` was listed, under `label` when there is one.
fn note(
    seen: &mut Vec<String>,
    labels_of: &mut HashMap<String, Vec<String>>,
    id: String,
    label: Option<&String>,
) {
    let labels = labels_of.entry(id.clone()).or_insert_with(|| {
        seen.push(id);
        Vec::new()
    });
    labels.extend(label.cloned());
}

impl GmailProvider {
    fn new(api: Api, account: AccountId, grant: Grant) -> Self {
        let labels = LabelCache::new(api.clone(), account, grant.clone());
        Self {
            api,
            account,
            grant,
            labels,
        }
    }

    pub(crate) async fn send(&self, request: RequestSpec) -> Result<Value, MailProviderError> {
        self.api.send(self.account, &self.grant, request).await
    }

    /// The mail as `messages.get?format=full` gives it.
    async fn full_message(&self, message: &str) -> Result<Value, MailProviderError> {
        let mut request = RequestSpec::get(format!("{MESSAGES_PATH}/{message}"));
        request.query.push(("format".into(), "full".into()));
        self.send(request).await
    }

    /// The text of each HTML part that makes the body of the mail of
    /// `parts`, those Gmail gives apart included, and whether all of them
    /// were read.
    async fn html_texts(
        &self,
        message: &str,
        parts: &[&Value],
    ) -> Result<(Vec<String>, bool), MailProviderError> {
        let mut texts = Vec::new();
        let (mut requests, mut all_read) = (0, true);
        for part in message::html_parts(parts) {
            // Gmail gives a large HTML part apart, with no `data`: seen on
            // the real service at 1.5 MB.
            let text = match message::content_of(part) {
                Some(Content::Here(data)) => message::text_of(part, data),
                Some(Content::Apart(attachment)) if requests < HTML_REQUESTS_MAX => {
                    requests += 1;
                    match self.part_data(message, attachment, true).await {
                        Ok(data) => message::text_of(part, &data),
                        // The part is gone or unreadable, not the mail.
                        Err(MailProviderError::NotFound) => None,
                        Err(error) if error == unreadable() => None,
                        Err(error) => return Err(error),
                    }
                }
                Some(Content::Apart(_)) => None,
                None => continue,
            };
            all_read &= text.is_some();
            texts.extend(text);
        }
        Ok((texts, all_read))
    }

    /// The `Content-ID`s of `parts` that the HTML of the mail refers to.
    /// None when the HTML cannot be read: only a refused credential fails.
    async fn referred_by_html(
        &self,
        message: &str,
        parts: &[&Value],
        cids: &[String],
    ) -> Result<BTreeSet<String>, MailProviderError> {
        match self.html_texts(message, parts).await {
            Ok((texts, _)) => {
                let mut html = texts.join("\n");
                ports::cut_html(&mut html);
                Ok(domain::referred_cids(&html, cids))
            }
            Err(error @ MailProviderError::Reconnect { .. }) => Err(error),
            Err(_) => Ok(BTreeSet::new()),
        }
    }

    /// The path of a part Gmail gives apart, when `attachment` is an id of
    /// Gmail's: it goes into the URL, as a message id does.
    fn part_path(message: &str, attachment: &str) -> Result<String, MailProviderError> {
        let id = ProviderMailId::new(attachment).map_err(|_| unreadable())?;
        let attachment = path_id(&id).map_err(|_| unreadable())?;
        Ok(format!(
            "{MESSAGES_PATH}/{message}/attachments/{attachment}"
        ))
    }

    /// The content of a part Gmail gives apart, as base64url. With `retry`
    /// false, a single attempt that waits for nothing: an image's.
    async fn part_data(
        &self,
        message: &str,
        attachment: &str,
        retry: bool,
    ) -> Result<String, MailProviderError> {
        let mut request = RequestSpec::get(Self::part_path(message, attachment)?);
        request.idempotent = retry;
        data_of(self.send(request).await?)
    }

    /// Reads into `images` those Gmail gives apart, each a `(Content-ID,
    /// size, attachment id, file)`. Only a refused credential fails.
    async fn read_images(
        &self,
        message: &str,
        apart: Vec<(String, usize, &str, Option<AttachmentId>)>,
        images: &mut InlineImages,
    ) -> Result<(), MailProviderError> {
        for (cid, size, attachment, file) in apart {
            if !images.may_request(&cid, size) {
                continue;
            }
            match self.part_data(message, attachment, false).await {
                Ok(data) => {
                    if let Some(bytes) = message::bytes_of(&data) {
                        images.add(&cid, file, bytes);
                    }
                }
                Err(error @ MailProviderError::Reconnect { .. }) => return Err(error),
                Err(MailProviderError::Unavailable { .. }) => images.stop_requests(),
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// The ids matching `query`, newest first, at most `limit`, and
    /// whether that is all of them.
    async fn list_ids(
        &self,
        query: &ListQuery,
        limit: usize,
    ) -> Result<(Vec<String>, bool), MailProviderError> {
        let mut ids: Vec<String> = Vec::new();
        let (_, complete) = self.each_id(query, limit, |id| ids.push(id)).await?;
        Ok((ids, complete))
    }

    /// Hands each id matching `query` to `on_id` as its page arrives,
    /// newest first, at most `limit`: nothing holds the whole listing.
    /// Returns how many ids were handed over and whether that is all of
    /// them; `limit == 0` sends nothing and reports a cut.
    async fn each_id(
        &self,
        query: &ListQuery,
        limit: usize,
        mut on_id: impl FnMut(String) + Send,
    ) -> Result<(usize, bool), MailProviderError> {
        if limit == 0 {
            return Ok((0, false));
        }
        let mut read = 0;
        let mut token: Option<String> = None;
        loop {
            let remaining = limit - read;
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
            // A page longer than asked is cut to the limit, and so is the
            // listing.
            let mut over = false;
            for id in found.iter().filter_map(|m| m.get("id")?.as_str()) {
                if read == limit {
                    over = true;
                    break;
                }
                on_id(id.to_owned());
                read += 1;
            }
            if over {
                return Ok((read, false));
            }
            token = page
                .get("nextPageToken")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            if token.is_none() {
                return Ok((read, true));
            }
            if read == limit {
                return Ok((read, false));
            }
        }
    }

    /// A listing of `query`, with the read state from a second listing
    /// of the unread ones, under the same limit. An id in that listing
    /// is unread; an id absent from it is read when it was listed to
    /// its end, unknown (`None`) when it was cut.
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
        let (unread, unread_complete) = self.list_ids(&unread_query, limit).await?;
        let unread: HashSet<&str> = unread.iter().map(String::as_str).collect();
        let items = ids
            .iter()
            .filter_map(|id| {
                Some(Listed {
                    id: ProviderMailId::new(id.as_str()).ok()?,
                    key: None,
                    is_read: if unread.contains(id.as_str()) {
                        Some(false)
                    } else if unread_complete {
                        Some(true)
                    } else {
                        None
                    },
                })
            })
            .collect();
        Ok(Listing { items, complete })
    }

    /// `messages.modify` (idempotent); nothing is sent when both lists are
    /// empty.
    async fn modify(
        &self,
        id: &ProviderMailId,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Result<(), MailProviderError> {
        if add.is_empty() && remove.is_empty() {
            return Ok(());
        }
        let id = path_id(id)?;
        let mut request = RequestSpec::get(format!("{MESSAGES_PATH}/{id}/modify"));
        request.method = Method::POST;
        request.body = Some(json!({ "addLabelIds": add, "removeLabelIds": remove }));
        self.send(request).await.map(|_| ())
    }

    /// The labels to add and to remove to give a mail `tag` (or none):
    /// every other tag of the tool goes, the lock stays.
    async fn tag_change(
        &self,
        tag: Option<&TagKey>,
    ) -> Result<(Vec<String>, Vec<String>), MailProviderError> {
        let add = match tag {
            Some(key) => Some(
                self.labels
                    .ensure(&format!("Mailbot/{}", key.as_str()))
                    .await?,
            ),
            None => None,
        };
        let remove = self
            .labels
            .tag_labels()
            .await?
            .into_iter()
            .map(|(label, _)| label.id)
            .filter(|label| Some(label) != add.as_ref())
            .collect();
        Ok((add.into_iter().collect(), remove))
    }

    /// `messages.trash` or `messages.untrash` (idempotent, no body).
    async fn trash_call(&self, id: &ProviderMailId, verb: &str) -> Result<(), MailProviderError> {
        let id = path_id(id)?;
        let mut request = RequestSpec::get(format!("{MESSAGES_PATH}/{id}/{verb}"));
        request.method = Method::POST;
        self.send(request).await.map(|_| ())
    }

    /// Hands the ids under `label_id` to `on_id`, at most `limit`;
    /// returns how many and `false` when the label has more. The caller
    /// logs a cut.
    async fn each_id_of_label(
        &self,
        label_id: &str,
        limit: usize,
        on_id: impl FnMut(String) + Send,
    ) -> Result<(usize, bool), MailProviderError> {
        let query = ListQuery {
            q: None,
            label_id: Some(label_id.to_owned()),
            include_spam_trash: true,
        };
        self.each_id(&query, limit, on_id).await
    }

    fn log_listing_cut(&self) {
        tracing::warn!(
            account = self.account.get(),
            limit = LISTING_LIMIT,
            "gmail_label_listing_cut"
        );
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
        let id_text = path_id(id)?;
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
        message::parse(self.account, id, &value, &labels, self.api.now())
    }

    async fn fetch_html(&self, id: &ProviderMailId) -> Result<Option<MailHtml>, MailProviderError> {
        let id_text = path_id(id)?;
        let value = self.full_message(id_text).await?;
        let parts = message::parts_of(value.get("payload").ok_or_else(unreadable)?);

        let (texts, all_read) = self.html_texts(id_text, &parts).await?;
        if texts.is_empty() {
            return Ok(None);
        }
        let mut html = texts.join("\n");
        let complete = ports::cut_html(&mut html) && all_read;

        let cids: Vec<String> = parts
            .iter()
            .filter_map(|part| message::content_id_of(part))
            .collect();
        let referred = domain::referred_cids(&html, &cids);
        let mut images = InlineImages::new();
        // Those in the message first: they cost nothing.
        let mut apart = Vec::new();
        for part in parts {
            let Some(cid) = message::content_id_of(part).filter(|cid| referred.contains(cid))
            else {
                continue;
            };
            let size = message::size_of(part);
            let file = AttachmentId::new(message::file_id_of(part)).ok();
            match message::content_of(part) {
                Some(Content::Here(data)) if images.accepts(&cid, size) => {
                    if let Some(bytes) = message::bytes_of(data) {
                        images.add(&cid, file, bytes);
                    }
                }
                Some(Content::Apart(attachment)) => apart.push((cid, size, attachment, file)),
                _ => {}
            }
        }
        // Past the time given, the mail keeps the images already read.
        let timeout = self.api.config().images_timeout;
        let read = self.read_images(id_text, apart, &mut images);
        if let Ok(read) = tokio::time::timeout(timeout, read).await {
            read?;
        }
        Ok(Some(MailHtml {
            html,
            images: images.into_vec(),
            complete,
        }))
    }

    /// The HTML is read only when a file has a `Content-ID`.
    async fn attachments(
        &self,
        id: &ProviderMailId,
    ) -> Result<ListedAttachments, MailProviderError> {
        let id_text = path_id(id)?;
        let value = self.full_message(id_text).await?;
        let parts = message::parts_of(value.get("payload").ok_or_else(unreadable)?);
        let files: Vec<(&Value, Option<String>)> = parts
            .iter()
            .filter(|part| message::is_file(part))
            .map(|&part| (part, message::content_id_of(part)))
            .collect();
        let cids: Vec<String> = files.iter().filter_map(|(_, cid)| cid.clone()).collect();
        let referred = if cids.is_empty() {
            BTreeSet::new()
        } else {
            self.referred_by_html(id_text, &parts, &cids).await?
        };
        let files = files.into_iter().map(|(part, cid)| {
            let in_html = cid.is_some_and(|cid| referred.contains(&cid));
            message::listed(part, in_html)
        });
        Ok(ListedAttachments {
            files: files.collect::<Result<_, _>>()?,
            complete: true,
        })
    }

    /// The mail is read again: Gmail's `attachmentId` changes at each read.
    async fn attachment(
        &self,
        id: &ProviderMailId,
        attachment: &AttachmentId,
        max: usize,
    ) -> Result<AttachmentContent, MailProviderError> {
        let id_text = path_id(id)?;
        let value = self.full_message(id_text).await?;
        let parts = message::parts_of(value.get("payload").ok_or_else(unreadable)?);
        let Some(part) = parts.into_iter().find(|part| {
            message::is_file(part) && message::file_id_of(part) == attachment.as_str()
        }) else {
            return Ok(AttachmentContent::Gone);
        };
        match message::content_of(part) {
            Some(Content::Here(data)) => decoded(data, max),
            Some(Content::Apart(apart)) => {
                let request = RequestSpec::get(Self::part_path(id_text, apart)?);
                // Four characters of base64 for three bytes.
                let cut = max
                    .saturating_add(max / 3)
                    .saturating_add(PART_ENVELOPE_BYTES);
                let answer = self
                    .api
                    .download(self.account, &self.grant, request, cut)
                    .await;
                match answer {
                    Ok(Some(answer)) => decoded(&data_of(answer)?, max),
                    Ok(None) => Ok(AttachmentContent::TooLarge),
                    // The mail was there a moment ago.
                    Err(MailProviderError::NotFound) => Ok(AttachmentContent::Gone),
                    Err(error) => Err(error),
                }
            }
            // An empty file has neither.
            None if message::size_of(part) == 0 => Ok(AttachmentContent::Bytes(Vec::new())),
            None => Err(unreadable()),
        }
    }

    // A Gmail id never changes, so the key is not needed.
    async fn locate(
        &self,
        id: &ProviderMailId,
        _key: Option<&MessageKey>,
    ) -> Result<Located, MailProviderError> {
        let id_text = path_id(id)?;
        let mut request = RequestSpec::get(format!("{MESSAGES_PATH}/{id_text}"));
        request.query.push(("format".into(), "minimal".into()));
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
        Ok(Located {
            id: id.clone(),
            location: message::location_of(&label_ids, &labels),
        })
    }

    async fn move_to(
        &self,
        id: &ProviderMailId,
        from: &Location,
        to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        let from_trash = *from == Location::Trash;
        if *to == Move::Trash {
            if !from_trash {
                self.trash_call(id, "trash").await?;
            }
            return Ok(id.clone());
        }
        if from_trash {
            self.trash_call(id, "untrash").await?;
        }
        let inbox = || "INBOX".to_owned();
        let spam = || "SPAM".to_owned();
        let (add, mut remove) = match to {
            Move::Inbox => (vec![inbox()], vec![spam()]),
            Move::Archive => (Vec::new(), vec![inbox(), spam()]),
            Move::Junk => (vec![spam()], vec![inbox()]),
            Move::Trash => unreachable!("handled above"),
            Move::Folder(path) => {
                let levels = path.levels();
                let mut last = String::new();
                for end in 1..=levels.len() {
                    last = self.labels.ensure(&levels[..end].join("/")).await?;
                }
                (vec![last], vec![inbox(), spam()])
            }
        };
        // Leaving a folder removes its label, so that `fetch` reports the
        // new place; the mail's other user labels stay.
        if let Location::Folder(source) = from
            && let Some(label) = self.labels.id_of(&source.levels().join("/")).await?
            && !add.contains(&label)
        {
            remove.push(label);
        }
        self.modify(id, add, remove).await?;
        Ok(id.clone())
    }

    async fn set_tag(
        &self,
        id: &ProviderMailId,
        tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError> {
        let (add, remove) = self.tag_change(tag).await?;
        self.modify(id, add, remove).await
    }

    /// One `messages.batchModify` per `BATCH_LIMIT` ids (idempotent); the
    /// first failed chunk ends the call. Gmail answers 204 and ignores an
    /// id that no longer exists (a mail deleted for good; a mail in the
    /// trash still exists), where `modify` answers 404 (observed on
    /// 2026-12-18): such a mail counts as written, and the next sync
    /// marks it gone.
    async fn set_tag_many(
        &self,
        ids: &[ProviderMailId],
        tag: &TagKey,
    ) -> Result<(), MailProviderError> {
        if ids.is_empty() {
            return Ok(());
        }
        let ids = ids
            .iter()
            .map(path_id)
            .collect::<Result<Vec<&str>, MailProviderError>>()?;
        let (add, remove) = self.tag_change(Some(tag)).await?;
        for chunk in ids.chunks(BATCH_LIMIT) {
            tracing::debug!(
                account = self.account.get(),
                tag = tag.as_str(),
                ids = chunk.len(),
                "gmail_batch_modify"
            );
            let mut request = RequestSpec::get(format!("{MESSAGES_PATH}/batchModify"));
            request.method = Method::POST;
            request.body = Some(json!({
                "ids": chunk,
                "addLabelIds": add,
                "removeLabelIds": remove,
            }));
            self.send(request).await?;
        }
        Ok(())
    }

    async fn set_locked(
        &self,
        id: &ProviderMailId,
        locked: bool,
    ) -> Result<LockWritten, MailProviderError> {
        if locked {
            let lock = self.labels.ensure(LOCK_LABEL).await?;
            self.modify(id, vec![lock], Vec::new()).await?;
        } else if let Some(lock) = self.labels.id_of(LOCK_LABEL).await? {
            self.modify(id, Vec::new(), vec![lock]).await?;
        }
        Ok(LockWritten::Yes)
    }

    async fn set_read(&self, id: &ProviderMailId, read: bool) -> Result<(), MailProviderError> {
        let unread = vec!["UNREAD".to_owned()];
        if read {
            self.modify(id, Vec::new(), unread).await
        } else {
            self.modify(id, unread, Vec::new()).await
        }
    }

    // The tool's labels can be listed, so the live keys are not needed.
    async fn tagged(&self, _: &[TagKey]) -> Result<Tagged, MailProviderError> {
        // One set per tag label, filled as its pages arrive: each id is
        // held once, never a whole label's list besides.
        let mut keys: Vec<(String, HashSet<ProviderMailId>)> = Vec::new();
        let mut complete = true;
        let mut left = LISTING_LIMIT;
        for (label, key) in self.labels.tag_labels().await? {
            let mut ids: HashSet<ProviderMailId> = HashSet::new();
            // With nothing left `each_id` sends nothing and reports a cut.
            let (read, label_complete) = self
                .each_id_of_label(&label.id, left, |id| {
                    if let Ok(id) = ProviderMailId::new(id) {
                        ids.insert(id);
                    }
                })
                .await?;
            left -= read;
            keys.push((key, ids));
            if !label_complete {
                complete = false;
                break;
            }
        }
        if !complete {
            self.log_listing_cut();
        }
        Ok(Tagged { keys, complete })
    }

    async fn locked_ids(&self) -> Result<LockedIds, MailProviderError> {
        let Some(lock) = self.labels.id_of(LOCK_LABEL).await? else {
            return Ok(LockedIds {
                ids: Vec::new(),
                complete: true,
            });
        };
        let mut ids: Vec<ProviderMailId> = Vec::new();
        let (_, complete) = self
            .each_id_of_label(&lock, LISTING_LIMIT, |id| {
                ids.extend(ProviderMailId::new(id).ok());
            })
            .await?;
        if !complete {
            self.log_listing_cut();
        }
        Ok(LockedIds { ids, complete })
    }

    async fn inventory(&self, limit: usize) -> Result<Inventory, MailProviderError> {
        // Reloaded: a label made after the cache loaded must be listed.
        let user_labels: Vec<Label> = self
            .labels
            .reloaded_user_labels()
            .await?
            .into_iter()
            .filter(|l| !is_own(&l.name))
            .collect();
        let mut sources: Vec<String> = ["INBOX", "SPAM", "TRASH", "SENT"].map(str::to_owned).into();
        sources.extend(user_labels.iter().map(|l| l.id.clone()));
        let location_sources = sources.len();
        sources.push("UNREAD".to_owned());

        // The label ids each mail was listed under, in first-seen order.
        let mut seen: Vec<String> = Vec::new();
        let mut labels_of: HashMap<String, Vec<String>> = HashMap::new();
        let mut locations = true;
        let mut read = true;
        for (i, label) in sources.iter().enumerate() {
            // Drafts and chats are not mail, in any listing: a draft
            // carrying a label must not reach the inventory either.
            let query = ListQuery {
                q: Some(INVENTORY_QUERY.to_owned()),
                label_id: Some(label.clone()),
                include_spam_trash: true,
            };
            let (ids, complete) = self.list_ids(&query, limit).await?;
            if !complete {
                if i < location_sources {
                    locations = false;
                } else {
                    read = false;
                }
            }
            for id in ids {
                note(&mut seen, &mut labels_of, id, Some(label));
            }
        }
        let all = ListQuery {
            q: Some(INVENTORY_QUERY.to_owned()),
            label_id: None,
            include_spam_trash: true,
        };
        let (ids, present) = self.list_ids(&all, limit).await?;
        for id in ids {
            note(&mut seen, &mut labels_of, id, None);
        }

        let mails = seen
            .into_iter()
            .filter_map(|id| {
                let label_ids = &labels_of[&id];
                let ids: Vec<&str> = label_ids.iter().map(String::as_str).collect();
                let mine: Vec<Label> = user_labels
                    .iter()
                    .filter(|l| label_ids.contains(&l.id))
                    .cloned()
                    .collect();
                Some(Inventoried {
                    location: Some(message::location_of(&ids, &mine)),
                    is_read: Some(!label_ids.iter().any(|l| l == "UNREAD")),
                    provider_id: ProviderMailId::new(id).ok()?,
                    key: None,
                })
            })
            .collect();
        Ok(Inventory {
            mails,
            complete: InventoryComplete {
                present,
                locations,
                read,
            },
        })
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
