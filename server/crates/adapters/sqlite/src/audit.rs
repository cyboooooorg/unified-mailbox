//! The audit log over SQLite.

use chrono::{DateTime, Utc};
use domain::{AuditEntry, AuditValue};
use ports::{AuditLog, AuditPage, AuditQuery, RepositoryError};
use serde_json::{Map, Value, json};
use sqlx::SqliteConnection;

use crate::Store;
use crate::time::to_db;

fn json_value(value: &AuditValue) -> Value {
    match value {
        AuditValue::Null => Value::Null,
        AuditValue::Bool(b) => json!(b),
        AuditValue::Int(i) => json!(i),
        AuditValue::Text(t) => json!(t),
    }
}

/// Writes one entry on `conn`, so the caller's transaction holds the
/// change and its entry together. `changes` is stored as
/// `{field: [before, after]}` and `details` as `{field: value}`.
// No caller outside the tests until the use cases write entries (task 3).
#[allow(dead_code)]
pub(crate) async fn insert_entry(
    conn: &mut SqliteConnection,
    entry: &AuditEntry,
) -> Result<(), sqlx::Error> {
    let changes = entry.changes.as_ref().map(|c| {
        let map: Map<String, Value> = c
            .iter()
            .map(|(field, before, after)| {
                (
                    field.clone(),
                    json!([json_value(before), json_value(after)]),
                )
            })
            .collect();
        Value::Object(map).to_string()
    });
    let details = entry.details.as_ref().map(|d| {
        let map: Map<String, Value> = d
            .iter()
            .map(|(field, value)| (field.clone(), json_value(value)))
            .collect();
        Value::Object(map).to_string()
    });
    sqlx::query(
        "INSERT INTO audit (at, actor, actor_id, actor_label, resource, resource_id, \
         resource_label, account_id, action, changes, details) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(to_db(entry.at))
    .bind(entry.actor.kind.code())
    .bind(&entry.actor.id)
    .bind(&entry.actor.label)
    .bind(entry.resource.code())
    .bind(&entry.resource_id)
    .bind(&entry.resource_label)
    .bind(entry.account_id.map(|a| a.get()))
    .bind(entry.action.code())
    .bind(changes)
    .bind(details)
    .execute(conn)
    .await?;
    Ok(())
}
/// Stub: Task 7 implements `list`, Task 8 `purge_before`.
#[async_trait::async_trait]
impl AuditLog for Store {
    async fn list(&self, _query: &AuditQuery) -> Result<AuditPage, RepositoryError> {
        Ok(AuditPage::default())
    }

    async fn purge_before(
        &self,
        _cutoff: DateTime<Utc>,
        _entry: AuditEntry,
    ) -> Result<u64, RepositoryError> {
        Ok(0)
    }
}
