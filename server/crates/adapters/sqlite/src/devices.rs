//! `DeviceRepository` over SQLite: paired devices and pairing codes.

use chrono::{DateTime, Utc};
use domain::{AuditEntry, Device, DeviceId, DeviceName};
use ports::{DeviceRepository, NewDevice, NewPairingCode, RepositoryError};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::audit::insert_entry;
use crate::store::Store;
use crate::time::{from_db, to_db};

const DEVICE_COLUMNS: &str = "id, name, created_at, last_seen_at, revoked_at";

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError(format!("stored {what} is invalid").into())
}

fn time(value: &str, what: &str) -> Result<DateTime<Utc>, RepositoryError> {
    from_db(value).ok_or_else(|| corrupt(what))
}

fn optional_time(
    value: Option<String>,
    what: &str,
) -> Result<Option<DateTime<Utc>>, RepositoryError> {
    value.map(|v| time(&v, what)).transpose()
}

fn device(row: &SqliteRow) -> Result<Device, RepositoryError> {
    let name: String = row.try_get("name").map_err(fail)?;
    Ok(Device {
        id: DeviceId::new(row.try_get("id").map_err(fail)?),
        name: DeviceName::new(&name).map_err(|_| corrupt("device name"))?,
        created_at: time(
            &row.try_get::<String, _>("created_at").map_err(fail)?,
            "created_at",
        )?,
        last_seen_at: optional_time(row.try_get("last_seen_at").map_err(fail)?, "last_seen_at")?,
        revoked_at: optional_time(row.try_get("revoked_at").map_err(fail)?, "revoked_at")?,
    })
}

#[async_trait::async_trait]
impl DeviceRepository for Store {
    async fn insert_pairing_code(
        &self,
        code: NewPairingCode,
        audit: &AuditEntry,
    ) -> Result<(), RepositoryError> {
        let now = to_db(code.created_at);
        let mut tx = self.write().begin().await.map_err(fail)?;
        sqlx::query("DELETE FROM pairing_codes WHERE used_at IS NOT NULL OR expires_at <= ?")
            .bind(&now)
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        sqlx::query(
            "INSERT INTO pairing_codes (code_hash, created_at, expires_at, created_by) \
             VALUES (?, ?, ?, ?)",
        )
        .bind(&code.code_hash)
        .bind(&now)
        .bind(to_db(code.expires_at))
        .bind(code.created_by.map(DeviceId::get))
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        insert_entry(&mut tx, audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)
    }

    async fn redeem_pairing_code(
        &self,
        code_hash: &str,
        now: DateTime<Utc>,
        new: NewDevice,
        audit: AuditEntry,
    ) -> Result<Option<Device>, RepositoryError> {
        let now = to_db(now);
        let mut tx = self.write().begin().await.map_err(fail)?;
        let used = sqlx::query(
            "UPDATE pairing_codes SET used_at = ? \
             WHERE code_hash = ? AND used_at IS NULL AND expires_at > ? \
             AND NOT EXISTS (SELECT 1 FROM devices \
             WHERE id = pairing_codes.created_by AND revoked_at IS NOT NULL)",
        )
        .bind(&now)
        .bind(code_hash)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        if used.rows_affected() != 1 {
            return Ok(None);
        }
        let row = sqlx::query(&format!(
            "INSERT INTO devices (name, token_hash, created_at) VALUES (?, ?, ?) \
             RETURNING {DEVICE_COLUMNS}"
        ))
        .bind(new.name.as_str())
        .bind(&new.token_hash)
        .bind(to_db(new.created_at))
        .fetch_one(&mut *tx)
        .await
        .map_err(fail)?;
        let created = device(&row)?;
        let id = created.id.get().to_string();
        let mut audit = audit.resource_id(id.clone());
        audit.actor.id = Some(id);
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(Some(created))
    }

    async fn find_active_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<Device>, RepositoryError> {
        let row = sqlx::query(&format!(
            "SELECT {DEVICE_COLUMNS} FROM devices WHERE token_hash = ? AND revoked_at IS NULL"
        ))
        .bind(token_hash)
        .fetch_optional(self.read())
        .await
        .map_err(fail)?;
        row.as_ref().map(device).transpose()
    }

    async fn touch_last_seen(
        &self,
        id: DeviceId,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        sqlx::query("UPDATE devices SET last_seen_at = ? WHERE id = ?")
            .bind(to_db(at))
            .bind(id.get())
            .execute(self.write())
            .await
            .map_err(fail)?;
        Ok(())
    }

    async fn list_active(&self) -> Result<Vec<Device>, RepositoryError> {
        let rows = sqlx::query(&format!(
            "SELECT {DEVICE_COLUMNS} FROM devices WHERE revoked_at IS NULL \
             ORDER BY created_at, id"
        ))
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        rows.iter().map(device).collect()
    }

    async fn revoke(
        &self,
        id: DeviceId,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let name: Option<String> = sqlx::query_scalar(
            "UPDATE devices SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL \
             RETURNING name",
        )
        .bind(to_db(at))
        .bind(id.get())
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(name) = name else {
            return Ok(false);
        };
        // A code it made would let it pair again.
        sqlx::query("DELETE FROM pairing_codes WHERE created_by = ? AND used_at IS NULL")
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        let audit = audit.resource_id(id.get().to_string()).resource_label(name);
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, SecondsFormat, TimeZone};
    use domain::{Actor, AuditAction, Details, Resource, SystemTask};

    use super::*;
    use crate::store::test_store;

    fn caller() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    /// The entry `CreatePairingCode` builds for `code`.
    fn code_entry(code: &NewPairingCode) -> AuditEntry {
        AuditEntry::new(
            code.created_at,
            &Actor::system(SystemTask::Cli),
            Resource::PairingCode,
            AuditAction::Created,
        )
        .details(
            Details::new().with(
                "expires_at",
                code.expires_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
                    .as_str(),
            ),
        )
    }

    /// The entry `PairDevice` builds for `new`: no id yet.
    fn pair_entry(new: &NewDevice) -> AuditEntry {
        let actor = Actor {
            kind: domain::ActorKind::Device,
            id: None,
            label: Some(new.name.as_str().to_owned()),
            detail: None,
        };
        AuditEntry::new(
            new.created_at,
            &actor,
            Resource::Device,
            AuditAction::Paired,
        )
        .resource_label(new.name.as_str())
    }

    fn revoke_entry(actor: &Actor, at: DateTime<Utc>) -> AuditEntry {
        AuditEntry::new(at, actor, Resource::Device, AuditAction::Revoked)
    }

    async fn insert_code(store: &Store, code: NewPairingCode) -> Result<(), RepositoryError> {
        let entry = code_entry(&code);
        store.insert_pairing_code(code, &entry).await
    }

    async fn redeem(
        store: &Store,
        code_hash: &str,
        now: DateTime<Utc>,
        new: NewDevice,
    ) -> Result<Option<Device>, RepositoryError> {
        let entry = pair_entry(&new);
        store.redeem_pairing_code(code_hash, now, new, entry).await
    }

    async fn revoke(
        store: &Store,
        id: DeviceId,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        store.revoke(id, at, revoke_entry(&caller(), at)).await
    }

    /// `(actor, actor_id, actor_label, resource, resource_id,
    /// resource_label, action, details)` of every audit row, oldest first.
    type Row = (
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
    );

    async fn audit_rows(store: &Store) -> Vec<Row> {
        sqlx::query_as(
            "SELECT actor, actor_id, actor_label, resource, resource_id, resource_label, \
             action, details FROM audit ORDER BY id",
        )
        .fetch_all(store.write())
        .await
        .unwrap()
    }

    /// Every column of every audit row, as one text.
    async fn audit_text(store: &Store) -> String {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws('|', id, at, actor, actor_id, actor_label, resource, \
             resource_id, resource_label, account_id, action, changes, details) FROM audit",
        )
        .fetch_all(store.write())
        .await
        .unwrap();
        rows.join("\n")
    }

    async fn fail_audit(store: &Store) {
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
    }

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 26, 9, 0, 0).unwrap()
    }

    fn hash(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn code(c: char, created: DateTime<Utc>, by: Option<DeviceId>) -> NewPairingCode {
        NewPairingCode {
            code_hash: hash(c),
            created_at: created,
            expires_at: created + Duration::minutes(10),
            created_by: by,
        }
    }

    fn new_device(name: &str, token: char, created: DateTime<Utc>) -> NewDevice {
        NewDevice {
            name: DeviceName::new(name).unwrap(),
            token_hash: hash(token),
            created_at: created,
        }
    }

    async fn pair(store: &Store, name: &str, token: char, at: DateTime<Utc>) -> Device {
        let c = code(token.to_ascii_uppercase(), at, None);
        insert_code(store, c.clone()).await.unwrap();
        redeem(store, &c.code_hash, at, new_device(name, token, at))
            .await
            .unwrap()
            .unwrap()
    }

    async fn count(store: &Store, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn migration_creates_tables() {
        let (store, _dir) = test_store().await;
        for table in ["devices", "pairing_codes"] {
            assert_eq!(count(&store, table).await, 0, "{table}");
        }
    }

    #[tokio::test]
    async fn token_hash_unique() {
        let (store, _dir) = test_store().await;
        pair(&store, "Phone", 'a', t0()).await;
        let c = code('B', t0(), None);
        insert_code(&store, c.clone()).await.unwrap();
        let second = redeem(&store, &c.code_hash, t0(), new_device("Tablet", 'a', t0())).await;
        assert!(second.is_err());
        // The failed redemption rolled back: the code is still usable.
        let retry = redeem(&store, &c.code_hash, t0(), new_device("Tablet", 'c', t0()))
            .await
            .unwrap();
        assert!(retry.is_some());
    }

    #[tokio::test]
    async fn redeem_once() {
        let (store, _dir) = test_store().await;
        insert_code(&store, code('A', t0(), None)).await.unwrap();
        let first = redeem(&store, &hash('A'), t0(), new_device("Phone", 'a', t0()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.name.as_str(), "Phone");
        assert_eq!(first.created_at, t0());
        assert_eq!(first.last_seen_at, None);
        assert_eq!(first.revoked_at, None);
        let again = redeem(&store, &hash('A'), t0(), new_device("Phone", 'b', t0()))
            .await
            .unwrap();
        assert_eq!(again, None);
        assert_eq!(count(&store, "devices").await, 1);
    }

    #[tokio::test]
    async fn redeem_expired_or_unknown() {
        let (store, _dir) = test_store().await;
        insert_code(&store, code('A', t0(), None)).await.unwrap();
        let at_expiry = t0() + Duration::minutes(10);
        let expired = redeem(
            &store,
            &hash('A'),
            at_expiry,
            new_device("Phone", 'a', at_expiry),
        )
        .await
        .unwrap();
        assert_eq!(expired, None);
        let unknown = redeem(&store, &hash('Z'), t0(), new_device("Phone", 'a', t0()))
            .await
            .unwrap();
        assert_eq!(unknown, None);
        assert_eq!(count(&store, "devices").await, 0);
        // One millisecond earlier still works.
        let before = at_expiry - Duration::milliseconds(1);
        let ok = redeem(&store, &hash('A'), before, new_device("Phone", 'a', before))
            .await
            .unwrap();
        assert!(ok.is_some());
    }

    #[tokio::test]
    async fn concurrent_redeem_yields_one_device() {
        let (store, _dir) = test_store().await;
        insert_code(&store, code('A', t0(), None)).await.unwrap();
        let code_hash = hash('A');
        let (a, b) = tokio::join!(
            redeem(&store, &code_hash, t0(), new_device("One", 'a', t0())),
            redeem(&store, &code_hash, t0(), new_device("Two", 'b', t0())),
        );
        let results = [a.unwrap(), b.unwrap()];
        assert_eq!(results.iter().filter(|r| r.is_some()).count(), 1);
        assert_eq!(store.list_active().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn insert_purges_used_and_expired() {
        let (store, _dir) = test_store().await;
        let later = t0() + Duration::minutes(10);
        let mid = t0() + Duration::minutes(9);
        // Expired at `later`, unused.
        insert_code(&store, code('E', t0(), None)).await.unwrap();
        // Valid at `later`, unused.
        insert_code(&store, code('V', mid, None)).await.unwrap();
        // Used.
        pair(&store, "Phone", 'a', mid).await;
        assert_eq!(count(&store, "pairing_codes").await, 3);
        insert_code(&store, code('N', later, None)).await.unwrap();
        let left: Vec<String> =
            sqlx::query_scalar("SELECT code_hash FROM pairing_codes ORDER BY code_hash")
                .fetch_all(store.read())
                .await
                .unwrap();
        assert_eq!(left, vec![hash('N'), hash('V')]);
    }

    #[tokio::test]
    async fn find_skips_revoked() {
        let (store, _dir) = test_store().await;
        let d = pair(&store, "Phone", 'a', t0()).await;
        let found = store.find_active_by_token_hash(&hash('a')).await.unwrap();
        assert_eq!(found, Some(d.clone()));
        assert_eq!(
            store.find_active_by_token_hash(&hash('z')).await.unwrap(),
            None
        );
        assert!(revoke(&store, d.id, t0()).await.unwrap());
        assert_eq!(
            store.find_active_by_token_hash(&hash('a')).await.unwrap(),
            None
        );
        assert!(!revoke(&store, d.id, t0()).await.unwrap());
        assert!(!revoke(&store, DeviceId::new(9999), t0()).await.unwrap());
        assert!(store.list_active().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn touch_and_list_order() {
        let (store, _dir) = test_store().await;
        let t1 = t0();
        let t2 = t0() + Duration::minutes(5);
        // Created out of order: ids ascend, created_at does not.
        let late = pair(&store, "Late", 'b', t2).await;
        let early = pair(&store, "Early", 'a', t1).await;
        let seen = t2 + Duration::minutes(1);
        store.touch_last_seen(early.id, seen).await.unwrap();
        let list = store.list_active().await.unwrap();
        let names: Vec<&str> = list.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Early", "Late"]);
        assert_eq!(list[0].last_seen_at, Some(seen));
        assert_eq!(list[1].last_seen_at, None);
        assert_eq!(list[1].id, late.id);
    }

    #[tokio::test]
    async fn list_breaks_ties_by_id() {
        let (store, _dir) = test_store().await;
        let first = pair(&store, "First", 'a', t0()).await;
        let second = pair(&store, "Second", 'b', t0()).await;
        let ids: Vec<DeviceId> = store
            .list_active()
            .await
            .unwrap()
            .iter()
            .map(|d| d.id)
            .collect();
        assert_eq!(ids, [first.id, second.id]);
    }

    #[tokio::test]
    async fn created_by_kept() {
        let (store, _dir) = test_store().await;
        let d = pair(&store, "Phone", 'a', t0()).await;
        insert_code(&store, code('B', t0(), Some(d.id)))
            .await
            .unwrap();
        let by: Option<i64> =
            sqlx::query_scalar("SELECT created_by FROM pairing_codes WHERE code_hash = ?")
                .bind(hash('B'))
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(by, Some(d.id.get()));
    }

    #[tokio::test]
    async fn revoke_voids_the_codes_the_device_made() {
        let (store, _dir) = test_store().await;
        let maker = pair(&store, "Phone", 'a', t0()).await.id;
        let other = pair(&store, "Tablet", 'b', t0()).await.id;
        for (c, by) in [('C', Some(maker)), ('D', Some(other)), ('E', None)] {
            insert_code(&store, code(c, t0(), by)).await.unwrap();
        }
        // Nothing was revoked: every code stays.
        assert!(!revoke(&store, DeviceId::new(9999), t0()).await.unwrap());
        assert!(revoke(&store, maker, t0()).await.unwrap());
        let left: Vec<String> = sqlx::query_scalar(
            "SELECT code_hash FROM pairing_codes WHERE used_at IS NULL ORDER BY code_hash",
        )
        .fetch_all(store.read())
        .await
        .unwrap();
        assert_eq!(left, [hash('D'), hash('E')]);
        let refused = redeem(&store, &hash('C'), t0(), new_device("Watch", 'c', t0())).await;
        assert_eq!(refused.unwrap(), None);
        for (c, token) in [('D', 'd'), ('E', 'e')] {
            let new = new_device("Watch", token, t0());
            assert!(redeem(&store, &hash(c), t0(), new).await.unwrap().is_some());
        }
    }

    /// As when the request that makes it was let in just before the revocation.
    #[tokio::test]
    async fn a_code_stored_after_the_revocation_of_its_maker_is_refused() {
        let (store, _dir) = test_store().await;
        let maker = pair(&store, "Phone", 'a', t0()).await.id;
        assert!(revoke(&store, maker, t0()).await.unwrap());
        insert_code(&store, code('C', t0(), Some(maker)))
            .await
            .unwrap();
        let refused = redeem(&store, &hash('C'), t0(), new_device("Watch", 'c', t0())).await;
        assert_eq!(refused.unwrap(), None);
    }

    #[tokio::test]
    async fn invalid_stored_rows_are_errors() {
        let (store, _dir) = test_store().await;
        sqlx::query("INSERT INTO devices (name, token_hash, created_at) VALUES ('  ', 'x', '2026-11-26T09:00:00.000Z')")
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.find_active_by_token_hash("x").await.is_err());
        sqlx::query("UPDATE devices SET name = 'Phone', created_at = 'yesterday'")
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.list_active().await.is_err());
    }

    #[tokio::test]
    async fn pairing_code_entry_holds_no_secret() {
        let (store, _dir) = test_store().await;
        let c = code('Q', t0(), None);
        insert_code(&store, c.clone()).await.unwrap();
        let text = audit_text(&store).await;
        assert!(!text.is_empty());
        assert!(!text.contains(&c.code_hash), "{text}");
        let rows = audit_rows(&store).await;
        assert_eq!(
            rows,
            [(
                "system".into(),
                Some("cli".into()),
                None,
                "pairing_code".into(),
                None,
                None,
                "created".into(),
                Some(r#"{"expires_at":"2026-11-26T09:10:00.000Z"}"#.into()),
            )]
        );
    }

    #[tokio::test]
    async fn pair_entry_holds_no_secret() {
        let (store, _dir) = test_store().await;
        let c = code('Q', t0(), None);
        insert_code(&store, c.clone()).await.unwrap();
        let new = new_device("Phone", 'k', t0());
        redeem(&store, &c.code_hash, t0(), new.clone())
            .await
            .unwrap()
            .unwrap();
        let text = audit_text(&store).await;
        assert_eq!(audit_rows(&store).await.len(), 2);
        assert!(!text.contains(&c.code_hash), "{text}");
        assert!(!text.contains(&new.token_hash), "{text}");
    }

    #[tokio::test]
    async fn pair_entry_names_the_new_device() {
        let (store, _dir) = test_store().await;
        pair(&store, "First", 'a', t0()).await;
        let d = pair(&store, "Phone", 'b', t0()).await;
        let rows = audit_rows(&store).await;
        let id = d.id.get().to_string();
        assert_eq!(
            rows.last().unwrap(),
            &(
                "device".into(),
                Some(id.clone()),
                Some("Phone".into()),
                "device".into(),
                Some(id),
                Some("Phone".into()),
                "paired".into(),
                None,
            )
        );
    }

    #[tokio::test]
    async fn invalid_code_writes_nothing() {
        let (store, _dir) = test_store().await;
        let unknown = redeem(&store, &hash('Z'), t0(), new_device("Phone", 'a', t0()))
            .await
            .unwrap();
        assert_eq!(unknown, None);
        assert!(audit_rows(&store).await.is_empty());
    }

    #[tokio::test]
    async fn revoke_records_the_name() {
        let (store, _dir) = test_store().await;
        let d = pair(&store, "Tablet", 'a', t0()).await;
        let before = audit_rows(&store).await.len();
        assert!(revoke(&store, d.id, t0()).await.unwrap());
        let rows = audit_rows(&store).await;
        assert_eq!(rows.len(), before + 1);
        assert_eq!(
            rows.last().unwrap(),
            &(
                "device".into(),
                Some("7".into()),
                Some("Test phone".into()),
                "device".into(),
                Some(d.id.get().to_string()),
                Some("Tablet".into()),
                "revoked".into(),
                None,
            )
        );
    }

    #[tokio::test]
    async fn revoking_twice_writes_one_entry() {
        let (store, _dir) = test_store().await;
        let d = pair(&store, "Tablet", 'a', t0()).await;
        let before = audit_rows(&store).await.len();
        assert!(revoke(&store, d.id, t0()).await.unwrap());
        assert!(!revoke(&store, d.id, t0()).await.unwrap());
        assert!(!revoke(&store, DeviceId::new(9999), t0()).await.unwrap());
        assert_eq!(audit_rows(&store).await.len(), before + 1);
    }

    #[tokio::test]
    async fn self_revoke_is_recorded() {
        let (store, _dir) = test_store().await;
        let d = pair(&store, "Phone", 'a', t0()).await;
        let me = Actor::device(d.id, &d.name);
        assert!(
            store
                .revoke(d.id, t0(), revoke_entry(&me, t0()))
                .await
                .unwrap()
        );
        let (_, actor_id, actor_label, _, resource_id, resource_label, _, _) =
            audit_rows(&store).await.pop().unwrap();
        assert_eq!(actor_id, resource_id);
        assert_eq!(actor_label, resource_label);
        assert_eq!(actor_id, Some(d.id.get().to_string()));
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_code() {
        let (store, _dir) = test_store().await;
        fail_audit(&store).await;
        assert!(insert_code(&store, code('A', t0(), None)).await.is_err());
        assert_eq!(count(&store, "pairing_codes").await, 0);
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_redeem() {
        let (store, _dir) = test_store().await;
        insert_code(&store, code('A', t0(), None)).await.unwrap();
        fail_audit(&store).await;
        let failed = redeem(&store, &hash('A'), t0(), new_device("Phone", 'a', t0())).await;
        assert!(failed.is_err());
        assert_eq!(count(&store, "devices").await, 0);
        let used: Option<String> =
            sqlx::query_scalar("SELECT used_at FROM pairing_codes WHERE code_hash = ?")
                .bind(hash('A'))
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(used, None);
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_revoke() {
        let (store, _dir) = test_store().await;
        let d = pair(&store, "Phone", 'a', t0()).await;
        insert_code(&store, code('C', t0(), Some(d.id)))
            .await
            .unwrap();
        fail_audit(&store).await;
        assert!(revoke(&store, d.id, t0()).await.is_err());
        assert_eq!(store.list_active().await.unwrap(), [d]);
        let kept: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pairing_codes WHERE code_hash = ?")
                .bind(hash('C'))
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(kept, 1);
    }
}
