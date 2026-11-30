//! `TrustedSenderRepository` and `KnownSenders` over SQLite.

use chrono::{DateTime, Utc};
use domain::{AccountId, EmailAddress, KNOWN_MIN_MAILS, ProviderMailId, TrustedPattern};
use ports::{
    KnownSenders, RepositoryError, StoredPattern, TrustedSenderRepository, TrustedSenderWriteError,
};
use sqlx::Row;

use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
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
    ) -> Result<(), TrustedSenderWriteError> {
        let done = sqlx::query("INSERT INTO trusted_senders (pattern, created_at) VALUES (?, ?)")
            .bind(pattern.as_str())
            .bind(to_db(at))
            .execute(self.write())
            .await;
        match done {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
                Err(TrustedSenderWriteError::Exists)
            }
            Err(err) => Err(TrustedSenderWriteError::Repository(fail(err))),
        }
    }

    async fn delete(&self, pattern: &str) -> Result<bool, RepositoryError> {
        let done = sqlx::query("DELETE FROM trusted_senders WHERE pattern = ?")
            .bind(pattern)
            .execute(self.write())
            .await
            .map_err(fail)?;
        Ok(done.rows_affected() > 0)
    }
}

/// `?1` the lowercased address, `?2`/`?3` the excluded account and
/// provider id (NULL for none: `IS` then never matches a row; not applied
/// to the sent clause, the judged mail is never a sent mail), `?4` the
/// number of legitimate mails that makes a sender known.
const IS_KNOWN: &str = "SELECT EXISTS (
    SELECT 1 FROM mails m, json_each(m.recipients) r
    WHERE m.location = 'sent' AND lower(r.value) = ?1)
  OR EXISTS (
    SELECT 1 FROM mails WHERE sender = ?1 COLLATE NOCASE AND review = 'rescued'
      AND NOT (account_id IS ?2 AND provider_id IS ?3))
  OR (SELECT count(*) FROM mails WHERE sender = ?1 COLLATE NOCASE
      AND dmarc_passed = 1 AND category IS NOT NULL
      AND category NOT IN ('spam', 'unknown') AND is_phishing = 0
      AND location <> 'junk'
      AND NOT (account_id IS ?2 AND provider_id IS ?3)) >= ?4";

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
    use domain::{AccountId, EmailAddress, ProviderMailId, TrustedPattern};
    use ports::{KnownSenders, TrustedSenderRepository, TrustedSenderWriteError};

    use crate::schema_tests::{account, mail};
    use crate::store::{Store, test_store};

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 30, 9, 0, 0).unwrap()
    }

    fn pattern(raw: &str) -> TrustedPattern {
        TrustedPattern::parse(raw).unwrap()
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
        store
            .insert(&pattern("b.example.com"), t0() + Duration::seconds(1))
            .await
            .unwrap();
        store.insert(&pattern("z.example.com"), t0()).await.unwrap();
        store.insert(&pattern("a.example.com"), t0()).await.unwrap();
        let listed = store.list().await.unwrap();
        let order: Vec<&str> = listed.iter().map(|s| s.pattern.as_str()).collect();
        assert_eq!(order, ["a.example.com", "z.example.com", "b.example.com"]);
        assert_eq!(listed[0].created_at, t0());
    }

    #[tokio::test]
    async fn insert_twice_is_exists() {
        let (store, _dir) = test_store().await;
        store.insert(&pattern("x.test"), t0()).await.unwrap();
        let again = store.insert(&pattern("x.test"), t0()).await;
        assert!(matches!(again, Err(TrustedSenderWriteError::Exists)));
        assert_eq!(store.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn delete_reports_whether_a_row_went() {
        let (store, _dir) = test_store().await;
        store.insert(&pattern("x.test"), t0()).await.unwrap();
        assert!(store.delete("x.test").await.unwrap());
        assert!(!store.delete("x.test").await.unwrap());
        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn list_skips_a_row_that_no_longer_parses() {
        let (store, _dir) = test_store().await;
        store.insert(&pattern("x.test"), t0()).await.unwrap();
        sqlx::query("INSERT INTO trusted_senders (pattern, created_at) VALUES ('gmail.com', ?)")
            .bind(crate::time::to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        let listed = store.list().await.unwrap();
        let names: Vec<&str> = listed.iter().map(|s| s.pattern.as_str()).collect();
        assert_eq!(names, ["x.test"]);
        assert!(store.delete("gmail.com").await.unwrap());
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
                ("recipients", r#"'["Papa@Example.com"]'"#),
            ],
        )
        .await
        .unwrap();
        assert!(known(&store, "papa@example.com").await);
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
}
