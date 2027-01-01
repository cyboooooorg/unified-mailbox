//! `MailProvider` over one IMAP connection.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    ATTACHMENT_MAX_BYTES, AccountId, AttachmentId, FolderPath, HtmlPart, Inventoried,
    InventoryComplete, Located, Location, MessageKey, Move, ProviderMailId, TagKey,
};
use mail_parser::Encoding;
use ports::{
    AttachmentContent, FetchedMail, HTML_MAX_BYTES, Inventory, ListScope, Listed,
    ListedAttachments, Listing, LockWritten, LockedIds, MailHtml, MailProvider, MailProviderError,
    ProviderCredentials, Tagged,
};
use tokio::sync::{Mutex, MutexGuard, OwnedSemaphorePermit};
use tokio::time::Instant;

use crate::connection::{
    Connection, Dial, FetchedItems, LoginFailure, Opened, is_forbidden, quoted,
};
use crate::error::{failed, is_temporary_refusal, rejected, unavailable};
use crate::folders::{Folders, Place, ToolLabel};
use crate::message::{self, Envelope};
use crate::settings::ImapSettings;
use crate::structure::{self, Part};
use crate::tags::{self, ToolTag};
use crate::{Shared, headers, index, login_refused};

/// The most ids one `tagged` or `locked_ids` call returns, as Gmail's guard.
/// Small in the tests, which could not fill it.
const LISTING_LIMIT: usize = if cfg!(test) { 3 } else { 1_000_000 };

/// How many times the inventory reads what came during its reading.
const INVENTORY_ROUNDS: usize = 5;

/// How much of a mail is read. Its text comes before its attachments.
const FETCH_BYTES: usize = 2 * 1024 * 1024;

/// How many HTML parts are read to know the images they show: each takes a
/// command. A mail has one, rarely a few.
const HTML_SECTIONS: usize = 10;

/// How much of a message is read when its files come from it: the largest
/// file in base64, the rest of the mail, and one byte that tells a cut.
pub(crate) const WHOLE_BYTES: usize =
    structure::most_encoded(ATTACHMENT_MAX_BYTES, Encoding::Base64) + 4 * 1024 * 1024 + 1;

/// Whether the server refused to give what was asked, or gave it in a way
/// that cannot be read. A lost connection is neither.
fn is_unreadable(error: &MailProviderError) -> bool {
    match error {
        MailProviderError::Unavailable { detail, .. } => detail == "imap_no",
        MailProviderError::Failed { detail } => {
            detail == "imap_bad" || detail == "imap_response_unreadable"
        }
        _ => is_forbidden(error),
    }
}

/// What the files of a mail are read from.
struct Files {
    parts: Vec<Part>,
    /// `false` when a limit of the parser left some out.
    complete: bool,
    /// The message, when the parts were read from it rather than from its
    /// `BODYSTRUCTURE`.
    message: Option<Vec<u8>>,
    /// The turn held as long as the message is.
    _turn: Option<OwnedSemaphorePermit>,
}

/// The turn of a call to read a message whole. A call waits for it without
/// its connection, which others need: it is made again with the turn.
type WholeTurn = Option<OwnedSemaphorePermit>;

/// How long the folders and the labels read are taken as current.
const FRESH: Duration = Duration::from_secs(60);

/// After this long unused, a connection is checked before a command.
const IDLE: Duration = Duration::from_secs(30);

/// The server Proton signs its verdicts with.
const PROTON_AUTHSERV_ID: &str = "mail.protonmail.ch";

const LIST_ITEMS: &str = "(UID FLAGS INTERNALDATE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])";

const INTERNAL_ITEMS: &str = "(UID FLAGS BODY.PEEK[HEADER.FIELDS (X-PM-INTERNAL-ID)])";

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
    /// How many writes the account had seen at the last call.
    writes: u64,
}

type Labels = HashMap<String, Vec<ToolTag>>;

/// A mail under one of the tool's labels.
struct Labelled {
    validity: u32,
    uid: u32,
    /// Its removal was started.
    deleted: bool,
}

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
        let mut connection = match connection {
            Some(connection) => connection,
            None => self.connect(&mut slot).await?,
        };
        let writes = self.shared.writes(self.account).await.done();
        if slot.writes != writes {
            // Another session may have written.
            slot.writes = writes;
            slot.labels = None;
            connection.forget();
        }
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
                return Err(error.into());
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

/// [`work!`] for a call that may read a message whole: it gives `None` when
/// it has no turn to, and runs again once it has one. The connection is
/// given back meanwhile.
macro_rules! work_in_turn {
    ($provider:expr, $work:ident, $turn:ident => $call:expr) => {{
        let mut $turn = None;
        loop {
            if let Some(done) = work!($provider, $work => $call)? {
                break Ok(done);
            }
            let turns = $provider.shared.whole_reads.clone();
            // The semaphore is never closed.
            $turn = turns.acquire_owned().await.ok();
        }
    }};
}

/// [`work!`], one write at a time for the account.
macro_rules! write {
    ($provider:expr, $work:ident => $call:expr) => {{
        let writes = $provider.shared.writes($provider.account).await;
        let _turn = writes.turn().await;
        work!($provider, $work => $call)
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
        walked: &[(String, Opened)],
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

    async fn fetch_html(
        &mut self,
        id: &ProviderMailId,
    ) -> Result<Option<MailHtml>, MailProviderError> {
        let uid = Uid::parse(id)?;
        self.open(&uid).await?;
        // One byte past the limit tells a message that was cut.
        let items = format!("(UID FLAGS BODY.PEEK[]<0.{}>)", HTML_MAX_BYTES + 1);
        let mail = self.one(&uid, &items).await?;
        let raw = mail
            .content
            .as_deref()
            .ok_or_else(|| failed("imap_response_unreadable"))?;
        Ok(message::html(raw, raw.len() <= HTML_MAX_BYTES))
    }

    /// The parts of the mail `id`: from its `BODYSTRUCTURE`, or from the
    /// whole message behind Bridge, which writes that answer wrong, and for
    /// a structure that cannot be read.
    ///
    /// `None` when the message must be read whole and no turn is free.
    async fn files(
        &mut self,
        id: &Uid<'_>,
        turn: &mut WholeTurn,
    ) -> Result<Option<Files>, MailProviderError> {
        self.open(id).await?;
        if !self.connection.bridge {
            match self.structure(id).await {
                Err(error) if error == failed("imap_response_unreadable") => {
                    // An answer that cannot be parsed costs the connection.
                    if self.connection.broken {
                        self.connection = self.provider.connect(&mut self.slot).await?;
                        self.open(id).await?;
                    }
                }
                parts => {
                    return Ok(Some(Files {
                        parts: parts?,
                        complete: true,
                        message: None,
                        _turn: None,
                    }));
                }
            }
        }
        let free = || self.provider.shared.whole_reads.clone().try_acquire_owned();
        let Some(turn) = turn.take().or_else(|| free().ok()) else {
            return Ok(None);
        };
        self.whole(id, turn).await.map(Some)
    }

    /// The parts of the mail `id` of the open folder, from its message.
    async fn whole(
        &mut self,
        id: &Uid<'_>,
        turn: OwnedSemaphorePermit,
    ) -> Result<Files, MailProviderError> {
        self.one(id, "(UID FLAGS)").await?;
        let most = self.provider.shared.whole_bytes;
        let message = self.section(id, "", most).await?;
        let message = message.ok_or_else(|| failed("imap_response_unreadable"))?;
        if message.len() >= most {
            return Err(MailProviderError::TooLarge);
        }
        let (parts, complete) = structure::of_message(&message);
        Ok(Files {
            parts,
            complete,
            message: Some(message),
            _turn: Some(turn),
        })
    }

    async fn structure(&mut self, id: &Uid<'_>) -> Result<Vec<Part>, MailProviderError> {
        let mail = self.one(id, "(UID FLAGS BODYSTRUCTURE)").await?;
        // Also when the parser skipped a structure it cannot read.
        mail.structure
            .ok_or_else(|| failed("imap_response_unreadable"))
    }

    /// The section `section` of the mail, or the whole message when it is
    /// empty: its first `most` bytes at most, left unread.
    async fn section(
        &mut self,
        id: &Uid<'_>,
        section: &str,
        most: usize,
    ) -> Result<Option<Vec<u8>>, MailProviderError> {
        let items = format!("(UID FLAGS BODY.PEEK[{section}]<0.{most}>)");
        let mail = self.connection.fetch_content(id.uid, &items).await?;
        Ok(mail.ok_or(MailProviderError::NotFound)?.content)
    }

    /// The `Content-ID`s of `parts` that the HTML of the mail refers to.
    async fn referred(
        &mut self,
        id: &Uid<'_>,
        mail: &Files,
    ) -> Result<BTreeSet<String>, MailProviderError> {
        let parts = &mail.parts;
        let candidates = parts.iter().filter(|part| part.mime == "text/html");
        let body = domain::html_body(candidates.map(|part| HtmlPart {
            part,
            attachment: part.attachment,
            named: part.name.is_some(),
        }));
        let mut texts = Vec::new();
        let mut left = HTML_MAX_BYTES;
        for part in body.into_iter().take(HTML_SECTIONS) {
            if left == 0 {
                break;
            }
            let raw = match &mail.message {
                Some(message) => message.get(part.range.clone()).map(|raw| {
                    let raw = &raw[..raw.len().min(left)];
                    Cow::Borrowed(raw)
                }),
                None => match self.section(id, &part.section, left).await {
                    Ok(raw) => raw.map(Cow::Owned),
                    // The images are then listed as files.
                    Err(error) if is_unreadable(&error) => return Ok(BTreeSet::new()),
                    Err(error) => return Err(error),
                },
            };
            let Some(raw) = raw else {
                continue;
            };
            left = left.saturating_sub(raw.len());
            texts.extend(part.text(&raw));
        }
        let cids: Vec<String> = parts
            .iter()
            .filter_map(|part| part.content_id.clone())
            .collect();
        Ok(domain::referred_cids(&texts.join("\n"), &cids))
    }

    async fn attachments(
        &mut self,
        id: &ProviderMailId,
        turn: &mut WholeTurn,
    ) -> Result<Option<ListedAttachments>, MailProviderError> {
        let uid = Uid::parse(id)?;
        let Some(mail) = self.files(&uid, turn).await? else {
            return Ok(None);
        };
        let shows_an_image = |part: &Part| {
            part.is_file() && part.mime.starts_with("image/") && part.content_id.is_some()
        };
        let referred = match mail.parts.iter().any(shows_an_image) {
            true => self.referred(&uid, &mail).await?,
            false => BTreeSet::new(),
        };
        let complete = mail.complete;
        let files = mail.parts.into_iter().filter(Part::is_file);
        let files = files
            .filter_map(|part| {
                Some(ports::ListedAttachment {
                    // Longer than an identifier only past hundreds of levels.
                    id: AttachmentId::new(part.section.as_str()).ok()?,
                    size: Some(part.size()),
                    in_html: part
                        .content_id
                        .as_ref()
                        .is_some_and(|cid| referred.contains(cid)),
                    cloud_link: false,
                    name: part.name,
                    mime: part.mime,
                })
            })
            .collect();
        Ok(Some(ListedAttachments { files, complete }))
    }

    async fn attachment(
        &mut self,
        id: &ProviderMailId,
        attachment: &AttachmentId,
        max: usize,
        turn: &mut WholeTurn,
    ) -> Result<Option<AttachmentContent>, MailProviderError> {
        let uid = Uid::parse(id)?;
        let Some(mail) = self.files(&uid, turn).await? else {
            return Ok(None);
        };
        // A command names the section of the parts just read, never the
        // text the client gave.
        let Some(part) = mail
            .parts
            .iter()
            .find(|part| part.is_file() && part.section == attachment.as_str())
        else {
            return Ok(Some(AttachmentContent::Gone));
        };
        let unreadable = || failed("imap_response_unreadable");
        let raw = match &mail.message {
            Some(message) => Cow::Borrowed(message.get(part.range.clone()).ok_or_else(unreadable)?),
            None => {
                // One byte more than the content may take tells a section cut.
                let most = structure::most_encoded(max, part.encoding).saturating_add(1);
                let raw = self.section(&uid, &part.section, most).await?;
                let raw = raw.ok_or_else(unreadable)?;
                // Cut: what it decodes to is not the file.
                if raw.len() >= most {
                    return Ok(Some(AttachmentContent::TooLarge));
                }
                Cow::Owned(raw)
            }
        };
        let decoded = match part.encoding.decode(&raw) {
            Cow::Owned(decoded) => Some(decoded),
            Cow::Borrowed(_) => None,
        };
        let bytes = decoded.unwrap_or_else(|| raw.into_owned());
        Ok(Some(match bytes.len() > max {
            true => AttachmentContent::TooLarge,
            false => AttachmentContent::Bytes(bytes),
        }))
    }

    /// On Bridge, the tool's labels of every mail that has one.
    async fn labels(&mut self) -> Result<Arc<Labels>, MailProviderError> {
        if let Some((labels, read)) = &self.slot.labels
            && read.elapsed() < FRESH
        {
            return Ok(labels.clone());
        }
        let folders = self.folders().await?;
        Ok(self.read_labels(&folders).await?.0)
    }

    /// Reads the tool's labels, and gives the folders read. `None` in place
    /// of them when one was gone.
    async fn read_labels(
        &mut self,
        folders: &Folders,
    ) -> Result<(Arc<Labels>, Option<Vec<(String, Opened)>>), MailProviderError> {
        let index = self.provider.shared.index(self.provider.account).await;
        let mut labels = Labels::new();
        let mut walked = Some(Vec::new());
        for (label, tag) in folders.tool_labels() {
            let read = index::read(&index, &mut self.connection, label.name()).await;
            let (opened, folder) = match read {
                Err(MailProviderError::NotFound) => {
                    walked = None;
                    continue;
                }
                read => read?,
            };
            if let Some(walked) = &mut walked {
                walked.push((label.name().to_owned(), opened));
            }
            for id in folder.mails.values().filter_map(|m| m.internal.as_ref()) {
                labels.entry(id.clone()).or_default().push(tag.clone());
            }
        }
        let labels = Arc::new(labels);
        self.slot.labels = Some((labels.clone(), Instant::now()));
        Ok((labels, walked))
    }

    /// On Bridge, the mails under each of the tool's labels, by the id they
    /// have in the folder where they sit, at most `limit` in all, and
    /// whether that is all of them.
    async fn labelled(
        &mut self,
        limit: usize,
    ) -> Result<(Vec<(ToolTag, HashSet<ProviderMailId>)>, bool), MailProviderError> {
        let folders = self.list_folders().await?;
        let (labels, walked) = self.read_labels(&folders).await?;
        let mut found: Vec<(ToolTag, HashSet<ProviderMailId>)> = Vec::new();
        let Some(mut walked) = walked else {
            return Ok((found, false));
        };
        if labels.is_empty() {
            let settled = self.settled(&folders, &walked).await?;
            return Ok((found, settled));
        }
        let index = self.provider.shared.index(self.provider.account).await;
        let mut left = limit;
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
            walked.push((mailbox.to_owned(), opened));
        }
        let settled = self.settled(&folders, &walked).await?;
        Ok((found, settled))
    }

    /// Whether tags can be kept as keywords on this server.
    async fn takes_keywords(&mut self) -> Result<bool, MailProviderError> {
        if let Some(known) = self.slot.keywords {
            return Ok(known);
        }
        let takes = self.connection.select("INBOX").await?.takes_keywords;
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
            walked.push((mailbox.to_owned(), opened.clone()));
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
            walked.push((mailbox.to_owned(), opened));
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
        // Another client may have moved it since the folder was opened: a
        // server goes on showing it there.
        self.connection.forget();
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
            (Err(MailProviderError::NotFound), Some(key)) => {
                let found = self.locate_by_key(key).await;
                if found == Err(MailProviderError::NotFound) && self.is_renumbered(id).await? {
                    // Perhaps a Bridge that is filling its mailbox again:
                    // only the inventory may tell that the mail is gone.
                    return Err(failed("imap_folder_renumbered"));
                }
                found
            }
            (Err(error), _) => Err(error),
        }
    }

    /// Whether the folder of `id` is gone, or was made anew since.
    async fn is_renumbered(&mut self, id: &ProviderMailId) -> Result<bool, MailProviderError> {
        let Ok(id) = Uid::parse(id) else {
            return Ok(false);
        };
        let folders = self.folders().await?;
        if !matches!(folders.place(id.mailbox), Some(Place::At(_))) {
            return Ok(true);
        }
        match self.connection.stay_in(id.mailbox).await {
            Err(MailProviderError::NotFound) => Ok(true),
            Err(error) if is_forbidden(&error) => Ok(false),
            opened => Ok(opened?.uid_validity != id.validity),
        }
    }

    /// Selects the folder of `id` and reads `items` of the mail. What
    /// [`open`](Self::open) and [`one`](Self::one) do, to write.
    async fn select(
        &mut self,
        id: &Uid<'_>,
        items: &str,
    ) -> Result<(Location, Opened, FetchedItems), MailProviderError> {
        let mut folders = self.folders().await?;
        if folders.place(id.mailbox).is_none() {
            folders = self.list_folders().await?;
        }
        let Some(Place::At(location)) = folders.place(id.mailbox) else {
            return Err(MailProviderError::NotFound);
        };
        let opened = match self.connection.select(id.mailbox).await {
            Err(error) if is_forbidden(&error) => return Err(MailProviderError::NotFound),
            opened => opened?,
        };
        if opened.uid_validity != id.validity {
            return Err(MailProviderError::NotFound);
        }
        let mail = self.connection.fetch(&[id.uid], items).await?;
        let mail = mail.into_values().next().filter(|mail| !mail.has(DELETED));
        let mail = mail.ok_or(MailProviderError::NotFound)?;
        Ok((location.clone(), opened, mail))
    }

    async fn move_to(
        &mut self,
        id: &ProviderMailId,
        to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        let to = match to {
            Move::Inbox => Location::Inbox,
            Move::Archive => Location::Archive,
            Move::Junk => Location::Junk,
            Move::Trash => Location::Trash,
            Move::Folder(path) => Location::Folder(path.clone()),
        };
        let uid = Uid::parse(id)?;
        // A server answers `OK` to a move of nothing: the mail is read first.
        let (location, ..) = self.select(&uid, "(UID FLAGS)").await?;
        if location == to {
            return Ok(id.clone());
        }
        let target = self.target(&to).await?;
        let moved = self.connection.move_mail(uid.uid, &target).await;
        if moved.is_err() {
            // The folder may be gone: read them again at the next try.
            self.slot.folders = None;
        }
        let (validity, new) = moved?;
        Ok(id_of(validity, new, &target))
    }

    /// The folder for `location`, made when it is missing. The selected
    /// mailbox stays so.
    async fn target(&mut self, location: &Location) -> Result<String, MailProviderError> {
        let folders = self.folders().await?;
        if let Some(name) = folders.target(location) {
            return Ok(name.to_owned());
        }
        let folders = self.list_folders().await?;
        if let Some(name) = folders.target(location) {
            return Ok(name.to_owned());
        }
        let missing = folders.missing(location);
        let (folders, refused) = self.make(missing).await?;
        match folders.target(location) {
            Some(name) => Ok(name.to_owned()),
            None => Err(refused),
        }
    }

    /// Makes folders, and reads the list again: whatever the server
    /// answered, it tells whether they are there. Gives also the error for
    /// when they are not.
    async fn make(
        &mut self,
        names: Option<Vec<String>>,
    ) -> Result<(Arc<Folders>, MailProviderError), MailProviderError> {
        let mut refused = rejected("imap_folder_missing");
        for name in names.unwrap_or_default() {
            if !self.connection.create(&name).await? {
                refused = unavailable("imap_no");
            }
        }
        Ok((self.list_folders().await?, refused))
    }

    /// Puts `wanted` on a mail in place of every other mark of the tool of
    /// the same `kind`. `Unsupported` when that takes a change to the
    /// keywords in a folder that takes none.
    async fn mark(
        &mut self,
        id: &ProviderMailId,
        wanted: Option<&ToolTag>,
        kind: fn(&ToolTag) -> bool,
    ) -> Result<LockWritten, MailProviderError> {
        let uid = Uid::parse(id)?;
        if self.connection.bridge {
            self.label(&uid, wanted, kind).await?;
            return Ok(LockWritten::Yes);
        }
        let (_, opened, mail) = self.select(&uid, "(UID FLAGS)").await?;
        let added = wanted
            .map(tags::keyword_for)
            .filter(|keyword| !mail.has(keyword));
        let others: Vec<&str> = mail
            .flags
            .iter()
            .filter(|flag| {
                tags::from_keyword(flag)
                    .is_some_and(|tag| kind(&tag) && !wanted.is_some_and(|w| w.is(&tag)))
            })
            .map(String::as_str)
            .collect();
        if added.is_none() && others.is_empty() {
            return Ok(LockWritten::Yes);
        }
        // A folder may refuse them alone: a shared one, for instance.
        if !opened.takes_keywords {
            return Ok(LockWritten::Unsupported);
        }
        if let Some(keyword) = added {
            self.connection.store(uid.uid, true, &keyword).await?;
        }
        if !others.is_empty() {
            let others = others.join(" ");
            self.connection.store(uid.uid, false, &others).await?;
        }
        Ok(LockWritten::Yes)
    }

    /// [`mark`](Self::mark) on Bridge, with labels.
    async fn label(
        &mut self,
        id: &Uid<'_>,
        wanted: Option<&ToolTag>,
        kind: fn(&ToolTag) -> bool,
    ) -> Result<(), MailProviderError> {
        let (_, _, mail) = self.select(id, INTERNAL_ITEMS).await?;
        let internal = headers::first(&headers::parse(mail.content()), index::INTERNAL_ID)
            .map(str::to_owned)
            .ok_or_else(|| failed("imap_internal_id_missing"))?;
        let folders = self.list_folders().await?;
        let mut held = Vec::new();
        for (label, tag) in folders.tool_labels().filter(|(_, tag)| kind(tag)) {
            match self.under(&label, &internal).await {
                Err(MailProviderError::NotFound) => {}
                found => held.extend(found?.into_iter().map(|at| (label.clone(), tag, at))),
            }
        }

        if let Some(wanted) = wanted {
            let same = held.iter().position(|(_, tag, _)| wanted.is(tag));
            if let Some(same) = same {
                let (label, _, at) = held.swap_remove(same);
                if at.deleted {
                    // A removal cut halfway: the label is wanted again.
                    self.select_label(&label, &at).await?;
                    self.connection.store(at.uid, false, DELETED).await?;
                }
            } else {
                let target = self.label_for(&folders, wanted).await?;
                match held.iter().position(|(_, _, at)| !at.deleted) {
                    Some(other) => {
                        let (label, _, at) = held.swap_remove(other);
                        self.select_label(&label, &at).await?;
                        self.connection.move_mail(at.uid, target.name()).await?;
                    }
                    None => {
                        self.select(id, "(UID FLAGS)").await?;
                        self.connection.copy_mail(id.uid, &target).await?;
                    }
                }
            }
        }
        for (label, _, at) in held {
            match self.connection.unlabel(&label, at.validity, at.uid).await {
                // The label itself is gone, or was made anew.
                Err(MailProviderError::NotFound) => {
                    return Err(unavailable("imap_mailbox_changed"));
                }
                done => done?,
            }
        }
        Ok(())
    }

    async fn select_label(
        &mut self,
        label: &ToolLabel,
        at: &Labelled,
    ) -> Result<(), MailProviderError> {
        match self.connection.select(label.name()).await {
            Ok(opened) if opened.uid_validity == at.validity => Ok(()),
            Ok(_) | Err(MailProviderError::NotFound) => Err(unavailable("imap_mailbox_changed")),
            Err(error) => Err(error),
        }
    }

    /// The label folder for `tag`, made when it is missing.
    async fn label_for(
        &mut self,
        folders: &Folders,
        tag: &ToolTag,
    ) -> Result<ToolLabel, MailProviderError> {
        if let Some(label) = folders.label(tag) {
            return Ok(label);
        }
        let (folders, refused) = self.make(folders.missing_label(tag)).await?;
        folders.label(tag).ok_or(refused)
    }

    /// Where the mail Bridge calls `internal` is under a label, flagged as
    /// deleted or not.
    async fn under(
        &mut self,
        label: &ToolLabel,
        internal: &str,
    ) -> Result<Vec<Labelled>, MailProviderError> {
        let index = self.provider.shared.index(self.provider.account).await;
        let (opened, folder) = index::read(&index, &mut self.connection, label.name()).await?;
        let is_it = |id: Option<&str>| id == Some(internal);
        let mut found: Vec<(u32, bool)> = folder
            .mails
            .iter()
            .filter(|(_, mail)| is_it(mail.internal.as_deref()))
            .map(|(uid, _)| (*uid, false))
            .collect();
        if opened.exists > 0 {
            let deleted = self.connection.search("DELETED").await?;
            let deleted = self.connection.fetch(&deleted, INTERNAL_ITEMS).await?;
            found.extend(deleted.iter().filter_map(|(uid, mail)| {
                let headers = headers::parse(mail.content());
                is_it(headers::first(&headers, index::INTERNAL_ID)).then_some((*uid, true))
            }));
        }
        let validity = opened.uid_validity;
        let at = |(uid, deleted)| Labelled {
            validity,
            uid,
            deleted,
        };
        Ok(found.into_iter().map(at).collect())
    }

    async fn set_read(&mut self, id: &ProviderMailId, read: bool) -> Result<(), MailProviderError> {
        let uid = Uid::parse(id)?;
        let (_, _, mail) = self.select(&uid, "(UID FLAGS)").await?;
        if mail.has(SEEN) == read {
            return Ok(());
        }
        self.connection.store(uid.uid, read, SEEN).await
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
                walked.push((mailbox.to_owned(), folder.opened.clone()));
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

    async fn fetch_html(&self, id: &ProviderMailId) -> Result<Option<MailHtml>, MailProviderError> {
        work!(self, work => work.fetch_html(id))
    }

    async fn attachments(
        &self,
        id: &ProviderMailId,
    ) -> Result<ListedAttachments, MailProviderError> {
        work_in_turn!(self, work, turn => work.attachments(id, &mut turn))
    }

    async fn attachment(
        &self,
        id: &ProviderMailId,
        attachment: &AttachmentId,
        max: usize,
    ) -> Result<AttachmentContent, MailProviderError> {
        work_in_turn!(self, work, turn => work.attachment(id, attachment, max, &mut turn))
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
        id: &ProviderMailId,
        _from: &Location,
        to: &Move,
    ) -> Result<ProviderMailId, MailProviderError> {
        write!(self, work => work.move_to(id, to))
    }

    async fn set_tag(
        &self,
        id: &ProviderMailId,
        tag: Option<&TagKey>,
    ) -> Result<(), MailProviderError> {
        let tag = tag.map(|key| ToolTag::Key(key.as_str().to_owned()));
        let kind = |tag: &ToolTag| matches!(tag, ToolTag::Key(_));
        // A folder that takes no keyword does not stop the sorting.
        let _ = write!(self, work => work.mark(id, tag.as_ref(), kind))?;
        Ok(())
    }

    async fn set_locked(
        &self,
        id: &ProviderMailId,
        locked: bool,
    ) -> Result<LockWritten, MailProviderError> {
        let lock = locked.then_some(ToolTag::Lock);
        let kind = |tag: &ToolTag| matches!(tag, ToolTag::Lock);
        write!(self, work => work.mark(id, lock.as_ref(), kind))
    }

    async fn set_read(&self, id: &ProviderMailId, read: bool) -> Result<(), MailProviderError> {
        write!(self, work => work.set_read(id, read))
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
