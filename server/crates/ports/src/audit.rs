//! The audit log: who changed what, and when.

use chrono::{DateTime, Utc};
use domain::{AccountId, ActorKind, AuditAction, AuditEntry, AuditRecord, Resource};

use crate::RepositoryError;

/// Filters and cursor of a page of the log. Every filter is optional and
/// they combine with AND.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditQuery {
    pub actor: Option<ActorKind>,
    pub actor_id: Option<String>,
    pub resource: Option<Resource>,
    pub resource_id: Option<String>,
    pub action: Option<AuditAction>,
    pub account_id: Option<AccountId>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    /// Free text searched in the entry's labels and values.
    pub q: Option<String>,
    /// Cursor: only entries with an id below this one.
    pub before: Option<i64>,
    pub limit: u16,
}

/// A page of the log, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuditPage {
    pub items: Vec<AuditRecord>,
    /// The `before` of the next page; `None` on the last one.
    pub next_before: Option<i64>,
}

/// Reads and purges the audit log. Entries are written by the repositories,
/// in the transaction of the change they describe.
#[async_trait::async_trait]
pub trait AuditLog: Send + Sync {
    async fn list(&self, query: &AuditQuery) -> Result<AuditPage, RepositoryError>;

    /// Deletes the entries older than `cutoff` and returns how many. The
    /// adapter adds `deleted` to the entry's `details`, then writes the
    /// entry in the same transaction.
    async fn purge_before(
        &self,
        cutoff: DateTime<Utc>,
        entry: AuditEntry,
    ) -> Result<u64, RepositoryError>;
}
