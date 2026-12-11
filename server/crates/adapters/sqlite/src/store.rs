//! The store: one SQLite file, a single-connection write pool, a
//! `query_only` read pool, migrations run at open, and the secret key.

use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use thiserror::Error;

use crate::secret::{self, KeyFileError, SecretError, SecretKey};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Where the store keeps its files, as values read by `app`.
#[derive(Clone, Debug)]
pub struct StoreConfig {
    pub database: PathBuf,
    pub key_file: PathBuf,
}

pub struct Store {
    write: SqlitePool,
    read: SqlitePool,
    key: SecretKey,
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error(transparent)]
    Key(#[from] KeyFileError),
    #[error("database_io: {path}")]
    Io { path: PathBuf, source: io::Error },
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A row of `table` references a missing parent after the
    /// migrations. Only the table is named, never row content.
    #[error("foreign_key_violation: {table}")]
    ForeignKeyViolation { table: String },
}

impl Store {
    /// Loads (or creates) the key, creates the database file with mode
    /// `0600` when missing, runs the pending migrations and opens both
    /// pools.
    pub async fn open(config: StoreConfig) -> Result<Store, StoreError> {
        let key = secret::load_or_create_key(&config.key_file)?;
        create_private_file(&config.database).map_err(|source| StoreError::Io {
            path: config.database.clone(),
            source,
        })?;
        let options = SqliteConnectOptions::new()
            .filename(&config.database)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT)
            // A row deleted by an `OR REPLACE` conflict fires the delete
            // triggers only with this on: without it the search index
            // keeps the replaced mail.
            .pragma("recursive_triggers", "ON");
        let write = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await?;
        migrate(&write).await?;
        let read = SqlitePoolOptions::new()
            .connect_with(options.pragma("query_only", "ON"))
            .await?;
        Ok(Store { write, read, key })
    }

    /// Lets SQLite refresh its statistics, then closes both pools.
    pub async fn close(&self) {
        if let Err(err) = sqlx::query("PRAGMA optimize").execute(&self.write).await {
            tracing::warn!(error = %err, "PRAGMA optimize failed");
        }
        self.read.close().await;
        self.write.close().await;
    }

    /// Encrypts an account secret (opaque bytes) for storage.
    pub fn encrypt_secret(&self, account_id: i64, plain: &[u8]) -> Vec<u8> {
        secret::encrypt(&self.key, account_id, plain)
    }

    /// Decrypts a stored account secret; an error means the account must
    /// be reconnected.
    pub fn decrypt_secret(&self, account_id: i64, stored: &[u8]) -> Result<Vec<u8>, SecretError> {
        secret::decrypt(&self.key, account_id, stored)
    }

    #[allow(dead_code)]
    pub(crate) fn write(&self) -> &SqlitePool {
        &self.write
    }

    #[allow(dead_code)]
    pub(crate) fn read(&self) -> &SqlitePool {
        &self.read
    }
}

/// Runs the pending migrations on the write connection with foreign keys
/// off, as SQLite's table rebuild procedure requires: sqlx wraps each
/// migration in a transaction, where `PRAGMA foreign_keys` is ignored,
/// and dropping a parent table with them on would cascade. Then checks
/// that no reference dangles and turns foreign keys back on, since that
/// connection is kept.
async fn migrate(write: &SqlitePool) -> Result<(), StoreError> {
    let mut conn = write.acquire().await?;
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *conn)
        .await?;
    let before = applied_migrations(&mut conn).await?;
    sqlx::migrate!("./migrations").run(&mut *conn).await?;
    // The check scans every table: only a migration can have left a
    // dangling reference, so a start that ran none skips it.
    if applied_migrations(&mut conn).await? != before {
        let dangling: Option<String> =
            sqlx::query_scalar("SELECT \"table\" FROM pragma_foreign_key_check LIMIT 1")
                .fetch_optional(&mut *conn)
                .await?;
        if let Some(table) = dangling {
            return Err(StoreError::ForeignKeyViolation { table });
        }
    }
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// How many migrations the database records as applied; 0 before the
/// first start, when sqlx has not created its table yet.
async fn applied_migrations(conn: &mut sqlx::SqliteConnection) -> Result<i64, StoreError> {
    let table: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
    )
    .fetch_one(&mut *conn)
    .await?;
    if table == 0 {
        return Ok(0);
    }
    Ok(sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations")
        .fetch_one(&mut *conn)
        .await?)
}

/// Creates `path` with mode `0600` if it does not exist; an existing file
/// is left as it is.
fn create_private_file(path: &Path) -> io::Result<()> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
pub(crate) async fn test_store() -> (Store, tempfile::TempDir) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = Store::open(config(&dir)).await.unwrap();
    (store, dir)
}

#[cfg(test)]
pub(crate) fn config(dir: &tempfile::TempDir) -> StoreConfig {
    StoreConfig {
        database: dir.path().join("mailbox.db"),
        key_file: dir.path().join("secret.key"),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use tempfile::TempDir;

    use super::*;

    const ACCOUNT: &str = "INSERT INTO accounts (provider, email, created_at) \
                           VALUES ('gmail', 'alice@example.com', '2026-11-25T08:30:00.000Z')";

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn open_creates_database_0600() {
        let dir = TempDir::new().unwrap();
        let cfg = config(&dir);
        let store = Store::open(cfg.clone()).await.unwrap();
        assert_eq!(mode(&cfg.database), 0o600);
        sqlx::query(ACCOUNT).execute(store.write()).await.unwrap();
        let wal = dir.path().join("mailbox.db-wal");
        assert_eq!(mode(&wal), 0o600);
        store.close().await;
    }

    #[tokio::test]
    async fn existing_file_opens() {
        let dir = TempDir::new().unwrap();
        let cfg = config(&dir);
        fs::write(&cfg.database, b"").unwrap();
        fs::set_permissions(&cfg.database, fs::Permissions::from_mode(0o644)).unwrap();
        let store = Store::open(cfg).await.unwrap();
        sqlx::query(ACCOUNT).execute(store.write()).await.unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn open_twice_is_a_no_op() {
        let dir = TempDir::new().unwrap();
        Store::open(config(&dir)).await.unwrap().close().await;
        let store = Store::open(config(&dir)).await.unwrap();
        let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations")
            .fetch_one(store.read())
            .await
            .unwrap();
        let embedded = sqlx::migrate!("./migrations").iter().count() as i64;
        assert_eq!(applied, embedded);
        store.close().await;
    }

    #[tokio::test]
    async fn pragmas() {
        let (store, _dir) = test_store().await;
        assert_eq!(store.write().options().get_max_connections(), 1);
        for pool in [store.write(), store.read()] {
            let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
                .fetch_one(pool)
                .await
                .unwrap();
            assert_eq!(journal, "wal");
            for (pragma, expected) in [
                ("foreign_keys", 1),
                ("busy_timeout", 5000),
                ("synchronous", 1),
            ] {
                let value: i64 = sqlx::query_scalar(&format!("PRAGMA {pragma}"))
                    .fetch_one(pool)
                    .await
                    .unwrap();
                assert_eq!(value, expected, "{pragma}");
            }
        }
        store.close().await;
    }

    #[tokio::test]
    async fn foreign_keys_on_after_open() {
        let (store, _dir) = test_store().await;
        let on: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(store.write())
            .await
            .unwrap();
        assert_eq!(on, 1);
        let a = crate::schema_tests::account(store.write(), "gmail", "alice@example.com")
            .await
            .unwrap();
        crate::schema_tests::mail(store.write(), a, &[])
            .await
            .unwrap();
        sqlx::query("DELETE FROM accounts")
            .execute(store.write())
            .await
            .unwrap();
        let mails: i64 = sqlx::query_scalar("SELECT count(*) FROM mails")
            .fetch_one(store.write())
            .await
            .unwrap();
        assert_eq!(mails, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn dangling_reference_stops_open() {
        let dir = TempDir::new().unwrap();
        let store = Store::open(config(&dir)).await.unwrap();
        let mut conn = store.write().acquire().await.unwrap();
        sqlx::query("PRAGMA foreign_keys = OFF")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO mails (account_id, provider_id, received_at, location, source) \
             VALUES (999, 'm1', '2026-11-25T08:30:00.000Z', 'inbox', 'inbox')",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        // Forget the last migration so the next open runs it again: the
        // check only follows a start that applied a migration. Undo the
        // columns 0015 adds first: `ADD COLUMN` cannot run twice (its
        // audit rebuild can).
        for column in [
            "prune_status",
            "prune_at",
            "prune_kept",
            "prune_missing",
            "prune_removed",
            "prune_waiting",
            "prune_accepted",
            "pruned_total",
        ] {
            sqlx::query(&format!("ALTER TABLE resync DROP COLUMN {column}"))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query(
            "DELETE FROM _sqlx_migrations WHERE version = (SELECT max(version) FROM _sqlx_migrations)",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        drop(conn);
        store.close().await;
        match Store::open(config(&dir)).await {
            Err(StoreError::ForeignKeyViolation { table }) => assert_eq!(table, "mails"),
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("opened"),
        }
    }

    #[tokio::test]
    async fn dangling_reference_is_not_checked_without_a_migration() {
        let dir = TempDir::new().unwrap();
        let store = Store::open(config(&dir)).await.unwrap();
        let mut conn = store.write().acquire().await.unwrap();
        sqlx::query("PRAGMA foreign_keys = OFF")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO mails (account_id, provider_id, received_at, location, source) \
             VALUES (999, 'm1', '2026-11-25T08:30:00.000Z', 'inbox', 'inbox')",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        drop(conn);
        store.close().await;
        Store::open(config(&dir)).await.unwrap().close().await;
    }

    #[tokio::test]
    async fn read_pool_cannot_write() {
        let (store, _dir) = test_store().await;
        assert!(sqlx::query(ACCOUNT).execute(store.read()).await.is_err());
        sqlx::query(ACCOUNT).execute(store.write()).await.unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn secret_round_trip_through_store() {
        let (store, _dir) = test_store().await;
        let stored = store.encrypt_secret(3, b"refresh-token");
        assert_eq!(store.decrypt_secret(3, &stored).unwrap(), b"refresh-token");
        assert_eq!(
            store.decrypt_secret(4, &stored),
            Err(SecretError::Undecryptable)
        );
        store.close().await;
    }

    #[tokio::test]
    async fn bad_key_file_stops_open() {
        let dir = TempDir::new().unwrap();
        let cfg = config(&dir);
        fs::write(&cfg.key_file, [0u8; 31]).unwrap();
        fs::set_permissions(&cfg.key_file, fs::Permissions::from_mode(0o600)).unwrap();
        match Store::open(cfg).await {
            Err(StoreError::Key(KeyFileError::WrongLength { len: 31, .. })) => {}
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("opened"),
        }
    }
}
