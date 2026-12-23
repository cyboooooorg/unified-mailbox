//! One IMAP connection: opening it, and the commands the adapter sends.
//!
//! Every command has a time limit. A connection whose last command did not
//! get its answer is in an unknown state: it is marked broken and dropped.

use std::collections::BTreeMap;
use std::time::Duration;

use async_imap::error::Error;
use async_imap::imap_proto::{
    AttributeValue, MailboxDatum, NameAttribute, Response, ResponseCode, Status,
};
use async_imap::{Client, Session};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ports::MailProviderError;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::error::{failed, rejected, unavailable};
use crate::folders::{RawFolder, Role};
use crate::settings::{ImapSettings, TlsMode};
use crate::tls::{self, TlsFailure};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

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
    async fn dial(&self, settings: &ImapSettings) -> Result<Greeted, MailProviderError>;
}

/// Opens an encrypted connection over TCP.
pub(crate) struct Network;

#[async_trait]
impl Dial for Network {
    async fn dial(&self, settings: &ImapSettings) -> Result<Greeted, MailProviderError> {
        timeout(CONNECT_TIMEOUT, dial(settings))
            .await
            .map_err(|_| unavailable("imap_timeout"))?
    }
}

async fn dial(settings: &ImapSettings) -> Result<Greeted, MailProviderError> {
    let tcp = TcpStream::connect((settings.host.as_str(), settings.port))
        .await
        .map_err(|_| unavailable("imap_unreachable"))?;
    // The crate writes a command in several pieces: each would wait for
    // the acknowledgement of the one before.
    tcp.set_nodelay(true)
        .map_err(|_| unavailable("imap_unreachable"))?;
    match settings.tls {
        TlsMode::Tls => greet(encrypt(tcp, settings).await?).await,
        TlsMode::StartTls => {
            let mut client = Client::new(tcp);
            let bridge = greeting(&mut client).await?;
            client
                .run_command_and_check_ok("STARTTLS", None)
                .await
                .map_err(|error| match error {
                    Error::No(_) | Error::Bad(_) => rejected("imap_starttls_missing"),
                    error => CommandError::from(error).into(),
                })?;
            // What came before TLS is dropped with the client: nothing
            // sent in clear can pass for an answer.
            let stream = encrypt(client.into_inner(), settings).await?;
            Ok(Greeted {
                client: Client::new(stream),
                bridge,
            })
        }
    }
}

async fn encrypt(
    tcp: TcpStream,
    settings: &ImapSettings,
) -> Result<Box<dyn Stream>, MailProviderError> {
    match tls::connect(tcp, &settings.host, settings.certificate).await {
        Ok(stream) => Ok(Box::new(stream)),
        Err(TlsFailure::Certificate) => Err(unavailable("imap_certificate_refused")),
        Err(TlsFailure::Transport) => Err(unavailable("imap_unreachable")),
    }
}

/// Reads the greeting of a server on an encrypted stream.
pub(crate) async fn greet(stream: Box<dyn Stream>) -> Result<Greeted, MailProviderError> {
    let mut client = Client::new(stream);
    let bridge = greeting(&mut client).await?;
    Ok(Greeted { client, bridge })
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
            Ok(Err((Error::No(text), _))) => Err(LoginFailure::Refused(text)),
            Ok(Err((error, _))) => Err(LoginFailure::Other(CommandError::from(error).into())),
            Err(_) => Err(LoginFailure::Other(unavailable("imap_timeout"))),
        }
    }

    /// Sends one command and hands every answer to `on`, up to its end.
    ///
    /// The crate's own `LIST`, `SEARCH`, `FETCH` and `NOOP` stop at the end
    /// of the stream or at a refusal as if the answer were whole: a lost
    /// connection would read as an empty mailbox. Here only a tagged `OK`
    /// ends an answer.
    async fn run(
        &mut self,
        command: &str,
        mut on: impl FnMut(&Response<'_>) + Send,
    ) -> Result<(), CommandError> {
        // Until the answer is read, and if the caller goes away meanwhile.
        self.broken = true;
        let session = &mut self.session;
        let answer = async {
            let tag = session.run_command(command).await?;
            loop {
                let answer = session.read_response().await?;
                match answer.as_ref().ok_or(CommandError::Lost)?.parsed() {
                    Response::Done {
                        tag: done, status, ..
                    } if *done == tag => {
                        return match status {
                            Status::Ok => Ok(()),
                            Status::No => Err(CommandError::No),
                            Status::Bad => Err(CommandError::Bad),
                            _ => Err(CommandError::Unreadable),
                        };
                    }
                    other => on(other),
                }
            }
        };
        let result = timeout(COMMAND_TIMEOUT, answer)
            .await
            .unwrap_or(Err(CommandError::Timeout));
        self.broken = !matches!(result, Ok(()) | Err(CommandError::No | CommandError::Bad));
        result
    }

    pub(crate) async fn noop(&mut self) -> Result<(), MailProviderError> {
        Ok(self.run("NOOP", |_| {}).await?)
    }

    pub(crate) async fn folders(&mut self) -> Result<Vec<RawFolder>, MailProviderError> {
        let mut folders = Vec::new();
        self.run("LIST \"\" \"*\"", |answer| {
            if let Response::MailboxData(MailboxDatum::List(folder)) = answer {
                folders.push(RawFolder {
                    name: folder.name.to_string(),
                    delimiter: folder.delimiter.as_ref().and_then(|d| d.chars().next()),
                    selectable: !folder.name_attributes.iter().any(is_closed),
                    role: folder.name_attributes.iter().find_map(role),
                });
            }
        })
        .await?;
        Ok(folders)
    }

    /// Whether the server lets a client create keywords in `mailbox`.
    /// Selected, not examined: a mailbox opened read-only may announce no
    /// permanent flag at all.
    pub(crate) async fn takes_keywords(
        &mut self,
        mailbox: &str,
    ) -> Result<bool, MailProviderError> {
        self.opened = None;
        let mut takes = false;
        self.run(&format!("SELECT {}", mailbox_name(mailbox)?), |answer| {
            if let Some(ResponseCode::PermanentFlags(flags)) = code(answer) {
                takes = flags.iter().any(|flag| flag == "\\*");
            }
        })
        .await?;
        Ok(takes)
    }

    /// Opens `mailbox` read-only, again if it is already open: that is how
    /// new mail shows.
    pub(crate) async fn examine(&mut self, mailbox: &str) -> Result<Opened, MailProviderError> {
        self.opened = None;
        let command = format!("EXAMINE {}", mailbox_name(mailbox)?);
        let (mut uid_validity, mut uid_next, mut exists) = (None, None, None);
        let examined = self
            .run(&command, |answer| match (answer, code(answer)) {
                (_, Some(ResponseCode::UidValidity(value))) => uid_validity = Some(*value),
                (_, Some(ResponseCode::UidNext(value))) => uid_next = Some(*value),
                (Response::MailboxData(MailboxDatum::Exists(value)), _) => exists = Some(*value),
                _ => {}
            })
            .await;
        match examined {
            Err(CommandError::No) => return Err(MailProviderError::NotFound),
            examined => examined?,
        }
        let opened = Opened {
            uid_validity: uid_validity.ok_or_else(|| failed("imap_uidvalidity_missing"))?,
            uid_next,
            exists: exists.ok_or(CommandError::Unreadable)?,
        };
        self.opened = Some((mailbox.to_owned(), opened.clone()));
        Ok(opened)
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
            mails.extend(self.fetch_set(&set, items).await?);
        }
        // A server may add news of mails that were not asked for.
        mails.retain(|uid, _| uids.binary_search(uid).is_ok());
        Ok(mails)
    }

    /// Reads `items` of a set such as `7:*`; other mails may come too.
    pub(crate) async fn fetch_set(
        &mut self,
        set: &str,
        items: &str,
    ) -> Result<BTreeMap<u32, FetchedItems>, MailProviderError> {
        let mut mails: BTreeMap<u32, FetchedItems> = BTreeMap::new();
        self.run(&format!("UID FETCH {set} {items}"), |answer| {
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

/// Why a command did not work.
#[derive(Debug)]
enum CommandError {
    No,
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
    fn from(error: std::io::Error) -> Self {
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
            CommandError::Bad => failed("imap_bad"),
            CommandError::Lost => unavailable("imap_unreachable"),
            CommandError::Timeout => unavailable("imap_timeout"),
            CommandError::Unreadable => failed("imap_response_unreadable"),
        }
    }
}

/// The code of an untagged status answer.
fn code<'a>(answer: &'a Response<'_>) -> Option<&'a ResponseCode<'a>> {
    match answer {
        Response::Data { outcome, .. } => outcome.code.as_ref(),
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
