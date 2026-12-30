//! An IMAP server in memory, for the tests: enough of the protocol for
//! what the adapter sends, over a pipe. Mails are invented.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

use crate::connection::{Dial, DialError, Greeted, greet};
use crate::headers;
use crate::settings::{Fingerprint, ImapSettings};

#[derive(Clone, Debug)]
pub(crate) struct FakeMail {
    pub uid: u32,
    pub flags: Vec<String>,
    pub date: DateTime<Utc>,
    pub raw: String,
    /// The answer to `BODYSTRUCTURE` and the body of each section, as the
    /// test writes them: never derived from `raw`, so that the fake cannot
    /// share a numbering mistake with the adapter.
    pub structure: String,
    pub sections: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub(crate) struct FakeFolder {
    pub name: String,
    pub attributes: String,
    pub validity: u32,
    pub mails: Vec<FakeMail>,
    /// The next UID when mails were removed; 0: after the last.
    pub next: u32,
}

impl FakeFolder {
    fn next(&self) -> u32 {
        self.next.max(1)
    }

    /// Takes a mail in, as a move by another client does.
    pub(crate) fn take_in(&mut self, mail: FakeMail) -> u32 {
        let uid = self.next();
        self.next = uid + 1;
        self.mails.push(FakeMail { uid, ..mail });
        uid
    }
}

fn closed(folder: &FakeFolder) -> bool {
    folder.attributes.contains("\\No")
}

fn escape(name: &str) -> String {
    name.replace('\\', "\\\\").replace('"', "\\\"")
}

fn unescape(quoted: &str) -> String {
    let inner = quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"'));
    inner.unwrap().replace("\\\"", "\"").replace("\\\\", "\\")
}

/// What to do instead of answering a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Drop,
    /// The command is done, and its answer lost.
    DropAfter,
    Stall,
    No,
    Bad,
    Garbage,
    /// The command is done, and its answer cannot be read.
    GarbageAfter,
    /// `OK`, with no answer before it.
    Nothing,
}

/// Something another client does, just before the server answers a command.
pub(crate) type Meanwhile = (String, Box<dyn FnOnce(&mut State) + Send>);

pub(crate) struct State {
    pub bridge: bool,
    /// Refuses every connection.
    pub down: bool,
    /// A mail comes in the inbox, and goes, before each opening.
    pub busy: bool,
    pub keywords: bool,
    /// The answer to a login: `OK …` or `NO …`.
    pub login: String,
    pub folders: Vec<FakeFolder>,
    /// Applied once, to the first command that starts so.
    pub fault: Option<(&'static str, Fault)>,
    /// Done once, before the first command that starts so.
    pub meanwhile: Option<Meanwhile>,
    /// Sent before the answer to every `UID FETCH`.
    pub news: String,
    /// The server's own time zone, which `SINCE` uses.
    pub zone: FixedOffset,
    /// Every command received, without its tag.
    pub commands: Vec<String>,
    /// Leaves `UIDNEXT` out.
    pub no_uid_next: bool,
    /// Leaves `COPYUID` out.
    pub no_copy_uid: bool,
    /// Tells of the move of another mail in `COPYUID`.
    pub other_copy_uid: bool,
    /// Refuses `STARTTLS`.
    pub no_starttls: bool,
    /// The answer to `CAPABILITY`.
    pub capabilities: &'static str,
    /// The certificate shown, when nothing else than a pin accepts it.
    pub certificate: Option<Fingerprint>,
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
                next: 0,
            });
        Self(Arc::new(Mutex::new(State {
            bridge,
            down: false,
            busy: false,
            keywords: !bridge,
            login: "OK done".into(),
            folders: folders.collect(),
            fault: None,
            meanwhile: None,
            news: String::new(),
            zone: FixedOffset::east_opt(0).unwrap(),
            commands: Vec::new(),
            no_uid_next: false,
            no_copy_uid: false,
            other_copy_uid: false,
            no_starttls: false,
            capabilities: "IMAP4rev1 MOVE UIDPLUS",
            certificate: None,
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
            let uid = folder.next();
            folder.next = uid + 1;
            folder.mails.push(FakeMail {
                uid,
                flags: flags.iter().map(|f| (*f).to_owned()).collect(),
                date: date.parse().unwrap(),
                raw: raw.replace('\n', "\r\n"),
                structure: String::new(),
                sections: Vec::new(),
            });
            uid
        })
    }

    /// Gives the mail `uid` its structure and its sections.
    pub(crate) fn describe(
        &self,
        folder: &str,
        uid: u32,
        structure: &str,
        sections: &[(&str, &str)],
    ) {
        self.with(|state| {
            let mails = &mut state.folder(folder).mails;
            let mail = mails.iter_mut().find(|m| m.uid == uid).unwrap();
            mail.structure = structure.to_owned();
            let sections = sections.iter();
            mail.sections = sections
                .map(|(section, body)| ((*section).to_owned(), (*body).to_owned()))
                .collect();
        });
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
    async fn dial(&self, settings: &ImapSettings) -> Result<Greeted, DialError> {
        self.with(|state| state.dials += 1);
        if self.with(|state| state.down) {
            return Err(crate::error::unavailable("imap_unreachable").into());
        }
        if self.with(|state| state.no_starttls) {
            return Err(crate::error::rejected("imap_starttls_missing").into());
        }
        if let Some(shown) = self.with(|state| state.certificate)
            && settings.certificate != Some(shown)
        {
            return Err(DialError::Certificate(Some(shown)));
        }
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(serve(self.clone(), theirs));
        Ok(greet(Box::new(ours)).await?)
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
    let mut open: Option<(String, bool)> = None;
    let mut line = String::new();
    while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
        let (tag, command) = line.trim_end().split_once(' ').unwrap();
        let fault = server.with(|state| {
            state.commands.push(command.to_owned());
            if state
                .meanwhile
                .as_ref()
                .is_some_and(|(start, _)| command.starts_with(start.as_str()))
            {
                let (_, act) = state.meanwhile.take().unwrap();
                act(state);
            }
            let hit = state
                .fault
                .is_some_and(|(start, _)| command.starts_with(start));
            hit.then(|| state.fault.take().unwrap().1)
        });
        let answer = match fault {
            Some(Fault::Drop) => return,
            Some(Fault::DropAfter) => {
                server.with(|state| state.answer(tag, command, &mut open));
                return;
            }
            Some(Fault::GarbageAfter) => {
                server.with(|state| state.answer(tag, command, &mut open));
                "* 1 FETCH (((\r\n".to_owned()
            }
            Some(Fault::Stall) => std::future::pending().await,
            Some(Fault::No) => format!("{tag} NO private words\r\n"),
            Some(Fault::Nothing) => format!("{tag} OK done\r\n"),
            Some(Fault::Garbage) => "* 1 FETCH (((\r\n".to_owned(),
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
    fn answer(&mut self, tag: &str, command: &str, open: &mut Option<(String, bool)>) -> String {
        let ok = format!("{tag} OK done\r\n");
        if command.starts_with("LOGIN ") {
            return format!("{tag} {}\r\n", self.login);
        }
        if command.starts_with("LIST ") {
            let lines = self.folders.iter().map(|folder| {
                format!(
                    "* LIST ({}) \"/\" \"{}\"\r\n",
                    folder.attributes,
                    escape(&folder.name)
                )
            });
            let mut lines: Vec<String> = lines.collect();
            // Bridge lists its folders in another order each time.
            let lists = self.commands.iter().filter(|c| c.starts_with("LIST "));
            if self.bridge && lists.count() % 2 == 0 {
                lines.reverse();
            }
            return lines.concat() + &ok;
        }
        for verb in ["SELECT ", "EXAMINE "] {
            if let Some(name) = command.strip_prefix(verb) {
                let name = unescape(name);
                let held = self.folders.iter().find(|f| f.name == name);
                if held.is_some_and(|f| f.attributes.contains("\\Forbidden")) {
                    return format!("{tag} NO [NOPERM] Permission denied\r\n");
                }
                if self.busy && name == "INBOX" {
                    self.folder("INBOX").next += 1;
                }
                let open_to = |f: &&FakeFolder| f.name == name && !closed(f);
                let Some(folder) = self.folders.iter().find(open_to) else {
                    return format!("{tag} NO no such mailbox\r\n");
                };
                *open = Some((name.clone(), verb == "SELECT "));
                // Dovecot announces no permanent flag on a read-only open.
                let keywords = self.keywords && !folder.attributes.contains("\\Keywordless");
                let flags = match (verb, keywords) {
                    ("EXAMINE ", _) => "",
                    (_, true) => "\\Seen \\Deleted \\*",
                    (_, false) => "\\Seen \\Deleted",
                };
                let answer = format!(
                    "* {} EXISTS\r\n* OK [PERMANENTFLAGS ({flags})] x\r\n\
                     {}* OK [UIDNEXT {}] x\r\n{ok}",
                    folder.mails.len(),
                    match folder.validity {
                        0 => String::new(),
                        value => format!("* OK [UIDVALIDITY {value}] x\r\n"),
                    },
                    folder.next(),
                );
                return match self.no_uid_next {
                    true => answer.replace("[UIDNEXT", "[X-NEXT"),
                    false => answer,
                };
            }
        }
        if command == "CAPABILITY" {
            return format!("* CAPABILITY {}\r\n{ok}", self.capabilities);
        }
        if let Some(name) = command.strip_prefix("CREATE ") {
            let name = unescape(name);
            let nested = self.bridge && !name.contains('/');
            if nested || self.folders.iter().any(|f| f.name == name) {
                return format!("{tag} NO private words\r\n");
            }
            let validity = 100 + self.folders.len() as u32;
            self.folders.push(FakeFolder {
                name,
                attributes: String::new(),
                validity,
                mails: Vec::new(),
                next: 0,
            });
            return ok;
        }
        if command.starts_with("SUBSCRIBE ") {
            return ok;
        }
        if let Some(answer) = self.write(tag, command, open.as_ref()) {
            return answer;
        }
        let folder = open
            .as_ref()
            .and_then(|(name, _)| self.folders.iter().find(|f| f.name == *name));
        if let (Some(query), Some(folder)) = (command.strip_prefix("UID SEARCH "), folder) {
            let uids: String = folder
                .mails
                .iter()
                .filter(|mail| matches(mail, query, self.zone))
                .map(|mail| format!(" {}", mail.uid))
                .collect();
            return format!("* SEARCH{uids}\r\n{ok}");
        }
        if let (Some(fetch), Some(folder)) = (command.strip_prefix("UID FETCH "), folder) {
            let (set, items) = fetch.split_once(' ').unwrap();
            let last = folder.mails.last().map_or(0, |mail| mail.uid);
            let wanted = uids_of(set, last);
            let mails = folder.mails.iter().enumerate();
            return self.news.clone()
                + &mails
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

impl State {
    /// `STORE`, `COPY`, `MOVE` and `EXPUNGE`, by UID.
    fn write(&mut self, tag: &str, command: &str, open: Option<&(String, bool)>) -> Option<String> {
        let ok = format!("{tag} OK done\r\n");
        let (verb, rest) = command.strip_prefix("UID ")?.split_once(' ')?;
        if !["STORE", "COPY", "MOVE", "EXPUNGE"].contains(&verb) {
            return None;
        }
        let Some((name, true)) = open else {
            return Some(format!("{tag} NO [READ-ONLY] private words\r\n"));
        };
        let (uid, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let uid: u32 = uid.parse().expect("one UID");
        let at = self.folder(name).mails.iter().position(|m| m.uid == uid);
        match verb {
            "STORE" => {
                let (how, flags) = rest.split_once(' ').unwrap();
                let flags = flags.trim_matches(['(', ')']).split(' ');
                if let Some(at) = at {
                    let held = &mut self.folder(name).mails[at].flags;
                    for flag in flags {
                        held.retain(|f| !f.eq_ignore_ascii_case(flag));
                        if how == "+FLAGS.SILENT" {
                            held.push(flag.to_owned());
                        }
                    }
                }
                Some(ok)
            }
            "EXPUNGE" => {
                let mails = &mut self.folder(name).mails;
                mails.retain(|m| m.uid != uid || !m.flags.iter().any(|f| f == "\\Deleted"));
                Some(ok)
            }
            _ => {
                let target = unescape(rest);
                if !self.folders.iter().any(|f| f.name == target) {
                    return Some(format!("{tag} NO [TRYCREATE] private words\r\n"));
                }
                // Bridge answers so to a UID that is gone.
                let Some(at) = at else { return Some(ok) };
                let mail = match verb {
                    "MOVE" => self.folder(name).mails.remove(at),
                    _ => self.folder(name).mails[at].clone(),
                };
                let folder = self.folder(&target);
                let new = folder.take_in(mail);
                let validity = folder.validity;
                let uid = if self.other_copy_uid { 99 } else { uid };
                let code = format!("[COPYUID {validity} {uid} {new}]");
                Some(match (self.no_copy_uid, verb) {
                    (true, _) => ok,
                    // RFC 6851 has it before the end, RFC 4315 at the end.
                    (_, "MOVE") => format!("* OK {code} x\r\n{ok}"),
                    _ => format!("{tag} OK {code} done\r\n"),
                })
            }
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

fn matches(mail: &FakeMail, query: &str, zone: FixedOffset) -> bool {
    let has = |flag: &str| mail.flags.iter().any(|f| f.eq_ignore_ascii_case(flag));
    let query = match query.strip_prefix("UNDELETED") {
        Some(_) if has("\\Deleted") => return false,
        Some(rest) => rest.trim_start(),
        None => query,
    };
    if query.is_empty() || query == "ALL" {
        return true;
    }
    if query == "DELETED" {
        return has("\\Deleted");
    }
    match query.split_once(' ').unwrap() {
        ("SINCE", day) => {
            mail.date.with_timezone(&zone).date_naive()
                >= NaiveDate::parse_from_str(day, "%d-%b-%Y").unwrap()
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
        let names = rest.split(')').next().unwrap();
        let held = headers::parse(mail.raw.as_bytes());
        let text: String = names
            .split(' ')
            .filter_map(|name| Some(format!("{name}: {}\r\n", headers::first(&held, name)?)))
            .collect::<String>()
            + "\r\n";
        answer += &format!(
            " BODY[HEADER.FIELDS ({names})] {{{}}}\r\n{text}",
            text.len()
        );
    } else if let Some((_, rest)) = items.split_once("BODY.PEEK[]<0.") {
        let most: usize = rest.split('>').next().unwrap().parse().unwrap();
        let text = &mail.raw[..mail.raw.len().min(most)];
        answer += &format!(" BODY[]<0> {{{}}}\r\n{text}", text.len());
    } else if let Some((_, rest)) = items.split_once("BODY.PEEK[") {
        let (section, rest) = rest.split_once("]<0.").unwrap();
        let most: usize = rest.split('>').next().unwrap().parse().unwrap();
        let held = mail.sections.iter().find(|(held, _)| held == section);
        answer += &match held {
            Some((_, body)) => {
                let text = &body[..body.floor_char_boundary(most)];
                format!(" BODY[{section}]<0> {{{}}}\r\n{text}", text.len())
            }
            None => format!(" BODY[{section}]<0> NIL"),
        };
    }
    if items.contains("BODYSTRUCTURE") && !mail.structure.is_empty() {
        answer += &format!(" BODYSTRUCTURE {}", mail.structure);
    }
    answer + ")\r\n"
}
