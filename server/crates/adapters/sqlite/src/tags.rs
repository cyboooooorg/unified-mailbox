//! `TagRepository` over SQLite: the tags and the category of the mails.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use domain::{Color, Tag, TagDescription, TagKey, TagName};
use ports::{RepositoryError, TagDeleted, TagRepository, TagWriteError};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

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

    async fn insert(&self, tag: &Tag, at: DateTime<Utc>) -> Result<(), TagWriteError> {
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
        tx.commit().await.map_err(fail)?;
        Ok(())
    }

    async fn update(&self, tag: &Tag) -> Result<bool, TagWriteError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let done = sqlx::query(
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
        tx.commit().await.map_err(fail)?;
        Ok(done.rows_affected() > 0)
    }

    async fn delete(
        &self,
        key: &TagKey,
        move_to: Option<&TagKey>,
    ) -> Result<TagDeleted, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let done = sqlx::query("DELETE FROM tags WHERE key = ?")
            .bind(key.as_str())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        if done.rows_affected() == 0 {
            return Ok(TagDeleted::NotFound);
        }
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
        sqlx::query("UPDATE mails SET category = ? WHERE category = ?")
            .bind(move_to.map(TagKey::as_str))
            .bind(key.as_str())
            .execute(&mut *tx)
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
    use domain::default_tags;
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
            store.delete(&key("work"), None).await.unwrap(),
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
        store
            .insert(&user_tag("travel", "Travel"), t0())
            .await
            .unwrap();
        let last = store.list().await.unwrap().pop().unwrap();
        assert_eq!(last.key, key("travel"));
    }

    #[tokio::test]
    async fn insert_rejects_a_name_differing_only_by_case() {
        let (store, _dir) = seeded().await;
        store
            .insert(&user_tag("travel", "Travel"), t0())
            .await
            .unwrap();
        let err = store
            .insert(&user_tag("travel-2", "TRAVEL"), t0())
            .await
            .unwrap_err();
        assert!(matches!(err, TagWriteError::NameTaken));
    }

    #[tokio::test]
    async fn names_with_different_accents_coexist() {
        let (store, _dir) = seeded().await;
        store.insert(&user_tag("ete", "Été"), t0()).await.unwrap();
        store.insert(&user_tag("ete-2", "Ete"), t0()).await.unwrap();
    }

    #[tokio::test]
    async fn update_to_own_name_with_another_case_is_accepted() {
        let (store, _dir) = seeded().await;
        store
            .insert(&user_tag("travel", "Travel"), t0())
            .await
            .unwrap();
        assert!(store.update(&user_tag("travel", "TRAVEL")).await.unwrap());
        let found = store.find(&key("travel")).await.unwrap().unwrap();
        assert_eq!(found.name.unwrap().as_str(), "TRAVEL");
    }

    #[tokio::test]
    async fn update_to_another_tags_name_is_name_taken() {
        let (store, _dir) = seeded().await;
        store
            .insert(&user_tag("travel", "Travel"), t0())
            .await
            .unwrap();
        store
            .insert(&user_tag("sport", "Sport"), t0())
            .await
            .unwrap();
        let err = store
            .update(&user_tag("sport", "travel"))
            .await
            .unwrap_err();
        assert!(matches!(err, TagWriteError::NameTaken));
    }

    #[tokio::test]
    async fn update_of_a_missing_key_returns_false() {
        let (store, _dir) = seeded().await;
        assert!(!store.update(&user_tag("travel", "Travel")).await.unwrap());
    }

    #[tokio::test]
    async fn update_resets_a_default_to_no_name() {
        let (store, _dir) = seeded().await;
        let mut work = store.find(&key("work")).await.unwrap().unwrap();
        work.name = Some(TagName::parse("Office").unwrap());
        assert!(store.update(&work).await.unwrap());
        let named = store.find(&key("work")).await.unwrap().unwrap();
        assert_eq!(named.name.unwrap().as_str(), "Office");
        work.name = None;
        assert!(store.update(&work).await.unwrap());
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
            store
                .delete(&key("newsletter"), Some(&promotion))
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
            store.delete(&key("newsletter"), None).await.unwrap(),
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
            store.delete(&key("newsletter"), None).await.unwrap(),
            TagDeleted::Deleted
        );
        assert_eq!(categories(w).await, vec![Some("work".to_string()), None]);
    }

    #[tokio::test]
    async fn delete_of_a_missing_key_returns_false() {
        let (store, _dir) = seeded().await;
        assert_eq!(
            store.delete(&key("travel"), None).await.unwrap(),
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
            store.delete(&key("newsletter"), Some(&gone)).await.unwrap(),
            TagDeleted::MoveToMissing
        );
        assert!(store.find(&key("newsletter")).await.unwrap().is_some());
        assert_eq!(categories(w).await, vec![Some("newsletter".to_string())]);
    }

    #[tokio::test]
    async fn insert_of_an_existing_key_is_key_taken() {
        let (store, _dir) = seeded().await;
        let err = store
            .insert(&user_tag("work", "Brand new"), t0())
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
