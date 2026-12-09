//! `SyncStateRepository` over SQLite: the `sync_state` rows of the synced
//! folders, keyed `(account_id, location, folder_path = '')`.

use chrono::{DateTime, Utc};
use domain::{AccountId, SyncFolder};
use ports::{RepositoryError, SyncState, SyncStateRepository};

use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

#[async_trait::async_trait]
impl SyncStateRepository for Store {
    async fn get(
        &self,
        account: AccountId,
        folder: SyncFolder,
    ) -> Result<SyncState, RepositoryError> {
        let row: Option<(i64, Option<String>)> = sqlx::query_as(
            "SELECT days, retry_from FROM sync_state \
             WHERE account_id = ? AND location = ? AND folder_path = ''",
        )
        .bind(account.get())
        .bind(folder.location().code())
        .fetch_optional(self.read())
        .await
        .map_err(fail)?;
        let Some((days, retry_from)) = row else {
            return Ok(SyncState::default());
        };
        let days = u32::try_from(days)
            .map_err(|_| RepositoryError("stored sync days are invalid".into()))?;
        let retry_from = retry_from
            .map(|text| {
                from_db(&text)
                    .ok_or_else(|| RepositoryError("stored sync retry time is invalid".into()))
            })
            .transpose()?;
        Ok(SyncState { days, retry_from })
    }

    async fn set_days(
        &self,
        account: AccountId,
        folder: SyncFolder,
        days: u32,
    ) -> Result<(), RepositoryError> {
        // `SELECT … WHERE EXISTS`: an account deleted meanwhile is a no-op,
        // not a foreign key error.
        sqlx::query(
            "INSERT INTO sync_state (account_id, location, folder_path, days) \
             SELECT ?1, ?2, '', ?3 WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ?1) \
             ON CONFLICT (account_id, location, folder_path) \
             DO UPDATE SET days = excluded.days",
        )
        .bind(account.get())
        .bind(folder.location().code())
        .bind(i64::from(days))
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn set_retry_from(
        &self,
        account: AccountId,
        folder: SyncFolder,
        retry_from: Option<DateTime<Utc>>,
    ) -> Result<(), RepositoryError> {
        sqlx::query(
            "INSERT INTO sync_state (account_id, location, folder_path, days, retry_from) \
             SELECT ?1, ?2, '', 0, ?3 WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ?1) \
             ON CONFLICT (account_id, location, folder_path) \
             DO UPDATE SET retry_from = excluded.retry_from",
        )
        .bind(account.get())
        .bind(folder.location().code())
        .bind(retry_from.map(to_db))
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::schema_tests::account;
    use crate::store::test_store;

    #[tokio::test]
    async fn sync_state_defaults_and_upserts() {
        let (store, _dir) = test_store().await;
        let a = AccountId::new(
            account(store.write(), "gmail", "alice@example.test")
                .await
                .unwrap(),
        );
        let get = |folder| store.get(a, folder);
        assert_eq!(
            get(SyncFolder::Inbox).await.unwrap(),
            SyncState {
                days: 0,
                retry_from: None
            }
        );

        store.set_days(a, SyncFolder::Inbox, 90).await.unwrap();
        let at = Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap();
        store
            .set_retry_from(a, SyncFolder::Inbox, Some(at))
            .await
            .unwrap();
        assert_eq!(
            get(SyncFolder::Inbox).await.unwrap(),
            SyncState {
                days: 90,
                retry_from: Some(at)
            }
        );
        // The junk folder has its own row.
        assert_eq!(get(SyncFolder::Junk).await.unwrap(), SyncState::default());

        store
            .set_retry_from(a, SyncFolder::Inbox, None)
            .await
            .unwrap();
        assert_eq!(
            get(SyncFolder::Inbox).await.unwrap(),
            SyncState {
                days: 90,
                retry_from: None
            }
        );

        // Setting the retry first creates the row with 0 days; the days
        // then keep the retry.
        store
            .set_retry_from(a, SyncFolder::Junk, Some(at))
            .await
            .unwrap();
        store.set_days(a, SyncFolder::Junk, 30).await.unwrap();
        assert_eq!(
            get(SyncFolder::Junk).await.unwrap(),
            SyncState {
                days: 30,
                retry_from: Some(at)
            }
        );
    }

    #[tokio::test]
    async fn writes_for_a_missing_account_do_nothing() {
        let (store, _dir) = test_store().await;
        let gone = AccountId::new(999);
        store.set_days(gone, SyncFolder::Inbox, 90).await.unwrap();
        store
            .set_retry_from(gone, SyncFolder::Inbox, None)
            .await
            .unwrap();
        assert_eq!(
            store.get(gone, SyncFolder::Inbox).await.unwrap(),
            SyncState::default()
        );
    }
}
