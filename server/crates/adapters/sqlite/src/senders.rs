//! `TrustedSenderRepository` and `KnownSenders` over SQLite.

use chrono::{DateTime, Utc};
use domain::{
    AccountId, AuditEntry, EmailAddress, KNOWN_MIN_MAILS, ProviderMailId, TrustedPattern,
};
use ports::{
    KnownSenders, RepositoryError, StoredPattern, TrustedSenderRepository, TrustedSenderWriteError,
};
use sqlx::Row;

use crate::audit::insert_entry;
use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn write_fail(err: impl std::error::Error + Send + Sync + 'static) -> TrustedSenderWriteError {
    TrustedSenderWriteError::Repository(fail(err))
}

/// `None` for a row whose pattern no longer parses: it is logged and
/// skipped so that one bad row does not hide the others.
fn stored(row: &sqlx::sqlite::SqliteRow) -> Result<Option<StoredPattern>, RepositoryError> {
    let raw: String = row.try_get("pattern").map_err(fail)?;
    let created: String = row.try_get("created_at").map_err(fail)?;
    let pattern = match TrustedPattern::parse(&raw) {
        Ok(pattern) => pattern,
        Err(err) => {
            tracing::warn!(pattern = %raw, error = %err, "skipping a stored trusted sender that no longer parses");
            return Ok(None);
        }
    };
    let created_at = from_db(&created).ok_or_else(|| {
        RepositoryError(format!("stored trusted sender {raw:?} has an invalid date").into())
    })?;
    Ok(Some(StoredPattern {
        pattern,
        created_at,
    }))
}

#[async_trait::async_trait]
impl TrustedSenderRepository for Store {
    async fn list(&self) -> Result<Vec<StoredPattern>, RepositoryError> {
        let rows = sqlx::query(
            "SELECT pattern, created_at FROM trusted_senders ORDER BY created_at, pattern",
        )
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        let mut patterns = Vec::with_capacity(rows.len());
        for row in &rows {
            patterns.extend(stored(row)?);
        }
        Ok(patterns)
    }

    async fn insert(
        &self,
        pattern: &TrustedPattern,
        at: DateTime<Utc>,
        audit: &AuditEntry,
    ) -> Result<(), TrustedSenderWriteError> {
        let mut tx = self.write().begin().await.map_err(write_fail)?;
        let done = sqlx::query("INSERT INTO trusted_senders (pattern, created_at) VALUES (?, ?)")
            .bind(pattern.as_str())
            .bind(to_db(at))
            .execute(&mut *tx)
            .await;
        match done {
            Ok(_) => {}
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
                return Err(TrustedSenderWriteError::Exists);
            }
            Err(err) => return Err(write_fail(err)),
        }
        insert_entry(&mut tx, audit).await.map_err(write_fail)?;
        tx.commit().await.map_err(write_fail)?;
        Ok(())
    }

    async fn delete(&self, pattern: &str, audit: &AuditEntry) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let done = sqlx::query("DELETE FROM trusted_senders WHERE pattern = ?")
            .bind(pattern)
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        if done.rows_affected() == 0 {
            return Ok(false);
        }
        insert_entry(&mut tx, audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }
}

/// `?1` the lowercased address, `?2`/`?3` the excluded account and
/// provider id (NULL for none: `IS` then never matches a row; not applied
/// to the sent clause, the judged mail is never a sent mail), `?4` the
/// number of legitimate mails that makes a sender known.
///
/// The sent clause reads the source, not the location: a mail the user
/// sent stays one after it is moved to a folder or the trash, and a
/// received mail moved into the Sent folder never makes its recipients
/// known (#30).
///
/// The mails of an account being removed (`removing_at` set) never count:
/// the account is gone for every reader while its mails are deleted.
const IS_KNOWN: &str = "SELECT EXISTS (
    SELECT 1 FROM mails m, json_each(m.recipients) r
    WHERE m.source = 'sent' AND lower(r.value) = ?1
      AND m.account_id NOT IN (SELECT id FROM accounts WHERE removing_at IS NOT NULL))
  OR EXISTS (
    SELECT 1 FROM mails WHERE sender = ?1 COLLATE NOCASE AND review = 'rescued'
      AND NOT (account_id IS ?2 AND provider_id IS ?3)
      AND account_id NOT IN (SELECT id FROM accounts WHERE removing_at IS NOT NULL))
  OR EXISTS (
    SELECT 1 FROM mails WHERE sender = ?1 COLLATE NOCASE AND corrected_from = 'spam'
      AND category IS NOT 'spam' AND is_phishing = 0 AND review IS NOT 'confirmed'
      AND NOT (account_id IS ?2 AND provider_id IS ?3)
      AND account_id NOT IN (SELECT id FROM accounts WHERE removing_at IS NOT NULL))
  OR (SELECT count(*) FROM mails WHERE sender = ?1 COLLATE NOCASE
      AND dmarc_passed = 1 AND category IS NOT NULL
      AND category NOT IN ('spam', 'unknown') AND is_phishing = 0
      AND location <> 'junk'
      AND NOT (account_id IS ?2 AND provider_id IS ?3)
      AND account_id NOT IN (SELECT id FROM accounts WHERE removing_at IS NOT NULL)) >= ?4";

#[async_trait::async_trait]
impl KnownSenders for Store {
    async fn is_known(
        &self,
        sender: &EmailAddress,
        exclude: Option<(AccountId, &ProviderMailId)>,
    ) -> Result<bool, RepositoryError> {
        sqlx::query_scalar(IS_KNOWN)
            .bind(sender.as_str())
            .bind(exclude.map(|(account, _)| account.get()))
            .bind(exclude.map(|(_, id)| id.as_str()))
            .bind(i64::from(KNOWN_MIN_MAILS))
            .fetch_one(self.read())
            .await
            .map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration, TimeZone, Utc};
    use domain::{
        AccountId, Actor, AuditAction, AuditEntry, DeviceId, DeviceName, EmailAddress,
        ProviderMailId, Resource, TrustedPattern,
    };
    use ports::{KnownSenders, TrustedSenderRepository, TrustedSenderWriteError};

    use crate::schema_tests::{account, mail};
    use crate::store::{Store, test_store};

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 30, 9, 0, 0).unwrap()
    }

    fn pattern(raw: &str) -> TrustedPattern {
        TrustedPattern::parse(raw).unwrap()
    }

    fn entry(action: AuditAction, stored: &str) -> AuditEntry {
        let actor = Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap());
        AuditEntry::new(t0(), &actor, Resource::TrustedSender, action)
            .resource_id(stored)
            .resource_label(stored)
    }

    /// Inserts `raw` with the entry the use case builds for it.
    async fn add(
        store: &Store,
        raw: &str,
        at: DateTime<Utc>,
    ) -> Result<(), TrustedSenderWriteError> {
        store
            .insert(&pattern(raw), at, &entry(AuditAction::Added, raw))
            .await
    }

    async fn del(store: &Store, raw: &str) -> bool {
        store
            .delete(raw, &entry(AuditAction::Removed, raw))
            .await
            .unwrap()
    }

    /// `(action, resource, resource_id, resource_label, actor_id, changes,
    /// details)` of every audit row, oldest first.
    type Row = (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    async fn audit_rows(store: &Store) -> Vec<Row> {
        sqlx::query_as(
            "SELECT action, resource, resource_id, resource_label, actor_id, changes, details \
             FROM audit ORDER BY id",
        )
        .fetch_all(store.write())
        .await
        .unwrap()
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

    fn who(raw: &str) -> EmailAddress {
        EmailAddress::parse(raw).unwrap()
    }

    async fn known(store: &Store, raw: &str) -> bool {
        store.is_known(&who(raw), None).await.unwrap()
    }

    /// A mail from `papa@example.com` that counts as legitimate, with
    /// overrides.
    async fn legit(store: &Store, account_id: i64, extra: &[(&str, &str)]) {
        let mut cols = vec![
            ("sender", "'Papa@Example.com'"),
            ("category", "'work'"),
            ("dmarc_passed", "1"),
        ];
        cols.extend_from_slice(extra);
        mail(store.write(), account_id, &cols).await.unwrap();
    }

    async fn one_account(store: &Store) -> i64 {
        account(store.write(), "gmail", "me@example.org")
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn insert_then_list_in_creation_order() {
        let (store, _dir) = test_store().await;
        add(&store, "b.example.com", t0() + Duration::seconds(1))
            .await
            .unwrap();
        add(&store, "z.example.com", t0()).await.unwrap();
        add(&store, "a.example.com", t0()).await.unwrap();
        let listed = store.list().await.unwrap();
        let order: Vec<&str> = listed.iter().map(|s| s.pattern.as_str()).collect();
        assert_eq!(order, ["a.example.com", "z.example.com", "b.example.com"]);
        assert_eq!(listed[0].created_at, t0());
    }

    #[tokio::test]
    async fn insert_twice_is_exists() {
        let (store, _dir) = test_store().await;
        add(&store, "x.test", t0()).await.unwrap();
        let again = add(&store, "x.test", t0()).await;
        assert!(matches!(again, Err(TrustedSenderWriteError::Exists)));
        assert_eq!(store.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn delete_reports_whether_a_row_went() {
        let (store, _dir) = test_store().await;
        add(&store, "x.test", t0()).await.unwrap();
        assert!(del(&store, "x.test").await);
        assert!(!del(&store, "x.test").await);
        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn list_skips_a_row_that_no_longer_parses() {
        let (store, _dir) = test_store().await;
        add(&store, "x.test", t0()).await.unwrap();
        sqlx::query("INSERT INTO trusted_senders (pattern, created_at) VALUES ('gmail.com', ?)")
            .bind(crate::time::to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        let listed = store.list().await.unwrap();
        let names: Vec<&str> = listed.iter().map(|s| s.pattern.as_str()).collect();
        assert_eq!(names, ["x.test"]);
        assert!(del(&store, "gmail.com").await);
    }

    #[tokio::test]
    async fn insert_writes_added_entry() {
        let (store, _dir) = test_store().await;
        add(&store, "x.test", t0()).await.unwrap();
        let rows = audit_rows(&store).await;
        assert_eq!(
            rows,
            [(
                "added".into(),
                "trusted_sender".into(),
                Some("x.test".into()),
                Some("x.test".into()),
                Some("7".into()),
                None,
                None
            )]
        );
    }

    #[tokio::test]
    async fn delete_writes_removed_entry() {
        let (store, _dir) = test_store().await;
        add(&store, "x.test", t0()).await.unwrap();
        assert!(del(&store, "x.test").await);
        let rows = audit_rows(&store).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].0, "removed");
        assert_eq!(rows[1].2.as_deref(), Some("x.test"));
        assert_eq!(rows[1].3.as_deref(), Some("x.test"));
    }

    #[tokio::test]
    async fn duplicate_insert_writes_nothing() {
        let (store, _dir) = test_store().await;
        add(&store, "x.test", t0()).await.unwrap();
        assert!(add(&store, "x.test", t0()).await.is_err());
        assert_eq!(audit_rows(&store).await.len(), 1);
    }

    #[tokio::test]
    async fn delete_missing_writes_nothing() {
        let (store, _dir) = test_store().await;
        assert!(!del(&store, "x.test").await);
        assert!(audit_rows(&store).await.is_empty());
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_insert() {
        let (store, _dir) = test_store().await;
        fail_audit(&store).await;
        let err = add(&store, "x.test", t0()).await.unwrap_err();
        assert!(matches!(err, TrustedSenderWriteError::Repository(_)));
        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_entry_rolls_back_the_delete() {
        let (store, _dir) = test_store().await;
        add(&store, "x.test", t0()).await.unwrap();
        fail_audit(&store).await;
        assert!(
            store
                .delete("x.test", &entry(AuditAction::Removed, "x.test"))
                .await
                .is_err()
        );
        assert_eq!(store.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn unknown_sender_is_not_known() {
        let (store, _dir) = test_store().await;
        assert!(!known(&store, "papa@example.com").await);
        let acc = one_account(&store).await;
        mail(
            store.write(),
            acc,
            &[
                ("sender", "'other@example.org'"),
                ("review", "'rescued'"),
                ("review_at", crate::schema_tests::AT),
            ],
        )
        .await
        .unwrap();
        assert!(!known(&store, "papa@example.com").await);
    }

    #[tokio::test]
    async fn wrote_to_them_makes_known() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        mail(
            store.write(),
            acc,
            &[
                ("location", "'sent'"),
                ("source", "'sent'"),
                (
                    "recipients",
                    r#"'["papa@example.com","other@example.org"]'"#,
                ),
            ],
        )
        .await
        .unwrap();
        assert!(known(&store, "papa@example.com").await);
        assert!(known(&store, "other@example.org").await);
        assert!(!known(&store, "apapa@example.com").await);
    }

    #[tokio::test]
    async fn sent_recipients_compare_without_case() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        mail(
            store.write(),
            acc,
            &[
                ("location", "'sent'"),
                ("source", "'sent'"),
                ("recipients", r#"'["Papa@Example.com"]'"#),
            ],
        )
        .await
        .unwrap();
        assert!(known(&store, "papa@example.com").await);
    }

    /// A mail the user sent stays theirs wherever it was moved since:
    /// the source decides, not the location (#30).
    #[tokio::test]
    async fn written_to_reads_the_sent_source() {
        let recipients = r#"'["papa@example.test","other@example.test"]'"#;
        for (location, path) in [
            ("'sent'", "NULL"),
            ("'folder'", "'Invented/Folder'"),
            ("'trash'", "NULL"),
        ] {
            let (store, _dir) = test_store().await;
            let acc = one_account(&store).await;
            mail(
                store.write(),
                acc,
                &[
                    ("location", location),
                    ("folder_path", path),
                    ("source", "'sent'"),
                    ("recipients", recipients),
                ],
            )
            .await
            .unwrap();
            assert!(known(&store, "papa@example.test").await, "{location}");
            assert!(!known(&store, "apapa@example.test").await, "{location}");
        }
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        mail(
            store.write(),
            acc,
            &[
                ("location", "'sent'"),
                ("source", "'inbox'"),
                ("recipients", recipients),
            ],
        )
        .await
        .unwrap();
        assert!(!known(&store, "papa@example.test").await);
        assert!(!known(&store, "other@example.test").await);
    }

    #[tokio::test]
    async fn a_received_mail_listing_them_does_not_count() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        mail(
            store.write(),
            acc,
            &[
                ("location", "'inbox'"),
                ("recipients", r#"'["papa@example.com"]'"#),
            ],
        )
        .await
        .unwrap();
        assert!(!known(&store, "papa@example.com").await);
    }

    #[tokio::test]
    async fn rescued_makes_known() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        mail(
            store.write(),
            acc,
            &[
                ("sender", "'Papa@Example.com'"),
                ("review", "'rescued'"),
                ("review_at", crate::schema_tests::AT),
                ("dmarc_passed", "0"),
            ],
        )
        .await
        .unwrap();
        assert!(known(&store, "papa@example.com").await);
    }

    #[tokio::test]
    async fn one_legit_mail_is_not_enough_two_are() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        legit(&store, acc, &[("location", "'inbox'")]).await;
        assert!(!known(&store, "papa@example.com").await);
        legit(&store, acc, &[("location", "'archive'")]).await;
        assert!(known(&store, "papa@example.com").await);
    }

    #[tokio::test]
    async fn trash_and_archive_count() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        legit(&store, acc, &[("location", "'trash'")]).await;
        legit(&store, acc, &[("location", "'archive'")]).await;
        assert!(known(&store, "papa@example.com").await);
    }

    #[tokio::test]
    async fn these_do_not_count() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        legit(&store, acc, &[]).await;
        legit(&store, acc, &[("category", "'spam'")]).await;
        legit(&store, acc, &[("category", "'unknown'")]).await;
        legit(&store, acc, &[("category", "NULL")]).await;
        legit(&store, acc, &[("is_phishing", "1")]).await;
        legit(&store, acc, &[("location", "'junk'")]).await;
        legit(&store, acc, &[("dmarc_passed", "0")]).await;
        assert!(!known(&store, "papa@example.com").await);
    }

    #[tokio::test]
    async fn other_accounts_count() {
        let (store, _dir) = test_store().await;
        let a = one_account(&store).await;
        let b = account(store.write(), "outlook", "me2@example.org")
            .await
            .unwrap();
        legit(&store, a, &[]).await;
        legit(&store, b, &[]).await;
        assert!(known(&store, "papa@example.com").await);
    }

    #[tokio::test]
    async fn the_judged_mail_is_excluded() {
        let (store, _dir) = test_store().await;
        let a = one_account(&store).await;
        let b = account(store.write(), "outlook", "me2@example.org")
            .await
            .unwrap();
        legit(&store, a, &[("provider_id", "'p1'")]).await;
        legit(&store, a, &[("provider_id", "'p2'")]).await;
        let sender = who("papa@example.com");
        let p1 = ProviderMailId::new("p1").unwrap();
        assert!(
            !store
                .is_known(&sender, Some((AccountId::new(a), &p1)))
                .await
                .unwrap()
        );
        // Same provider id on another account excludes nothing.
        assert!(
            store
                .is_known(&sender, Some((AccountId::new(b), &p1)))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn the_only_rescued_mail_excluded_is_not_known() {
        let (store, _dir) = test_store().await;
        let a = one_account(&store).await;
        let b = account(store.write(), "outlook", "me2@example.org")
            .await
            .unwrap();
        mail(
            store.write(),
            a,
            &[
                ("sender", "'papa@example.com'"),
                ("review", "'rescued'"),
                ("review_at", crate::schema_tests::AT),
                ("provider_id", "'r1'"),
            ],
        )
        .await
        .unwrap();
        let sender = who("papa@example.com");
        let r1 = ProviderMailId::new("r1").unwrap();
        assert!(
            !store
                .is_known(&sender, Some((AccountId::new(a), &r1)))
                .await
                .unwrap()
        );
        assert!(
            store
                .is_known(&sender, Some((AccountId::new(b), &r1)))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn mails_of_an_account_being_removed_do_not_count() {
        let (store, _dir) = test_store().await;
        let acc = one_account(&store).await;
        mail(
            store.write(),
            acc,
            &[
                ("location", "'sent'"),
                ("source", "'sent'"),
                ("recipients", r#"'["sent@example.com"]'"#),
            ],
        )
        .await
        .unwrap();
        mail(
            store.write(),
            acc,
            &[
                ("sender", "'rescued@example.com'"),
                ("review", "'rescued'"),
                ("review_at", crate::schema_tests::AT),
                ("provider_id", "'r1'"),
            ],
        )
        .await
        .unwrap();
        legit(&store, acc, &[("provider_id", "'l1'")]).await;
        legit(&store, acc, &[("provider_id", "'l2'")]).await;
        for sender in [
            "sent@example.com",
            "rescued@example.com",
            "papa@example.com",
        ] {
            assert!(known(&store, sender).await, "{sender} before the removal");
        }
        sqlx::query("UPDATE accounts SET removing_at = ?")
            .bind("2026-11-25T08:30:00.000Z")
            .execute(store.write())
            .await
            .unwrap();
        for sender in [
            "sent@example.com",
            "rescued@example.com",
            "papa@example.com",
        ] {
            assert!(!known(&store, sender).await, "{sender} during the removal");
        }
    }
}
