//! An IMAP server in memory, for the tests: enough of the protocol for
//! what the adapter sends, over a pipe. Mails are invented.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use ports::MailProviderError;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

use crate::connection::{Dial, Greeted, greet};
use crate::headers;
use crate::settings::ImapSettings;

#[derive(Clone, Debug)]
pub(crate) struct FakeMail {
    pub uid: u32,
    pub flags: Vec<String>,
    pub date: DateTime<Utc>,
    pub raw: String,
}

#[derive(Clone, Debug)]
pub(crate) struct FakeFolder {
    pub name: String,
    pub attributes: String,
    pub validity: u32,
    pub mails: Vec<FakeMail>,
}

/// What to do instead of answering a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Drop,
    Stall,
    No,
    Bad,
}

pub(crate) struct State {
    pub bridge: bool,
    pub keywords: bool,
    /// The answer to a login: `OK …` or `NO …`.
    pub login: String,
    pub folders: Vec<FakeFolder>,
    /// Applied once, to the first command that starts so.
    pub fault: Option<(&'static str, Fault)>,
    /// Every command received, without its tag.
    pub commands: Vec<String>,
    pub dials: usize,
}

/// The server; its clones share the same mailbox.
#[derive(Clone)]
pub(crate) struct FakeServer(Arc<Mutex<State>>);

impl FakeServer {
    pub(crate) fn new(bridge: bool, folders: &[(&str, &str)]) -> Self {
        let folders = folders
            .iter()
            .enumerate()
            .map(|(i, (name, attributes))| FakeFolder {
                name: (*name).into(),
                attributes: (*attributes).into(),
                validity: 100 + i as u32,
                mails: Vec::new(),
            });
        Self(Arc::new(Mutex::new(State {
            bridge,
            keywords: !bridge,
            login: "OK done".into(),
            folders: folders.collect(),
            fault: None,
            commands: Vec::new(),
            dials: 0,
        })))
    }

    pub(crate) fn with<T>(&self, act: impl FnOnce(&mut State) -> T) -> T {
        act(&mut self.0.lock().unwrap())
    }

    /// Adds a mail received at `date`, and returns its UID.
    pub(crate) fn add(&self, folder: &str, flags: &[&str], date: &str, raw: &str) -> u32 {
        self.with(|state| {
            let folder = state.folder(folder);
            let uid = folder.mails.last().map_or(1, |mail| mail.uid + 1);
            folder.mails.push(FakeMail {
                uid,
                flags: flags.iter().map(|f| (*f).to_owned()).collect(),
                date: date.parse().unwrap(),
                raw: raw.replace('\n', "\r\n"),
            });
            uid
        })
    }

    pub(crate) fn commands(&self, start: &str) -> usize {
        self.with(|state| {
            let named = state.commands.iter().filter(|c| c.starts_with(start));
            named.count()
        })
    }
}

impl State {
    pub(crate) fn folder(&mut self, name: &str) -> &mut FakeFolder {
        self.folders.iter_mut().find(|f| f.name == name).unwrap()
    }
}

#[async_trait]
impl Dial for FakeServer {
    async fn dial(&self, _settings: &ImapSettings) -> Result<Greeted, MailProviderError> {
        self.with(|state| state.dials += 1);
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(serve(self.clone(), theirs));
        greet(Box::new(ours)).await
    }
}

async fn serve(server: FakeServer, stream: DuplexStream) {
    let mut stream = BufReader::new(stream);
    let greeting = match server.with(|state| state.bridge) {
        true => "* OK [CAPABILITY IMAP4rev1] Bridge 03.00.00 - gluon session ID 7\r\n",
        false => "* OK ready\r\n",
    };
    if stream.write_all(greeting.as_bytes()).await.is_err() {
        return;
    }
    let mut open: Option<String> = None;
    let mut line = String::new();
    while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
        let (tag, command) = line.trim_end().split_once(' ').unwrap();
        let fault = server.with(|state| {
            state.commands.push(command.to_owned());
            let hit = state
                .fault
                .is_some_and(|(start, _)| command.starts_with(start));
            hit.then(|| state.fault.take().unwrap().1)
        });
        let answer = match fault {
            Some(Fault::Drop) => return,
            Some(Fault::Stall) => std::future::pending().await,
            Some(Fault::No) => format!("{tag} NO private words\r\n"),
            Some(Fault::Bad) => format!("{tag} BAD private words\r\n"),
            None => server.with(|state| state.answer(tag, command, &mut open)),
        };
        if stream.write_all(answer.as_bytes()).await.is_err() {
            return;
        }
        line.clear();
    }
}

impl State {
    fn answer(&mut self, tag: &str, command: &str, open: &mut Option<String>) -> String {
        let ok = format!("{tag} OK done\r\n");
        if command.starts_with("LOGIN ") {
            return format!("{tag} {}\r\n", self.login);
        }
        if command.starts_with("LIST ") {
            let lines = self.folders.iter().map(|folder| {
                format!(
                    "* LIST ({}) \"/\" \"{}\"\r\n",
                    folder.attributes, folder.name
                )
            });
            return lines.collect::<String>() + &ok;
        }
        for verb in ["SELECT ", "EXAMINE "] {
            if let Some(name) = command.strip_prefix(verb) {
                let name = name.trim_matches('"');
                let Some(folder) = self.folders.iter().find(|f| f.name == name) else {
                    return format!("{tag} NO no such mailbox\r\n");
                };
                *open = Some(name.to_owned());
                // Dovecot announces no permanent flag on a read-only open.
                let flags = match (verb, self.keywords) {
                    ("EXAMINE ", _) => "",
                    (_, true) => "\\Seen \\Deleted \\*",
                    (_, false) => "\\Seen \\Deleted",
                };
                return format!(
                    "* {} EXISTS\r\n* OK [PERMANENTFLAGS ({flags})] x\r\n\
                     * OK [UIDVALIDITY {}] x\r\n* OK [UIDNEXT {}] x\r\n{ok}",
                    folder.mails.len(),
                    folder.validity,
                    folder.mails.last().map_or(1, |mail| mail.uid + 1),
                );
            }
        }
        let folder = open
            .as_ref()
            .and_then(|name| self.folders.iter().find(|f| f.name == *name));
        if let (Some(query), Some(folder)) = (command.strip_prefix("UID SEARCH "), folder) {
            let uids: String = folder
                .mails
                .iter()
                .filter(|mail| matches(mail, query))
                .map(|mail| format!(" {}", mail.uid))
                .collect();
            return format!("* SEARCH{uids}\r\n{ok}");
        }
        if let (Some(fetch), Some(folder)) = (command.strip_prefix("UID FETCH "), folder) {
            let (set, items) = fetch.split_once(' ').unwrap();
            let last = folder.mails.last().map_or(0, |mail| mail.uid);
            let wanted = uids_of(set, last);
            let mails = folder.mails.iter().enumerate();
            return mails
                .filter(|(_, mail)| wanted.contains(&mail.uid))
                .map(|(i, mail)| fetched(i + 1, mail, items))
                .collect::<String>()
                + &ok;
        }
        match command {
            "NOOP" => ok,
            _ => format!("{tag} BAD unknown\r\n"),
        }
    }
}

fn uids_of(set: &str, last: u32) -> HashSet<u32> {
    let number = |text: &str| match text {
        "*" => last,
        text => text.parse().unwrap(),
    };
    set.split(',')
        .flat_map(|range| {
            let (a, b) = range.split_once(':').unwrap_or((range, range));
            let (a, b) = (number(a), number(b));
            a.min(b)..=a.max(b)
        })
        .collect()
}

fn matches(mail: &FakeMail, query: &str) -> bool {
    let has = |flag: &str| mail.flags.iter().any(|f| f.eq_ignore_ascii_case(flag));
    let query = match query.strip_prefix("UNDELETED") {
        Some(_) if has("\\Deleted") => return false,
        Some(rest) => rest.trim_start(),
        None => query,
    };
    if query.is_empty() || query == "ALL" {
        return true;
    }
    match query.split_once(' ').unwrap() {
        ("SINCE", day) => {
            mail.date.date_naive() >= NaiveDate::parse_from_str(day, "%d-%b-%Y").unwrap()
        }
        ("KEYWORD", keyword) => has(keyword),
        ("HEADER", rest) => {
            let text = rest.strip_prefix("Message-ID ").unwrap().trim_matches('"');
            headers::first(&headers::parse(mail.raw.as_bytes()), "message-id")
                .is_some_and(|id| id.contains(text))
        }
        other => panic!("unknown search {other:?}"),
    }
}

fn fetched(sequence: usize, mail: &FakeMail, items: &str) -> String {
    let mut answer = format!(
        "* {sequence} FETCH (UID {} FLAGS ({}) INTERNALDATE \"{}\"",
        mail.uid,
        mail.flags.join(" "),
        mail.date.format("%d-%b-%Y %H:%M:%S +0000")
    );
    if let Some((_, rest)) = items.split_once("BODY.PEEK[HEADER.FIELDS (") {
        let name = rest.split(')').next().unwrap();
        let value = headers::parse(mail.raw.as_bytes());
        let text = match headers::first(&value, name) {
            Some(value) => format!("{name}: {value}\r\n\r\n"),
            None => "\r\n".to_owned(),
        };
        answer += &format!(" BODY[HEADER.FIELDS ({name})] {{{}}}\r\n{text}", text.len());
    } else if let Some((_, rest)) = items.split_once("BODY.PEEK[]<0.") {
        let most: usize = rest.split('>').next().unwrap().parse().unwrap();
        let text = &mail.raw[..mail.raw.len().min(most)];
        answer += &format!(" BODY[]<0> {{{}}}\r\n{text}", text.len());
    }
    answer + ")\r\n"
}
