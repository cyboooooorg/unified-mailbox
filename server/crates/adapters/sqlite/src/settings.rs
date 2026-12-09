//! `SettingsRepository` over SQLite: key/value settings.

use chrono::{DateTime, Utc};
use domain::{AuditEntry, AuditValue, Changes, Language, Mode};
use ports::{RepositoryError, SettingsRepository};

use crate::audit::insert_entry;
use crate::store::Store;
use crate::time::to_db;

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError(format!("stored {what} is invalid").into())
}

#[async_trait::async_trait]
impl SettingsRepository for Store {
    async fn language(&self) -> Result<Option<Language>, RepositoryError> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = 'language'")
                .fetch_optional(self.read())
                .await
                .map_err(fail)?;
        value
            .map(|code| Language::from_code(&code).ok_or_else(|| corrupt("language")))
            .transpose()
    }

    async fn set_language(
        &self,
        language: Language,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        // Read in the transaction, so the diff is against the value this
        // write replaces.
        let stored: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = 'language'")
                .fetch_optional(&mut *tx)
                .await
                .map_err(fail)?;
        if stored.as_deref() == Some(language.as_code()) {
            return Ok(false);
        }
        let changes = Changes::diff([(
            "language",
            AuditValue::from(stored.as_deref()),
            language.as_code().into(),
        )]);
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ('language', ?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, \
             updated_at = excluded.updated_at",
        )
        .bind(language.as_code())
        .bind(to_db(at))
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        insert_entry(&mut tx, &audit.changes(changes))
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }

    async fn mode(&self) -> Result<Option<Mode>, RepositoryError> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = 'mode'")
                .fetch_optional(self.read())
                .await
                .map_err(fail)?;
        value
            .map(|code| Mode::from_code(&code).ok_or_else(|| corrupt("mode")))
            .transpose()
    }

    async fn set_mode(
        &self,
        mode: Mode,
        default: Mode,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let stored: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = 'mode'")
                .fetch_optional(&mut *tx)
                .await
                .map_err(fail)?;
        if stored.as_deref() == Some(mode.code()) {
            return Ok(false);
        }
        let silent = stored.is_none() && mode == default;
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ('mode', ?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, \
             updated_at = excluded.updated_at",
        )
        .bind(mode.code())
        .bind(to_db(at))
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        if !silent {
            let before = stored.as_deref().unwrap_or(default.code());
            let changes = Changes::diff([("mode", before.into(), mode.code().into())]);
            insert_entry(&mut tx, &audit.changes(changes))
                .await
                .map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(!silent)
    }

    async fn sync_paused(&self) -> Result<bool, RepositoryError> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = 'autosync_paused'")
                .fetch_optional(self.read())
                .await
                .map_err(fail)?;
        match value.as_deref() {
            None | Some("false") => Ok(false),
            Some("true") => Ok(true),
            Some(_) => Err(corrupt("autosync_paused")),
        }
    }

    async fn set_sync_paused(
        &self,
        paused: bool,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let stored: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = 'autosync_paused'")
                .fetch_optional(&mut *tx)
                .await
                .map_err(fail)?;
        let code = if paused { "true" } else { "false" };
        // No row counts as `false`.
        let before = stored.as_deref().unwrap_or("false");
        if before == code {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ('autosync_paused', ?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, \
             updated_at = excluded.updated_at",
        )
        .bind(code)
        .bind(to_db(at))
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        let changes = Changes::diff([(
            "autosync_paused",
            AuditValue::Bool(before == "true"),
            AuditValue::Bool(paused),
        )]);
        insert_entry(&mut tx, &audit.changes(changes))
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use domain::{Actor, AuditAction, Resource};
    use sqlx::SqlitePool;

    use super::*;
    use crate::store::test_store;

    fn entry() -> AuditEntry {
        let actor = Actor::device(
            domain::DeviceId::new(7),
            &domain::DeviceName::new("Test phone").unwrap(),
        );
        AuditEntry::new(t0(), &actor, Resource::Setting, AuditAction::Updated)
            .resource_id("language")
    }

    async fn set(store: &Store, language: Language, at: DateTime<Utc>) -> bool {
        store.set_language(language, at, entry()).await.unwrap()
    }

    async fn changes_rows(pool: &SqlitePool) -> Vec<serde_json::Value> {
        let rows: Vec<(String,)> = sqlx::query_as("SELECT changes FROM audit ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap();
        rows.iter()
            .map(|(c,)| serde_json::from_str(c).unwrap())
            .collect()
    }

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 27, 9, 0, 0).unwrap()
    }

    #[tokio::test]
    async fn language_is_none_until_set() {
        let (store, _dir) = test_store().await;
        assert_eq!(store.language().await.unwrap(), None);
    }

    #[tokio::test]
    async fn set_then_get() {
        let (store, _dir) = test_store().await;
        set(&store, Language::Fr, t0()).await;
        assert_eq!(store.language().await.unwrap(), Some(Language::Fr));
    }

    #[tokio::test]
    async fn set_twice_keeps_the_last() {
        let (store, _dir) = test_store().await;
        set(&store, Language::Fr, t0()).await;
        set(&store, Language::En, t0()).await;
        assert_eq!(store.language().await.unwrap(), Some(Language::En));
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settings WHERE key = 'language'")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn set_stores_the_time() {
        let (store, _dir) = test_store().await;
        let later = t0() + Duration::minutes(5);
        set(&store, Language::Fr, t0()).await;
        set(&store, Language::En, later).await;
        let stored: String =
            sqlx::query_scalar("SELECT updated_at FROM settings WHERE key = 'language'")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(stored, to_db(later));
    }

    #[tokio::test]
    async fn invalid_stored_language_is_an_error() {
        let (store, _dir) = test_store().await;
        sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES ('language', 'de', ?)")
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.language().await.is_err());
    }

    #[tokio::test]
    async fn first_language_records_null_before() {
        let (store, _dir) = test_store().await;
        assert!(set(&store, Language::Fr, t0()).await);
        let row: (String, String, Option<String>, String) =
            sqlx::query_as("SELECT resource, resource_id, actor_id, action FROM audit")
                .fetch_one(store.write())
                .await
                .unwrap();
        assert_eq!(
            row,
            (
                "setting".into(),
                "language".into(),
                Some("7".into()),
                "updated".into()
            )
        );
        assert_eq!(
            changes_rows(store.write()).await,
            vec![serde_json::json!({"language": [null, "fr"]})]
        );
    }

    #[tokio::test]
    async fn same_language_writes_nothing() {
        let (store, _dir) = test_store().await;
        set(&store, Language::Fr, t0()).await;
        let later = t0() + Duration::minutes(5);
        assert!(!set(&store, Language::Fr, later).await);
        assert_eq!(changes_rows(store.write()).await.len(), 1);
        let stored: String =
            sqlx::query_scalar("SELECT updated_at FROM settings WHERE key = 'language'")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(stored, to_db(t0()));
    }

    #[tokio::test]
    async fn changed_language_records_both_codes() {
        let (store, _dir) = test_store().await;
        set(&store, Language::Fr, t0()).await;
        assert!(set(&store, Language::En, t0()).await);
        assert_eq!(
            changes_rows(store.write()).await[1],
            serde_json::json!({"language": ["fr", "en"]})
        );
    }

    #[tokio::test]
    async fn unreadable_stored_value_is_replaced_and_is_the_before() {
        let (store, _dir) = test_store().await;
        sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES ('language', 'de', ?)")
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        assert!(set(&store, Language::Fr, t0()).await);
        assert_eq!(store.language().await.unwrap(), Some(Language::Fr));
        assert_eq!(
            changes_rows(store.write()).await,
            vec![serde_json::json!({"language": ["de", "fr"]})]
        );
    }

    #[tokio::test]
    async fn failed_audit_rolls_the_language_back() {
        let (store, _dir) = test_store().await;
        set(&store, Language::Fr, t0()).await;
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        assert!(
            store
                .set_language(Language::En, t0(), entry())
                .await
                .is_err()
        );
        assert_eq!(store.language().await.unwrap(), Some(Language::Fr));
    }

    fn mode_entry() -> AuditEntry {
        entry().resource_id("mode")
    }

    async fn put_mode(store: &Store, mode: Mode, default: Mode, at: DateTime<Utc>) -> bool {
        store
            .set_mode(mode, default, at, mode_entry())
            .await
            .unwrap()
    }

    async fn raw_mode(store: &Store, value: &str) {
        sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES ('mode', ?, ?)")
            .bind(value)
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn mode_is_none_until_set() {
        let (store, _dir) = test_store().await;
        assert_eq!(store.mode().await.unwrap(), None);
    }

    #[tokio::test]
    async fn first_mode_differing_from_default_records_the_default_as_before() {
        let (store, _dir) = test_store().await;
        assert!(put_mode(&store, Mode::Active, Mode::DryRun, t0()).await);
        assert_eq!(store.mode().await.unwrap(), Some(Mode::Active));
        let row: (String, String, Option<String>, String) =
            sqlx::query_as("SELECT resource, resource_id, actor_id, action FROM audit")
                .fetch_one(store.write())
                .await
                .unwrap();
        assert_eq!(
            row,
            (
                "setting".into(),
                "mode".into(),
                Some("7".into()),
                "updated".into()
            )
        );
        assert_eq!(
            changes_rows(store.write()).await,
            vec![serde_json::json!({"mode": ["dry_run", "active"]})]
        );
    }

    #[tokio::test]
    async fn first_mode_equal_to_default_stores_the_row_without_entry() {
        let (store, _dir) = test_store().await;
        assert!(!put_mode(&store, Mode::DryRun, Mode::DryRun, t0()).await);
        assert_eq!(store.mode().await.unwrap(), Some(Mode::DryRun));
        assert!(changes_rows(store.write()).await.is_empty());
        // The stored choice wins over a new default.
        assert!(!put_mode(&store, Mode::DryRun, Mode::Active, t0()).await);
        assert!(changes_rows(store.write()).await.is_empty());
    }

    #[tokio::test]
    async fn same_stored_mode_writes_nothing() {
        let (store, _dir) = test_store().await;
        put_mode(&store, Mode::Active, Mode::DryRun, t0()).await;
        let later = t0() + Duration::minutes(5);
        assert!(!put_mode(&store, Mode::Active, Mode::DryRun, later).await);
        assert_eq!(changes_rows(store.write()).await.len(), 1);
        let stored: String =
            sqlx::query_scalar("SELECT updated_at FROM settings WHERE key = 'mode'")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(stored, to_db(t0()));
    }

    #[tokio::test]
    async fn switching_back_records_both_codes() {
        let (store, _dir) = test_store().await;
        put_mode(&store, Mode::Active, Mode::DryRun, t0()).await;
        assert!(put_mode(&store, Mode::DryRun, Mode::DryRun, t0()).await);
        assert_eq!(
            changes_rows(store.write()).await[1],
            serde_json::json!({"mode": ["active", "dry_run"]})
        );
    }

    #[tokio::test]
    async fn invalid_stored_mode_is_an_error() {
        let (store, _dir) = test_store().await;
        raw_mode(&store, "live").await;
        assert!(store.mode().await.is_err());
    }

    #[tokio::test]
    async fn unreadable_stored_mode_is_replaced_even_with_the_default() {
        let (store, _dir) = test_store().await;
        raw_mode(&store, "live").await;
        assert!(put_mode(&store, Mode::DryRun, Mode::DryRun, t0()).await);
        assert_eq!(
            changes_rows(store.write()).await,
            vec![serde_json::json!({"mode": ["live", "dry_run"]})]
        );
        assert_eq!(store.mode().await.unwrap(), Some(Mode::DryRun));
    }

    #[tokio::test]
    async fn failed_audit_rolls_the_mode_back() {
        let (store, _dir) = test_store().await;
        put_mode(&store, Mode::Active, Mode::DryRun, t0()).await;
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        assert!(
            store
                .set_mode(Mode::DryRun, Mode::DryRun, t0(), mode_entry())
                .await
                .is_err()
        );
        assert_eq!(store.mode().await.unwrap(), Some(Mode::Active));
    }

    fn pause_entry() -> AuditEntry {
        entry().resource_id("autosync_paused")
    }

    #[tokio::test]
    async fn sync_paused_round_trip_audited_once() {
        let (store, _dir) = test_store().await;
        assert!(!store.sync_paused().await.unwrap());
        // Absent counts as false: setting false writes nothing.
        assert!(
            !store
                .set_sync_paused(false, t0(), pause_entry())
                .await
                .unwrap()
        );
        assert!(
            store
                .set_sync_paused(true, t0(), pause_entry())
                .await
                .unwrap()
        );
        assert!(
            !store
                .set_sync_paused(true, t0(), pause_entry())
                .await
                .unwrap()
        );
        assert!(store.sync_paused().await.unwrap());
        assert_eq!(
            changes_rows(store.read()).await,
            vec![serde_json::json!({"autosync_paused": [false, true]})]
        );
        assert!(
            store
                .set_sync_paused(false, t0(), pause_entry())
                .await
                .unwrap()
        );
        assert!(!store.sync_paused().await.unwrap());
        let rows = changes_rows(store.read()).await;
        assert_eq!(
            rows[1],
            serde_json::json!({"autosync_paused": [true, false]})
        );
    }

    #[tokio::test]
    async fn invalid_stored_pause_is_an_error() {
        let (store, _dir) = test_store().await;
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ('autosync_paused', 'maybe', ?)",
        )
        .bind(to_db(t0()))
        .execute(store.write())
        .await
        .unwrap();
        assert!(store.sync_paused().await.is_err());
    }
}
