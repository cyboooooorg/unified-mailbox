//! `TagRepository` over SQLite: the tags and the category of the mails.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use domain::{
    AuditEntry, AuditValue, Changes, Color, Details, Tag, TagDescription, TagKey, TagName,
};
use ports::{RepositoryError, TagDeleted, TagRepository, TagUpdate, TagWriteError};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::audit::insert_entry;
use crate::store::Store;
use crate::time::to_db;

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError(format!("stored {what} is invalid").into())
}

/// A `UNIQUE` violation on the folded name is a name clash; anything else
/// is a repository failure.
fn write_error(err: sqlx::Error) -> TagWriteError {
    if let sqlx::Error::Database(db) = &err
        && db.message().contains("tags.name_folded")
    {
        return TagWriteError::NameTaken;
    }
    if let sqlx::Error::Database(db) = &err
        && db.message().contains("tags.key")
    {
        return TagWriteError::KeyTaken;
    }
    TagWriteError::Repository(fail(err))
}

fn tag_from_row(row: &SqliteRow) -> Result<Tag, RepositoryError> {
    let build = || -> Option<Tag> {
        let key = TagKey::from_stored(row.try_get::<&str, _>("key").ok()?).ok()?;
        let name = row
            .try_get::<Option<String>, _>("name")
            .ok()?
            .map(|n| TagName::parse(&n))
            .transpose()
            .ok()?;
        let description = row
            .try_get::<Option<String>, _>("description")
            .ok()?
            .map(|d| TagDescription::parse(&d))
            .transpose()
            .ok()?;
        let color = Color::parse(row.try_get::<&str, _>("color").ok()?).ok()?;
        Tag::new(key, name, description, color).ok()
    };
    build().ok_or_else(|| corrupt("tag"))
}

const COLUMNS: &str = "key, name, description, color";

#[async_trait::async_trait]
impl TagRepository for Store {
    async fn list(&self) -> Result<Vec<Tag>, RepositoryError> {
        let rows = sqlx::query(&format!("SELECT {COLUMNS} FROM tags ORDER BY position"))
            .fetch_all(self.read())
            .await
            .map_err(fail)?;
        rows.iter().map(tag_from_row).collect()
    }

    async fn find(&self, key: &TagKey) -> Result<Option<Tag>, RepositoryError> {
        let row = sqlx::query(&format!("SELECT {COLUMNS} FROM tags WHERE key = ?"))
            .bind(key.as_str())
            .fetch_optional(self.read())
            .await
            .map_err(fail)?;
        row.as_ref().map(tag_from_row).transpose()
    }

    async fn insert(
        &self,
        tag: &Tag,
        at: DateTime<Utc>,
        audit: &AuditEntry,
    ) -> Result<(), TagWriteError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        sqlx::query(
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES (?, (SELECT COALESCE(MAX(position), 0) + 1 FROM tags), ?, ?, ?, ?, ?)",
        )
        .bind(tag.key.as_str())
        .bind(tag.name.as_ref().map(TagName::as_str))
        .bind(tag.name.as_ref().map(TagName::folded))
        .bind(tag.description.as_ref().map(TagDescription::as_str))
        .bind(tag.color.as_str())
        .bind(to_db(at))
        .execute(&mut *tx)
        .await
        .map_err(write_error)?;
        insert_entry(&mut tx, audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(())
    }

    async fn update(&self, tag: &Tag, audit: AuditEntry) -> Result<TagUpdate, TagWriteError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        // Read in the transaction, so the diff is against the row this
        // write replaces.
        let Some(row) = sqlx::query("SELECT name, description, color FROM tags WHERE key = ?")
            .bind(tag.key.as_str())
            .fetch_optional(&mut *tx)
            .await
            .map_err(fail)?
        else {
            return Ok(TagUpdate::NotFound);
        };
        let stored = |column: &str| -> Result<AuditValue, RepositoryError> {
            let text: Option<String> = row.try_get(column).map_err(fail)?;
            Ok(text.as_deref().into())
        };
        let changes = Changes::diff([
            (
                "name",
                stored("name")?,
                tag.name.as_ref().map(TagName::as_str).into(),
            ),
            (
                "description",
                stored("description")?,
                tag.description.as_ref().map(TagDescription::as_str).into(),
            ),
            ("color", stored("color")?, tag.color.as_str().into()),
        ]);
        if changes.is_empty() {
            return Ok(TagUpdate::Unchanged);
        }
        sqlx::query(
            "UPDATE tags SET name = ?, name_folded = ?, description = ?, color = ? WHERE key = ?",
        )
        .bind(tag.name.as_ref().map(TagName::as_str))
        .bind(tag.name.as_ref().map(TagName::folded))
        .bind(tag.description.as_ref().map(TagDescription::as_str))
        .bind(tag.color.as_str())
        .bind(tag.key.as_str())
        .execute(&mut *tx)
        .await
        .map_err(write_error)?;
        insert_entry(&mut tx, &audit.changes(changes))
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(TagUpdate::Updated)
    }

    async fn delete(
        &self,
        key: &TagKey,
        move_to: Option<&TagKey>,
        audit: AuditEntry,
    ) -> Result<TagDeleted, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        // The name is read by the delete itself: a rename between the use
        // case's read and this transaction cannot label the entry wrongly.
        let Some((name,)) =
            sqlx::query_as::<_, (Option<String>,)>("DELETE FROM tags WHERE key = ? RETURNING name")
                .bind(key.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(fail)?
        else {
            return Ok(TagDeleted::NotFound);
        };
        let audit = match name {
            Some(name) => audit.resource_label(name),
            None => audit,
        };
        if let Some(target) = move_to {
            let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM tags WHERE key = ?")
                .bind(target.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(fail)?;
            if exists.is_none() {
                // Dropping the transaction rolls the delete back.
                return Ok(TagDeleted::MoveToMissing);
            }
        }
        let refiled = sqlx::query(
            // A mail that finds its first category again is no longer
            // corrected.
            "UPDATE mails SET category = ?1, \
             corrected_at = CASE WHEN corrected_from IS ?1 THEN NULL ELSE corrected_at END, \
             corrected_from = CASE WHEN corrected_from IS ?1 THEN NULL ELSE corrected_from END \
             WHERE category = ?2",
        )
        .bind(move_to.map(TagKey::as_str))
        .bind(key.as_str())
        .execute(&mut *tx)
        .await
        .map_err(fail)?
        .rows_affected();
        let details = Details::new()
            .with("move_to", move_to.map(TagKey::as_str))
            .with("mails_refiled", refiled);
        insert_entry(&mut tx, &audit.details(details))
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(TagDeleted::Deleted)
    }

    async fn seed_if_empty(
        &self,
        tags: &[Tag],
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tags")
            .fetch_one(&mut *tx)
            .await
            .map_err(fail)?;
        if count > 0 {
            return Ok(false);
        }
        for (index, tag) in tags.iter().enumerate() {
            sqlx::query(
                "INSERT INTO tags \
                 (key, position, name, name_folded, description, color, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(tag.key.as_str())
            .bind(i64::try_from(index + 1).map_err(fail)?)
            .bind(tag.name.as_ref().map(TagName::as_str))
            .bind(tag.name.as_ref().map(TagName::folded))
            .bind(tag.description.as_ref().map(TagDescription::as_str))
            .bind(tag.color.as_str())
            .bind(to_db(at))
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }

    async fn mail_counts(&self) -> Result<HashMap<TagKey, u64>, RepositoryError> {
        let rows = sqlx::query(
            "SELECT tags.key AS key, COUNT(*) AS n FROM tags \
             JOIN mails ON mails.category = tags.key \
             WHERE mails.location <> 'trash' GROUP BY tags.key",
        )
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        rows.iter()
            .map(|row| {
                let key = TagKey::from_stored(row.try_get::<&str, _>("key").map_err(fail)?)
                    .map_err(|_| corrupt("tag"))?;
                let n: i64 = row.try_get("n").map_err(fail)?;
                Ok((key, u64::try_from(n).map_err(fail)?))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::{Actor, AuditAction, AuditEntry, Resource, default_tags};
    use ports::TagUpdate;
    use sqlx::SqlitePool;

    use super::*;
    use crate::schema_tests::{AT, account, mail};
    use crate::store::test_store;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 30, 9, 0, 0).unwrap()
    }

    fn key(raw: &str) -> TagKey {
        TagKey::from_stored(raw).unwrap()
    }

    fn user_tag(key_: &str, name: &str) -> Tag {
        Tag::new(
            key(key_),
            Some(TagName::parse(name).unwrap()),
            Some(TagDescription::parse("An invented description").unwrap()),
            Color::default_color(),
        )
        .unwrap()
    }

    fn actor() -> Actor {
        Actor::device(
            domain::DeviceId::new(7),
            &domain::DeviceName::new("Test phone").unwrap(),
        )
    }

    fn tag_entry(action: AuditAction, key_: &str, label: Option<&str>) -> AuditEntry {
        let entry = AuditEntry::new(t0(), &actor(), Resource::Tag, action).resource_id(key_);
        match label {
            Some(label) => entry.resource_label(label),
            None => entry,
        }
    }

    /// Inserts `tag` with the entry the use case builds for it.
    async fn add(store: &Store, tag: Tag) -> Result<(), TagWriteError> {
        let entry = tag_entry(
            AuditAction::Created,
            tag.key.as_str(),
            tag.name.as_ref().map(TagName::as_str),
        )
        .changes(Changes::created([(
            "color",
            AuditValue::from(tag.color.as_str()),
        )]));
        store.insert(&tag, t0(), &entry).await
    }

    async fn upd(store: &Store, tag: &Tag) -> Result<TagUpdate, TagWriteError> {
        let entry = tag_entry(
            AuditAction::Updated,
            tag.key.as_str(),
            tag.name.as_ref().map(TagName::as_str),
        );
        store.update(tag, entry).await
    }

    async fn del(
        store: &Store,
        key_: &TagKey,
        move_to: Option<&TagKey>,
    ) -> Result<TagDeleted, RepositoryError> {
        store
            .delete(
                key_,
                move_to,
                tag_entry(AuditAction::Deleted, key_.as_str(), None),
            )
            .await
    }

    /// `(action, resource_id, resource_label, changes, details)` of every
    /// audit row, oldest first.
    type Row = (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    async fn audit_rows(pool: &SqlitePool) -> Vec<Row> {
        sqlx::query_as(
            "SELECT action, resource_id, resource_label, changes, details FROM audit ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    async fn fail_audit(pool: &SqlitePool) {
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    fn json(raw: &Option<String>) -> serde_json::Value {
        serde_json::from_str(raw.as_deref().unwrap()).unwrap()
    }

    async fn seeded() -> (Store, tempfile::TempDir) {
        let (store, dir) = test_store().await;
        assert!(store.seed_if_empty(&default_tags(), t0()).await.unwrap());
        (store, dir)
    }

    async fn mail_in(pool: &SqlitePool, account_id: i64, category: &str, location: &str) {
        mail(
            pool,
            account_id,
            &[("category", category), ("location", location)],
        )
        .await
        .unwrap();
    }

    async fn categories(pool: &SqlitePool) -> Vec<Option<String>> {
        sqlx::query_scalar("SELECT category FROM mails ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn insert_writes_created_entry() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows.len(), 1);
        let (action, id, label, changes, details) = &rows[0];
        assert_eq!(action, "created");
        assert_eq!(id, "travel");
        assert_eq!(label.as_deref(), Some("Travel"));
        assert_eq!(
            json(changes),
            serde_json::json!({"color": [null, "#868e96"]})
        );
        assert!(details.is_none());
        let actor: (String, Option<String>, Option<String>) =
            sqlx::query_as("SELECT actor, actor_id, actor_label FROM audit")
                .fetch_one(store.write())
                .await
                .unwrap();
        assert_eq!(
            actor,
            ("device".into(), Some("7".into()), Some("Test phone".into()))
        );
    }

    #[tokio::test]
    async fn update_records_only_changed_fields() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        let mut tag = user_tag("travel", "Travel");
        tag.color = Color::parse("#112233").unwrap();
        assert_eq!(upd(&store, &tag).await.unwrap(), TagUpdate::Updated);
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].0, "updated");
        assert_eq!(
            json(&rows[1].3),
            serde_json::json!({"color": ["#868e96", "#112233"]})
        );
    }

    #[tokio::test]
    async fn identical_update_writes_nothing() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        let before = audit_rows(store.write()).await.len();
        assert_eq!(
            upd(&store, &user_tag("travel", "Travel")).await.unwrap(),
            TagUpdate::Unchanged
        );
        assert_eq!(audit_rows(store.write()).await.len(), before);
    }

    #[tokio::test]
    async fn update_diffs_against_the_row_at_write_time() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "A")).await.unwrap();
        sqlx::query("UPDATE tags SET name = 'B', name_folded = 'b' WHERE key = 'travel'")
            .execute(store.write())
            .await
            .unwrap();
        upd(&store, &user_tag("travel", "C")).await.unwrap();
        let rows = audit_rows(store.write()).await;
        assert_eq!(json(&rows[1].3)["name"], serde_json::json!(["B", "C"]));
    }

    #[tokio::test]
    async fn default_tag_name_back_to_null() {
        let (store, _dir) = seeded().await;
        let mut work = store.find(&key("work")).await.unwrap().unwrap();
        work.name = Some(TagName::parse("Text").unwrap());
        upd(&store, &work).await.unwrap();
        work.name = None;
        upd(&store, &work).await.unwrap();
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(json(&rows[1].3)["name"], serde_json::json!(["Text", null]));
        assert_eq!(rows[1].2, None);
    }

    #[tokio::test]
    async fn delete_records_move_to_and_count() {
        let (store, _dir) = seeded().await;
        let w = store.write();
        let a = account(w, "gmail", "alice@example.com").await.unwrap();
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        let work = key("work");
        del(&store, &key("newsletter"), Some(&work)).await.unwrap();
        let rows = audit_rows(w).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "deleted");
        assert_eq!(rows[0].1, "newsletter");
        assert_eq!(
            json(&rows[0].4),
            serde_json::json!({"move_to": "work", "mails_refiled": 2})
        );
    }

    #[tokio::test]
    async fn delete_labels_the_entry_with_the_name_at_write_time() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Old")).await.unwrap();
        let entry = tag_entry(AuditAction::Deleted, "travel", Some("Old"));
        sqlx::query("UPDATE tags SET name = 'New', name_folded = 'new' WHERE key = 'travel'")
            .execute(store.write())
            .await
            .unwrap();
        store.delete(&key("travel"), None, entry).await.unwrap();
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows[1].2.as_deref(), Some("New"));
    }

    #[tokio::test]
    async fn delete_of_a_default_tag_without_a_name_has_no_label() {
        let (store, _dir) = seeded().await;
        del(&store, &key("work"), None).await.unwrap();
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows[0].2, None);
    }

    #[tokio::test]
    async fn delete_without_move_to_records_null_target() {
        let (store, _dir) = seeded().await;
        del(&store, &key("newsletter"), None).await.unwrap();
        let rows = audit_rows(store.write()).await;
        assert_eq!(
            json(&rows[0].4),
            serde_json::json!({"move_to": null, "mails_refiled": 0})
        );
    }

    #[tokio::test]
    async fn delete_of_a_missing_tag_or_target_writes_nothing() {
        let (store, _dir) = seeded().await;
        assert_eq!(
            del(&store, &key("travel"), None).await.unwrap(),
            TagDeleted::NotFound
        );
        let gone = key("gone");
        assert_eq!(
            del(&store, &key("newsletter"), Some(&gone)).await.unwrap(),
            TagDeleted::MoveToMissing
        );
        assert!(audit_rows(store.write()).await.is_empty());
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_insert() {
        let (store, _dir) = seeded().await;
        fail_audit(store.write()).await;
        assert!(add(&store, user_tag("travel", "Travel")).await.is_err());
        assert!(store.find(&key("travel")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_update() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        fail_audit(store.write()).await;
        assert!(upd(&store, &user_tag("travel", "Trips")).await.is_err());
        let found = store.find(&key("travel")).await.unwrap().unwrap();
        assert_eq!(found.name.unwrap().as_str(), "Travel");
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_delete() {
        let (store, _dir) = seeded().await;
        let w = store.write();
        let a = account(w, "gmail", "alice@example.com").await.unwrap();
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        fail_audit(w).await;
        assert!(del(&store, &key("newsletter"), None).await.is_err());
        assert!(store.find(&key("newsletter")).await.unwrap().is_some());
        assert_eq!(categories(w).await, vec![Some("newsletter".to_string())]);
    }

    #[tokio::test]
    async fn seed_on_empty_table_then_never_again() {
        let (store, _dir) = test_store().await;
        let defaults = default_tags();
        assert!(store.seed_if_empty(&defaults, t0()).await.unwrap());
        let keys: Vec<TagKey> = store
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.key)
            .collect();
        let expected: Vec<TagKey> = defaults.iter().map(|t| t.key.clone()).collect();
        assert_eq!(keys.len(), 8);
        assert_eq!(keys, expected);
        assert!(!store.seed_if_empty(&defaults, t0()).await.unwrap());
        assert_eq!(
            del(&store, &key("work"), None).await.unwrap(),
            TagDeleted::Deleted
        );
        assert!(!store.seed_if_empty(&defaults, t0()).await.unwrap());
        assert!(store.find(&key("work")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn untouched_defaults_have_no_name() {
        let (store, _dir) = seeded().await;
        let tags = store.list().await.unwrap();
        assert_eq!(tags.len(), 8);
        assert!(tags.iter().all(|t| t.name.is_none()));
    }

    #[tokio::test]
    async fn insert_appends_at_the_end() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        let last = store.list().await.unwrap().pop().unwrap();
        assert_eq!(last.key, key("travel"));
    }

    #[tokio::test]
    async fn insert_rejects_a_name_differing_only_by_case() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        let err = add(&store, user_tag("travel-2", "TRAVEL"))
            .await
            .unwrap_err();
        assert!(matches!(err, TagWriteError::NameTaken));
    }

    #[tokio::test]
    async fn names_with_different_accents_coexist() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("ete", "Été")).await.unwrap();
        add(&store, user_tag("ete-2", "Ete")).await.unwrap();
    }

    #[tokio::test]
    async fn update_to_own_name_with_another_case_is_accepted() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        assert_eq!(
            upd(&store, &user_tag("travel", "TRAVEL")).await.unwrap(),
            TagUpdate::Updated
        );
        let found = store.find(&key("travel")).await.unwrap().unwrap();
        assert_eq!(found.name.unwrap().as_str(), "TRAVEL");
    }

    #[tokio::test]
    async fn update_to_another_tags_name_is_name_taken() {
        let (store, _dir) = seeded().await;
        add(&store, user_tag("travel", "Travel")).await.unwrap();
        add(&store, user_tag("sport", "Sport")).await.unwrap();
        let err = upd(&store, &user_tag("sport", "travel")).await.unwrap_err();
        assert!(matches!(err, TagWriteError::NameTaken));
    }

    #[tokio::test]
    async fn update_of_a_missing_key_returns_false() {
        let (store, _dir) = seeded().await;
        assert_eq!(
            upd(&store, &user_tag("travel", "Travel")).await.unwrap(),
            TagUpdate::NotFound
        );
    }

    #[tokio::test]
    async fn update_resets_a_default_to_no_name() {
        let (store, _dir) = seeded().await;
        let mut work = store.find(&key("work")).await.unwrap().unwrap();
        work.name = Some(TagName::parse("Office").unwrap());
        assert_eq!(upd(&store, &work).await.unwrap(), TagUpdate::Updated);
        let named = store.find(&key("work")).await.unwrap().unwrap();
        assert_eq!(named.name.unwrap().as_str(), "Office");
        work.name = None;
        assert_eq!(upd(&store, &work).await.unwrap(), TagUpdate::Updated);
        assert!(
            store
                .find(&key("work"))
                .await
                .unwrap()
                .unwrap()
                .name
                .is_none()
        );
    }

    #[tokio::test]
    async fn delete_with_move_to_refiles_mails() {
        let (store, _dir) = seeded().await;
        let w = store.write();
        let a = account(w, "gmail", "alice@example.com").await.unwrap();
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        let promotion = key("promotion");
        assert_eq!(
            del(&store, &key("newsletter"), Some(&promotion))
                .await
                .unwrap(),
            TagDeleted::Deleted
        );
        assert_eq!(categories(w).await, vec![Some("promotion".to_string()); 2]);
        assert!(store.find(&key("newsletter")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn delete_without_move_to_clears_the_category() {
        let (store, _dir) = seeded().await;
        let w = store.write();
        let a = account(w, "gmail", "alice@example.com").await.unwrap();
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        assert_eq!(
            del(&store, &key("newsletter"), None).await.unwrap(),
            TagDeleted::Deleted
        );
        assert_eq!(categories(w).await, vec![None, None]);
    }

    #[tokio::test]
    async fn delete_leaves_other_mails_alone() {
        let (store, _dir) = seeded().await;
        let w = store.write();
        let a = account(w, "gmail", "alice@example.com").await.unwrap();
        mail_in(w, a, "'work'", "'inbox'").await;
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        assert_eq!(
            del(&store, &key("newsletter"), None).await.unwrap(),
            TagDeleted::Deleted
        );
        assert_eq!(categories(w).await, vec![Some("work".to_string()), None]);
    }

    #[tokio::test]
    async fn delete_of_a_missing_key_returns_false() {
        let (store, _dir) = seeded().await;
        assert_eq!(
            del(&store, &key("travel"), None).await.unwrap(),
            TagDeleted::NotFound
        );
    }

    #[tokio::test]
    async fn delete_with_missing_move_to_changes_nothing() {
        let (store, _dir) = seeded().await;
        let w = store.write();
        let a = account(w, "gmail", "alice@example.com").await.unwrap();
        mail_in(w, a, "'newsletter'", "'inbox'").await;
        let gone = key("gone");
        assert_eq!(
            del(&store, &key("newsletter"), Some(&gone)).await.unwrap(),
            TagDeleted::MoveToMissing
        );
        assert!(store.find(&key("newsletter")).await.unwrap().is_some());
        assert_eq!(categories(w).await, vec![Some("newsletter".to_string())]);
    }

    #[tokio::test]
    async fn insert_of_an_existing_key_is_key_taken() {
        let (store, _dir) = seeded().await;
        let err = add(&store, user_tag("work", "Brand new"))
            .await
            .unwrap_err();
        assert!(matches!(err, TagWriteError::KeyTaken));
    }

    #[tokio::test]
    async fn mail_counts_skip_trash_and_unknown() {
        let (store, _dir) = seeded().await;
        let w = store.write();
        let a = account(w, "gmail", "alice@example.com").await.unwrap();
        mail_in(w, a, "'work'", "'inbox'").await;
        mail_in(w, a, "'work'", "'trash'").await;
        mail_in(w, a, "'unknown'", "'inbox'").await;
        mail_in(w, a, "NULL", "'inbox'").await;
        mail_in(w, a, "'gone'", "'inbox'").await;
        let counts = store.mail_counts().await.unwrap();
        assert_eq!(counts, HashMap::from([(key("work"), 1)]));
    }

    #[tokio::test]
    async fn invalid_stored_tag_is_an_error() {
        let (store, _dir) = test_store().await;
        sqlx::query(&format!(
            "INSERT INTO tags (key, position, color, created_at) \
             VALUES ('travel', 1, '#aabbcc', {AT})"
        ))
        .execute(store.write())
        .await
        .unwrap();
        assert!(store.list().await.is_err());
    }
}
