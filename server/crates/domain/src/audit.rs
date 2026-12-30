//! The audit log: who changed what, and when.
//!
//! An [`AuditEntry`] holds codes and structured values only, never a
//! sentence, a secret or a mail body: the client translates the codes.

use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::{AccountId, ClassifierIdentity, DeviceId, DeviceName, EmailAddress};

/// Default page size of the audit list.
pub const AUDIT_PAGE_DEFAULT: u16 = 50;
/// Largest page size of the audit list.
pub const AUDIT_PAGE_MAX: u16 = 500;
/// Longest free-text search (`q`) of the audit list, in characters, once
/// trimmed. SQLite refuses a `LIKE` pattern over 50,000 bytes.
pub const AUDIT_QUERY_MAX_CHARS: usize = 200;

macro_rules! coded_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $code:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// The stable code stored and exposed.
            pub fn code(&self) -> &'static str {
                match self {
                    $(Self::$variant => $code),+
                }
            }

            /// The variant of a code; `None` for an unknown one.
            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

pub(crate) use coded_enum;

coded_enum! {
    /// Who made a change.
    ActorKind {
        Device => "device",
        System => "system",
        Claude => "claude",
        Rule => "rule",
        Mailbox => "mailbox",
    }
}

coded_enum! {
    /// What a change touched.
    Resource {
        Tag => "tag",
        TrustedSender => "trusted_sender",
        Device => "device",
        PairingCode => "pairing_code",
        Setting => "setting",
        Audit => "audit",
        Account => "account",
        Mail => "mail",
    }
}

coded_enum! {
    /// What was done.
    AuditAction {
        Created => "created",
        Updated => "updated",
        Deleted => "deleted",
        Added => "added",
        Removed => "removed",
        Paired => "paired",
        Revoked => "revoked",
        Purged => "purged",
        Reconnected => "reconnected",
        Disconnected => "disconnected",
        Classified => "classified",
        Moved => "moved",
        Rescued => "rescued",
        Locked => "locked",
        Unlocked => "unlocked",
        /// A conversation, from one of its mails.
        Muted => "muted",
        Unmuted => "unmuted",
        /// The user chose another tag for a mail.
        Corrected => "corrected",
        PhishingFlagged => "phishing_flagged",
        PhishingCleared => "phishing_cleared",
        /// The user said that a mail of the junk is spam.
        SpamConfirmed => "spam_confirmed",
        SpamUnconfirmed => "spam_unconfirmed",
        /// The user took a mail out of the statistics.
        LeftOut => "left_out",
        CountedAgain => "counted_again",
        /// The user said that nothing more is expected of a conversation, up
        /// to a mail.
        Settled => "settled",
        Unsettled => "unsettled",
        Pruned => "pruned",
        /// A resync's label check gave up on the classifier, refusing
        /// for good or unavailable too long: its mails stay unclassified.
        ClassificationAbandoned => "classification_abandoned",
    }
}

/// The background tasks and tools that act as the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SystemTask {
    Cli,
    AuditRetention,
    /// The background sync of the mailboxes.
    Sync,
    /// The removal of gone mails from the index.
    Prune,
    /// The archiving of what arrives in a muted conversation.
    Mute,
}

impl SystemTask {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::AuditRetention => "audit_retention",
            Self::Sync => "sync",
            Self::Prune => "prune",
            Self::Mute => "mute",
        }
    }
}

/// The author of a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    pub kind: ActorKind,
    pub id: Option<String>,
    pub label: Option<String>,
    /// Structured facts about the actor, such as the model that
    /// classified a mail. `None` for devices and system tasks.
    pub detail: Option<Details>,
}

impl Actor {
    /// A paired device: its id and its name at the time of the change.
    pub fn device(id: DeviceId, name: &DeviceName) -> Actor {
        Actor {
            kind: ActorKind::Device,
            id: Some(id.get().to_string()),
            label: Some(name.as_str().to_owned()),
            detail: None,
        }
    }

    /// A mailbox, as the author of a change it made itself, such as a
    /// lock set from the mail client: its account id and its address.
    pub fn mailbox(account: AccountId, email: &EmailAddress) -> Actor {
        Actor {
            kind: ActorKind::Mailbox,
            id: Some(account.get().to_string()),
            label: Some(email.as_str().to_owned()),
            detail: None,
        }
    }

    /// A server task.
    pub fn system(task: SystemTask) -> Actor {
        Actor {
            kind: ActorKind::System,
            id: Some(task.code().to_owned()),
            label: None,
            detail: None,
        }
    }

    /// Claude, as the classifier of a mail. The detail records which
    /// engine and model were configured and which model the provider
    /// said it served, so an audit entry explains a classification long
    /// after the configuration changed. `effort` and `served_model` are
    /// `Null` when unknown.
    pub fn claude(identity: &ClassifierIdentity, served_model: Option<&str>) -> Actor {
        Actor {
            kind: ActorKind::Claude,
            id: None,
            label: None,
            detail: Some(
                Details::new()
                    .with("engine", identity.engine.code())
                    .with("model", identity.model.as_str())
                    .with("effort", identity.effort.as_deref())
                    .with("served_model", served_model),
            ),
        }
    }
}

/// A value of a change or a detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditValue {
    Null,
    Bool(bool),
    Int(i64),
    Text(String),
}

impl From<&str> for AuditValue {
    fn from(value: &str) -> Self {
        AuditValue::Text(value.to_owned())
    }
}

impl From<Option<&str>> for AuditValue {
    fn from(value: Option<&str>) -> Self {
        value.map_or(AuditValue::Null, AuditValue::from)
    }
}

impl From<bool> for AuditValue {
    fn from(value: bool) -> Self {
        AuditValue::Bool(value)
    }
}

impl From<i64> for AuditValue {
    fn from(value: i64) -> Self {
        AuditValue::Int(value)
    }
}

impl From<u64> for AuditValue {
    fn from(value: u64) -> Self {
        AuditValue::Int(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

/// The fields a change touched: `(field, before, after)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changes(Vec<(String, AuditValue, AuditValue)>);

impl Changes {
    /// Keeps only the fields whose value differs.
    pub fn diff<'a>(
        fields: impl IntoIterator<Item = (&'a str, AuditValue, AuditValue)>,
    ) -> Changes {
        Changes(
            fields
                .into_iter()
                .filter(|(_, before, after)| before != after)
                .map(|(field, before, after)| (field.to_owned(), before, after))
                .collect(),
        )
    }

    /// The fields of a new row: each before is `Null`.
    pub fn created<'a>(fields: impl IntoIterator<Item = (&'a str, AuditValue)>) -> Changes {
        Changes(
            fields
                .into_iter()
                .map(|(field, after)| (field.to_owned(), AuditValue::Null, after))
                .collect(),
        )
    }

    /// Rebuilds the changes of a stored entry. The order is the one given:
    /// a stored entry comes back with its fields sorted by name, since
    /// JSON object keys are stored sorted.
    pub fn from_fields(fields: Vec<(String, AuditValue, AuditValue)>) -> Changes {
        Changes(fields)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &(String, AuditValue, AuditValue)> {
        self.0.iter()
    }
}

/// Structured facts about a change that are not a before and after.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details(Vec<(String, AuditValue)>);

impl Details {
    pub fn new() -> Details {
        Details::default()
    }

    /// Rebuilds the details of a stored entry, as they were written.
    pub fn from_fields(fields: Vec<(String, AuditValue)>) -> Details {
        Details(fields)
    }

    pub fn with(mut self, field: &str, value: impl Into<AuditValue>) -> Details {
        self.0.push((field.to_owned(), value.into()));
        self
    }

    pub fn iter(&self) -> impl Iterator<Item = &(String, AuditValue)> {
        self.0.iter()
    }
}

/// One change, before it is stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub at: DateTime<Utc>,
    pub actor: Actor,
    pub resource: Resource,
    pub resource_id: Option<String>,
    pub resource_label: Option<String>,
    pub account_id: Option<AccountId>,
    pub action: AuditAction,
    pub changes: Option<Changes>,
    pub details: Option<Details>,
}

impl AuditEntry {
    pub fn new(
        at: DateTime<Utc>,
        actor: &Actor,
        resource: Resource,
        action: AuditAction,
    ) -> AuditEntry {
        AuditEntry {
            at,
            actor: actor.clone(),
            resource,
            resource_id: None,
            resource_label: None,
            account_id: None,
            action,
            changes: None,
            details: None,
        }
    }

    pub fn resource_id(mut self, id: impl Into<String>) -> AuditEntry {
        self.resource_id = Some(id.into());
        self
    }

    pub fn resource_label(mut self, label: impl Into<String>) -> AuditEntry {
        self.resource_label = Some(label.into());
        self
    }

    /// The account the change belongs to.
    pub fn account_id(mut self, id: AccountId) -> AuditEntry {
        self.account_id = Some(id);
        self
    }

    pub fn changes(mut self, changes: Changes) -> AuditEntry {
        self.changes = Some(changes);
        self
    }

    pub fn details(mut self, details: Details) -> AuditEntry {
        self.details = Some(details);
        self
    }
}

/// A stored entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditRecord {
    pub id: i64,
    pub entry: AuditEntry,
}

/// How many days the audit log keeps its entries: 1 to 3650.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuditRetention(u16);

/// A retention outside 1..=3650 days.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("audit_retention_out_of_range")]
pub struct AuditRetentionOutOfRange;

impl AuditRetention {
    pub const DEFAULT: AuditRetention = AuditRetention(30);

    pub fn new(days: u32) -> Result<AuditRetention, AuditRetentionOutOfRange> {
        match u16::try_from(days) {
            Ok(d) if (1..=3650).contains(&d) => Ok(AuditRetention(d)),
            _ => Err(AuditRetentionOutOfRange),
        }
    }

    pub fn days(&self) -> u16 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClassifierEngine;

    fn name(raw: &str) -> DeviceName {
        DeviceName::new(raw).unwrap()
    }

    fn text(s: &str) -> AuditValue {
        AuditValue::from(s)
    }

    #[test]
    fn prune_codes() {
        assert_eq!(AuditAction::Pruned.code(), "pruned");
        assert_eq!(SystemTask::Prune.code(), "prune");
    }

    #[test]
    fn diff_keeps_only_changed_fields() {
        let changes = Changes::diff([
            ("name", text("A"), text("B")),
            ("color", text("#fff"), text("#fff")),
        ]);
        let got: Vec<_> = changes.iter().cloned().collect();
        assert_eq!(got, vec![("name".to_owned(), text("A"), text("B"))]);
    }

    #[test]
    fn diff_of_equal_values_is_empty() {
        let changes = Changes::diff([("name", text("A"), text("A"))]);
        assert!(changes.is_empty());
    }

    #[test]
    fn created_sets_null_before() {
        let changes = Changes::created([("name", text("A"))]);
        let got: Vec<_> = changes.iter().cloned().collect();
        assert_eq!(got, vec![("name".to_owned(), AuditValue::Null, text("A"))]);
    }

    #[test]
    fn codes_round_trip() {
        let actors = ["device", "system", "claude", "rule", "mailbox"];
        for code in actors {
            assert_eq!(ActorKind::from_code(code).unwrap().code(), code);
        }
        let resources = [
            "mail",
            "tag",
            "trusted_sender",
            "device",
            "pairing_code",
            "setting",
            "audit",
            "account",
        ];
        for code in resources {
            assert_eq!(Resource::from_code(code).unwrap().code(), code);
        }
        let actions = [
            "classified",
            "moved",
            "rescued",
            "locked",
            "unlocked",
            "created",
            "updated",
            "deleted",
            "added",
            "removed",
            "paired",
            "revoked",
            "purged",
            "reconnected",
            "disconnected",
            "classification_abandoned",
            "left_out",
            "counted_again",
            "settled",
            "unsettled",
        ];
        for code in actions {
            assert_eq!(AuditAction::from_code(code).unwrap().code(), code);
        }
        assert_eq!(ActorKind::from_code("user"), None);
        assert_eq!(Resource::from_code("message"), None);
        assert_eq!(AuditAction::from_code("deleted_forever"), None);
    }

    #[test]
    fn retention_bounds() {
        assert!(AuditRetention::new(0).is_err());
        assert!(AuditRetention::new(3651).is_err());
        assert!(AuditRetention::new(u32::MAX).is_err());
        for days in [1, 30, 3650] {
            assert_eq!(AuditRetention::new(days).unwrap().days(), days as u16);
        }
        assert_eq!(AuditRetention::DEFAULT.days(), 30);
    }

    #[test]
    fn device_actor() {
        let actor = Actor::device(DeviceId::new(7), &name("Test phone"));
        assert_eq!(actor.kind, ActorKind::Device);
        assert_eq!(actor.id.as_deref(), Some("7"));
        assert_eq!(actor.label.as_deref(), Some("Test phone"));
    }

    #[test]
    fn mailbox_actor_carries_account_and_address() {
        let email = EmailAddress::parse("someone@example.test").unwrap();
        let actor = Actor::mailbox(AccountId::new(7), &email);
        assert_eq!(actor.kind, ActorKind::Mailbox);
        assert_eq!(actor.id.as_deref(), Some("7"));
        assert_eq!(actor.label.as_deref(), Some("someone@example.test"));
        assert_eq!(actor.detail, None);
    }

    #[test]
    fn system_actor_carries_the_task_code() {
        let actor = Actor::system(SystemTask::AuditRetention);
        assert_eq!(actor.kind, ActorKind::System);
        assert_eq!(actor.id.as_deref(), Some("audit_retention"));
        assert_eq!(actor.label, None);
    }

    fn identity(effort: Option<&str>) -> ClassifierIdentity {
        ClassifierIdentity {
            engine: ClassifierEngine::Api,
            model: "claude-sonnet-x".into(),
            effort: effort.map(str::to_owned),
        }
    }

    #[test]
    fn claude_actor_carries_the_model_detail() {
        let actor = Actor::claude(&identity(Some("low")), Some("claude-sonnet-x-served"));
        assert_eq!(actor.kind, ActorKind::Claude);
        assert_eq!(actor.id, None);
        assert_eq!(actor.label, None);
        let detail: Vec<_> = actor.detail.unwrap().iter().cloned().collect();
        assert_eq!(
            detail,
            vec![
                ("engine".to_owned(), text("api")),
                ("model".to_owned(), text("claude-sonnet-x")),
                ("effort".to_owned(), text("low")),
                ("served_model".to_owned(), text("claude-sonnet-x-served")),
            ]
        );
    }

    #[test]
    fn claude_actor_without_effort_or_served_model_has_nulls() {
        let actor = Actor::claude(&identity(None), None);
        let detail: Vec<_> = actor.detail.unwrap().iter().cloned().collect();
        assert_eq!(detail[2], ("effort".to_owned(), AuditValue::Null));
        assert_eq!(detail[3], ("served_model".to_owned(), AuditValue::Null));
    }

    #[test]
    fn sync_actor_carries_the_task_code() {
        let actor = Actor::system(SystemTask::Sync);
        assert_eq!(actor.id.as_deref(), Some("sync"));
    }

    #[test]
    fn entry_carries_its_account() {
        let entry = AuditEntry::new(
            DateTime::<Utc>::UNIX_EPOCH,
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            AuditAction::Added,
        );
        assert_eq!(entry.account_id, None);
        assert_eq!(
            entry.account_id(AccountId::new(7)).account_id,
            Some(AccountId::new(7))
        );
    }

    #[test]
    fn values_convert() {
        assert_eq!(AuditValue::from(None::<&str>), AuditValue::Null);
        assert_eq!(AuditValue::from(Some("x")), text("x"));
        assert_eq!(AuditValue::from(u64::MAX), AuditValue::Int(i64::MAX));
        assert_eq!(AuditValue::from(3_i64), AuditValue::Int(3));
    }
}
