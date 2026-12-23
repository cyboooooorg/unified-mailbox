//! `MailProvider` over one IMAP connection.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    AccountId, FolderPath, Inventoried, InventoryComplete, Located, Location, MessageKey, Move,
    ProviderMailId, TagKey,
};
use ports::{
    FetchedMail, Inventory, ListScope, Listed, Listing, LockedIds, MailProvider, MailProviderError,
    ProviderCredentials, Tagged,
};
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::Instant;

use crate::connection::{
    Connection, Dial, FetchedItems, LoginFailure, Opened, is_forbidden, quoted,
};
use crate::error::{failed, is_temporary_refusal, rejected, unavailable};
use crate::folders::{Folders, Place};
use crate::message::{self, Envelope};
use crate::settings::ImapSettings;
use crate::tags::{self, ToolTag};
use crate::{Shared, headers, index, login_refused};

/// The most ids one `tagged` or `locked_ids` call returns, as Gmail's guard.
/// Small in the tests, which could not fill it.
const LISTING_LIMIT: usize = if cfg!(test) { 3 } else { 1_000_000 };

/// How many times the inventory reads what came during its reading.
const INVENTORY_ROUNDS: usize = 5;

/// How much of a mail is read. Its text comes before its attachments.
const FETCH_BYTES: usize = 2 * 1024 * 1024;

/// How long the folders and the labels read are taken as current.
const FRESH: Duration = Duration::from_secs(60);

/// After this long unused, a connection is checked before a command.
const IDLE: Duration = Duration::from_secs(30);

/// The server Proton signs its verdicts with.
const PROTON_AUTHSERV_ID: &str = "mail.protonmail.ch";

const LIST_ITEMS: &str = "(UID FLAGS INTERNALDATE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])";

/// One mailbox, opened for one account, over one connection made at the
/// first call. Calls wait for each other.
pub(crate) struct ImapProvider {
    account: AccountId,
    settings: ImapSettings,
    credentials: ProviderCredentials,
    dial: Arc<dyn Dial>,
    shared: Arc<Shared>,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    /// Absent while a command runs: a call dropped halfway leaves none.
    connection: Option<(Connection, Instant)>,
    /// The login failed: it is not tried again. Bridge blocks every login
    /// after three refusals.
    refused: Option<MailProviderError>,
    folders: Option<(Arc<Folders>, Instant)>,
    /// On Bridge, the tool's labels by internal id.
    labels: Option<(Arc<Labels>, Instant)>,
    keywords: Option<bool>,
}

type Labels = HashMap<String, Vec<ToolTag>>;

/// What the inventory read of one folder.
struct FolderInventory {
    opened: Opened,
    location: Location,
    mails: BTreeMap<u32, Inventoried>,
    cut: bool,
}

/// An id: the folder's `UIDVALIDITY`, the UID, and the folder.
struct Uid<'a> {
    validity: u32,
    uid: u32,
    mailbox: &'a str,
}

impl<'a> Uid<'a> {
    /// An id this adapter did not write names no mail.
    fn parse(id: &'a ProviderMailId) -> Result<Self, MailProviderError> {
        let mut parts = id.as_str().splitn(3, ':');
        let mut number = || parts.next()?.parse().ok();
        match (number(), number(), parts.next()) {
            (Some(validity), Some(uid), Some(mailbox)) => Ok(Self {
                validity,
                uid,
                mailbox,
            }),
            _ => Err(MailProviderError::NotFound),
        }
    }
}

fn id_of(validity: u32, uid: u32, mailbox: &str) -> ProviderMailId {
    ProviderMailId::new(format!("{validity}:{uid}:{mailbox}")).expect("never empty")
}

const SEEN: &str = "\\Seen";
const DELETED: &str = "\\Deleted";

fn key_of(mail: &FetchedItems) -> Option<MessageKey> {
    message::message_key(&headers::parse(mail.content()))
}

/// One call's hold on the connection.
struct Work<'a> {
    provider: &'a ImapProvider,
    slot: MutexGuard<'a, Slot>,
    connection: Connection,
}

impl ImapProvider {
    pub(crate) fn new(
        account: AccountId,
        settings: ImapSettings,
        credentials: ProviderCredentials,
        dial: Arc<dyn Dial>,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            account,
            settings,
            credentials,
            dial,
            shared,
            slot: Mutex::default(),
        }
    }

    /// Takes the connection, opening one when there is none left usable.
    async fn begin(&self) -> Result<Work<'_>, MailProviderError> {
        let mut slot = self.slot.lock().await;
        if let Some(error) = &slot.refused {
            return Err(error.clone());
        }
        let mut connection = None;
        if let Some((mut held, used)) = slot.connection.take()
            && (used.elapsed() < IDLE || held.noop().await.is_ok())
        {
            connection = Some(held);
        }
        let connection = match connection {
            Some(connection) => connection,
            None => self.connect(&mut slot).await?,
        };
        Ok(Work {
            provider: self,
            slot,
            connection,
        })
    }

    async fn connect(&self, slot: &mut Slot) -> Result<Connection, MailProviderError> {
        slot.folders = None;
        slot.labels = None;
        let greeted = match self.dial.dial(&self.settings).await {
            Ok(greeted) => greeted,
            Err(error) => {
                self.shared.forget_refusals(self.account).await;
                return Err(error);
            }
        };
        let bridge = greeted.bridge;
        let password = self.settings.password.expose();
        let error = match Connection::login(greeted, &self.settings.username, password).await {
            Ok(connection) => {
                self.shared.forget_refusals(self.account).await;
                return Ok(connection);
            }
            Err(LoginFailure::Other(error)) => return Err(error),
            Err(LoginFailure::Refused(text)) if is_temporary_refusal(&text) => {
                unavailable("imap_login_unavailable")
            }
            Err(LoginFailure::Refused(_)) if bridge => {
                self.shared
                    .refused_by_bridge(self.account, &self.credentials)
                    .await
            }
            Err(LoginFailure::Refused(_)) => login_refused(&self.credentials),
        };
        slot.refused = Some(error.clone());
        Err(error)
    }

    fn log_cut(&self, code: &'static str) {
        tracing::warn!(account = self.account.get(), code, "imap: listing cut");
    }
}

/// Runs one call on the connection, and gives it back when still usable.
macro_rules! work {
    ($provider:expr, $work:ident => $call:expr) => {{
        let mut $work = $provider.begin().await?;
        let result = $call.await;
        let Work {
            mut slot,
            connection,
            ..
        } = $work;
        if !connection.broken {
            slot.connection = Some((connection, Instant::now()));
        }
        result
    }};
}

impl Work<'_> {
    async fn folders(&mut self) -> Result<Arc<Folders>, MailProviderError> {
        if let Some((folders, read)) = &self.slot.folders
            && read.elapsed() < FRESH
        {
            return Ok(folders.clone());
        }
        self.list_folders().await
    }

    /// The folders as they are now. What concludes that a mail or a lock is
    /// gone starts here: a folder made meanwhile would not be searched.
    async fn list_folders(&mut self) -> Result<Arc<Folders>, MailProviderError> {
        let raw = self.connection.folders().await?;
        if self.connection.bridge && !Folders::are_of_bridge(&raw) {
            return Err(unavailable("imap_bridge_unconfirmed"));
        }
        let folders = Arc::new(Folders::new(raw, self.connection.bridge));
        self.slot.folders = Some((folders.clone(), Instant::now()));
        Ok(folders)
    }

    /// Whether nothing came into the folders `walked`, nor any folder, since
    /// they were opened. A mail moved from a folder not read yet to one
    /// already read is in neither: a walk with such a change saw less than
    /// the mailbox.
    async fn settled(
        &mut self,
        folders: &Folders,
        walked: &[(&str, Opened)],
    ) -> Result<bool, MailProviderError> {
        if *self.list_folders().await? != *folders {
            return Ok(false);
        }
        for (mailbox, before) in walked {
            let now = match self.connection.examine(mailbox).await {
                Err(MailProviderError::NotFound) => return Ok(false),
                now => now?,
            };
            // A server that does not tell `UIDNEXT` cannot be checked.
            if before.uid_next.is_none()
                || (now.uid_validity, now.uid_next) != (before.uid_validity, before.uid_next)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Where the mail `id` is, its folder open. `NotFound` when the folder
    /// is not part of the mailbox, or no longer the one the id is of.
    async fn open(&mut self, id: &Uid<'_>) -> Result<Location, MailProviderError> {
        let mut folders = self.folders().await?;
        if folders.place(id.mailbox).is_none() {
            folders = self.list_folders().await?;
        }
        let Some(Place::At(location)) = folders.place(id.mailbox) else {
            return Err(MailProviderError::NotFound);
        };
        let opened = match self.connection.stay_in(id.mailbox).await {
            Err(error) if is_forbidden(&error) => return Err(MailProviderError::NotFound),
            opened => opened?,
        };
        if opened.uid_validity != id.validity {
            return Err(MailProviderError::NotFound);
        }
        Ok(location.clone())
    }

    /// Reads one mail of the folder just opened. A mail flagged as deleted
    /// is gone.
    async fn one(&mut self, id: &Uid<'_>, items: &str) -> Result<FetchedItems, MailProviderError> {
        let mut found = self.connection.fetch(&[id.uid], items).await?;
        if !found.contains_key(&id.uid) {
            // The folder may have been opened before the mail came.
            let opened = self.connection.examine(id.mailbox).await?;
            if opened.uid_validity != id.validity {
                return Err(MailProviderError::NotFound);
            }
            found = self.connection.fetch(&[id.uid], items).await?;
        }
        found
            .remove(&id.uid)
            .filter(|mail| !mail.has(DELETED))
            .ok_or(MailProviderError::NotFound)
    }

    async fn list(
        &mut self,
        location: &Location,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Listing, MailProviderError> {
        let folders = self.folders().await?;
        // `SINCE` compares days, in the server's own time zone.
        let day = (since - TimeDelta::days(1)).format("%-d-%b-%Y");
        let mut found = Vec::new();
        let mut whole = true;
        for mailbox in folders.all_at(location) {
            let opened = match self.connection.examine(mailbox).await {
                Err(error) if is_forbidden(&error) => continue,
                Err(MailProviderError::NotFound) => {
                    whole = false;
                    continue;
                }
                opened => opened?,
            };
            let uids = self
                .connection
                .search(&format!("UNDELETED SINCE {day}"))
                .await?;
            let mails = self.connection.fetch(&uids, LIST_ITEMS).await?;
            for (uid, mail) in &mails {
                let date = mail.internal_date;
                if date.is_some_and(|at| at < since) {
                    continue;
                }
                let listed = Listed {
                    id: id_of(opened.uid_validity, *uid, mailbox),
                    key: key_of(mail),
                    is_read: Some(mail.has(SEEN)),
                };
                found.push((date, *uid, listed));
            }
        }
        found.sort_by_key(|(date, uid, _)| std::cmp::Reverse((*date, *uid)));
        let complete = whole && found.len() <= limit;
        found.truncate(limit);
        Ok(Listing {
            items: found.into_iter().map(|(_, _, listed)| listed).collect(),
            complete,
        })
    }

    async fn fetch(&mut self, id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
        let uid = Uid::parse(id)?;
        let location = self.open(&uid).await?;
        let items = format!("(UID FLAGS INTERNALDATE BODY.PEEK[]<0.{FETCH_BYTES}>)");
        let mail = self.one(&uid, &items).await?;
        let raw = mail
            .content
            .as_deref()
            .ok_or_else(|| failed("imap_response_unreadable"))?;

        let bridge = self.connection.bridge;
        let tags = if bridge {
            let headers = headers::parse(raw);
            match headers::first(&headers, index::INTERNAL_ID) {
                Some(internal) => {
                    let labels = self.labels().await?;
                    labels.get(internal).cloned().unwrap_or_default()
                }
                None => Vec::new(),
            }
        } else {
            mail.flags
                .iter()
                .filter_map(|flag| tags::from_keyword(flag))
                .collect()
        };
        let envelope = Envelope {
            id: id.clone(),
            location,
            internal_date: mail.internal_date,
            seen: mail.has(SEEN),
            tags,
        };
        let settings = &self.provider.settings;
        let authserv_id = settings
            .authserv_id
            .as_deref()
            .or(bridge.then_some(PROTON_AUTHSERV_ID));
        let now = self.provider.shared.clock.now();
        Ok(message::parse(
            self.provider.account,
            envelope,
            raw,
            authserv_id,
            now,
        ))
    }

    /// On Bridge, the tool's labels of every mail that has one.
    async fn labels(&mut self) -> Result<Arc<Labels>, MailProviderError> {
        if let Some((labels, read)) = &self.slot.labels
            && read.elapsed() < FRESH
        {
            return Ok(labels.clone());
        }
        let folders = self.folders().await?;
        let (labels, _) = self.read_labels(&folders).await?;
        Ok(labels)
    }

    /// Reads the tool's labels, and whether all of them could be.
    async fn read_labels(
        &mut self,
        folders: &Folders,
    ) -> Result<(Arc<Labels>, bool), MailProviderError> {
        let index = self.provider.shared.index(self.provider.account).await;
        let mut labels = Labels::new();
        let mut whole = true;
        for (mailbox, tag) in folders.tool_labels() {
            let folder = match index::read(&index, &mut self.connection, mailbox).await {
                Err(MailProviderError::NotFound) => {
                    whole = false;
                    continue;
                }
                read => read?.1,
            };
            for id in folder.mails.values().filter_map(|m| m.internal.as_ref()) {
                labels.entry(id.clone()).or_default().push(tag.clone());
            }
        }
        let labels = Arc::new(labels);
        self.slot.labels = Some((labels.clone(), Instant::now()));
        Ok((labels, whole))
    }

    /// On Bridge, the mails under each of the tool's labels, by the id they
    /// have in the folder where they sit, at most `limit` in all, and
    /// whether that is all of them.
    async fn labelled(
        &mut self,
        limit: usize,
    ) -> Result<(Vec<(ToolTag, HashSet<ProviderMailId>)>, bool), MailProviderError> {
        let folders = self.list_folders().await?;
        let (labels, whole) = self.read_labels(&folders).await?;
        let mut found: Vec<(ToolTag, HashSet<ProviderMailId>)> = Vec::new();
        if labels.is_empty() || !whole {
            return Ok((found, whole));
        }
        let index = self.provider.shared.index(self.provider.account).await;
        let mut left = limit;
        let mut walked = Vec::new();
        for (mailbox, _) in folders.mailbox() {
            let (opened, folder) = match index::read(&index, &mut self.connection, mailbox).await {
                Err(error) if is_forbidden(&error) => continue,
                Err(MailProviderError::NotFound) => return Ok((found, false)),
                read => read?,
            };
            for (uid, mail) in &folder.mails {
                let tags = mail.internal.as_ref().and_then(|id| labels.get(id));
                for tag in tags.into_iter().flatten() {
                    if left == 0 {
                        self.provider.log_cut("imap_label_listing_cut");
                        return Ok((found, false));
                    }
                    left -= 1;
                    let id = id_of(opened.uid_validity, *uid, mailbox);
                    match found.iter_mut().find(|(held, _)| held == tag) {
                        Some((_, mails)) => {
                            mails.insert(id);
                        }
                        None => found.push((tag.clone(), HashSet::from([id]))),
                    }
                }
            }
            walked.push((mailbox, opened));
        }
        let settled = self.settled(&folders, &walked).await?;
        Ok((found, settled))
    }

    /// Whether tags can be kept as keywords on this server.
    async fn takes_keywords(&mut self) -> Result<bool, MailProviderError> {
        if let Some(known) = self.slot.keywords {
            return Ok(known);
        }
        let takes = self.connection.takes_keywords("INBOX").await?;
        self.slot.keywords = Some(takes);
        Ok(takes)
    }

    /// The mails carrying each keyword, at most `limit` in all, and
    /// whether that is all of them.
    async fn with_keywords(
        &mut self,
        keywords: &[String],
        limit: usize,
    ) -> Result<(Vec<HashSet<ProviderMailId>>, bool), MailProviderError> {
        let mut found = vec![HashSet::new(); keywords.len()];
        if !self.takes_keywords().await? {
            return Ok((found, false));
        }
        let mut left = limit;
        let mut walked = Vec::new();
        let folders = self.list_folders().await?;
        for (mailbox, _) in folders.mailbox() {
            let opened = match self.connection.examine(mailbox).await {
                Err(error) if is_forbidden(&error) => continue,
                Err(MailProviderError::NotFound) => return Ok((found, false)),
                opened => opened?,
            };
            walked.push((mailbox, opened.clone()));
            if opened.exists == 0 {
                continue;
            }
            for (keyword, mails) in keywords.iter().zip(&mut found) {
                let uids = self
                    .connection
                    .search(&format!("UNDELETED KEYWORD {keyword}"))
                    .await?;
                let cut = uids.len() > left;
                let kept = uids.into_iter().take(left);
                left -= kept.len();
                mails.extend(kept.map(|uid| id_of(opened.uid_validity, uid, mailbox)));
                if cut {
                    self.provider.log_cut("imap_keyword_listing_cut");
                    return Ok((found, false));
                }
            }
        }
        let settled = self.settled(&folders, &walked).await?;
        Ok((found, settled))
    }

    async fn locate_by_key(&mut self, key: &MessageKey) -> Result<Located, MailProviderError> {
        let folders = self.list_folders().await?;
        let mut candidates = Vec::new();
        let mut walked = Vec::new();
        for (mailbox, location) in folders.mailbox() {
            let (opened, uids) = match self.with_key(mailbox, key).await {
                Err(error) if is_forbidden(&error) => continue,
                Err(MailProviderError::NotFound) => {
                    return Err(unavailable("imap_mailbox_changed"));
                }
                read => read?,
            };
            candidates.extend(uids.into_iter().map(|uid| Located {
                id: id_of(opened.uid_validity, uid, mailbox),
                location: location.clone(),
            }));
            walked.push((mailbox, opened));
        }
        if candidates.iter().any(|c| c.location != Location::Sent) {
            candidates.retain(|c| c.location != Location::Sent);
        }
        // A copy in Sent alone may be the other copy of a received mail that
        // the walk missed.
        if let [only] = candidates.as_slice()
            && only.location != Location::Sent
        {
            return Ok(only.clone());
        }
        if walked.iter().any(|(_, opened)| opened.uid_next.is_none()) {
            return Err(failed("imap_uidnext_missing"));
        }
        // Missed, or seen twice, because it was moved during the walk?
        if !self.settled(&folders, &walked).await? {
            return Err(unavailable("imap_mailbox_changed"));
        }
        match candidates.len() {
            0 => Err(MailProviderError::NotFound),
            1 => Ok(candidates.remove(0)),
            _ => Err(failed("imap_key_ambiguous")),
        }
    }

    /// The mails of one folder whose key is `key`.
    async fn with_key(
        &mut self,
        mailbox: &str,
        key: &MessageKey,
    ) -> Result<(Opened, Vec<u32>), MailProviderError> {
        if self.connection.bridge {
            let index = self.provider.shared.index(self.provider.account).await;
            let (opened, folder) = index::read(&index, &mut self.connection, mailbox).await?;
            let mails = folder.mails.iter();
            let uids = mails.filter(|(_, mail)| mail.key.as_ref() == Some(key));
            return Ok((opened, uids.map(|(uid, _)| *uid).collect()));
        }
        // Never `NotFound`: the caller would take the mail for gone.
        let quoted = quoted(key.as_str()).ok_or_else(|| failed("imap_key_unsearchable"))?;
        let opened = self.connection.examine(mailbox).await?;
        if opened.exists == 0 {
            return Ok((opened, Vec::new()));
        }
        let query = format!("UNDELETED HEADER Message-ID {quoted}");
        let uids = self.connection.search(&query).await?;
        let mails = self.connection.fetch(&uids, LIST_ITEMS).await?;
        // The search matches a part of the header.
        let same = mails
            .iter()
            .filter(|(_, m)| key_of(m).as_ref() == Some(key));
        Ok((opened, same.map(|(uid, _)| *uid).collect()))
    }

    async fn locate(
        &mut self,
        id: &ProviderMailId,
        key: Option<&MessageKey>,
    ) -> Result<Located, MailProviderError> {
        let by_id = async {
            let uid = Uid::parse(id)?;
            let location = self.open(&uid).await?;
            self.one(&uid, "(UID FLAGS)").await?;
            Ok(location)
        };
        match (by_id.await, key) {
            (Ok(location), _) => Ok(Located {
                id: id.clone(),
                location,
            }),
            (Err(MailProviderError::NotFound), Some(key)) => self.locate_by_key(key).await,
            (Err(error), _) => Err(error),
        }
    }

    /// Reads the whole mailbox, then what came meanwhile, until nothing
    /// did: on a large mailbox the first reading is long, and one new mail
    /// must not make it useless.
    async fn inventory(&mut self, limit: usize) -> Result<Inventory, MailProviderError> {
        let mut read: BTreeMap<String, FolderInventory> = BTreeMap::new();
        let mut complete = false;
        for _ in 0..INVENTORY_ROUNDS {
            let folders = self.list_folders().await?;
            read.retain(|mailbox, _| folders.place(mailbox).is_some());
            let mut walked = Vec::new();
            let mut cut = false;
            for (mailbox, location) in folders.mailbox() {
                let held = read.remove(mailbox);
                let folder = match self.inventoried(mailbox, location, held, limit).await {
                    Err(error) if is_forbidden(&error) => continue,
                    // The next list no longer has it.
                    Err(MailProviderError::NotFound) => continue,
                    folder => folder?,
                };
                cut |= folder.cut;
                walked.push((mailbox, folder.opened.clone()));
                read.insert(mailbox.to_owned(), folder);
            }
            complete = !cut && self.settled(&folders, &walked).await?;
            let hopeless = cut || walked.iter().any(|(_, o)| o.uid_next.is_none());
            if complete || hopeless {
                break;
            }
        }
        if !complete {
            self.provider.log_cut("imap_inventory_cut");
        }
        let mut folders: Vec<FolderInventory> = read.into_values().collect();
        folders.sort_by_key(|folder| folder.location != Location::Inbox);
        Ok(Inventory {
            mails: folders
                .into_iter()
                .flat_map(|folder| folder.mails.into_values())
                .collect(),
            complete: InventoryComplete {
                present: complete,
                locations: complete,
                read: complete,
            },
        })
    }

    /// The last `limit` mails of a folder; those `held` are not read again.
    async fn inventoried(
        &mut self,
        mailbox: &str,
        location: &Location,
        held: Option<FolderInventory>,
        limit: usize,
    ) -> Result<FolderInventory, MailProviderError> {
        let opened = self.connection.examine(mailbox).await?;
        let mut mails = held
            .filter(|held| held.opened.uid_validity == opened.uid_validity)
            .map(|held| held.mails)
            .unwrap_or_default();
        let mut uids = match opened.exists {
            0 => Vec::new(),
            _ => self.connection.search("UNDELETED").await?,
        };
        let cut = uids.len() > limit;
        if cut {
            uids.drain(..uids.len() - limit);
        }
        mails.retain(|uid, _| uids.binary_search(uid).is_ok());
        uids.retain(|uid| !mails.contains_key(uid));
        let read = self
            .connection
            .fetch(&uids, "(UID FLAGS BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])")
            .await?;
        mails.extend(read.iter().map(|(uid, mail)| {
            let mail = Inventoried {
                provider_id: id_of(opened.uid_validity, *uid, mailbox),
                key: key_of(mail),
                location: Some(location.clone()),
                is_read: Some(mail.has(SEEN)),
            };
            (*uid, mail)
        }));
        Ok(FolderInventory {
            opened,
            location: location.clone(),
            mails,
            cut,
        })
    }

    async fn tagged(&mut self, keys: &[TagKey]) -> Result<Tagged, MailProviderError> {
        if self.connection.bridge {
            let (keys, complete) = self.labelled(LISTING_LIMIT).await?;
            return Ok(Tagged {
                keys: keys
                    .into_iter()
                    .filter_map(|(tag, mails)| match tag {
                        ToolTag::Key(key) => Some((key, mails)),
                        ToolTag::Lock => None,
                    })
                    .collect(),
                complete,
            });
        }
        let keywords: Vec<String> = keys.iter().map(tags::keyword_of).collect();
        let (found, complete) = self.with_keywords(&keywords, LISTING_LIMIT).await?;
        Ok(Tagged {
            keys: keys
                .iter()
                .map(|key| key.as_str().to_owned())
                .zip(found)
                .collect(),
            complete,
        })
    }

    async fn locked_ids(&mut self) -> Result<LockedIds, MailProviderError> {
        if self.connection.bridge {
            let (locked, complete) = self.labelled(LISTING_LIMIT).await?;
            return Ok(LockedIds {
                ids: locked
                    .into_iter()
                    .filter(|(tag, _)| *tag == ToolTag::Lock)
                    .flat_map(|(_, mails)| mails)
                    .collect(),
                complete,
            });
        }
        let keyword = [tags::LOCK_KEYWORD.to_owned()];
        let (found, complete) = self.with_keywords(&keyword, LISTING_LIMIT).await?;
        Ok(LockedIds {
            ids: found.into_iter().flatten().collect(),
            complete,
        })
    }
}

fn unsupported() -> MailProviderError {
    rejected("imap_write_unsupported")
}

#[async_trait]
impl MailProvider for ImapProvider {
    /// A mailbox without the folder of `scope` has no mail there.
    async fn list(
        &self,
        scope: ListScope,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Listing, MailProviderError> {
        let location = match scope {
            ListScope::Inbox => Location::Inbox,
            ListScope::Junk => Location::Junk,
            ListScope::Sent => Location::Sent,
        };
        work!(self, work => work.list(&location, since, limit))
    }

    async fn fetch(&self, id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
        work!(self, work => work.fetch(id))
    }

    async fn locate(
        &self,
        id: &ProviderMailId,
        key: Option<&MessageKey>,
    ) -> Result<Located, MailProviderError> {
        work!(self, work => work.locate(id, key))
    }

    async fn move_to(
        &self,
        _id: &ProviderMailId,
        _from: &Location,
        _to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        Err(unsupported())
    }

    async fn set_tag(
        &self,
        _id: &ProviderMailId,
        _tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError> {
        Err(unsupported())
    }

    async fn set_locked(
        &self,
        _id: &ProviderMailId,
        _locked: bool,
    ) -> Result<(), MailProviderError> {
        Err(unsupported())
    }

    async fn set_read(&self, _id: &ProviderMailId, _read: bool) -> Result<(), MailProviderError> {
        Err(unsupported())
    }

    async fn tagged(&self, keys: &[TagKey]) -> Result<Tagged, MailProviderError> {
        work!(self, work => work.tagged(keys))
    }

    async fn locked_ids(&self) -> Result<LockedIds, MailProviderError> {
        work!(self, work => work.locked_ids())
    }

    async fn inventory(&self, limit: usize) -> Result<Inventory, MailProviderError> {
        work!(self, work => work.inventory(limit))
    }

    async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError> {
        let folders = work!(self, work => work.folders())?;
        let mut paths: Vec<FolderPath> = folders
            .mailbox()
            .filter_map(|(_, location)| location.folder_path().cloned())
            .collect();
        paths.sort_by_key(|path| path.to_path_string().to_lowercase());
        paths.dedup();
        Ok(paths)
    }
}
