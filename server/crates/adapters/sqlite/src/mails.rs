//! `MailRepository` over SQLite: the mails the server has processed.
//!
//! Each write goes with its audit entry in one transaction, so the log
//! never misses a change nor records one that was rolled back.

use std::collections::{BTreeMap, HashSet};

use domain::{
    AccountId, AuditEntry, Category, Location, MailId, PlannedAction, ProviderMailId, TagKey,
};
use ports::{
    ActionResult, Inserted, LockState, MailRepository, NewMail, PendingMail, RecordError,
    RepositoryError,
};
use sqlx::SqliteConnection;

use crate::Store;
use crate::audit::insert_entry;
use crate::time::to_db;

/// Ids per `IN (…)` query, far under SQLite's bound-variable limit.
const KNOWN_CHUNK: usize = 500;

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

/// The stored category: a tag key, `unknown` for a refusal.
fn category_code(category: &Category) -> &str {
    match category {
        Category::Tag(key) => key.as_str(),
        Category::Unknown => TagKey::RESERVED,
    }
}

async fn account_is_live(
    conn: &mut SqliteConnection,
    account: AccountId,
) -> Result<bool, sqlx::Error> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT removing_at FROM accounts WHERE id = ?")
            .bind(account.get())
            .fetch_optional(conn)
            .await?;
    Ok(matches!(row, Some((None,))))
}

#[async_trait::async_trait]
impl MailRepository for Store {
    async fn exists(
        &self,
        account: AccountId,
        id: &ProviderMailId,
    ) -> Result<bool, RepositoryError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM mails WHERE account_id = ? AND provider_id = ?)",
        )
        .bind(account.get())
        .bind(id.as_str())
        .fetch_one(self.read())
        .await
        .map_err(fail)
    }

    async fn known(
        &self,
        account: AccountId,
        ids: &[ProviderMailId],
    ) -> Result<HashSet<ProviderMailId>, RepositoryError> {
        let mut known = HashSet::new();
        for chunk in ids.chunks(KNOWN_CHUNK) {
            let marks = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT provider_id FROM mails WHERE account_id = ? AND provider_id IN ({marks})"
            );
            let mut query = sqlx::query_scalar::<_, String>(&sql).bind(account.get());
            for id in chunk {
                query = query.bind(id.as_str());
            }
            for found in query.fetch_all(self.read()).await.map_err(fail)? {
                known.insert(ProviderMailId::new(found).map_err(fail)?);
            }
        }
        Ok(known)
    }

    async fn pending(&self, account: AccountId) -> Result<Vec<PendingMail>, RepositoryError> {
        type Row = (
            i64,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, provider_id, location, folder_path, category, action, subject, model \
             FROM mails WHERE account_id = ? AND action_status = 'pending' ORDER BY id",
        )
        .bind(account.get())
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        rows.into_iter()
            .map(
                |(id, provider_id, location, path, category, action, subject, model)| {
                    let corrupt = || RepositoryError("stored pending mail is invalid".into());
                    Ok(PendingMail {
                        id: MailId::new(id),
                        provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
                        location: Location::from_stored(&location, path.as_deref())
                            .map_err(fail)?,
                        category: category
                            .as_deref()
                            .and_then(|c| TagKey::from_stored(c).ok())
                            .ok_or_else(corrupt)?,
                        action: action
                            .as_deref()
                            .and_then(PlannedAction::from_code)
                            .ok_or_else(corrupt)?,
                        subject,
                        model,
                    })
                },
            )
            .collect()
    }

    async fn insert(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Inserted, RepositoryError> {
        // The pairing rule is not a CHECK (see migration 0009).
        if mail.action.is_some() != mail.action_status.is_some() {
            return Err(RepositoryError(
                "mail action and action status must be set together".into(),
            ));
        }
        let meta = &mail.meta;
        let recipients = serde_json::to_string(
            &meta
                .recipients
                .iter()
                .map(|r| r.as_str())
                .collect::<Vec<_>>(),
        )
        .map_err(fail)?;
        let classification = mail.classification.as_ref();
        let usage = mail.usage.as_ref();

        let mut tx = self.write().begin().await.map_err(fail)?;
        if !account_is_live(&mut tx, meta.account).await.map_err(fail)? {
            return Ok(Inserted::AccountGone);
        }
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO mails (account_id, provider_id, message_key, thread_id, received_at, \
             sender, sender_name, recipients, subject, dmarc_passed, body, location, \
             folder_path, source, is_read, locked, locked_remote, category, priority, \
             needs_reply, is_phishing, spam_confidence, summary, reason, classified_at, \
             model, input_tokens, output_tokens, billing, ai_outcome, action, action_status) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, \
             ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (account_id, provider_id) DO NOTHING RETURNING id",
        )
        .bind(meta.account.get())
        .bind(meta.provider_id.as_str())
        .bind(mail.message_key.as_ref().map(|k| k.as_str()))
        .bind(meta.thread.as_ref().map(|t| t.as_str()))
        .bind(to_db(meta.received_at))
        .bind(meta.sender.as_ref().map(|s| s.as_str()))
        .bind(&meta.sender_name)
        .bind(recipients)
        .bind(&meta.subject)
        .bind(meta.dmarc_passed)
        .bind(&mail.body)
        .bind(meta.location.code())
        .bind(meta.location.folder_path().map(|p| p.to_path_string()))
        .bind(mail.source.code())
        .bind(meta.is_read)
        .bind(meta.locked)
        .bind(meta.locked)
        .bind(mail.category.as_ref().map(category_code))
        .bind(classification.map(|c| c.priority.as_code()))
        .bind(classification.is_some_and(|c| c.needs_reply))
        .bind(classification.is_some_and(|c| c.is_phishing))
        .bind(classification.map(|c| i64::from(c.spam_confidence.get())))
        .bind(classification.map(|c| c.summary.as_str()))
        .bind(classification.map(|c| c.reason.as_str()))
        .bind(mail.classified_at.map(to_db))
        .bind(usage.and_then(|u| u.model.as_deref()))
        .bind(usage.map_or(0, |u| u.input_tokens as i64))
        .bind(usage.map_or(0, |u| u.output_tokens as i64))
        .bind(usage.map(|u| u.billing.as_code()))
        .bind(mail.ai_outcome.code())
        .bind(mail.action.map(|a| a.code()))
        .bind(mail.action_status.map(|s| s.code()))
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(id) = id else {
            return Ok(Inserted::AlreadyKnown);
        };
        if let Some(mut entry) = audit {
            entry.resource_id = Some(id.to_string());
            insert_entry(&mut tx, &entry).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(Inserted::Stored(MailId::new(id)))
    }

    async fn record_action(
        &self,
        id: MailId,
        result: ActionResult,
        audit: Option<AuditEntry>,
    ) -> Result<(), RecordError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let updated = sqlx::query(
            "UPDATE mails SET action_status = ?, location = ?, folder_path = ?, \
             provider_id = ?, \
             review = CASE WHEN ? IS NULL THEN review ELSE ? END, \
             review_at = CASE WHEN ? IS NULL THEN review_at ELSE ? END \
             WHERE id = ?",
        )
        .bind(result.status.code())
        .bind(result.location.code())
        .bind(result.location.folder_path().map(|p| p.to_path_string()))
        .bind(result.provider_id.as_str())
        .bind(result.review.map(|r| r.code()))
        .bind(result.review.map(|r| r.code()))
        .bind(result.review.map(|r| r.code()))
        .bind(to_db(result.at))
        .bind(id.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?
        .rows_affected();
        if updated == 0 {
            return Err(RecordError::NotFound);
        }
        if let Some(entry) = audit {
            insert_entry(&mut tx, &entry).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(())
    }

    async fn lock_states(
        &self,
        account: AccountId,
        box_ids: &[ProviderMailId],
    ) -> Result<Vec<LockState>, RepositoryError> {
        type Row = (i64, String, String, bool, bool);
        let mut found: BTreeMap<i64, Row> = BTreeMap::new();
        // The rows locked on either side, once, whatever the box says.
        let flagged = sqlx::query_as::<_, Row>(
            "SELECT id, provider_id, subject, locked, locked_remote FROM mails \
             WHERE account_id = ? AND location <> 'trash' \
             AND (locked = 1 OR locked_remote = 1)",
        )
        .bind(account.get())
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        found.extend(flagged.into_iter().map(|row| (row.0, row)));
        // The rows the box lists, by chunk.
        for chunk in box_ids.chunks(KNOWN_CHUNK) {
            let sql = format!(
                "SELECT id, provider_id, subject, locked, locked_remote FROM mails \
                 WHERE account_id = ? AND location <> 'trash' \
                 AND provider_id IN ({})",
                vec!["?"; chunk.len()].join(", ")
            );
            let mut query = sqlx::query_as::<_, Row>(&sql).bind(account.get());
            for id in chunk {
                query = query.bind(id.as_str());
            }
            for row in query.fetch_all(self.read()).await.map_err(fail)? {
                found.insert(row.0, row);
            }
        }
        found
            .into_values()
            .map(|(id, provider_id, subject, locked, locked_remote)| {
                Ok(LockState {
                    id: MailId::new(id),
                    provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
                    subject,
                    locked,
                    locked_remote,
                })
            })
            .collect()
    }

    async fn mirror_lock(
        &self,
        id: MailId,
        expected: (bool, bool),
        locked: bool,
        locked_remote: bool,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let changed = sqlx::query(
            "UPDATE mails SET locked = ?, locked_remote = ? \
             WHERE id = ? AND locked = ? AND locked_remote = ?",
        )
        .bind(locked)
        .bind(locked_remote)
        .bind(id.get())
        .bind(expected.0)
        .bind(expected.1)
        .execute(&mut *tx)
        .await
        .map_err(fail)?
        .rows_affected();
        if changed == 0 {
            return Ok(false);
        }
        if let Some(entry) = audit {
            insert_entry(&mut tx, &entry).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeZone, Utc};
    use domain::{
        ActionStatus, Actor, AiOutcome, AuditAction, AuditValue, Changes, Classification,
        ClassifierEngine, ClassifierIdentity, Details, EmailAddress, FolderPath, Location,
        MailMeta, MessageKey, PlannedAction, Priority, Resource, Review, SpamConfidence,
    };
    use ports::{AuditLog, AuditQuery, Billing, StoredUsage};
    use serde_json::{Value, json};

    use super::*;
    use crate::schema_tests::{AT, account};
    use crate::store::test_store;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap()
    }

    async fn store_with_account() -> (Store, tempfile::TempDir, AccountId) {
        let (store, dir) = test_store().await;
        let a = account(store.write(), "gmail", "alice@example.test")
            .await
            .unwrap();
        (store, dir, AccountId::new(a))
    }

    fn meta(account: AccountId, id: &str) -> MailMeta {
        MailMeta {
            account,
            provider_id: ProviderMailId::new(id).unwrap(),
            thread: None,
            received_at: t0(),
            sender: Some(EmailAddress::parse("sender@example.test").unwrap()),
            sender_name: Some("Sender".into()),
            recipients: vec![EmailAddress::parse("alice@example.test").unwrap()],
            subject: "Hello".into(),
            dmarc_passed: true,
            is_read: Some(false),
            locked: false,
            location: Location::Inbox,
        }
    }

    fn identity() -> ClassifierIdentity {
        ClassifierIdentity {
            engine: ClassifierEngine::Api,
            model: "model-a".into(),
            effort: None,
        }
    }

    fn classified(account: AccountId, id: &str) -> NewMail {
        NewMail {
            meta: meta(account, id),
            message_key: Some(MessageKey::new("<k1@example.test>").unwrap()),
            body: "body".into(),
            source: Location::Inbox,
            category: Some(Category::Tag(TagKey::from_stored("spam").unwrap())),
            classification: Some(Classification {
                category: TagKey::from_stored("spam").unwrap(),
                priority: Priority::Low,
                needs_reply: false,
                is_phishing: true,
                spam_confidence: SpamConfidence::clamped(93),
                summary: "A summary".into(),
                reason: "A reason".into(),
            }),
            classified_at: Some(t0()),
            usage: Some(StoredUsage {
                model: Some("model-a".into()),
                input_tokens: 120,
                output_tokens: 30,
                billing: Billing::Api,
            }),
            ai_outcome: AiOutcome::Classified,
            action: Some(PlannedAction::Junk),
            action_status: Some(ActionStatus::Pending),
        }
    }

    fn classified_entry() -> AuditEntry {
        AuditEntry::new(
            t0(),
            &Actor::claude(&identity(), Some("model-a")),
            Resource::Mail,
            AuditAction::Classified,
        )
        .changes(Changes::created([
            ("category", AuditValue::from("spam")),
            ("priority", AuditValue::from("low")),
            ("needs_reply", AuditValue::Bool(false)),
            ("is_phishing", AuditValue::Bool(true)),
            ("spam_confidence", AuditValue::Int(93)),
        ]))
    }

    fn moved_entry(id: MailId) -> AuditEntry {
        AuditEntry::new(
            t0(),
            &Actor::system(domain::SystemTask::Cli),
            Resource::Mail,
            AuditAction::Moved,
        )
        .resource_id(id.to_string())
    }

    async fn audit_count(store: &Store) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM audit")
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    async fn mail_count(store: &Store) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM mails")
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn insert_stores_and_audits() {
        let (store, _dir, a) = store_with_account().await;
        let Inserted::Stored(id) = store
            .insert(classified(a, "m1"), Some(classified_entry()))
            .await
            .unwrap()
        else {
            panic!("not stored");
        };
        let row: (String, String, i64, String, i64, i64, String, String) = sqlx::query_as(
            "SELECT category, priority, spam_confidence, ai_outcome, is_phishing, \
             input_tokens, action_status, billing FROM mails WHERE id = ?",
        )
        .bind(id.get())
        .fetch_one(store.read())
        .await
        .unwrap();
        assert_eq!(
            row,
            (
                "spam".into(),
                "low".into(),
                93,
                "classified".into(),
                1,
                120,
                "pending".into(),
                "api".into()
            )
        );
        let audit: (String, String, String, String, String, Option<String>) = sqlx::query_as(
            "SELECT resource, resource_id, action, actor, actor_detail, details FROM audit",
        )
        .fetch_one(store.read())
        .await
        .map(
            |(a, b, c, d, e, f): (String, String, String, String, String, Option<String>)| {
                (a, b, c, d, e, f)
            },
        )
        .unwrap();
        assert_eq!(audit.0, "mail");
        assert_eq!(audit.1, id.to_string());
        assert_eq!(audit.2, "classified");
        assert_eq!(audit.3, "claude");
        let detail: Value = serde_json::from_str(&audit.4).unwrap();
        assert_eq!(
            detail,
            json!({"engine": "api", "model": "model-a", "effort": null, "served_model": "model-a"})
        );
        store.close().await;
    }

    #[tokio::test]
    async fn insert_twice_is_already_known() {
        let (store, _dir, a) = store_with_account().await;
        store
            .insert(classified(a, "m1"), Some(classified_entry()))
            .await
            .unwrap();
        let second = store
            .insert(classified(a, "m1"), Some(classified_entry()))
            .await
            .unwrap();
        assert_eq!(second, Inserted::AlreadyKnown);
        assert_eq!(audit_count(&store).await, 1);
        assert_eq!(mail_count(&store).await, 1);
        assert!(
            store
                .exists(a, &ProviderMailId::new("m1").unwrap())
                .await
                .unwrap()
        );
        assert!(
            !store
                .exists(a, &ProviderMailId::new("m2").unwrap())
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn insert_for_removing_account_is_gone() {
        let (store, _dir, a) = store_with_account().await;
        sqlx::query(&format!(
            "UPDATE accounts SET removing_at = {AT} WHERE id = {}",
            a.get()
        ))
        .execute(store.write())
        .await
        .unwrap();
        let result = store
            .insert(classified(a, "m1"), Some(classified_entry()))
            .await
            .unwrap();
        assert_eq!(result, Inserted::AccountGone);
        let unknown = store
            .insert(
                classified(AccountId::new(999), "m1"),
                Some(classified_entry()),
            )
            .await
            .unwrap();
        assert_eq!(unknown, Inserted::AccountGone);
        assert_eq!(mail_count(&store).await, 0);
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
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

    #[tokio::test]
    async fn insert_rolls_back_when_audit_fails() {
        let (store, _dir, a) = store_with_account().await;
        fail_audit(&store).await;
        let result = store
            .insert(classified(a, "m1"), Some(classified_entry()))
            .await;
        assert!(result.is_err());
        assert_eq!(mail_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn insert_rejects_unpaired_action() {
        let (store, _dir, a) = store_with_account().await;
        let mut mail = classified(a, "m1");
        mail.action_status = None;
        assert!(store.insert(mail, Some(classified_entry())).await.is_err());
        let mut mail = classified(a, "m2");
        mail.action = None;
        assert!(store.insert(mail, Some(classified_entry())).await.is_err());
        assert_eq!(mail_count(&store).await, 0);
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn unknown_category_is_stored_as_unknown() {
        let (store, _dir, a) = store_with_account().await;
        let mut mail = classified(a, "m1");
        mail.category = Some(Category::Unknown);
        mail.classification = None;
        mail.classified_at = Some(t0());
        mail.ai_outcome = AiOutcome::Refused;
        mail.action = Some(PlannedAction::None);
        mail.action_status = Some(ActionStatus::Applied);
        store.insert(mail, None).await.unwrap();
        let row: (String, String, Option<String>) =
            sqlx::query_as("SELECT category, ai_outcome, priority FROM mails")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(row, ("unknown".into(), "refused".into(), None));
        let at: Option<String> = sqlx::query_scalar("SELECT classified_at FROM mails")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(at, Some(to_db(t0())));
        store.close().await;
    }

    #[tokio::test]
    async fn mail_without_action_is_stored() {
        let (store, _dir, a) = store_with_account().await;
        let mut mail = classified(a, "m1");
        mail.action = None;
        mail.action_status = None;
        store.insert(mail, None).await.unwrap();
        let row: (Option<String>, Option<String>) =
            sqlx::query_as("SELECT action, action_status FROM mails")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(row, (None, None));
        store.close().await;
    }

    async fn stored(store: &Store, a: AccountId, id: &str) -> MailId {
        match store.insert(classified(a, id), None).await.unwrap() {
            Inserted::Stored(id) => id,
            other => panic!("{other:?}"),
        }
    }

    fn result(location: Location, review: Option<Review>) -> ActionResult {
        ActionResult {
            status: ActionStatus::Applied,
            location,
            provider_id: ProviderMailId::new("moved-1").unwrap(),
            review,
            at: t0(),
        }
    }

    #[tokio::test]
    async fn record_action_moves_and_audits() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store
            .record_action(id, result(Location::Junk, None), Some(moved_entry(id)))
            .await
            .unwrap();
        let row: (String, String, Option<String>, String, Option<String>) = sqlx::query_as(
            "SELECT action_status, location, folder_path, provider_id, review FROM mails",
        )
        .fetch_one(store.read())
        .await
        .unwrap();
        assert_eq!(
            row,
            (
                "applied".into(),
                "junk".into(),
                None,
                "moved-1".into(),
                None
            )
        );
        let moved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit WHERE action = 'moved'")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(moved, 1);
        let review_at: Option<String> = sqlx::query_scalar("SELECT review_at FROM mails")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(review_at, None, "review_at stays unset without a review");
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_stores_a_folder_path() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        let folder = Location::Folder(FolderPath::parse("Clients/Acme").unwrap());
        store
            .record_action(id, result(folder, None), None)
            .await
            .unwrap();
        let row: (String, Option<String>) =
            sqlx::query_as("SELECT location, folder_path FROM mails")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(row, ("folder".into(), Some("Clients/Acme".into())));
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_without_review_keeps_the_review() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store
            .record_action(id, result(Location::Inbox, Some(Review::Rescued)), None)
            .await
            .unwrap();
        store
            .record_action(id, result(Location::Inbox, None), None)
            .await
            .unwrap();
        let row: (String, String) = sqlx::query_as("SELECT review, review_at FROM mails")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(row, ("rescued".into(), to_db(t0())));
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_rescue_sets_review_at() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store
            .record_action(id, result(Location::Inbox, Some(Review::Rescued)), None)
            .await
            .unwrap();
        let row: (String, String) = sqlx::query_as("SELECT review, review_at FROM mails")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(row, ("rescued".into(), to_db(t0())));
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_unknown_id_is_not_found() {
        let (store, _dir, _a) = store_with_account().await;
        let id = MailId::new(42);
        let err = store
            .record_action(id, result(Location::Junk, None), Some(moved_entry(id)))
            .await
            .unwrap_err();
        assert!(matches!(err, RecordError::NotFound));
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_rolls_back_when_audit_fails() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        fail_audit(&store).await;
        let err = store
            .record_action(id, result(Location::Junk, None), Some(moved_entry(id)))
            .await
            .unwrap_err();
        assert!(matches!(err, RecordError::Repository(_)));
        let status: String = sqlx::query_scalar("SELECT action_status FROM mails")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(status, "pending");
        store.close().await;
    }

    async fn set_lock(store: &Store, id: MailId, locked: bool, remote: bool) {
        sqlx::query("UPDATE mails SET locked = ?, locked_remote = ? WHERE id = ?")
            .bind(locked)
            .bind(remote)
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
    }

    async fn lock_columns(store: &Store, id: MailId) -> (bool, bool) {
        sqlx::query_as("SELECT locked, locked_remote FROM mails WHERE id = ?")
            .bind(id.get())
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn lock_states_spans_more_than_one_chunk() {
        let (store, _dir, a) = store_with_account().await;
        let mut wanted = None;
        for i in 0..600 {
            let id = stored(&store, a, &format!("m{i}")).await;
            if i == 550 {
                wanted = Some(id);
            }
        }
        let box_ids: Vec<_> = (0..600).map(|i| pid(&format!("m{i}"))).collect();
        let states = store.lock_states(a, &box_ids).await.unwrap();
        assert_eq!(states.len(), 600);
        let state = states.iter().find(|s| Some(s.id) == wanted).unwrap();
        assert_eq!(state.provider_id, pid("m550"));
        assert_eq!(state.subject, "Hello");
        assert!(!state.locked && !state.locked_remote);
        store.close().await;
    }

    #[tokio::test]
    async fn lock_states_skips_trash() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        set_lock(&store, id, true, true).await;
        store
            .record_action(id, result(Location::Trash, None), None)
            .await
            .unwrap();
        let states = store.lock_states(a, &[pid("moved-1")]).await.unwrap();
        assert!(states.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn lock_states_skips_rows_with_nothing_to_do() {
        let (store, _dir, a) = store_with_account().await;
        stored(&store, a, "m1").await;
        let locked = stored(&store, a, "m2").await;
        set_lock(&store, locked, true, false).await;
        let states = store.lock_states(a, &[]).await.unwrap();
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].id, locked);
        assert!(states[0].locked && !states[0].locked_remote);
        store.close().await;
    }

    #[tokio::test]
    async fn lock_states_returns_a_row_the_box_no_longer_lists() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        set_lock(&store, id, false, true).await;
        let states = store.lock_states(a, &[]).await.unwrap();
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].id, id);
        assert!(!states[0].locked && states[0].locked_remote);
        store.close().await;
    }

    #[tokio::test]
    async fn lock_states_other_account_ignored() {
        let (store, _dir, a) = store_with_account().await;
        let other = AccountId::new(
            account(store.write(), "gmail", "bob@example.test")
                .await
                .unwrap(),
        );
        let id = stored(&store, a, "m1").await;
        set_lock(&store, id, true, true).await;
        let states = store.lock_states(other, &[pid("m1")]).await.unwrap();
        assert!(states.is_empty());
        store.close().await;
    }

    fn lock_entry() -> AuditEntry {
        AuditEntry::new(
            t0(),
            &Actor::mailbox(
                AccountId::new(1),
                &EmailAddress::parse("alice@example.test").unwrap(),
            ),
            Resource::Mail,
            AuditAction::Locked,
        )
        .resource_id("1")
        .changes(Changes::diff([(
            "locked",
            AuditValue::Bool(false),
            AuditValue::Bool(true),
        )]))
    }

    #[tokio::test]
    async fn mirror_lock_writes_and_audits() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        let done = store
            .mirror_lock(id, (false, false), true, true, Some(lock_entry()))
            .await
            .unwrap();
        assert!(done);
        assert_eq!(lock_columns(&store, id).await, (true, true));
        let row: (String, String, String, Option<String>, Option<String>) =
            sqlx::query_as("SELECT action, actor, resource, resource_id, changes FROM audit")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(
            row,
            (
                "locked".into(),
                "mailbox".into(),
                "mail".into(),
                Some("1".into()),
                Some(r#"{"locked":[false,true]}"#.into())
            )
        );
        store.close().await;
    }

    #[tokio::test]
    async fn mirror_lock_rolls_back_when_the_audit_fails() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        let done = store
            .mirror_lock(id, (false, false), true, true, Some(lock_entry()))
            .await;
        assert!(done.is_err());
        assert_eq!(lock_columns(&store, id).await, (false, false));
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn mirror_lock_stale_expected_writes_nothing() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        set_lock(&store, id, true, false).await;
        let done = store
            .mirror_lock(id, (false, false), true, true, Some(lock_entry()))
            .await
            .unwrap();
        assert!(!done);
        assert_eq!(lock_columns(&store, id).await, (true, false));
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn classified_entry_is_found_by_q() {
        let (store, _dir, a) = store_with_account().await;
        store
            .insert(classified(a, "m1"), Some(classified_entry()))
            .await
            .unwrap();
        let query = AuditQuery {
            actor: None,
            actor_id: None,
            resource: None,
            resource_id: None,
            action: None,
            account_id: None,
            since: None,
            until: None,
            q: Some("spam".into()),
            before: None,
            limit: 10,
        };
        let page = store.list(&query).await.unwrap();
        assert_eq!(page.items.len(), 1);
        // Values that are not JSON text must not break the search.
        for q in ["true", "1"] {
            store
                .list(&AuditQuery {
                    q: Some(q.into()),
                    ..query.clone()
                })
                .await
                .unwrap();
        }
        let entry = &page.items[0].entry;
        assert_eq!(entry.action, AuditAction::Classified);
        // The actor detail comes back through the reader.
        // Stored JSON objects come back with sorted keys.
        let sorted = |d: &Option<Details>| {
            let mut fields: Vec<_> = d.as_ref().unwrap().iter().cloned().collect();
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            fields
        };
        assert_eq!(
            sorted(&entry.actor.detail),
            sorted(&classified_entry().actor.detail)
        );
        store.close().await;
    }

    fn pid(raw: &str) -> ProviderMailId {
        ProviderMailId::new(raw).unwrap()
    }

    #[tokio::test]
    async fn known_spans_more_than_one_chunk() {
        let (store, _dir, a) = store_with_account().await;
        let mut tx = store.write().begin().await.unwrap();
        for n in 0..501 {
            sqlx::query(
                "INSERT INTO mails (account_id, provider_id, received_at, subject, \
                 recipients, dmarc_passed, body, location, source, locked, locked_remote) \
                 VALUES (?, ?, ?, 's', '[]', 0, '', 'inbox', 'inbox', 0, 0)",
            )
            .bind(a.get())
            .bind(format!("m{n}"))
            .bind(to_db(t0()))
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        // More ids than SQLite binds in one statement (32,766 by default):
        // only chunked queries answer.
        let ids: Vec<_> = (0..33_000).map(|n| pid(&format!("m{n}"))).collect();
        let known = store.known(a, &ids).await.unwrap();
        assert_eq!(known.len(), 501);
        assert!(known.contains(&pid("m500")));
        assert!(!known.contains(&pid("m501")));
        // Another account's mails are not known.
        assert!(
            store
                .known(AccountId::new(999), &ids)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(store.known(a, &[]).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn pending_lists_only_pending_rows() {
        let (store, _dir, a) = store_with_account().await;
        let first = stored(&store, a, "m1").await;
        let done = stored(&store, a, "m2").await;
        store
            .record_action(done, result(Location::Junk, None), None)
            .await
            .unwrap();
        let mut unplanned = classified(a, "m3");
        unplanned.action = None;
        unplanned.action_status = None;
        store.insert(unplanned, None).await.unwrap();
        // Another account's pending mail stays out.
        let other = AccountId::new(
            account(store.write(), "gmail", "bob@example.test")
                .await
                .unwrap(),
        );
        stored(&store, other, "m4").await;

        let pending = store.pending(a).await.unwrap();
        assert_eq!(
            pending,
            vec![PendingMail {
                id: first,
                provider_id: pid("m1"),
                location: Location::Inbox,
                category: TagKey::from_stored("spam").unwrap(),
                action: PlannedAction::Junk,
                subject: "Hello".into(),
                model: Some("model-a".into()),
            }]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn pending_rejects_a_row_without_a_live_tag() {
        let (store, _dir, a) = store_with_account().await;
        let mut refused = classified(a, "m1");
        refused.category = Some(Category::Unknown);
        store.insert(refused, None).await.unwrap();
        assert!(store.pending(a).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_turns_pending_into_simulated() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        assert_eq!(store.pending(a).await.unwrap().len(), 1);
        let mut simulated = result(Location::Inbox, None);
        simulated.status = ActionStatus::Simulated;
        store.record_action(id, simulated, None).await.unwrap();
        assert!(store.pending(a).await.unwrap().is_empty());
        store.close().await;
    }
}
