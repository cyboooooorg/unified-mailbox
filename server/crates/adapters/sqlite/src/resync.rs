//! `ResyncRepository` over SQLite: one `resync` row per account, created by
//! the first request or run.

use chrono::{DateTime, Utc};
use domain::{
    AbandonCause, AccountId, AuditEntry, LabelAbandon, MailId, PruneState, PruneStatus, ResyncState,
};
use ports::{RepositoryError, ResyncRepository};

use crate::audit::insert_entry;
use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn time(raw: Option<String>) -> Result<Option<DateTime<Utc>>, RepositoryError> {
    raw.map(|text| {
        from_db(&text).ok_or_else(|| RepositoryError("stored resync time is invalid".into()))
    })
    .transpose()
}

/// A count as stored: SQLite integers are signed.
fn to_count(n: u64) -> Result<i64, RepositoryError> {
    i64::try_from(n).map_err(fail)
}

fn from_count(n: Option<i64>) -> Result<u64, RepositoryError> {
    u64::try_from(n.unwrap_or(0)).map_err(fail)
}

/// The prune columns of a `resync` row, in `PRUNE_COLUMNS` order.
type PruneRow = (
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    i64,
);

/// The last prune, `None` while no run wrote a status.
fn prune_state(row: PruneRow) -> Result<Option<PruneState>, RepositoryError> {
    let (status, at, kept, missing, removed, waiting, accepted, total) = row;
    let Some(status) = status else {
        return Ok(None);
    };
    let status = PruneStatus::from_code(&status)
        .ok_or_else(|| RepositoryError("stored prune status is invalid".into()))?;
    let at = time(at)?.ok_or_else(|| RepositoryError("stored prune time is missing".into()))?;
    Ok(Some(PruneState {
        status,
        at,
        kept: from_count(kept)?,
        missing: from_count(missing)?,
        removed: from_count(removed)?,
        waiting: from_count(waiting)?,
        accepted: accepted.map(|n| from_count(Some(n))).transpose()?,
        total: from_count(Some(total))?,
    }))
}

#[async_trait::async_trait]
impl ResyncRepository for Store {
    async fn get(&self, account: AccountId) -> Result<ResyncState, RepositoryError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            requested_at: Option<String>,
            classify: bool,
            started_at: Option<String>,
            inventoried_at: Option<String>,
            last_done_at: Option<String>,
            label_after: Option<i64>,
            prune_status: Option<String>,
            prune_at: Option<String>,
            prune_kept: Option<i64>,
            prune_missing: Option<i64>,
            prune_removed: Option<i64>,
            prune_waiting: Option<i64>,
            prune_accepted: Option<i64>,
            pruned_total: i64,
            label_stalled_since: Option<String>,
            label_abandon_cause: Option<String>,
            label_abandon_detail: Option<String>,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT requested_at, classify, started_at, inventoried_at, last_done_at, \
             label_after, prune_status, prune_at, prune_kept, prune_missing, prune_removed, \
             prune_waiting, prune_accepted, pruned_total, label_stalled_since, \
             label_abandon_cause, label_abandon_detail \
             FROM resync WHERE account_id = ?",
        )
        .bind(account.get())
        .fetch_optional(self.read())
        .await
        .map_err(fail)?;
        let Some(row) = row else {
            return Ok(ResyncState::default());
        };
        Ok(ResyncState {
            requested_at: time(row.requested_at)?,
            classify: row.classify,
            started_at: time(row.started_at)?,
            inventoried_at: time(row.inventoried_at)?,
            last_done_at: time(row.last_done_at)?,
            label_after: row.label_after.map(MailId::new),
            prune: prune_state((
                row.prune_status,
                row.prune_at,
                row.prune_kept,
                row.prune_missing,
                row.prune_removed,
                row.prune_waiting,
                row.prune_accepted,
                row.pruned_total,
            ))?,
            label_stalled_since: time(row.label_stalled_since)?,
            label_abandoned: row
                .label_abandon_cause
                .map(|code| {
                    AbandonCause::from_code(&code)
                        .map(|cause| LabelAbandon {
                            cause,
                            detail: row.label_abandon_detail,
                        })
                        .ok_or_else(|| RepositoryError("stored abandon cause is invalid".into()))
                })
                .transpose()?,
        })
    }

    async fn request(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
        classify: bool,
    ) -> Result<(), RepositoryError> {
        // `SELECT … WHERE EXISTS`: an account deleted meanwhile is a no-op,
        // not a foreign key error.
        sqlx::query(
            "INSERT INTO resync (account_id, requested_at, classify) \
             SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ?1) \
             ON CONFLICT (account_id) DO UPDATE SET \
             requested_at = excluded.requested_at, \
             classify = classify OR excluded.classify",
        )
        .bind(account.get())
        .bind(to_db(at))
        .bind(classify)
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn start(&self, account: AccountId, at: DateTime<Utc>) -> Result<(), RepositoryError> {
        sqlx::query(
            "INSERT INTO resync (account_id, started_at) \
             SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ?1) \
             ON CONFLICT (account_id) DO UPDATE SET \
             label_after = CASE WHEN started_at IS NULL THEN NULL ELSE label_after END, \
             label_stalled_since = CASE WHEN started_at IS NULL THEN NULL \
             ELSE label_stalled_since END, \
             label_abandon_cause = CASE WHEN started_at IS NULL THEN NULL \
             ELSE label_abandon_cause END, \
             label_abandon_detail = CASE WHEN started_at IS NULL THEN NULL \
             ELSE label_abandon_detail END, \
             started_at = coalesce(started_at, excluded.started_at)",
        )
        .bind(account.get())
        .bind(to_db(at))
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn inventoried(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        sqlx::query(
            "UPDATE resync SET inventoried_at = ? \
             WHERE account_id = ? AND started_at IS NOT NULL",
        )
        .bind(to_db(at))
        .bind(account.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn label_progress(
        &self,
        account: AccountId,
        after: MailId,
    ) -> Result<(), RepositoryError> {
        sqlx::query(
            "UPDATE resync SET label_after = ? \
             WHERE account_id = ? AND started_at IS NOT NULL",
        )
        .bind(after.get())
        .bind(account.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn label_stalled(
        &self,
        account: AccountId,
        since: Option<DateTime<Utc>>,
    ) -> Result<(), RepositoryError> {
        sqlx::query(
            "UPDATE resync SET label_stalled_since = ? \
             WHERE account_id = ? AND started_at IS NOT NULL",
        )
        .bind(since.map(to_db))
        .bind(account.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn label_abandoned(
        &self,
        account: AccountId,
        abandon: &LabelAbandon,
    ) -> Result<(), RepositoryError> {
        sqlx::query(
            "UPDATE resync SET label_abandon_cause = ?, label_abandon_detail = ? \
             WHERE account_id = ? AND started_at IS NOT NULL",
        )
        .bind(abandon.cause.code())
        .bind(abandon.detail.as_deref())
        .bind(account.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn clear_label_stalls(&self) -> Result<(), RepositoryError> {
        sqlx::query("UPDATE resync SET label_stalled_since = NULL")
            .execute(self.write())
            .await
            .map_err(fail)?;
        Ok(())
    }

    async fn done(
        &self,
        account: AccountId,
        started_at: DateTime<Utc>,
        audit: Option<AuditEntry>,
    ) -> Result<(), RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        // The right-hand sides read the row as it was: `classify` is
        // decided before `requested_at` is cleared.
        sqlx::query(
            "UPDATE resync SET last_done_at = ?2, started_at = NULL, inventoried_at = NULL, \
             label_after = NULL, label_stalled_since = NULL, label_abandon_cause = NULL, \
             label_abandon_detail = NULL, \
             classify = CASE WHEN requested_at <= ?2 THEN 0 ELSE classify END, \
             requested_at = CASE WHEN requested_at <= ?2 THEN NULL ELSE requested_at END \
             WHERE account_id = ?1",
        )
        .bind(account.get())
        .bind(to_db(started_at))
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        if let Some(entry) = audit {
            insert_entry(&mut tx, &entry).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(())
    }

    async fn pruned(
        &self,
        account: AccountId,
        state: &PruneState,
        clear_accepted: bool,
    ) -> Result<(), RepositoryError> {
        // `SELECT … WHERE EXISTS`: an account deleted meanwhile is a no-op.
        // `pruned_total` is never written here: each removal counts itself.
        sqlx::query(
            "INSERT INTO resync (account_id, prune_status, prune_at, prune_kept, \
             prune_missing, prune_removed, prune_waiting) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ?1) \
             ON CONFLICT (account_id) DO UPDATE SET \
             prune_status = excluded.prune_status, prune_at = excluded.prune_at, \
             prune_kept = excluded.prune_kept, prune_missing = excluded.prune_missing, \
             prune_removed = excluded.prune_removed, prune_waiting = excluded.prune_waiting, \
             prune_accepted = CASE WHEN ?8 THEN NULL ELSE prune_accepted END",
        )
        .bind(account.get())
        .bind(state.status.code())
        .bind(to_db(state.at))
        .bind(to_count(state.kept)?)
        .bind(to_count(state.missing)?)
        .bind(to_count(state.removed)?)
        .bind(to_count(state.waiting)?)
        .bind(clear_accepted)
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
    }

    async fn accept_prune(
        &self,
        account: AccountId,
        expected_missing: u64,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let missing = to_count(expected_missing)?;
        let mut tx = self.write().begin().await.map_err(fail)?;
        let changed = sqlx::query(
            "UPDATE resync SET prune_accepted = ?1 \
             WHERE account_id = ?2 AND prune_status = 'suspended' AND prune_missing = ?1",
        )
        .bind(missing)
        .bind(account.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?
        .rows_affected();
        if changed == 0 {
            return Ok(false);
        }
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::{Actor, AuditAction, PruneStatus, Resource};

    use super::*;
    use crate::schema_tests::account;
    use crate::store::test_store;

    fn at(minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 10, 9, minute, 0).unwrap()
    }

    async fn store_with_account() -> (Store, tempfile::TempDir, AccountId) {
        let (store, dir) = test_store().await;
        let a = account(store.write(), "gmail", "alice@example.test")
            .await
            .unwrap();
        (store, dir, AccountId::new(a))
    }

    #[tokio::test]
    async fn get_without_row_is_default() {
        let (store, _dir, a) = store_with_account().await;
        assert_eq!(store.get(a).await.unwrap(), ResyncState::default());
        store.close().await;
    }

    #[tokio::test]
    async fn request_then_start_then_done_clears_the_request() {
        let (store, _dir, a) = store_with_account().await;
        store.request(a, at(1), true).await.unwrap();
        store.start(a, at(2)).await.unwrap();
        assert_eq!(
            store.get(a).await.unwrap(),
            ResyncState {
                requested_at: Some(at(1)),
                classify: true,
                started_at: Some(at(2)),
                ..ResyncState::default()
            }
        );
        // A second start keeps the first one: the run resumes.
        store.start(a, at(3)).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().started_at, Some(at(2)));
        sqlx::query("UPDATE resync SET inventoried_at = ?")
            .bind(to_db(at(4)))
            .execute(store.write())
            .await
            .unwrap();
        store.done(a, at(2), None).await.unwrap();
        assert_eq!(
            store.get(a).await.unwrap(),
            ResyncState {
                last_done_at: Some(at(2)),
                ..ResyncState::default()
            }
        );
        store.close().await;
    }

    fn permanent() -> LabelAbandon {
        LabelAbandon {
            cause: AbandonCause::Permanent,
            detail: Some("http 401 authentication_error".into()),
        }
    }

    #[tokio::test]
    async fn label_stall_and_abandon_round_trip() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        store.label_stalled(a, Some(at(2))).await.unwrap();
        store.label_abandoned(a, &permanent()).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.label_stalled_since, Some(at(2)));
        assert_eq!(state.label_abandoned, Some(permanent()));
        store.label_stalled(a, None).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().label_stalled_since, None);
        let stalled = LabelAbandon {
            cause: AbandonCause::Stalled,
            detail: None,
        };
        store.label_abandoned(a, &stalled).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().label_abandoned, Some(stalled));
        store.close().await;
    }

    #[tokio::test]
    async fn label_stall_writes_nothing_without_a_run() {
        let (store, _dir, a) = store_with_account().await;
        store.label_stalled(a, Some(at(2))).await.unwrap();
        store.label_abandoned(a, &permanent()).await.unwrap();
        assert_eq!(store.get(a).await.unwrap(), ResyncState::default());
        // A request alone is not a run.
        store.request(a, at(3), false).await.unwrap();
        store.label_stalled(a, Some(at(4))).await.unwrap();
        store.label_abandoned(a, &permanent()).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
        store.close().await;
    }

    #[tokio::test]
    async fn done_clears_stall_and_abandon_and_writes_the_audit() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        store.label_stalled(a, Some(at(2))).await.unwrap();
        store.label_abandoned(a, &permanent()).await.unwrap();
        let entry = AuditEntry::new(
            at(3),
            &Actor::system(domain::SystemTask::Sync),
            Resource::Account,
            AuditAction::ClassificationAbandoned,
        )
        .resource_id("1");
        store.done(a, at(1), Some(entry)).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
        assert_eq!(state.last_done_at, Some(at(1)));
        let query = ports::AuditQuery {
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
            limit: 10,
        };
        let page = ports::AuditLog::list(&store, &query).await.unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(
            page.items[0].entry.action.code(),
            "classification_abandoned"
        );
        // Without an entry, nothing is written.
        store.start(a, at(4)).await.unwrap();
        store.done(a, at(4), None).await.unwrap();
        assert_eq!(audit_count(&store).await, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn request_during_a_given_up_run_starts_a_clean_run() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        store.label_stalled(a, Some(at(2))).await.unwrap();
        store.label_abandoned(a, &permanent()).await.unwrap();
        store.request(a, at(3), true).await.unwrap();
        store.done(a, at(1), None).await.unwrap();
        store.start(a, at(4)).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.requested_at, Some(at(3)));
        assert_eq!(state.started_at, Some(at(4)));
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
        store.close().await;
    }

    #[tokio::test]
    async fn start_of_a_new_run_clears_a_stale_stall_and_abandon() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        sqlx::query(
            "UPDATE resync SET started_at = NULL, label_stalled_since = ?, \
             label_abandon_cause = 'stalled'",
        )
        .bind(to_db(at(2)))
        .execute(store.write())
        .await
        .unwrap();
        store.start(a, at(3)).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
        // A run that resumes keeps both.
        store.label_stalled(a, Some(at(4))).await.unwrap();
        store.label_abandoned(a, &permanent()).await.unwrap();
        store.start(a, at(5)).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.label_stalled_since, Some(at(4)));
        assert_eq!(state.label_abandoned, Some(permanent()));
        store.close().await;
    }

    #[tokio::test]
    async fn clear_label_stalls_keeps_abandon() {
        let (store, _dir, a) = store_with_account().await;
        let b = AccountId::new(
            account(store.write(), "outlook", "bob@example.test")
                .await
                .unwrap(),
        );
        for id in [a, b] {
            store.start(id, at(1)).await.unwrap();
            store.label_stalled(id, Some(at(2))).await.unwrap();
            store.label_abandoned(id, &permanent()).await.unwrap();
        }
        store.clear_label_stalls().await.unwrap();
        for id in [a, b] {
            let state = store.get(id).await.unwrap();
            assert_eq!(state.label_stalled_since, None);
            assert_eq!(state.label_abandoned, Some(permanent()));
        }
        store.close().await;
    }

    #[tokio::test]
    async fn get_rejects_an_unknown_abandon_cause() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        sqlx::query("PRAGMA ignore_check_constraints = ON")
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE resync SET label_abandon_cause = 'weird'")
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.get(a).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn inventoried_sets_the_phase() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        store.inventoried(a, at(2)).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.started_at, Some(at(1)));
        assert_eq!(state.inventoried_at, Some(at(2)));
        store.done(a, at(1), None).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().inventoried_at, None);
        store.close().await;
    }

    #[tokio::test]
    async fn label_progress_is_kept_while_the_run_goes_on() {
        let (store, _dir, a) = store_with_account().await;
        // No run: nothing written.
        store.label_progress(a, MailId::new(7)).await.unwrap();
        assert_eq!(store.get(a).await.unwrap(), ResyncState::default());
        store.request(a, at(1), false).await.unwrap();
        store.label_progress(a, MailId::new(7)).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().label_after, None);

        store.start(a, at(2)).await.unwrap();
        store.label_progress(a, MailId::new(7)).await.unwrap();
        assert_eq!(
            store.get(a).await.unwrap().label_after,
            Some(MailId::new(7))
        );
        // A run that resumes keeps its cursor.
        store.start(a, at(3)).await.unwrap();
        assert_eq!(
            store.get(a).await.unwrap().label_after,
            Some(MailId::new(7))
        );
        store.done(a, at(2), None).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().label_after, None);
        store.close().await;
    }

    #[tokio::test]
    async fn start_of_a_new_run_clears_a_stale_cursor() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        sqlx::query("UPDATE resync SET started_at = NULL, label_after = 9")
            .execute(store.write())
            .await
            .unwrap();
        store.start(a, at(2)).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.started_at, Some(at(2)));
        assert_eq!(state.label_after, None);
        store.close().await;
    }

    #[tokio::test]
    async fn inventoried_without_a_run_is_ignored() {
        let (store, _dir, a) = store_with_account().await;
        store.inventoried(a, at(2)).await.unwrap();
        assert_eq!(store.get(a).await.unwrap(), ResyncState::default());
        // A requested but not started run is not a run either.
        store.request(a, at(3), false).await.unwrap();
        store.inventoried(a, at(4)).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().inventoried_at, None);
        store.close().await;
    }

    #[tokio::test]
    async fn done_keeps_a_request_made_during_the_run() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        store.request(a, at(2), true).await.unwrap();
        store.done(a, at(1), None).await.unwrap();
        assert_eq!(
            store.get(a).await.unwrap(),
            ResyncState {
                requested_at: Some(at(2)),
                classify: true,
                last_done_at: Some(at(1)),
                ..ResyncState::default()
            }
        );
        store.close().await;
    }

    #[tokio::test]
    async fn done_clears_a_request_made_at_the_start() {
        let (store, _dir, a) = store_with_account().await;
        store.request(a, at(1), true).await.unwrap();
        store.start(a, at(1)).await.unwrap();
        store.done(a, at(1), None).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert_eq!(state.requested_at, None);
        assert_eq!(state.last_done_at, Some(at(1)));
        store.close().await;
    }

    #[tokio::test]
    async fn request_keeps_classify_true() {
        let (store, _dir, a) = store_with_account().await;
        store.request(a, at(1), true).await.unwrap();
        store.request(a, at(2), false).await.unwrap();
        let state = store.get(a).await.unwrap();
        assert!(state.classify);
        assert_eq!(state.requested_at, Some(at(2)));
        store.close().await;
    }

    #[tokio::test]
    async fn row_removed_with_its_account() {
        let (store, _dir, a) = store_with_account().await;
        store.request(a, at(1), false).await.unwrap();
        sqlx::query("DELETE FROM accounts WHERE id = ?")
            .bind(a.get())
            .execute(store.write())
            .await
            .unwrap();
        let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM resync")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(count, 0);
        // A write for the missing account does nothing.
        store.request(a, at(2), true).await.unwrap();
        store.start(a, at(2)).await.unwrap();
        assert_eq!(store.get(a).await.unwrap(), ResyncState::default());
        store.close().await;
    }

    fn prune_state(status: PruneStatus, minute: u32, missing: u64) -> PruneState {
        PruneState {
            status,
            at: at(minute),
            kept: 200,
            missing,
            removed: 3,
            waiting: 2,
            accepted: None,
            total: 0,
        }
    }

    fn accept_entry() -> AuditEntry {
        AuditEntry::new(
            at(30),
            &Actor::system(domain::SystemTask::Cli),
            Resource::Account,
            AuditAction::Updated,
        )
        .resource_id("1")
    }

    async fn audit_count(store: &Store) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit")
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn pruned_keeps_total_and_accepted_unless_cleared() {
        let (store, _dir, a) = store_with_account().await;
        // Nothing suspended yet: nothing to accept.
        assert!(!store.accept_prune(a, 40, accept_entry()).await.unwrap());
        store.start(a, at(1)).await.unwrap();
        sqlx::query("UPDATE resync SET pruned_total = 5")
            .execute(store.write())
            .await
            .unwrap();
        let suspended = prune_state(PruneStatus::Suspended, 2, 40);
        store.pruned(a, &suspended, false).await.unwrap();
        assert_eq!(
            store.get(a).await.unwrap().prune,
            Some(PruneState {
                total: 5,
                ..suspended.clone()
            })
        );
        // The wrong number is refused, and writes no audit entry.
        assert!(!store.accept_prune(a, 39, accept_entry()).await.unwrap());
        assert_eq!(audit_count(&store).await, 0);
        assert!(store.accept_prune(a, 40, accept_entry()).await.unwrap());
        assert_eq!(audit_count(&store).await, 1);
        assert_eq!(
            store.get(a).await.unwrap().prune.unwrap().accepted,
            Some(40)
        );

        // `start` and `done` keep every prune column.
        let before = store.get(a).await.unwrap().prune;
        store.start(a, at(3)).await.unwrap();
        store.done(a, at(1), None).await.unwrap();
        store.start(a, at(4)).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().prune, before);

        // A run's state keeps the confirmation unless told to clear it;
        // its own `accepted` and `total` are not written.
        let done = PruneState {
            accepted: Some(1),
            total: 99,
            ..prune_state(PruneStatus::Done, 5, 12)
        };
        store.pruned(a, &done, false).await.unwrap();
        assert_eq!(
            store.get(a).await.unwrap().prune,
            Some(PruneState {
                accepted: Some(40),
                total: 5,
                ..done.clone()
            })
        );
        // Accepting needs a suspended state.
        assert!(!store.accept_prune(a, 12, accept_entry()).await.unwrap());
        assert_eq!(audit_count(&store).await, 1);
        store.pruned(a, &done, true).await.unwrap();
        let cleared = store.get(a).await.unwrap().prune.unwrap();
        assert_eq!(cleared.accepted, None);
        assert_eq!(cleared.total, 5);
        store.close().await;
    }

    #[tokio::test]
    async fn pruned_creates_the_row_but_not_for_a_missing_account() {
        let (store, _dir, a) = store_with_account().await;
        let skipped = PruneState {
            kept: 0,
            missing: 0,
            removed: 0,
            waiting: 0,
            ..prune_state(PruneStatus::Skipped, 2, 0)
        };
        store.pruned(a, &skipped, false).await.unwrap();
        assert_eq!(store.get(a).await.unwrap().prune, Some(skipped.clone()));
        let missing = AccountId::new(a.get() + 1);
        store.pruned(missing, &skipped, false).await.unwrap();
        assert_eq!(store.get(missing).await.unwrap(), ResyncState::default());
        store.close().await;
    }

    #[tokio::test]
    async fn accept_prune_rolls_back_when_the_audit_fails() {
        let (store, _dir, a) = store_with_account().await;
        store
            .pruned(a, &prune_state(PruneStatus::Suspended, 2, 40), false)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        assert!(store.accept_prune(a, 40, accept_entry()).await.is_err());
        assert_eq!(store.get(a).await.unwrap().prune.unwrap().accepted, None);
        store.close().await;
    }

    #[tokio::test]
    async fn get_rejects_an_unknown_prune_status() {
        let (store, _dir, a) = store_with_account().await;
        store.start(a, at(1)).await.unwrap();
        // The CHECK refuses it; a row written around it still errors.
        sqlx::query("PRAGMA ignore_check_constraints = ON")
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE resync SET prune_status = 'paused', prune_at = ?")
            .bind(to_db(at(2)))
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.get(a).await.is_err());
        store.close().await;
    }
}
