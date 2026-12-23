//! `AccountRepository` over SQLite: the connected mailboxes and their
//! encrypted credentials.

use chrono::{DateTime, Utc};
use domain::{
    Account, AccountId, AccountStatus, AuditAction, AuditEntry, AuditValue, Changes, EmailAddress,
    ProviderKind,
};
use ports::{
    AccountRepository, CredentialsError, InsertedAccount, ProviderCredentials, Refused,
    RepositoryError, Secret, Upserted,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, Sqlite, Transaction};

use crate::audit::insert_entry;
use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError(format!("stored {what} is invalid").into())
}

const COLUMNS: &str = "id, provider, email, credentials IS NULL AS no_credentials, last_error, \
                       history_enabled, history_run_at, history_done_at, history_error, \
                       history_indexed, created_at, last_sync_at";

fn account_from_row(row: &SqliteRow) -> Result<Account, RepositoryError> {
    let build = || -> Option<Account> {
        let provider = ProviderKind::from_code(row.try_get::<&str, _>("provider").ok()?)?;
        let email = EmailAddress::parse(row.try_get::<&str, _>("email").ok()?).ok()?;
        let status = if row.try_get::<bool, _>("no_credentials").ok()? {
            AccountStatus::NeedsReconnect
        } else {
            AccountStatus::Connected
        };
        let last_sync_at = match row.try_get::<Option<String>, _>("last_sync_at").ok()? {
            Some(raw) => Some(from_db(&raw)?),
            None => None,
        };
        let time = |column: &str| -> Option<Option<DateTime<Utc>>> {
            match row.try_get::<Option<String>, _>(column).ok()? {
                Some(raw) => Some(Some(from_db(&raw)?)),
                None => Some(None),
            }
        };
        let error = match row.try_get::<Option<String>, _>("history_error").ok()? {
            Some(raw) => Some(domain::HistoryErrorCode::parse(&raw)?),
            None => None,
        };
        let history = domain::HistoryState {
            run_at: time("history_run_at")?,
            done_at: time("history_done_at")?,
            error,
            indexed: u64::try_from(row.try_get::<i64, _>("history_indexed").ok()?).ok()?,
        };
        Some(Account {
            id: AccountId::new(row.try_get("id").ok()?),
            provider,
            email,
            status,
            last_error: row.try_get("last_error").ok()?,
            history_enabled: row.try_get("history_enabled").ok()?,
            history,
            created_at: from_db(row.try_get::<&str, _>("created_at").ok()?)?,
            last_sync_at,
        })
    };
    build().ok_or_else(|| corrupt("account"))
}

/// The encrypted credentials of an account not being removed, for a
/// compare-and-set in `tx`. The comparison is on the decrypted value: two
/// ciphertexts of one value differ. The write pool has one connection:
/// nothing changes the row between this read and the update.
async fn held_credentials(
    tx: &mut Transaction<'_, Sqlite>,
    id: AccountId,
) -> Result<Option<Vec<u8>>, RepositoryError> {
    sqlx::query_scalar(
        "SELECT credentials FROM accounts \
         WHERE id = ? AND credentials IS NOT NULL AND removing_at IS NULL",
    )
    .bind(id.get())
    .fetch_optional(&mut **tx)
    .await
    .map_err(fail)
}

impl Store {
    /// The credentials sealed in `blob`; `None` when they cannot be read.
    fn open_credentials(&self, id: AccountId, blob: &[u8]) -> Option<ProviderCredentials> {
        let plain = self.decrypt_secret(id.get(), blob).ok()?;
        let text = String::from_utf8(plain).ok()?;
        Some(ProviderCredentials::new(Secret::new(text)))
    }
}

impl Store {
    /// Adds the account or, with `replace`, gives an existing one these
    /// credentials. Without it, `Reconnected` says that the account exists,
    /// and nothing was written.
    async fn write_connected(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
        credentials: &ProviderCredentials,
        at: DateTime<Utc>,
        mut audit: AuditEntry,
        replace: bool,
    ) -> Result<Upserted, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let existing: Option<(i64, Option<String>)> =
            sqlx::query_as("SELECT id, removing_at FROM accounts WHERE provider = ? AND email = ?")
                .bind(provider.as_code())
                .bind(email.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(fail)?;
        if let Some((_, Some(_))) = existing {
            tx.rollback().await.map_err(fail)?;
            return Ok(Upserted::Removing);
        }
        if let Some((id, None)) = existing
            && !replace
        {
            tx.rollback().await.map_err(fail)?;
            return Ok(Upserted::Reconnected(AccountId::new(id)));
        }
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO accounts (provider, email, created_at) VALUES (?, ?, ?) \
             ON CONFLICT (provider, email) DO UPDATE SET last_error = NULL RETURNING id",
        )
        .bind(provider.as_code())
        .bind(email.as_str())
        .bind(to_db(at))
        .fetch_one(&mut *tx)
        .await
        .map_err(fail)?;
        let blob = self.encrypt_secret(id, credentials.expose().as_bytes());
        sqlx::query("UPDATE accounts SET credentials = ? WHERE id = ?")
            .bind(blob)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        let account_id = AccountId::new(id);
        let reconnected = existing.is_some();
        audit.resource_id = Some(id.to_string());
        audit.account_id = Some(account_id);
        audit.action = if reconnected {
            AuditAction::Reconnected
        } else {
            AuditAction::Added
        };
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(if reconnected {
            Upserted::Reconnected(account_id)
        } else {
            Upserted::Added(account_id)
        })
    }
}

#[async_trait::async_trait]
impl AccountRepository for Store {
    async fn list(&self) -> Result<Vec<Account>, RepositoryError> {
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM accounts WHERE removing_at IS NULL ORDER BY id"
        ))
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        rows.iter().map(account_from_row).collect()
    }

    async fn get(&self, id: AccountId) -> Result<Option<Account>, RepositoryError> {
        let row = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM accounts WHERE id = ? AND removing_at IS NULL"
        ))
        .bind(id.get())
        .fetch_optional(self.read())
        .await
        .map_err(fail)?;
        row.as_ref().map(account_from_row).transpose()
    }

    async fn find_by_email(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
    ) -> Result<Option<AccountId>, RepositoryError> {
        let id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM accounts WHERE provider = ? AND email = ?")
                .bind(provider.as_code())
                .bind(email.as_str())
                .fetch_optional(self.read())
                .await
                .map_err(fail)?;
        Ok(id.map(AccountId::new))
    }

    async fn removing(&self) -> Result<Vec<(AccountId, ProviderKind)>, RepositoryError> {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, provider FROM accounts WHERE removing_at IS NOT NULL ORDER BY id",
        )
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        rows.into_iter()
            .map(|(id, provider)| {
                let provider =
                    ProviderKind::from_code(&provider).ok_or_else(|| corrupt("provider"))?;
                Ok((AccountId::new(id), provider))
            })
            .collect()
    }

    async fn upsert_connected(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
        credentials: &ProviderCredentials,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<Upserted, RepositoryError> {
        self.write_connected(provider, email, credentials, at, audit, true)
            .await
    }

    async fn insert_connected(
        &self,
        provider: ProviderKind,
        email: &EmailAddress,
        credentials: &ProviderCredentials,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<InsertedAccount, RepositoryError> {
        let written = self
            .write_connected(provider, email, credentials, at, audit, false)
            .await?;
        Ok(match written {
            Upserted::Added(id) => InsertedAccount::Added(id),
            Upserted::Reconnected(_) => InsertedAccount::Exists,
            Upserted::Removing => InsertedAccount::Removing,
        })
    }

    async fn credentials(
        &self,
        id: AccountId,
    ) -> Result<Option<ProviderCredentials>, CredentialsError> {
        let blob: Option<Option<Vec<u8>>> =
            sqlx::query_scalar("SELECT credentials FROM accounts WHERE id = ?")
                .bind(id.get())
                .fetch_optional(self.read())
                .await
                .map_err(|e| CredentialsError::Repository(fail(e)))?;
        let Some(Some(blob)) = blob else {
            return Ok(None);
        };
        self.open_credentials(id, &blob)
            .map(Some)
            .ok_or(CredentialsError::Undecryptable)
    }

    async fn mark_for_reconnect(
        &self,
        id: AccountId,
        refused: &Refused,
        code: &str,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let Some(blob) = held_credentials(&mut tx, id).await? else {
            return Ok(false);
        };
        let held = self.open_credentials(id, &blob);
        let still_held = match refused {
            Refused::Credentials(refused) => held.as_ref() == Some(refused),
            Refused::Undecryptable => held.is_none(),
        };
        if !still_held {
            return Ok(false);
        }
        sqlx::query("UPDATE accounts SET credentials = NULL, last_error = ? WHERE id = ?")
            .bind(code)
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }

    async fn rotate_credentials(
        &self,
        id: AccountId,
        previous: &ProviderCredentials,
        new: &ProviderCredentials,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let held = held_credentials(&mut tx, id)
            .await?
            .and_then(|blob| self.open_credentials(id, &blob));
        if held.as_ref() != Some(previous) {
            return Ok(false);
        }
        let blob = self.encrypt_secret(id.get(), new.expose().as_bytes());
        sqlx::query("UPDATE accounts SET credentials = ? WHERE id = ?")
            .bind(blob)
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }

    async fn record_sync(
        &self,
        id: AccountId,
        at: Option<DateTime<Utc>>,
        last_error: Option<&str>,
    ) -> Result<bool, RepositoryError> {
        // The write pool has one connection: nothing changes the row
        // between the read of the previous error and the update.
        let mut tx = self.write().begin().await.map_err(fail)?;
        let before: Option<Option<String>> = sqlx::query_scalar(
            "SELECT last_error FROM accounts \
             WHERE id = ? AND credentials IS NOT NULL AND removing_at IS NULL",
        )
        .bind(id.get())
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(before) = before else {
            return Ok(false);
        };
        sqlx::query(
            "UPDATE accounts SET last_sync_at = COALESCE(?, last_sync_at), last_error = ? \
             WHERE id = ? AND credentials IS NOT NULL AND removing_at IS NULL",
        )
        .bind(at.map(to_db))
        .bind(last_error)
        .bind(id.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(before.as_deref() != last_error)
    }

    async fn begin_removal(
        &self,
        id: AccountId,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let done =
            sqlx::query("UPDATE accounts SET removing_at = ? WHERE id = ? AND removing_at IS NULL")
                .bind(to_db(at))
                .bind(id.get())
                .execute(&mut *tx)
                .await
                .map_err(fail)?
                .rows_affected()
                == 1;
        if done {
            insert_entry(&mut tx, &audit).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(done)
    }

    async fn count_mails(&self, id: AccountId) -> Result<u64, RepositoryError> {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM mails WHERE account_id = ?")
            .bind(id.get())
            .fetch_one(self.read())
            .await
            .map_err(fail)?;
        Ok(n as u64)
    }

    async fn delete_mails(&self, id: AccountId, limit: u32) -> Result<u64, RepositoryError> {
        let done = sqlx::query(
            "DELETE FROM mails WHERE id IN (SELECT id FROM mails WHERE account_id = ? LIMIT ?)",
        )
        .bind(id.get())
        .bind(i64::from(limit))
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(done.rows_affected())
    }

    async fn delete(&self, id: AccountId) -> Result<(), RepositoryError> {
        sqlx::query("DELETE FROM accounts WHERE id = ? AND removing_at IS NOT NULL")
            .bind(id.get())
            .execute(self.write())
            .await
            .map_err(fail)?;
        Ok(())
    }

    async fn set_history(
        &self,
        id: AccountId,
        enabled: bool,
        mut audit: AuditEntry,
    ) -> Result<Option<bool>, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let previous: Option<bool> = sqlx::query_scalar(
            "SELECT history_enabled FROM accounts WHERE id = ? AND removing_at IS NULL",
        )
        .bind(id.get())
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(previous) = previous else {
            return Ok(None);
        };
        let reset = if enabled {
            ", history_done_at = NULL, history_error = NULL"
        } else {
            ""
        };
        sqlx::query(&format!(
            "UPDATE accounts SET history_enabled = ?{reset} WHERE id = ?"
        ))
        .bind(enabled)
        .bind(id.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        if previous != enabled {
            audit.changes = Some(Changes::diff([(
                "history_enabled",
                AuditValue::from(previous),
                AuditValue::from(enabled),
            )]));
            insert_entry(&mut tx, &audit).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(Some(previous))
    }

    async fn start_history(
        &self,
        id: AccountId,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let done = sqlx::query(
            "UPDATE accounts SET history_run_at = ?, history_error = NULL \
             WHERE id = ? AND removing_at IS NULL",
        )
        .bind(to_db(at))
        .bind(id.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(done.rows_affected() == 1)
    }

    async fn record_history(
        &self,
        id: AccountId,
        indexed: u64,
        done_at: Option<DateTime<Utc>>,
        error: Option<domain::HistoryErrorCode>,
    ) -> Result<bool, RepositoryError> {
        let indexed = i64::try_from(indexed).map_err(fail)?;
        let done = sqlx::query(
            "UPDATE accounts SET history_indexed = history_indexed + ?, \
             history_done_at = COALESCE(?, history_done_at), history_error = ? \
             WHERE id = ? AND removing_at IS NULL",
        )
        .bind(indexed)
        .bind(done_at.map(to_db))
        .bind(error.map(domain::HistoryErrorCode::as_str))
        .bind(id.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(done.rows_affected() == 1)
    }

    async fn fail_history(
        &self,
        id: AccountId,
        indexed: u64,
        error: domain::HistoryErrorCode,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let indexed = i64::try_from(indexed).map_err(fail)?;
        let done = sqlx::query(
            "UPDATE accounts SET history_indexed = history_indexed + ?, \
             history_error = ?, history_run_at = ? \
             WHERE id = ? AND removing_at IS NULL",
        )
        .bind(indexed)
        .bind(error.as_str())
        .bind(to_db(at))
        .bind(id.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(done.rows_affected() == 1)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::{AccountStatus, Actor, AuditAction, AuditEntry, Resource, SystemTask};
    use ports::{
        AccountRepository, CredentialsError, InsertedAccount, ProviderCredentials, Secret, Upserted,
    };
    use sqlx::SqlitePool;

    use super::*;
    use crate::schema_tests::{account, mail};
    use crate::store::test_store;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap()
    }

    fn email(raw: &str) -> EmailAddress {
        EmailAddress::parse(raw).unwrap()
    }

    fn creds(raw: &str) -> ProviderCredentials {
        ProviderCredentials::new(Secret::new(raw.into()))
    }

    fn entry(action: AuditAction) -> AuditEntry {
        AuditEntry::new(
            t0(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            action,
        )
    }

    async fn connect(store: &Store, address: &str, secret: &str) -> Upserted {
        store
            .upsert_connected(
                ProviderKind::Gmail,
                &email(address),
                &creds(secret),
                t0(),
                entry(AuditAction::Added).resource_label(address),
            )
            .await
            .unwrap()
    }

    async fn added(store: &Store, address: &str) -> AccountId {
        match connect(store, address, "secret-1").await {
            Upserted::Added(id) => id,
            other => panic!("unexpected {other:?}"),
        }
    }

    type Row = (
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
    );

    async fn audit_rows(pool: &SqlitePool) -> Vec<Row> {
        sqlx::query_as(
            "SELECT action, resource_id, resource_label, account_id, changes FROM audit ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    async fn new_mails(store: &Store, id: AccountId, n: usize) {
        for _ in 0..n {
            mail(store.write(), id.get(), &[("subject", "'zebra crossing'")])
                .await
                .unwrap();
        }
    }

    async fn begin(store: &Store, id: AccountId) -> bool {
        store
            .begin_removal(id, t0(), entry(AuditAction::Removed))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn upsert_adds_then_reconnects_keeping_id() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        new_mails(&store, id, 1).await;
        sqlx::query("UPDATE accounts SET last_error = 'x'")
            .execute(store.write())
            .await
            .unwrap();
        let again = connect(&store, "alice@example.com", "secret-2").await;
        assert_eq!(again, Upserted::Reconnected(id));
        assert_eq!(store.count_mails(id).await.unwrap(), 1);
        let got = store.credentials(id).await.unwrap().unwrap();
        assert_eq!(got.expose(), "secret-2");
        assert_eq!(store.get(id).await.unwrap().unwrap().last_error, None);
        // No audit column carries a credentials string.
        let dump: Vec<String> = sqlx::query_scalar(
            "SELECT coalesce(resource_id, '') || coalesce(resource_label, '') \
             || coalesce(changes, '') || coalesce(details, '') FROM audit",
        )
        .fetch_all(store.write())
        .await
        .unwrap();
        assert!(!dump.is_empty());
        assert!(dump.iter().all(|row| !row.contains("secret-")));
        let rows = audit_rows(store.write()).await;
        let expect = |action: &str| {
            (
                action.to_string(),
                Some(id.get().to_string()),
                Some("alice@example.com".to_string()),
                Some(id.get()),
            )
        };
        let heads: Vec<_> = rows
            .iter()
            .map(|r| (r.0.clone(), r.1.clone(), r.2.clone(), r.3))
            .collect();
        assert_eq!(heads, vec![expect("added"), expect("reconnected")]);
    }

    #[tokio::test]
    async fn credentials_are_encrypted_with_the_id() {
        let (store, _dir) = test_store().await;
        let a = added(&store, "alice@example.com").await;
        let b = added(&store, "bob@example.com").await;
        let blob: Vec<u8> = sqlx::query_scalar("SELECT credentials FROM accounts WHERE id = ?")
            .bind(a.get())
            .fetch_one(store.write())
            .await
            .unwrap();
        assert!(!blob.windows(8).any(|w| w == b"secret-1"));
        sqlx::query("UPDATE accounts SET credentials = ? WHERE id = ?")
            .bind(blob)
            .bind(b.get())
            .execute(store.write())
            .await
            .unwrap();
        assert!(matches!(
            store.credentials(b).await,
            Err(CredentialsError::Undecryptable)
        ));
        assert!(store.credentials(a).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn credentials_null_is_none() {
        let (store, _dir) = test_store().await;
        let id = AccountId::new(
            account(store.write(), "gmail", "alice@example.com")
                .await
                .unwrap(),
        );
        assert!(store.credentials(id).await.unwrap().is_none());
        assert!(
            store
                .credentials(AccountId::new(999))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn mark_for_reconnect_once() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let mark_it = || async {
            let e = entry(AuditAction::Disconnected).resource_id(id.get().to_string());
            store
                .mark_for_reconnect(id, &refused("secret-1"), "invalid_grant", e)
                .await
                .unwrap()
        };
        assert!(mark_it().await);
        assert!(!mark_it().await);
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows.iter().filter(|r| r.0 == "disconnected").count(), 1);
        let account = store.get(id).await.unwrap().unwrap();
        assert_eq!(account.status, AccountStatus::NeedsReconnect);
        assert_eq!(account.last_error.as_deref(), Some("invalid_grant"));
        assert!(store.credentials(id).await.unwrap().is_none());

        let other = added(&store, "bob@example.com").await;
        assert!(begin(&store, other).await);
        let e = entry(AuditAction::Disconnected);
        assert!(!mark(&store, other, &refused("secret-1"), e).await);
        assert!(store.credentials(other).await.unwrap().is_some());
    }

    fn refused(raw: &str) -> Refused {
        Refused::Credentials(creds(raw))
    }

    async fn mark(store: &Store, id: AccountId, refused: &Refused, e: AuditEntry) -> bool {
        store.mark_for_reconnect(id, refused, "x", e).await.unwrap()
    }

    /// Writes a value no key decrypts.
    async fn spoil(store: &Store, id: AccountId) {
        sqlx::query("UPDATE accounts SET credentials = ? WHERE id = ?")
            .bind(b"not a sealed value".to_vec())
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
    }

    /// `mark_for_reconnect` over `refused` changes nothing.
    async fn assert_left(store: &Store, id: AccountId, refused: &Refused) {
        let row = async || -> (Option<Vec<u8>>, Option<String>) {
            sqlx::query_as("SELECT credentials, last_error FROM accounts WHERE id = ?")
                .bind(id.get())
                .fetch_one(store.write())
                .await
                .unwrap()
        };
        let (before, audited) = (row().await, audit_rows(store.write()).await.len());
        assert!(before.0.is_some());

        assert!(!mark(store, id, refused, entry(AuditAction::Disconnected)).await);

        assert_eq!(row().await, before, "{refused:?}");
        assert_eq!(audit_rows(store.write()).await.len(), audited);
    }

    #[tokio::test]
    async fn mark_for_reconnect_keeps_a_newer_grant() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        connect(&store, "alice@example.com", "secret-9").await;

        assert_left(&store, id, &refused("secret-1")).await;
        // Unreadable when the pass opened, reconnected since.
        assert_left(&store, id, &Refused::Undecryptable).await;

        let e = entry(AuditAction::Disconnected);
        assert!(mark(&store, id, &refused("secret-9"), e).await);
    }

    #[tokio::test]
    async fn mark_for_reconnect_of_an_undecryptable_value() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        spoil(&store, id).await;

        assert_left(&store, id, &refused("secret-1")).await;

        let e = entry(AuditAction::Disconnected);
        assert!(mark(&store, id, &Refused::Undecryptable, e).await);
        assert!(store.credentials(id).await.unwrap().is_none());

        for id in [id, AccountId::new(999)] {
            let e = entry(AuditAction::Disconnected);
            assert!(!mark(&store, id, &Refused::Undecryptable, e).await);
        }
    }

    #[tokio::test]
    async fn mark_for_reconnect_leaves_a_removing_account() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        assert!(begin(&store, id).await);
        assert_left(&store, id, &refused("secret-1")).await;
        spoil(&store, id).await;
        assert_left(&store, id, &Refused::Undecryptable).await;
    }

    async fn rotate(store: &Store, id: AccountId, previous: &str, new: &str) -> bool {
        store
            .rotate_credentials(id, &creds(previous), &creds(new))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn rotate_credentials_replaces_the_stored_value() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let other = added(&store, "bob@example.com").await;
        sqlx::query("UPDATE accounts SET last_error = 'x'")
            .execute(store.write())
            .await
            .unwrap();
        let audited = audit_rows(store.write()).await.len();

        assert!(rotate(&store, id, "secret-1", "secret-2").await);

        let got = store.credentials(id).await.unwrap().unwrap();
        assert_eq!(got.expose(), "secret-2");
        // Another account holding the same value is not touched.
        let got = store.credentials(other).await.unwrap().unwrap();
        assert_eq!(got.expose(), "secret-1");
        assert_eq!(audit_rows(store.write()).await.len(), audited);
        let account = store.get(id).await.unwrap().unwrap();
        assert_eq!(account.last_error.as_deref(), Some("x"));
    }

    #[tokio::test]
    async fn rotate_credentials_keeps_a_newer_grant() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        connect(&store, "alice@example.com", "secret-9").await;

        assert!(!rotate(&store, id, "secret-1", "secret-2").await);

        let got = store.credentials(id).await.unwrap().unwrap();
        assert_eq!(got.expose(), "secret-9");
    }

    #[tokio::test]
    async fn rotate_credentials_leaves_null_and_removing_accounts() {
        let (store, _dir) = test_store().await;
        let marked = added(&store, "alice@example.com").await;
        let e = entry(AuditAction::Disconnected);
        assert!(mark(&store, marked, &refused("secret-1"), e).await);
        assert!(!rotate(&store, marked, "secret-1", "secret-2").await);
        assert!(store.credentials(marked).await.unwrap().is_none());

        let removing = added(&store, "bob@example.com").await;
        assert!(begin(&store, removing).await);
        assert!(!rotate(&store, removing, "secret-1", "secret-2").await);
        let got = store.credentials(removing).await.unwrap().unwrap();
        assert_eq!(got.expose(), "secret-1");

        assert!(!rotate(&store, AccountId::new(999), "secret-1", "secret-2").await);
    }

    #[tokio::test]
    async fn rotate_credentials_leaves_an_undecryptable_value() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let blob = b"not a sealed value".to_vec();
        sqlx::query("UPDATE accounts SET credentials = ? WHERE id = ?")
            .bind(&blob)
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();

        assert!(!rotate(&store, id, "secret-1", "secret-2").await);

        let kept: Vec<u8> = sqlx::query_scalar("SELECT credentials FROM accounts WHERE id = ?")
            .bind(id.get())
            .fetch_one(store.write())
            .await
            .unwrap();
        assert_eq!(kept, blob);
    }

    #[tokio::test]
    async fn begin_removal_hides_the_account() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let keep = added(&store, "bob@example.com").await;
        assert!(begin(&store, id).await);
        assert!(!begin(&store, id).await);
        assert!(!begin(&store, AccountId::new(999)).await);
        let listed: Vec<_> = store.list().await.unwrap().iter().map(|a| a.id).collect();
        assert_eq!(listed, vec![keep]);
        assert!(store.get(id).await.unwrap().is_none());
        assert_eq!(
            store.removing().await.unwrap(),
            vec![(id, ProviderKind::Gmail)]
        );
        assert_eq!(
            store
                .find_by_email(ProviderKind::Gmail, &email("alice@example.com"))
                .await
                .unwrap(),
            Some(id)
        );
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows.iter().filter(|r| r.0 == "removed").count(), 1);
    }

    async fn insert(store: &Store, address: &str, secret: &str) -> InsertedAccount {
        store
            .insert_connected(
                ProviderKind::Imap,
                &email(address),
                &creds(secret),
                t0(),
                entry(AuditAction::Added).resource_label(address),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn of_two_inserts_at_once_the_second_replaces_nothing() {
        let (store, _dir) = test_store().await;
        let (a, b) = tokio::join!(
            insert(&store, "alice@example.com", "secret-a"),
            insert(&store, "alice@example.com", "secret-b"),
        );
        let (id, kept) = match (a, b) {
            (InsertedAccount::Added(id), InsertedAccount::Exists) => (id, "secret-a"),
            (InsertedAccount::Exists, InsertedAccount::Added(id)) => (id, "secret-b"),
            other => panic!("unexpected {other:?}"),
        };
        let stored = store.credentials(id).await.unwrap().unwrap();
        assert_eq!(stored.expose(), kept);
        let rows = audit_rows(store.write()).await;
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0.as_str(), rows[0].3), ("added", Some(id.get())));

        // The same address at another provider is another account.
        added(&store, "alice@example.com").await;

        assert!(begin(&store, id).await);
        let before = audit_rows(store.write()).await.len();
        assert_eq!(
            insert(&store, "alice@example.com", "secret-c").await,
            InsertedAccount::Removing
        );
        let stored = store.credentials(id).await.unwrap().unwrap();
        assert_eq!(stored.expose(), kept);
        assert_eq!(audit_rows(store.write()).await.len(), before);
    }

    #[tokio::test]
    async fn upsert_never_revives_a_removing_account() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        assert!(begin(&store, id).await);
        let before = audit_rows(store.write()).await.len();
        assert_eq!(
            connect(&store, "alice@example.com", "secret-2").await,
            Upserted::Removing
        );
        assert_eq!(
            store.credentials(id).await.unwrap().unwrap().expose(),
            "secret-1"
        );
        assert_eq!(audit_rows(store.write()).await.len(), before);
    }

    #[tokio::test]
    async fn delete_mails_honours_the_limit() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        new_mails(&store, id, 5).await;
        let mut got = Vec::new();
        for _ in 0..4 {
            got.push(store.delete_mails(id, 2).await.unwrap());
        }
        assert_eq!(got, vec![2, 2, 1, 0]);
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM mails_fts WHERE mails_fts MATCH 'zebra'")
                .fetch_one(store.write())
                .await
                .unwrap();
        assert_eq!(left, 0);
        assert_eq!(store.count_mails(id).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn delete_cascades() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        for sql in [
            "INSERT INTO muted_threads (account_id, thread_id, created_at) VALUES (?, 't', '2026-11-25T08:30:00.000Z')",
            "INSERT INTO sync_state (account_id, location, days) VALUES (?, 'inbox', 30)",
        ] {
            sqlx::query(sql)
                .bind(id.get())
                .execute(store.write())
                .await
                .unwrap();
        }
        let count = |t: &'static str| {
            let pool = store.write().clone();
            async move {
                sqlx::query_scalar::<_, i64>(&format!("SELECT count(*) FROM {t}"))
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        store.delete(id).await.unwrap();
        assert_eq!(count("accounts").await, 1);
        assert_eq!(count("muted_threads").await, 1);
        assert!(begin(&store, id).await);
        store.delete(id).await.unwrap();
        assert_eq!(count("accounts").await, 0);
        assert_eq!(count("muted_threads").await, 0);
        assert_eq!(count("sync_state").await, 0);
    }

    #[tokio::test]
    async fn set_history_audits_changes_only() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let store_ref = &store;
        let set = |on: bool| {
            let e = entry(AuditAction::Updated).resource_id(id.get().to_string());
            async move { store_ref.set_history(id, on, e).await.unwrap() }
        };
        assert_eq!(set(true).await, Some(false));
        assert_eq!(set(true).await, Some(true));
        let updated: Vec<_> = audit_rows(store.write())
            .await
            .into_iter()
            .filter(|r| r.0 == "updated")
            .collect();
        assert_eq!(updated.len(), 1);
        let changes: serde_json::Value =
            serde_json::from_str(updated[0].4.as_deref().unwrap()).unwrap();
        assert_eq!(
            changes,
            serde_json::json!({"history_enabled": [false, true]})
        );
        assert!(store.get(id).await.unwrap().unwrap().history_enabled);
        let e = entry(AuditAction::Updated);
        assert_eq!(
            store
                .set_history(AccountId::new(999), true, e)
                .await
                .unwrap(),
            None
        );
    }

    fn t1() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 9, 0, 0).unwrap()
    }

    #[tokio::test]
    async fn history_state_round_trips() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        assert_eq!(
            store.get(id).await.unwrap().unwrap().history,
            domain::HistoryState::default()
        );
        assert!(store.start_history(id, t0()).await.unwrap());
        assert!(store.record_history(id, 5, None, None).await.unwrap());
        let code = Some(domain::HistoryErrorCode::MailsFailed);
        assert!(store.record_history(id, 3, Some(t1()), code).await.unwrap());
        let history = store.get(id).await.unwrap().unwrap().history;
        assert_eq!(history.run_at, Some(t0()));
        assert_eq!(history.done_at, Some(t1()));
        assert_eq!(history.error, code);
        assert_eq!(history.indexed, 8);
    }

    #[tokio::test]
    async fn record_history_without_done_at_keeps_it() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        store.record_history(id, 1, Some(t1()), None).await.unwrap();
        store.record_history(id, 1, None, None).await.unwrap();
        let history = store.get(id).await.unwrap().unwrap().history;
        assert_eq!(history.done_at, Some(t1()));
        assert_eq!(history.indexed, 2);
    }

    #[tokio::test]
    async fn start_history_keeps_done_at_and_indexed() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        store.record_history(id, 6, Some(t0()), None).await.unwrap();
        assert!(store.start_history(id, t1()).await.unwrap());
        let history = store.get(id).await.unwrap().unwrap().history;
        assert_eq!(history.done_at, Some(t0()));
        assert_eq!(history.indexed, 6);
        assert_eq!(history.run_at, Some(t1()));
    }

    #[tokio::test]
    async fn fail_history_moves_run_at_and_keeps_done_at() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        store.start_history(id, t0()).await.unwrap();
        store.record_history(id, 2, Some(t0()), None).await.unwrap();
        let code = domain::HistoryErrorCode::Unavailable;
        assert!(store.fail_history(id, 3, code, t1()).await.unwrap());
        let history = store.get(id).await.unwrap().unwrap().history;
        assert_eq!(history.run_at, Some(t1()));
        assert_eq!(history.done_at, Some(t0()));
        assert_eq!(history.error, Some(code));
        assert_eq!(history.indexed, 5);
        assert!(begin(&store, id).await);
        assert!(!store.fail_history(id, 1, code, t1()).await.unwrap());
    }

    #[tokio::test]
    async fn start_history_clears_the_error() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let code = Some(domain::HistoryErrorCode::Unavailable);
        store.record_history(id, 0, None, code).await.unwrap();
        assert_eq!(store.get(id).await.unwrap().unwrap().history.error, code);
        store.start_history(id, t1()).await.unwrap();
        let history = store.get(id).await.unwrap().unwrap().history;
        assert_eq!(history.error, None);
        assert_eq!(history.run_at, Some(t1()));
    }

    #[tokio::test]
    async fn set_history_on_resets_done_and_error_even_when_on() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let on = || async {
            let e = entry(AuditAction::Updated).resource_id(id.get().to_string());
            store.set_history(id, true, e).await.unwrap()
        };
        on().await;
        store.start_history(id, t0()).await.unwrap();
        let code = Some(domain::HistoryErrorCode::ListingCut);
        store.record_history(id, 4, Some(t1()), code).await.unwrap();
        assert_eq!(on().await, Some(true));
        let history = store.get(id).await.unwrap().unwrap().history;
        assert_eq!(history.done_at, None);
        assert_eq!(history.error, None);
        assert_eq!(history.indexed, 4);
        assert_eq!(history.run_at, Some(t0()));
        let updated = audit_rows(store.write())
            .await
            .into_iter()
            .filter(|r| r.0 == "updated")
            .count();
        assert_eq!(updated, 1);
    }

    #[tokio::test]
    async fn set_history_off_keeps_the_state() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let e = || entry(AuditAction::Updated);
        store.set_history(id, true, e()).await.unwrap();
        store.start_history(id, t0()).await.unwrap();
        let code = Some(domain::HistoryErrorCode::MailsFailed);
        store.record_history(id, 4, Some(t1()), code).await.unwrap();
        store.set_history(id, false, e()).await.unwrap();
        let history = store.get(id).await.unwrap().unwrap().history;
        assert_eq!(history.run_at, Some(t0()));
        assert_eq!(history.done_at, Some(t1()));
        assert_eq!(history.error, code);
        assert_eq!(history.indexed, 4);
    }

    #[tokio::test]
    async fn history_writes_skip_a_removing_account() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        assert!(begin(&store, id).await);
        assert!(!store.start_history(id, t0()).await.unwrap());
        assert!(!store.record_history(id, 1, None, None).await.unwrap());
        assert!(
            !store
                .start_history(AccountId::new(999), t0())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn an_unknown_stored_history_error_is_corrupt() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        sqlx::query("UPDATE accounts SET history_error = 'bogus' WHERE id = ?")
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.get(id).await.is_err());
    }

    async fn sync_row(store: &Store, id: AccountId) -> (Option<String>, Option<String>) {
        sqlx::query_as("SELECT last_sync_at, last_error FROM accounts WHERE id = ?")
            .bind(id.get())
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn record_sync_sets_the_time_and_reports_error_changes() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        // No error before, none now: unchanged.
        assert!(!store.record_sync(id, Some(t0()), None).await.unwrap());
        assert_eq!(sync_row(&store, id).await, (Some(to_db(t0())), None));
        assert!(
            store
                .record_sync(id, Some(t0()), Some("provider_unavailable"))
                .await
                .unwrap()
        );
        assert!(
            !store
                .record_sync(id, Some(t0()), Some("provider_unavailable"))
                .await
                .unwrap()
        );
        // Clearing the error is a change too.
        assert!(store.record_sync(id, Some(t0()), None).await.unwrap());
        assert_eq!(sync_row(&store, id).await.1, None);
        // An unknown account changes nothing.
        assert!(
            !store
                .record_sync(AccountId::new(999), None, Some("x"))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn record_sync_without_at_keeps_last_sync_at() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        store.record_sync(id, Some(t0()), None).await.unwrap();
        assert!(
            store
                .record_sync(id, None, Some("mails_failed"))
                .await
                .unwrap()
        );
        assert_eq!(
            sync_row(&store, id).await,
            (Some(to_db(t0())), Some("mails_failed".into()))
        );
    }

    #[tokio::test]
    async fn record_sync_keeps_a_reconnect_code() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        let e = entry(AuditAction::Disconnected).resource_id(id.get().to_string());
        assert!(
            store
                .mark_for_reconnect(id, &refused("secret-1"), "invalid_grant", e)
                .await
                .unwrap()
        );
        assert!(!store.record_sync(id, None, None).await.unwrap());
        assert!(!store.record_sync(id, Some(t0()), Some("x")).await.unwrap());
        assert_eq!(
            sync_row(&store, id).await,
            (None, Some("invalid_grant".into()))
        );
    }

    #[tokio::test]
    async fn record_sync_skips_a_removing_account() {
        let (store, _dir) = test_store().await;
        let id = added(&store, "alice@example.com").await;
        assert!(begin(&store, id).await);
        assert!(!store.record_sync(id, Some(t0()), Some("x")).await.unwrap());
        assert_eq!(sync_row(&store, id).await, (None, None));
    }
}
