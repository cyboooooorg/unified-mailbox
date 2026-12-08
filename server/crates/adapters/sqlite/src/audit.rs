//! The audit log over SQLite.

use chrono::{DateTime, Utc};
use domain::{
    AccountId, Actor, ActorKind, AuditAction, AuditEntry, AuditRecord, AuditValue, Changes,
    Details, Resource,
};
use ports::{AuditLog, AuditPage, AuditQuery, RepositoryError};
use serde_json::{Map, Value, json};
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::Store;
use crate::time::{from_db, to_db};

/// `{field: value}`, the stored form of `details` and `actor_detail`.
fn details_json(details: &Details) -> String {
    let map: Map<String, Value> = details
        .iter()
        .map(|(field, value)| (field.clone(), json_value(value)))
        .collect();
    Value::Object(map).to_string()
}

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
    let details = entry.details.as_ref().map(details_json);
    let actor_detail = entry.actor.detail.as_ref().map(details_json);
    sqlx::query(
        "INSERT INTO audit (at, actor, actor_id, actor_label, actor_detail, resource, \
         resource_id, resource_label, account_id, action, changes, details) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(to_db(entry.at))
    .bind(entry.actor.kind.code())
    .bind(&entry.actor.id)
    .bind(&entry.actor.label)
    .bind(actor_detail)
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
fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError(format!("stored audit {what} is invalid").into())
}

/// The pattern of a literal, case-insensitive (ASCII) search: `%`, `_` and
/// `\` are escaped for `ESCAPE '\'`.
fn like_pattern(q: &str) -> String {
    let mut pattern = String::with_capacity(q.len() + 2);
    pattern.push('%');
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

type Row = (
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    String,
    Option<String>,
    Option<String>,
);

fn json_audit(value: Value) -> Result<AuditValue, RepositoryError> {
    match value {
        Value::Null => Ok(AuditValue::Null),
        Value::Bool(b) => Ok(AuditValue::Bool(b)),
        Value::Number(n) => n
            .as_i64()
            .map(AuditValue::Int)
            .ok_or_else(|| corrupt("value")),
        Value::String(s) => Ok(AuditValue::Text(s)),
        _ => Err(corrupt("value")),
    }
}

fn object(raw: &str) -> Result<Map<String, Value>, RepositoryError> {
    match serde_json::from_str(raw) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(corrupt("json")),
    }
}

fn record(row: Row) -> Result<AuditRecord, RepositoryError> {
    let (id, at, actor, actor_id, actor_label, actor_detail) =
        (row.0, row.1, row.2, row.3, row.4, row.5);
    let (resource, resource_id, resource_label) = (row.6, row.7, row.8);
    let (account_id, action, changes, details) = (row.9, row.10, row.11, row.12);
    let changes = changes
        .map(|raw| {
            let fields = object(&raw)?
                .into_iter()
                .map(|(field, pair)| match pair {
                    Value::Array(pair) if pair.len() == 2 => {
                        let mut pair = pair.into_iter();
                        let before = json_audit(pair.next().unwrap_or(Value::Null))?;
                        let after = json_audit(pair.next().unwrap_or(Value::Null))?;
                        Ok((field, before, after))
                    }
                    _ => Err(corrupt("changes")),
                })
                .collect::<Result<Vec<_>, RepositoryError>>()?;
            Ok::<_, RepositoryError>(Changes::from_fields(fields))
        })
        .transpose()?;
    let parse_details = |raw: String| {
        let fields = object(&raw)?
            .into_iter()
            .map(|(field, value)| Ok((field, json_audit(value)?)))
            .collect::<Result<Vec<_>, RepositoryError>>()?;
        Ok::<_, RepositoryError>(Details::from_fields(fields))
    };
    let details = details.map(parse_details).transpose()?;
    let actor_detail = actor_detail.map(parse_details).transpose()?;
    Ok(AuditRecord {
        id,
        entry: AuditEntry {
            at: from_db(&at).ok_or_else(|| corrupt("time"))?,
            actor: Actor {
                kind: ActorKind::from_code(&actor).ok_or_else(|| corrupt("actor"))?,
                id: actor_id,
                label: actor_label,
                detail: actor_detail,
            },
            resource: Resource::from_code(&resource).ok_or_else(|| corrupt("resource"))?,
            resource_id,
            resource_label,
            account_id: account_id.map(AccountId::new),
            action: AuditAction::from_code(&action).ok_or_else(|| corrupt("action"))?,
            changes,
            details,
        },
    })
}

#[async_trait::async_trait]
impl AuditLog for Store {
    async fn list(&self, query: &AuditQuery) -> Result<AuditPage, RepositoryError> {
        let mut sql = QueryBuilder::<Sqlite>::new(
            "SELECT id, at, actor, actor_id, actor_label, actor_detail, resource, \
             resource_id, resource_label, account_id, action, changes, details \
             FROM audit WHERE 1 = 1",
        );
        if let Some(actor) = query.actor {
            sql.push(" AND actor = ").push_bind(actor.code());
        }
        if let Some(id) = &query.actor_id {
            sql.push(" AND actor_id = ").push_bind(id.clone());
        }
        if let Some(resource) = query.resource {
            sql.push(" AND resource = ").push_bind(resource.code());
        }
        if let Some(id) = &query.resource_id {
            sql.push(" AND resource_id = ").push_bind(id.clone());
        }
        if let Some(action) = query.action {
            sql.push(" AND action = ").push_bind(action.code());
        }
        if let Some(account) = query.account_id {
            sql.push(" AND account_id = ").push_bind(account.get());
        }
        if let Some(since) = query.since {
            sql.push(" AND at >= ").push_bind(to_db(since));
        }
        if let Some(until) = query.until {
            sql.push(" AND at <= ").push_bind(to_db(until));
        }
        if let Some(before) = query.before {
            sql.push(" AND id < ").push_bind(before);
        }
        let q = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
        if let Some(q) = q {
            let pattern = like_pattern(q);
            sql.push(" AND (actor_label LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR resource_id LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR resource_label LIKE ")
                .push_bind(pattern.clone())
                .push(
                    " ESCAPE '\\' OR EXISTS (SELECT 1 FROM json_tree(audit.changes) \
                     WHERE atom LIKE ",
                )
                .push_bind(pattern.clone())
                .push(
                    " ESCAPE '\\') OR EXISTS (SELECT 1 FROM json_tree(audit.details) \
                     WHERE atom LIKE ",
                )
                .push_bind(pattern)
                .push(" ESCAPE '\\'))");
        }
        sql.push(" ORDER BY id DESC LIMIT ")
            .push_bind(i64::from(query.limit) + 1);
        let rows: Vec<Row> = sql
            .build_query_as()
            .fetch_all(self.read())
            .await
            .map_err(fail)?;
        let mut items = rows
            .into_iter()
            .map(record)
            .collect::<Result<Vec<_>, _>>()?;
        let limit = usize::from(query.limit);
        let next_before = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|r| r.id)
        } else {
            None
        };
        Ok(AuditPage { items, next_before })
    }

    async fn purge_before(
        &self,
        cutoff: DateTime<Utc>,
        mut entry: AuditEntry,
    ) -> Result<u64, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let deleted = sqlx::query("DELETE FROM audit WHERE at < ?")
            .bind(to_db(cutoff))
            .execute(&mut *tx)
            .await
            .map_err(fail)?
            .rows_affected();
        entry.details = Some(
            entry
                .details
                .take()
                .unwrap_or_default()
                .with("deleted", deleted),
        );
        insert_entry(&mut tx, &entry).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use domain::{AuditAction, Changes, Details, DeviceId, DeviceName, Resource};

    use super::*;
    use crate::store::test_store;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 27, 9, 0, 0).unwrap()
    }

    fn device(name: &str) -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new(name).unwrap())
    }

    fn tag_entry(at: DateTime<Utc>, key: &str) -> AuditEntry {
        AuditEntry::new(
            at,
            &device("Test phone"),
            Resource::Tag,
            AuditAction::Created,
        )
        .resource_id(key)
        .resource_label(key)
    }

    async fn put(store: &Store, entry: &AuditEntry) {
        let mut conn = store.write().acquire().await.unwrap();
        insert_entry(&mut conn, entry).await.unwrap();
    }

    fn query(limit: u16) -> AuditQuery {
        AuditQuery {
            actor: None,
            actor_id: None,
            resource: None,
            resource_id: None,
            action: None,
            account_id: None,
            since: None,
            until: None,
            q: None,
            before: None,
            limit,
        }
    }

    fn ids(page: &AuditPage) -> Vec<i64> {
        page.items.iter().map(|r| r.id).collect()
    }

    async fn rows(store: &Store, count: i64) {
        for i in 0..count {
            put(
                store,
                &tag_entry(t0() + Duration::seconds(i), &format!("k{i}")),
            )
            .await;
        }
    }

    #[tokio::test]
    async fn each_filter_alone() {
        let (store, _dir) = test_store().await;
        let other = Actor::system(domain::SystemTask::Cli);
        put(&store, &tag_entry(t0(), "a")).await;
        put(
            &store,
            &AuditEntry::new(t0(), &other, Resource::Device, AuditAction::Paired).resource_id("9"),
        )
        .await;
        let mut with_account = AuditEntry::new(
            t0(),
            &device("Other"),
            Resource::Setting,
            AuditAction::Updated,
        );
        with_account.account_id = Some(AccountId::new(3));
        put(&store, &with_account).await;

        let q = |f: &dyn Fn(&mut AuditQuery)| {
            let mut q = query(50);
            f(&mut q);
            q
        };
        let cases: Vec<(AuditQuery, Vec<i64>)> = vec![
            (q(&|q| q.actor = Some(ActorKind::System)), vec![2]),
            (q(&|q| q.actor_id = Some("cli".into())), vec![2]),
            (q(&|q| q.resource = Some(Resource::Tag)), vec![1]),
            (q(&|q| q.resource_id = Some("9".into())), vec![2]),
            (q(&|q| q.action = Some(AuditAction::Updated)), vec![3]),
            (q(&|q| q.account_id = Some(AccountId::new(3))), vec![3]),
        ];
        for (query, expected) in cases {
            let page = store.list(&query).await.unwrap();
            assert_eq!(ids(&page), expected, "{query:?}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn filters_combined() {
        let (store, _dir) = test_store().await;
        put(&store, &tag_entry(t0(), "a")).await;
        let mut updated = tag_entry(t0(), "a");
        updated.action = AuditAction::Updated;
        put(&store, &updated).await;
        put(&store, &tag_entry(t0(), "b")).await;
        let mut q = query(50);
        q.resource = Some(Resource::Tag);
        q.resource_id = Some("a".into());
        q.action = Some(AuditAction::Updated);
        assert_eq!(ids(&store.list(&q).await.unwrap()), vec![2]);
        store.close().await;
    }

    #[tokio::test]
    async fn since_until_inclusive() {
        let (store, _dir) = test_store().await;
        rows(&store, 5).await;
        let mut q = query(50);
        q.since = Some(t0() + Duration::seconds(1));
        q.until = Some(t0() + Duration::seconds(3));
        assert_eq!(ids(&store.list(&q).await.unwrap()), vec![4, 3, 2]);
        store.close().await;
    }

    #[tokio::test]
    async fn newest_first() {
        let (store, _dir) = test_store().await;
        rows(&store, 3).await;
        let page = store.list(&query(50)).await.unwrap();
        assert_eq!(ids(&page), vec![3, 2, 1]);
        assert_eq!(page.items[0].entry.resource_id.as_deref(), Some("k2"));
        assert_eq!(page.items[0].entry.at, t0() + Duration::seconds(2));
        store.close().await;
    }

    #[tokio::test]
    async fn cursor_three_pages_no_gap_no_duplicate() {
        let (store, _dir) = test_store().await;
        rows(&store, 120).await;
        let mut seen = Vec::new();
        let mut q = query(50);
        let mut sizes = Vec::new();
        loop {
            let page = store.list(&q).await.unwrap();
            sizes.push(page.items.len());
            seen.extend(ids(&page));
            match page.next_before {
                Some(before) => q.before = Some(before),
                None => break,
            }
        }
        assert_eq!(sizes, vec![50, 50, 20]);
        assert_eq!(seen, (1..=120).rev().collect::<Vec<i64>>());
        store.close().await;
    }

    #[tokio::test]
    async fn full_last_page_has_no_next() {
        let (store, _dir) = test_store().await;
        rows(&store, 100).await;
        let first = store.list(&query(50)).await.unwrap();
        assert_eq!(first.next_before, Some(51));
        let mut q = query(50);
        q.before = first.next_before;
        let last = store.list(&q).await.unwrap();
        assert_eq!(last.items.len(), 50);
        assert_eq!(last.next_before, None);
        store.close().await;
    }

    #[tokio::test]
    async fn cursor_is_stable_when_rows_arrive() {
        let (store, _dir) = test_store().await;
        rows(&store, 120).await;
        let first = store.list(&query(50)).await.unwrap();
        rows(&store, 10).await;
        let mut q = query(50);
        q.before = first.next_before;
        let second = store.list(&q).await.unwrap();
        assert_eq!(ids(&first).last(), Some(&71));
        assert_eq!(ids(&second), (21..=70).rev().collect::<Vec<i64>>());
        store.close().await;
    }

    async fn searched(store: &Store, q: &str) -> Vec<i64> {
        let mut query = query(50);
        query.q = Some(q.to_owned());
        ids(&store.list(&query).await.unwrap())
    }

    #[tokio::test]
    async fn q_case_insensitive_ascii() {
        let (store, _dir) = test_store().await;
        put(&store, &tag_entry(t0(), "Travel")).await;
        put(&store, &tag_entry(t0(), "work")).await;
        assert_eq!(searched(&store, "tRAV").await, vec![1]);
        assert_eq!(searched(&store, "  WORK ").await, vec![2]);
        assert_eq!(searched(&store, "   ").await, vec![2, 1]);
        store.close().await;
    }

    #[tokio::test]
    async fn q_literal_percent_underscore_backslash() {
        let (store, _dir) = test_store().await;
        put(&store, &tag_entry(t0(), "50% off")).await;
        put(&store, &tag_entry(t0(), "a_b")).await;
        put(&store, &tag_entry(t0(), "axb")).await;
        put(&store, &tag_entry(t0(), "back\\slash")).await;
        put(&store, &tag_entry(t0(), "plain")).await;
        assert_eq!(searched(&store, "50%").await, vec![1]);
        assert_eq!(searched(&store, "a_b").await, vec![2]);
        assert_eq!(searched(&store, "\\").await, vec![4]);
        assert_eq!(searched(&store, "%").await, vec![1]);
        store.close().await;
    }

    #[tokio::test]
    async fn q_matches_the_actor_label() {
        let (store, _dir) = test_store().await;
        put(&store, &tag_entry(t0(), "k1")).await;
        let system = AuditEntry::new(
            t0(),
            &Actor::system(domain::SystemTask::Cli),
            Resource::Device,
            AuditAction::Paired,
        );
        put(&store, &system).await;
        assert_eq!(searched(&store, "test pho").await, vec![1]);
        store.close().await;
    }

    #[tokio::test]
    async fn q_matches_the_resource_label_and_the_resource_id_separately() {
        let (store, _dir) = test_store().await;
        let entry = AuditEntry::new(
            t0(),
            &Actor::system(domain::SystemTask::Cli),
            Resource::Tag,
            AuditAction::Created,
        )
        .resource_id("k1")
        .resource_label("Travel");
        put(&store, &entry).await;
        assert_eq!(searched(&store, "trav").await, vec![1], "label");
        assert_eq!(searched(&store, "k1").await, vec![1], "id");
        assert!(searched(&store, "k2").await.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn q_ignores_json_keys_and_syntax() {
        let (store, _dir) = test_store().await;
        let entry = AuditEntry::new(t0(), &device("Phone"), Resource::Tag, AuditAction::Updated)
            .resource_id("k")
            .changes(Changes::diff([(
                "color",
                AuditValue::from("#fff"),
                AuditValue::from("#000"),
            )]));
        put(&store, &entry).await;
        for q in ["color", "null", "[", "\"", ","] {
            assert!(searched(&store, q).await.is_empty(), "{q}");
        }
        assert_eq!(searched(&store, "#000").await, vec![1]);
        store.close().await;
    }

    #[tokio::test]
    async fn q_matches_details_values() {
        let (store, _dir) = test_store().await;
        let entry = AuditEntry::new(t0(), &device("Phone"), Resource::Tag, AuditAction::Deleted)
            .details(Details::new().with("moved_to", "newsletter"));
        put(&store, &entry).await;
        assert_eq!(searched(&store, "newslet").await, vec![1]);
        assert!(searched(&store, "moved_to").await.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn changes_and_details_round_trip() {
        let (store, _dir) = test_store().await;
        let entry = AuditEntry::new(t0(), &device("Phone"), Resource::Tag, AuditAction::Updated)
            .changes(Changes::diff([("name", "A".into(), AuditValue::Null)]))
            .details(Details::new().with("n", 3_i64).with("ok", true));
        put(&store, &entry).await;
        let got = store.list(&query(5)).await.unwrap().items.remove(0).entry;
        assert_eq!(got, entry);
        store.close().await;
    }

    fn purge_entry(at: DateTime<Utc>) -> AuditEntry {
        AuditEntry::new(
            at,
            &Actor::system(domain::SystemTask::AuditRetention),
            Resource::Audit,
            AuditAction::Purged,
        )
        .details(Details::new().with("retention_days", 30_i64))
    }

    #[tokio::test]
    async fn purge_deletes_only_older_rows() {
        let (store, _dir) = test_store().await;
        put(&store, &tag_entry(t0() - Duration::seconds(2), "old")).await;
        put(&store, &tag_entry(t0() - Duration::seconds(1), "older")).await;
        put(&store, &tag_entry(t0() + Duration::seconds(1), "new")).await;
        let deleted = store
            .purge_before(t0(), purge_entry(t0() + Duration::seconds(5)))
            .await
            .unwrap();
        assert_eq!(deleted, 2);
        let page = store.list(&query(10)).await.unwrap();
        let keys: Vec<_> = page
            .items
            .iter()
            .map(|r| r.entry.resource_id.clone().unwrap_or_default())
            .collect();
        assert_eq!(keys, ["", "new"]);
    }

    #[tokio::test]
    async fn purge_keeps_the_boundary_row() {
        let (store, _dir) = test_store().await;
        put(&store, &tag_entry(t0(), "edge")).await;
        let deleted = store
            .purge_before(t0(), purge_entry(t0() + Duration::seconds(5)))
            .await
            .unwrap();
        assert_eq!(deleted, 0);
        let page = store.list(&query(10)).await.unwrap();
        assert_eq!(page.items.len(), 2);
    }

    #[tokio::test]
    async fn purge_writes_its_entry_when_nothing_deleted() {
        let (store, _dir) = test_store().await;
        let deleted = store.purge_before(t0(), purge_entry(t0())).await.unwrap();
        assert_eq!(deleted, 0);
        let raw: (String, String, String, String) =
            sqlx::query_as("SELECT actor, resource, action, details FROM audit")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(
            (raw.0.as_str(), raw.1.as_str(), raw.2.as_str()),
            ("system", "audit", "purged")
        );
        // JSON object keys come back sorted: compare the value.
        let details: Value = serde_json::from_str(&raw.3).unwrap();
        assert_eq!(details, json!({"retention_days": 30, "deleted": 0}));
    }

    #[tokio::test]
    async fn purge_rolls_back_when_its_entry_cannot_be_written() {
        let (store, _dir) = test_store().await;
        put(&store, &tag_entry(t0() - Duration::seconds(2), "old")).await;
        put(&store, &tag_entry(t0() + Duration::seconds(1), "new")).await;
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();

        let result = store
            .purge_before(t0(), purge_entry(t0() + Duration::seconds(5)))
            .await;

        assert!(result.is_err());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(count, 2, "the old row is still there");
    }
}
