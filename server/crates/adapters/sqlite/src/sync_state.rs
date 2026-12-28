//! `SyncStateRepository` over SQLite: the `sync_state` rows of the synced
//! folders, keyed `(account_id, location, folder_path = '')`.

use chrono::{DateTime, Utc};
use domain::{AccountId, ProviderMailId, SyncFolder};
use ports::{InboxPass, RepositoryError, SyncState, SyncStateRepository};
use sqlx::SqliteConnection;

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

    async fn record_waiting(
        &self,
        account: AccountId,
        pass: &InboxPass,
    ) -> Result<bool, RepositoryError> {
        // One JSON value each: a listing holds up to 20,000 mails.
        let json = |ids: &[ProviderMailId]| {
            serde_json::json!(ids.iter().map(ProviderMailId::as_str).collect::<Vec<_>>())
                .to_string()
        };
        let (settled, left) = (json(&pass.settled), json(&pass.left));
        let since = to_db(pass.since);
        let mut tx = self.write().begin().await.map_err(fail)?;
        let before = waiting_of(&mut tx, account).await?;
        sqlx::query(
            "DELETE FROM waiting_mails WHERE account_id = ?1 AND (\
             provider_id IN (SELECT value FROM json_each(?2)) \
             OR (?3 AND (?6 OR listed_since >= ?4) \
                 AND provider_id NOT IN (SELECT value FROM json_each(?5))))",
        )
        .bind(account.get())
        .bind(settled)
        .bind(pass.complete)
        .bind(&since)
        .bind(&left)
        .bind(pass.whole)
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        sqlx::query(
            "INSERT INTO waiting_mails (account_id, provider_id, listed_since) \
             SELECT ?1, value, ?2 FROM json_each(?3) \
             WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ?1) \
             ON CONFLICT (account_id, provider_id) \
             DO UPDATE SET listed_since = max(listed_since, excluded.listed_since)",
        )
        .bind(account.get())
        .bind(since)
        .bind(left)
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        let after = waiting_of(&mut tx, account).await?;
        tx.commit().await.map_err(fail)?;
        Ok(before != after)
    }

    async fn waiting(&self) -> Result<u64, RepositoryError> {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM waiting_mails \
             WHERE account_id IN (SELECT id FROM accounts WHERE removing_at IS NULL)",
        )
        .fetch_one(self.read())
        .await
        .map_err(fail)?;
        Ok(waiting as u64)
    }
}

async fn waiting_of(
    conn: &mut SqliteConnection,
    account: AccountId,
) -> Result<i64, RepositoryError> {
    sqlx::query_scalar("SELECT count(*) FROM waiting_mails WHERE account_id = ?")
        .bind(account.get())
        .fetch_one(conn)
        .await
        .map_err(fail)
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

    fn ids(names: &[&str]) -> Vec<ProviderMailId> {
        names
            .iter()
            .map(|name| ProviderMailId::new(*name).unwrap())
            .collect()
    }

    /// A complete listing from this hour.
    fn listing(hour: u32, settled: &[&str], left: &[&str]) -> InboxPass {
        InboxPass {
            since: Utc.with_ymd_and_hms(2026, 12, 8, hour, 0, 0).unwrap(),
            complete: true,
            whole: false,
            settled: ids(settled),
            left: ids(left),
        }
    }

    #[tokio::test]
    async fn waiting_adds_up_and_tells_a_change() {
        let (store, _dir) = test_store().await;
        let mut accounts = Vec::new();
        for email in ["alice@example.test", "bob@example.test"] {
            let id = account(store.write(), "gmail", email).await.unwrap();
            accounts.push(AccountId::new(id));
        }
        let [a, b] = accounts[..] else { panic!() };
        let record = async |id, pass| store.record_waiting(id, &pass).await.unwrap();
        assert!(!record(a, listing(9, &["m0"], &[])).await);
        assert!(record(a, listing(9, &[], &["m1", "m2"])).await);
        assert!(!record(a, listing(9, &[], &["m1", "m2"])).await);
        // The same id in another account is another mail.
        assert!(record(b, listing(9, &[], &["m1"])).await);
        assert_eq!(store.waiting().await.unwrap(), 3);
        assert!(record(a, listing(9, &["m1"], &["m2"])).await);
        assert_eq!(store.waiting().await.unwrap(), 2);

        sqlx::query("UPDATE accounts SET removing_at = '2026-12-08T09:00:00.000Z' WHERE id = ?")
            .bind(b.get())
            .execute(store.write())
            .await
            .unwrap();
        assert_eq!(store.waiting().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn mails_wait_across_a_restart_and_go_with_their_account() {
        use ports::AccountRepository;
        let (store, dir) = test_store().await;
        let id = account(store.write(), "gmail", "alice@example.test")
            .await
            .unwrap();
        let a = AccountId::new(id);
        store
            .record_waiting(a, &listing(9, &[], &["m1"]))
            .await
            .unwrap();
        store.close().await;
        let store = Store::open(crate::store::config(&dir)).await.unwrap();
        assert_eq!(store.waiting().await.unwrap(), 1);

        sqlx::query("UPDATE accounts SET removing_at = '2026-12-08T09:00:00.000Z'")
            .execute(store.write())
            .await
            .unwrap();
        AccountRepository::delete(&store, a).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM waiting_mails")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn a_mail_missing_from_a_listing_waits_unless_the_listing_reaches_it() {
        let (store, _dir) = test_store().await;
        let id = account(store.write(), "gmail", "alice@example.test")
            .await
            .unwrap();
        let a = AccountId::new(id);
        let record = async |pass| store.record_waiting(a, &pass).await.unwrap();
        record(listing(9, &[], &["m1"])).await;
        // Starts later: the mail may be older than the listing.
        assert!(!record(listing(10, &[], &[])).await);
        // Cut: the mail may be among those left out.
        let cut = InboxPass {
            complete: false,
            ..listing(8, &[], &[])
        };
        assert!(!record(cut).await);
        assert!(record(listing(9, &[], &[])).await);
        assert_eq!(store.waiting().await.unwrap(), 0);

        // Seen again by a later listing, it is no older than that one.
        record(listing(9, &[], &["m2"])).await;
        record(listing(10, &[], &["m2"])).await;
        record(listing(8, &[], &["m2"])).await;
        assert!(record(listing(10, &[], &[])).await);

        // The whole inbox, though it starts later: its window moves on.
        let whole = |complete| InboxPass {
            complete,
            whole: true,
            ..listing(10, &[], &[])
        };
        record(listing(9, &[], &["m3"])).await;
        assert!(!record(whole(false)).await);
        assert!(record(whole(true)).await);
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
        let left = listing(9, &[], &["m1"]);
        assert!(!store.record_waiting(gone, &left).await.unwrap());
        assert_eq!(
            store.get(gone, SyncFolder::Inbox).await.unwrap(),
            SyncState::default()
        );
    }
}
