//! One IMAP connection: opening it, and the commands the adapter sends.
//!
//! Every command has a time limit. A connection whose last command did not
//! get its answer is in an unknown state: it is marked broken and dropped.

use std::collections::BTreeMap;
use std::time::Duration;

use async_imap::error::Error;
use async_imap::imap_proto::{
    AttributeValue, Capability, MailboxDatum, NameAttribute, Response, ResponseCode, Status,
    rfc4315::UidSetMember,
};
use async_imap::{Client, Session};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ports::MailProviderError;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::error::{failed, rejected, unavailable};
use crate::folders::{RawFolder, Role, ToolLabel};
use crate::nesting::Shallow;
use crate::settings::{Fingerprint, ImapSettings, TlsMode};
use crate::structure::{self, Part};
use crate::tls::{self, TlsFailure};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// A file of a mail may be large.
const CONTENT_TIMEOUT: Duration = Duration::from_secs(120);

/// How many mails one `FETCH` asks for.
const FETCH_BATCH: usize = 500;

/// What Bridge's IMAP server says in its greeting.
const BRIDGE_GREETING: &str = "gluon session ID";

/// An encrypted stream to the server.
pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug> Stream for T {}

/// A connection before the login.
pub(crate) struct Greeted {
    pub client: Client<Box<dyn Stream>>,
    pub bridge: bool,
}

/// Opens connections; tests give their own.
#[async_trait]
pub(crate) trait Dial: Send + Sync {
    async fn dial(&self, settings: &ImapSettings) -> Result<Greeted, DialError>;
}

/// Why there is no connection.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DialError {
    /// The server's certificate is not the one to accept: this one, when it
    /// showed any.
    Certificate(Option<Fingerprint>),
    Other(MailProviderError),
}

impl From<MailProviderError> for DialError {
    fn from(error: MailProviderError) -> Self {
        Self::Other(error)
    }
}

impl From<DialError> for MailProviderError {
    fn from(error: DialError) -> Self {
        match error {
            DialError::Certificate(_) => unavailable("imap_certificate_refused"),
            DialError::Other(error) => error,
        }
    }
}

/// Opens an encrypted connection over TCP.
pub(crate) struct Network;

#[async_trait]
impl Dial for Network {
    async fn dial(&self, settings: &ImapSettings) -> Result<Greeted, DialError> {
        timeout(CONNECT_TIMEOUT, dial(settings))
            .await
            .map_err(|_| unavailable("imap_timeout"))?
    }
}

async fn dial(settings: &ImapSettings) -> Result<Greeted, DialError> {
    let tcp = TcpStream::connect((settings.host.as_str(), settings.port))
        .await
        .map_err(|_| unavailable("imap_unreachable"))?;
    // The crate writes a command in several pieces: each would wait for
    // the acknowledgement of the one before.
    tcp.set_nodelay(true)
        .map_err(|_| unavailable("imap_unreachable"))?;
    match settings.tls {
        TlsMode::Tls => Ok(greet(encrypt(tcp, settings).await?).await?),
        TlsMode::StartTls => {
            let mut client = Client::new(tcp);
            let bridge = greeting(&mut client).await?;
            client
                .run_command_and_check_ok("STARTTLS", None)
                .await
                .map_err(|error| match error {
                    Error::No(_) | Error::Bad(_) => rejected("imap_starttls_missing"),
                    error => MailProviderError::from(CommandError::from(error)),
                })?;
            // What came before TLS is dropped with the client: nothing
            // sent in clear can pass for an answer.
            let stream = encrypt(client.into_inner(), settings).await?;
            Ok(Greeted {
                client: shallow_client(stream),
                bridge,
            })
        }
    }
}

async fn encrypt(tcp: TcpStream, settings: &ImapSettings) -> Result<Box<dyn Stream>, DialError> {
    match tls::connect(tcp, &settings.host, settings.certificate).await {
        Ok(stream) => Ok(Box::new(stream)),
        Err(TlsFailure::Certificate(shown)) => Err(DialError::Certificate(shown)),
        Err(TlsFailure::Transport) => Err(unavailable("imap_unreachable").into()),
    }
}

/// Reads the greeting of a server on an encrypted stream.
pub(crate) async fn greet(stream: Box<dyn Stream>) -> Result<Greeted, MailProviderError> {
    let mut client = shallow_client(stream);
    let bridge = greeting(&mut client).await?;
    Ok(Greeted { client, bridge })
}

/// A client that reads answers of a bounded depth.
fn shallow_client(stream: Box<dyn Stream>) -> Client<Box<dyn Stream>> {
    Client::new(Box::new(Shallow::new(stream)))
}

/// Whether the greeting is Bridge's.
async fn greeting<T: Stream>(client: &mut Client<T>) -> Result<bool, MailProviderError> {
    let answer = client
        .read_response()
        .await
        .map_err(|_| unavailable("imap_unreachable"))?
        .ok_or_else(|| unavailable("imap_unreachable"))?;
    match answer.parsed() {
        Response::Data {
            status: Status::Ok,
            outcome,
            ..
        } => Ok(outcome
            .information
            .as_deref()
            .is_some_and(|text| text.contains(BRIDGE_GREETING))),
        _ => Err(unavailable("imap_unreachable")),
    }
}

/// Why a login did not work.
pub(crate) enum LoginFailure {
    /// The server refused it, with its answer.
    Refused(String),
    Other(MailProviderError),
}

/// An open mailbox.
#[derive(Clone, Debug)]
pub(crate) struct Opened {
    pub uid_validity: u32,
    pub uid_next: Option<u32>,
    pub exists: u32,
    /// Whether a client may create keywords there. Told by `SELECT` only.
    pub takes_keywords: bool,
}

/// A connection after the login.
pub(crate) struct Connection {
    session: Session<Box<dyn Stream>>,
    pub bridge: bool,
    pub broken: bool,
    opened: Option<(String, Opened)>,
}

impl Connection {
    pub(crate) async fn login(
        greeted: Greeted,
        username: &str,
        password: &str,
    ) -> Result<Self, LoginFailure> {
        let login = greeted.client.login(username, password);
        match timeout(COMMAND_TIMEOUT, login).await {
            Ok(Ok(session)) => Ok(Self {
                session,
                bridge: greeted.bridge,
                broken: false,
                opened: None,
            }),
            // `BAD`: the server cannot take these credentials.
            Ok(Err((Error::No(text) | Error::Bad(text), _))) => Err(LoginFailure::Refused(text)),
            Ok(Err((error, _))) => Err(LoginFailure::Other(CommandError::from(error).into())),
            Err(_) => Err(LoginFailure::Other(unavailable("imap_timeout"))),
        }
    }

    /// Sends one command and hands every answer to `on`, up to its end.
    ///
    /// The crate's own `LIST`, `SEARCH`, `FETCH` and `NOOP` stop at the end
    /// of the stream or at a refusal as if the answer were whole: a lost
    /// connection would read as an empty mailbox. Here only a tagged `OK`
    /// ends an answer; `on` gets that one too, for its code.
    async fn run(
        &mut self,
        command: &str,
        on: impl FnMut(&Response<'_>) + Send,
    ) -> Result<(), CommandError> {
        self.run_within(command, COMMAND_TIMEOUT, on).await
    }

    /// [`run`](Self::run) with another time limit.
    async fn run_within(
        &mut self,
        command: &str,
        limit: Duration,
        mut on: impl FnMut(&Response<'_>) + Send,
    ) -> Result<(), CommandError> {
        // Until the answer is read, and if the caller goes away meanwhile.
        self.broken = true;
        let session = &mut self.session;
        let answer = async {
            let tag = session.run_command(command).await?;
            loop {
                let answer = session.read_response().await?;
                let answer = answer.as_ref().ok_or(CommandError::Lost)?.parsed();
                match answer {
                    Response::Done {
                        tag: done,
                        status,
                        outcome,
                    } if *done == tag => {
                        return match status {
                            Status::Ok => {
                                on(answer);
                                Ok(())
                            }
                            // The crate leaves the codes it does not know in
                            // the text.
                            Status::No
                                if outcome.information.as_deref().is_some_and(|text| {
                                    text.to_uppercase().contains("[NOPERM]")
                                }) =>
                            {
                                Err(CommandError::Forbidden)
                            }
                            Status::No => Err(CommandError::No),
                            Status::Bad => Err(CommandError::Bad),
                            _ => Err(CommandError::Unreadable),
                        };
                    }
                    other => on(other),
                }
            }
        };
        let result = timeout(limit, answer)
            .await
            .unwrap_or(Err(CommandError::Timeout));
        self.broken = !matches!(
            result,
            Ok(()) | Err(CommandError::No | CommandError::Forbidden | CommandError::Bad)
        );
        result
    }

    /// Makes the next read open its folder again.
    pub(crate) fn forget(&mut self) {
        self.opened = None;
    }

    pub(crate) async fn noop(&mut self) -> Result<(), MailProviderError> {
        Ok(self.run("NOOP", |_| {}).await?)
    }

    pub(crate) async fn folders(&mut self) -> Result<Vec<RawFolder>, MailProviderError> {
        let mut folders = Vec::new();
        self.run("LIST \"\" \"*\"", |answer| {
            if let Response::MailboxData(MailboxDatum::List(folder)) = answer {
                folders.push(RawFolder {
                    name: unescaped(&folder.name),
                    delimiter: folder
                        .delimiter
                        .as_ref()
                        .and_then(|d| unescaped(d).chars().next()),
                    selectable: !folder.name_attributes.iter().any(is_closed),
                    role: folder.name_attributes.iter().find_map(role),
                });
            }
        })
        .await?;
        Ok(folders)
    }

    /// Opens `mailbox` read-only, again if it is already open: that is how
    /// new mail shows.
    pub(crate) async fn examine(&mut self, mailbox: &str) -> Result<Opened, MailProviderError> {
        let opened = self.open("EXAMINE", mailbox).await?;
        self.opened = Some((mailbox.to_owned(), opened.clone()));
        Ok(opened)
    }

    /// Opens `mailbox` to write in it. Not kept as the open one: the next
    /// read opens it again, and sees what the write did. A mailbox opened
    /// read-only may announce no permanent flag at all: only this tells
    /// whether it takes keywords.
    pub(crate) async fn select(&mut self, mailbox: &str) -> Result<Opened, MailProviderError> {
        self.open("SELECT", mailbox).await
    }

    async fn open(&mut self, verb: &str, mailbox: &str) -> Result<Opened, MailProviderError> {
        self.opened = None;
        let command = format!("{verb} {}", mailbox_name(mailbox)?);
        let (mut uid_validity, mut uid_next, mut exists) = (None, None, None);
        let mut takes_keywords = false;
        let opened = self
            .run(&command, |answer| match (answer, code(answer)) {
                (_, Some(ResponseCode::UidValidity(value))) => uid_validity = Some(*value),
                (_, Some(ResponseCode::UidNext(value))) => uid_next = Some(*value),
                (_, Some(ResponseCode::PermanentFlags(flags))) => {
                    takes_keywords = flags.iter().any(|flag| flag == "\\*");
                }
                (Response::MailboxData(MailboxDatum::Exists(value)), _) => exists = Some(*value),
                _ => {}
            })
            .await;
        if matches!(opened, Err(CommandError::No)) {
            // Also the answer of a server in trouble, Bridge included. Only
            // the list tells that the folder is gone.
            let listed = self.folders().await?;
            if !listed.iter().any(|f| f.selectable && f.name == mailbox) {
                return Err(MailProviderError::NotFound);
            }
        }
        opened?;
        Ok(Opened {
            uid_validity: uid_validity.ok_or_else(|| failed("imap_uidvalidity_missing"))?,
            uid_next,
            exists: exists.ok_or(CommandError::Unreadable)?,
            takes_keywords,
        })
    }

    /// Opens `mailbox` unless it is the one open.
    pub(crate) async fn stay_in(&mut self, mailbox: &str) -> Result<Opened, MailProviderError> {
        match &self.opened {
            Some((name, opened)) if name == mailbox => Ok(opened.clone()),
            _ => self.examine(mailbox).await,
        }
    }

    /// The UIDs matching `query` in the open mailbox, in order.
    pub(crate) async fn search(&mut self, query: &str) -> Result<Vec<u32>, MailProviderError> {
        let mut uids: Vec<u32> = Vec::new();
        self.run(&format!("UID SEARCH {query}"), |answer| {
            if let Response::MailboxData(MailboxDatum::Search(found)) = answer {
                uids.extend(found);
            }
        })
        .await?;
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// Reads `items` of the mails `uids` of the open mailbox, each once. A
    /// mail gone meanwhile is left out.
    pub(crate) async fn fetch(
        &mut self,
        uids: &[u32],
        items: &str,
    ) -> Result<BTreeMap<u32, FetchedItems>, MailProviderError> {
        let mut mails = BTreeMap::new();
        for batch in uids.chunks(FETCH_BATCH) {
            let set = uid_set(batch);
            let found = self.fetch_set(&set, items, COMMAND_TIMEOUT).await?;
            mails.extend(found);
        }
        // A server may add news of mails that were not asked for.
        mails.retain(|uid, _| uids.binary_search(uid).is_ok());
        Ok(mails)
    }

    /// Whether the server has `MOVE` (RFC 6851).
    pub(crate) async fn can_move(&mut self) -> Result<bool, MailProviderError> {
        let mut can = false;
        self.run("CAPABILITY", |answer| {
            if let Response::Capabilities(all) = answer {
                can |= all.iter().any(
                    |one| matches!(one, Capability::Atom(name) if name.eq_ignore_ascii_case("MOVE")),
                );
            }
        })
        .await?;
        Ok(can)
    }

    /// Makes the folder `name`, and subscribes to it, for the clients that
    /// show only those. `false` when the server refused: it may be there
    /// already.
    pub(crate) async fn create(&mut self, name: &str) -> Result<bool, MailProviderError> {
        let name = mailbox_name(name)?;
        match self.run(&format!("CREATE {name}"), |_| {}).await {
            Ok(()) => {}
            Err(CommandError::No | CommandError::Forbidden | CommandError::Bad) => {
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        }
        match self.run(&format!("SUBSCRIBE {name}"), |_| {}).await {
            Ok(()) | Err(CommandError::No | CommandError::Forbidden | CommandError::Bad) => {
                Ok(true)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Moves the mail `uid` of the selected mailbox to `target`, and gives
    /// its `UIDVALIDITY` and UID there. Sent once: when the outcome is
    /// unknown, `Unavailable`.
    pub(crate) async fn move_mail(
        &mut self,
        uid: u32,
        target: &str,
    ) -> Result<(u32, u32), MailProviderError> {
        self.transfer("MOVE", uid, target).await
    }

    /// Copies the mail `uid` of the selected mailbox to `label`, as
    /// [`move_mail`](Self::move_mail) moves it.
    pub(crate) async fn copy_mail(
        &mut self,
        uid: u32,
        label: &ToolLabel,
    ) -> Result<(u32, u32), MailProviderError> {
        self.transfer("COPY", uid, label.name()).await
    }

    async fn transfer(
        &mut self,
        verb: &str,
        uid: u32,
        target: &str,
    ) -> Result<(u32, u32), MailProviderError> {
        let command = format!("UID {verb} {uid} {}", mailbox_name(target)?);
        let mut new = None;
        let done = self
            .run(&command, |answer| {
                if let Some(ResponseCode::CopyUid(validity, from, to)) = code(answer)
                    && only(from) == Some(uid)
                {
                    new = only(to).map(|to| (*validity, to));
                }
            })
            .await;
        match done {
            // `OK` is also the answer for a mail that is gone.
            Ok(()) => new.ok_or_else(|| unavailable("imap_move_unconfirmed")),
            Err(CommandError::Unreadable) => Err(unavailable("imap_move_unconfirmed")),
            Err(error) => Err(error.into()),
        }
    }

    /// Adds `flags` to the mail `uid` of the selected mailbox, or takes them
    /// off.
    pub(crate) async fn store(
        &mut self,
        uid: u32,
        add: bool,
        flags: &str,
    ) -> Result<(), MailProviderError> {
        let sign = if add { '+' } else { '-' };
        let command = format!("UID STORE {uid} {sign}FLAGS.SILENT ({flags})");
        Ok(self.run(&command, |_| {}).await?)
    }

    /// Takes the mail `uid` out of one of the tool's labels. The only
    /// `EXPUNGE` of the adapter: on Bridge it removes the label, and the
    /// mail stays where it is. `NotFound` when the label is no longer the
    /// one `uid` is of.
    pub(crate) async fn unlabel(
        &mut self,
        label: &ToolLabel,
        validity: u32,
        uid: u32,
    ) -> Result<(), MailProviderError> {
        if self.select(label.name()).await?.uid_validity != validity {
            return Err(MailProviderError::NotFound);
        }
        self.store(uid, true, "\\Deleted").await?;
        Ok(self.run(&format!("UID EXPUNGE {uid}"), |_| {}).await?)
    }

    /// [`fetch`](Self::fetch) of one mail, for content that may be large.
    pub(crate) async fn fetch_content(
        &mut self,
        uid: u32,
        items: &str,
    ) -> Result<Option<FetchedItems>, MailProviderError> {
        let set = uid.to_string();
        let found = self.fetch_set(&set, items, CONTENT_TIMEOUT);
        Ok(found.await?.remove(&uid))
    }

    async fn fetch_set(
        &mut self,
        set: &str,
        items: &str,
        limit: Duration,
    ) -> Result<BTreeMap<u32, FetchedItems>, MailProviderError> {
        let mut mails: BTreeMap<u32, FetchedItems> = BTreeMap::new();
        let command = format!("UID FETCH {set} {items}");
        self.run_within(&command, limit, |answer| {
            if let Response::Fetch(_, values) = answer
                && let Some(uid) = values.iter().find_map(|value| match value {
                    AttributeValue::Uid(uid) => Some(*uid),
                    _ => None,
                })
            {
                mails.entry(uid).or_default().add(values);
            }
        })
        .await?;
        Ok(mails)
    }
}

/// What was read of a mail. A server may tell it in several answers.
#[derive(Debug, Default)]
pub(crate) struct FetchedItems {
    pub flags: Vec<String>,
    pub internal_date: Option<DateTime<Utc>>,
    /// The bytes asked for: some header fields, or the message.
    pub content: Option<Vec<u8>>,
    pub structure: Option<Vec<Part>>,
}

impl FetchedItems {
    fn add(&mut self, values: &[AttributeValue<'_>]) {
        for value in values {
            match value {
                AttributeValue::Flags(flags) => {
                    self.flags = flags.iter().map(|flag| flag.to_string()).collect();
                }
                AttributeValue::InternalDate(date) => {
                    self.internal_date =
                        DateTime::parse_from_str(date.trim(), "%d-%b-%Y %H:%M:%S %z")
                            .ok()
                            .map(|at| at.with_timezone(&Utc));
                }
                AttributeValue::BodySection { data, .. } => {
                    self.content = data.as_ref().map(|data| data.to_vec());
                }
                AttributeValue::BodyStructure(body) => {
                    self.structure = Some(structure::parts(body));
                }
                _ => {}
            }
        }
    }

    /// Whether the mail has a flag or a keyword, whatever the case.
    pub(crate) fn has(&self, flag: &str) -> bool {
        self.flags
            .iter()
            .any(|held| held.eq_ignore_ascii_case(flag))
    }

    pub(crate) fn content(&self) -> &[u8] {
        self.content.as_deref().unwrap_or_default()
    }
}

const FORBIDDEN: &str = "imap_forbidden";

/// Whether the user may see a folder but not open it: a shared one. It is
/// not part of the mailbox.
pub(crate) fn is_forbidden(error: &MailProviderError) -> bool {
    matches!(error, MailProviderError::Rejected { detail } if detail == FORBIDDEN)
}

/// Why a command did not work.
#[derive(Debug)]
enum CommandError {
    No,
    /// `NO`, with the code that says the user may not.
    Forbidden,
    Bad,
    Lost,
    Timeout,
    Unreadable,
}

impl From<Error> for CommandError {
    fn from(error: Error) -> Self {
        match error {
            Error::Io(io) => io.into(),
            Error::ConnectionLost => Self::Lost,
            _ => Self::Unreadable,
        }
    }
}

impl From<std::io::Error> for CommandError {
    /// The crate reports an answer it cannot parse as an `Other` error.
    /// So does TLS, for an alert of the server: the connection is over.
    fn from(error: std::io::Error) -> Self {
        if error.get_ref().is_some_and(|e| e.is::<rustls::Error>()) {
            return Self::Lost;
        }
        match error.kind() {
            std::io::ErrorKind::Other | std::io::ErrorKind::InvalidData => Self::Unreadable,
            _ => Self::Lost,
        }
    }
}

impl From<CommandError> for MailProviderError {
    fn from(error: CommandError) -> Self {
        match error {
            // It may pass: Bridge answers it, with no code, when Proton is
            // out of reach.
            CommandError::No => unavailable("imap_no"),
            CommandError::Forbidden => rejected(FORBIDDEN),
            CommandError::Bad => failed("imap_bad"),
            CommandError::Lost => unavailable("imap_unreachable"),
            CommandError::Timeout => unavailable("imap_timeout"),
            CommandError::Unreadable => failed("imap_response_unreadable"),
        }
    }
}

/// The code of a status answer.
fn code<'a>(answer: &'a Response<'_>) -> Option<&'a ResponseCode<'a>> {
    match answer {
        Response::Data { outcome, .. } | Response::Done { outcome, .. } => outcome.code.as_ref(),
        _ => None,
    }
}

/// A mailbox name as a quoted string, sent back as the server gave it. One
/// with a line break, which an id from elsewhere could hold, names none.
fn mailbox_name(name: &str) -> Result<String, MailProviderError> {
    if name.contains(['\r', '\n', '\0']) {
        return Err(MailProviderError::NotFound);
    }
    Ok(quote(name))
}

/// A name as the server means it. The crate gives a quoted string with its
/// escapes, and a literal as it is, without saying which it was: a text
/// that no quoted string could hold was a literal.
pub(crate) fn unescaped(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars();
    while let Some(char) = chars.next() {
        match char {
            '\\' => match chars.next() {
                Some(escaped @ ('\\' | '"')) => out.push(escaped),
                _ => return name.to_owned(),
            },
            '"' => return name.to_owned(),
            char => out.push(char),
        }
    }
    out
}

fn is_closed(attribute: &NameAttribute<'_>) -> bool {
    match attribute {
        NameAttribute::NoSelect => true,
        NameAttribute::Extension(name) => name.eq_ignore_ascii_case("\\NonExistent"),
        _ => false,
    }
}

fn role(attribute: &NameAttribute<'_>) -> Option<Role> {
    match attribute {
        NameAttribute::Archive => Some(Role::Archive),
        NameAttribute::Junk => Some(Role::Junk),
        NameAttribute::Sent => Some(Role::Sent),
        NameAttribute::Trash => Some(Role::Trash),
        NameAttribute::Drafts => Some(Role::Drafts),
        NameAttribute::All | NameAttribute::Flagged => Some(Role::Virtual),
        NameAttribute::Extension(name) if name.eq_ignore_ascii_case("\\Important") => {
            Some(Role::Virtual)
        }
        _ => None,
    }
}

/// The UID of a set that holds a single one.
fn only(set: &[UidSetMember]) -> Option<u32> {
    match set {
        [UidSetMember::Uid(uid)] => Some(*uid),
        [UidSetMember::UidRange(range)] if range.start() == range.end() => Some(*range.start()),
        _ => None,
    }
}

/// Sorted UIDs as an IMAP set: `1:3,7`.
fn uid_set(uids: &[u32]) -> String {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for uid in uids {
        match ranges.last_mut() {
            Some((_, end)) if end.checked_add(1) == Some(*uid) => *end = *uid,
            _ => ranges.push((*uid, *uid)),
        }
    }
    ranges
        .iter()
        .map(|(start, end)| match start == end {
            true => start.to_string(),
            false => format!("{start}:{end}"),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// A quoted string for a search. A line break or a non-ASCII character
/// cannot be sent that way: `None`.
pub(crate) fn quoted(text: &str) -> Option<String> {
    let plain = text.is_ascii() && !text.contains(['\r', '\n', '\0']);
    plain.then(|| quote(text))
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    use ports::Secret;

    const BRIDGE: &str = "* OK [CAPABILITY IMAP4rev1] Bridge - gluon session ID 7\r\n";

    /// A loopback server that greets, answers `STARTTLS` with `answer`, and
    /// starts TLS when that is `OK`. Gives back what it was sent in clear.
    async fn starttls(
        greeting: &'static str,
        answer: &'static str,
    ) -> (ImapSettings, tokio::task::JoinHandle<Vec<String>>) {
        let (acceptor, print) = tls::tests::acceptor(false, &rustls::version::TLS13);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tcp = BufReader::new(tcp);
            tcp.write_all(greeting.as_bytes()).await.unwrap();
            let (mut seen, mut line) = (Vec::new(), String::new());
            while matches!(tcp.read_line(&mut line).await, Ok(n) if n > 0) {
                let (tag, command) = line.trim_end().split_once(' ').unwrap();
                seen.push(command.to_owned());
                tcp.write_all(format!("{tag} {answer}\r\n").as_bytes())
                    .await
                    .unwrap();
                if answer.starts_with("OK") {
                    if let Ok(mut tls) = acceptor.accept(tcp.into_inner()).await {
                        // Far deeper than an answer may nest.
                        let deep = format!("* 1 FETCH {}\r\n", "(".repeat(40));
                        let _ = tls.write_all(deep.as_bytes()).await;
                        let _ = tls.flush().await;
                    }
                    break;
                }
                line.clear();
            }
            seen
        });
        let settings = ImapSettings {
            host: "127.0.0.1".into(),
            port,
            tls: TlsMode::StartTls,
            username: "ann@example.com".into(),
            password: Secret::new("pw-test".into()),
            certificate: Some(print),
            authserv_id: None,
        };
        (settings, seen)
    }

    async fn refused(settings: &ImapSettings) -> MailProviderError {
        let error = Network.dial(settings).await.err().expect("a refusal");
        error.into()
    }

    #[tokio::test]
    async fn starttls_encrypts_before_anything_else() {
        for (greeting, bridge) in [(BRIDGE, true), ("* OK ready\r\n", false)] {
            let (settings, seen) = starttls(greeting, "OK go").await;
            let greeted = Network.dial(&settings).await.expect("a connection");
            assert_eq!(greeted.bridge, bridge);
            assert_eq!(seen.await.unwrap(), ["STARTTLS"]);
        }
    }

    #[tokio::test]
    async fn after_starttls_a_deep_answer_is_refused() {
        let (settings, _) = starttls(BRIDGE, "OK go").await;
        let mut greeted = Network.dial(&settings).await.expect("a connection");

        let read = greeted.client.read_response().await;

        let error = read.expect_err("a refusal");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn without_starttls_nothing_more_is_sent() {
        for answer in ["NO never", "BAD unknown"] {
            let (settings, seen) = starttls(BRIDGE, answer).await;
            assert_eq!(refused(&settings).await, rejected("imap_starttls_missing"));
            assert_eq!(seen.await.unwrap(), ["STARTTLS"]);
        }
    }

    #[tokio::test]
    async fn a_server_that_cannot_be_used_is_unavailable() {
        let (mut settings, _) = starttls(BRIDGE, "OK go").await;
        let print = settings.certificate.replace(Fingerprint([7; 32]));
        let error = Network.dial(&settings).await.err();
        assert_eq!(error, Some(DialError::Certificate(print)));
        let (mut settings, _) = starttls(BRIDGE, "OK go").await;
        settings.certificate = Some(Fingerprint([7; 32]));
        assert_eq!(
            refused(&settings).await,
            unavailable("imap_certificate_refused")
        );

        let (settings, _) = starttls("* BYE busy\r\n", "OK go").await;
        assert_eq!(refused(&settings).await, unavailable("imap_unreachable"));

        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let settings = ImapSettings { port, ..settings };
        assert_eq!(refused(&settings).await, unavailable("imap_unreachable"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_says_nothing_is_given_fifteen_seconds() {
        let (settings, _) = starttls("", "OK go").await;
        let start = tokio::time::Instant::now();
        assert_eq!(refused(&settings).await, unavailable("imap_timeout"));
        assert_eq!(start.elapsed().as_secs(), 15);
    }

    #[test]
    fn names_lose_their_escapes_unless_they_were_literals() {
        for (given, name) in [
            (r"plain", "plain"),
            (r#"Say \"hi\""#, r#"Say "hi""#),
            (r"a\\b", r"a\b"),
            (r"\\", r"\"),
            (r#"Say "hi""#, r#"Say "hi""#),
            (r"a\b", r"a\b"),
        ] {
            assert_eq!(unescaped(given), name);
        }
    }

    #[test]
    fn a_tls_alert_is_a_lost_connection() {
        use std::io::{Error, ErrorKind::InvalidData};
        let alert = rustls::Error::AlertReceived(rustls::AlertDescription::InternalError);
        let error = CommandError::from(Error::new(InvalidData, alert));
        assert_eq!(
            MailProviderError::from(error),
            unavailable("imap_unreachable")
        );
        let error = CommandError::from(Error::new(InvalidData, "garbage"));
        assert_eq!(
            MailProviderError::from(error),
            failed("imap_response_unreadable")
        );
    }

    #[test]
    fn uid_sets_are_compact() {
        assert_eq!(uid_set(&[1, 2, 3, 7, 9, 10]), "1:3,7,9:10");
        assert_eq!(uid_set(&[]), "");
        assert_eq!(uid_set(&[u32::MAX]), "4294967295");
    }

    #[test]
    fn a_search_string_cannot_break_out() {
        assert_eq!(quoted(r#"a"b\c"#).as_deref(), Some(r#""a\"b\\c""#));
        assert_eq!(quoted("a\r\nX LOGOUT"), None);
        assert_eq!(quoted("é"), None);
        assert_eq!(mailbox_name("Reçus").as_deref(), Ok("\"Reçus\""));
        assert_eq!(
            mailbox_name("a\r\nX LOGOUT"),
            Err(MailProviderError::NotFound)
        );
    }
}
