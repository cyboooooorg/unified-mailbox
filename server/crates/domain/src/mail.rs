//! Mail metadata and where a mail sits in its mailbox.

use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::account::{AccountId, EmailAddress};

/// The identifier Unified Mailbox gives a stored mail. Unlike
/// [`ProviderMailId`] it never changes when the provider moves the mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MailId(i64);

impl MailId {
    pub fn new(id: i64) -> Self {
        Self(id)
    }

    pub fn get(&self) -> i64 {
        self.0
    }
}

impl std::fmt::Display for MailId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The provider's own identifier of a mail. IMAP changes it on every move;
/// Gmail keeps it, and so does Outlook within a mailbox.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProviderMailId(String);

impl ProviderMailId {
    pub fn new(id: impl Into<String>) -> Result<Self, MailError> {
        let id = id.into();
        if id.is_empty() {
            return Err(MailError::EmptyProviderId);
        }
        Ok(Self(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The provider's identifier of a conversation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId(String);

impl ThreadId {
    pub fn new(id: impl Into<String>) -> Result<Self, MailError> {
        let id = id.into();
        if id.is_empty() {
            return Err(MailError::EmptyThreadId);
        }
        Ok(Self(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The `Message-ID` header of a mail, as given: it identifies the same
/// mail across providers and moves.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MessageKey(String);

impl MessageKey {
    pub fn new(key: impl Into<String>) -> Result<Self, MailError> {
        let key = key.into();
        if key.is_empty() {
            return Err(MailError::EmptyMessageKey);
        }
        Ok(Self(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A user folder, as levels: `Clients/Acme` is `["Clients", "Acme"]`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FolderPath(Vec<String>);

impl FolderPath {
    /// Parses levels separated by `/`; each level is trimmed and must not
    /// be empty.
    pub fn parse(raw: &str) -> Result<Self, MailError> {
        if raw.trim().is_empty() {
            return Err(MailError::EmptyFolderPath);
        }
        raw.split('/')
            .map(|level| match level.trim() {
                "" => Err(MailError::EmptyFolderLevel),
                level => Ok(level.to_owned()),
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn levels(&self) -> &[String] {
        &self.0
    }

    pub fn to_path_string(&self) -> String {
        self.0.join("/")
    }
}

/// Where a mail currently is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Location {
    Inbox,
    Archive,
    Junk,
    Trash,
    Sent,
    Folder(FolderPath),
}

impl Location {
    /// The stable code stored and exposed; a folder's path is stored
    /// apart (see [`Location::folder_path`]).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Archive => "archive",
            Self::Junk => "junk",
            Self::Trash => "trash",
            Self::Sent => "sent",
            Self::Folder(_) => "folder",
        }
    }

    /// The path of a user folder, `None` for the other locations.
    pub fn folder_path(&self) -> Option<&FolderPath> {
        match self {
            Self::Folder(path) => Some(path),
            _ => None,
        }
    }

    /// Rebuilds a location from its stored code and folder path. A
    /// `folder` without a path, or an unknown code, is an error: a
    /// corrupt row must not silently become the inbox.
    pub fn from_stored(code: &str, folder_path: Option<&str>) -> Result<Location, MailError> {
        match (code, folder_path) {
            ("inbox", _) => Ok(Self::Inbox),
            ("archive", _) => Ok(Self::Archive),
            ("junk", _) => Ok(Self::Junk),
            ("trash", _) => Ok(Self::Trash),
            ("sent", _) => Ok(Self::Sent),
            ("folder", Some(path)) => FolderPath::parse(path).map(Self::Folder),
            ("folder", None) => Err(MailError::EmptyFolderPath),
            _ => Err(MailError::UnknownLocation),
        }
    }
}

/// What Unified Mailbox knows about a mail, without its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailMeta {
    pub account: AccountId,
    pub provider_id: ProviderMailId,
    pub thread: Option<ThreadId>,
    pub received_at: DateTime<Utc>,
    /// `None` when the From header holds no address that parses, which is
    /// common in spam: such a mail must still be sorted.
    pub sender: Option<EmailAddress>,
    pub sender_name: Option<String>,
    /// The recipient addresses that parse; group syntax such as
    /// `undisclosed-recipients:;` yields none.
    pub recipients: Vec<EmailAddress>,
    pub subject: String,
    /// The sender's domain passed DMARC. A sender is "known" only then.
    pub dmarc_passed: bool,
    /// `None` when the provider did not say.
    pub is_read: Option<bool>,
    /// A locked mail is never moved by a rule or a classification.
    pub locked: bool,
    pub location: Location,
}

/// Errors of the mail types. Variants are codes: the client translates
/// them.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum MailError {
    #[error("empty_provider_id")]
    EmptyProviderId,
    #[error("empty_thread_id")]
    EmptyThreadId,
    #[error("empty_message_key")]
    EmptyMessageKey,
    #[error("empty_folder_path")]
    EmptyFolderPath,
    #[error("empty_folder_level")]
    EmptyFolderLevel,
    #[error("unknown_location")]
    UnknownLocation,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_path_trims_levels() {
        let p = FolderPath::parse(" Clients / Acme ").unwrap();
        assert_eq!(p.levels(), ["Clients", "Acme"]);
        assert_eq!(p.to_path_string(), "Clients/Acme");
    }

    #[test]
    fn location_codes() {
        let folder = Location::Folder(FolderPath::parse("A/B").unwrap());
        let all = [
            (Location::Inbox, "inbox"),
            (Location::Archive, "archive"),
            (Location::Junk, "junk"),
            (Location::Trash, "trash"),
            (Location::Sent, "sent"),
            (folder, "folder"),
        ];
        for (location, code) in all {
            assert_eq!(location.code(), code);
        }
    }

    #[test]
    fn location_from_stored() {
        let got = Location::from_stored("folder", Some("A/B")).unwrap();
        assert_eq!(got.folder_path().unwrap().levels(), ["A", "B"]);
        assert_eq!(Location::from_stored("junk", None), Ok(Location::Junk));
        assert_eq!(Location::Inbox.folder_path(), None);
        assert!(Location::from_stored("folder", None).is_err());
        assert_eq!(
            Location::from_stored("bogus", None),
            Err(MailError::UnknownLocation)
        );
    }

    #[test]
    fn mail_id_round_trips() {
        assert_eq!(MailId::new(42).get(), 42);
        assert_eq!(MailId::new(42).to_string(), "42");
    }

    #[test]
    fn folder_path_rejects_empty() {
        assert_eq!(FolderPath::parse(""), Err(MailError::EmptyFolderPath));
        assert_eq!(FolderPath::parse("a//b"), Err(MailError::EmptyFolderLevel));
        assert_eq!(FolderPath::parse("a/ "), Err(MailError::EmptyFolderLevel));
    }

    #[test]
    fn mail_without_a_parsable_sender_is_representable() {
        let mail = MailMeta {
            account: AccountId::new(1),
            provider_id: ProviderMailId::new("m1").unwrap(),
            thread: None,
            received_at: DateTime::<Utc>::UNIX_EPOCH,
            sender: None,
            sender_name: Some("Totally Legit Bank".to_owned()),
            recipients: Vec::new(),
            subject: "You won".to_owned(),
            dmarc_passed: false,
            is_read: None,
            locked: false,
            location: Location::Inbox,
        };
        assert_eq!(mail.sender, None);
    }

    #[test]
    fn message_key_rejects_empty_and_keeps_the_value() {
        assert_eq!(MessageKey::new(""), Err(MailError::EmptyMessageKey));
        assert_eq!(
            MessageKey::new("<a@example.com>").unwrap().as_str(),
            "<a@example.com>"
        );
    }

    #[test]
    fn ids_reject_empty() {
        assert_eq!(ProviderMailId::new(""), Err(MailError::EmptyProviderId));
        assert_eq!(ThreadId::new(""), Err(MailError::EmptyThreadId));
    }
}
