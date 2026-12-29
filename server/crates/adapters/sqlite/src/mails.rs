//! `MailRepository` over SQLite: the mails the server has processed.
//!
//! Each write goes with its audit entry in one transaction, so the log
//! never misses a change nor records one that was rolled back.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use domain::{
    AccountId, ActionOrigin, AiOutcome, AuditEntry, Category, Location, MailId, MailUpdate,
    MessageKey, PlannedAction, ProviderMailId, Stored, TagKey, ThreadId,
};
use ports::{
    ActionResult, Inserted, LabelRow, LabelTarget, LockState, MailConversation, MailRepository,
    NewMail, PendingMail, ReadTarget, ReconcileRow, RecordError, RepositoryError,
    StoredClassification, StoredUsage,
};
use sqlx::SqliteConnection;

use crate::Store;
use crate::audit::insert_entry;
use crate::time::{from_db, to_db};

/// Ids per `IN (…)` query, far under SQLite's bound-variable limit.
const KNOWN_CHUNK: usize = 500;

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

/// The stored category: a tag key, `unknown` for a refusal.
pub(crate) fn category_code(category: &Category) -> &str {
    match category {
        Category::Tag(key) => key.as_str(),
        Category::Unknown => TagKey::RESERVED,
    }
}

/// The category read back from its stored code.
pub(crate) fn category_from_code(code: &str) -> Result<Category, RepositoryError> {
    if code == TagKey::RESERVED {
        return Ok(Category::Unknown);
    }
    TagKey::from_stored(code)
        .map(Category::Tag)
        .map_err(|_| RepositoryError("stored category is invalid".into()))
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

/// A `mails` row as reconciliation and the inventory read it.
type ReconcileSqlRow = (
    i64,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<bool>,
    String,
    Option<String>,
    String,
    Option<String>,
);

/// The columns of [`ReconcileSqlRow`], the account's mails that are not
/// pending; callers append their own conditions.
const RECONCILE_COLUMNS: &str = "SELECT id, provider_id, message_key, location, folder_path, \
     is_read, received_at, gone_since, subject, touched_at FROM mails \
     WHERE account_id = ? AND action_status IS NOT 'pending'";

fn reconcile_row(
    (id, provider_id, key, location, path, is_read, received, gone, subject, touched): ReconcileSqlRow,
) -> Result<ReconcileRow, RepositoryError> {
    let time =
        |raw: &str| from_db(raw).ok_or_else(|| RepositoryError("stored time is invalid".into()));
    Ok(ReconcileRow {
        id: MailId::new(id),
        stored: Stored {
            provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
            message_key: key.map(MessageKey::new).transpose().map_err(fail)?,
            location: Location::from_stored(&location, path.as_deref()).map_err(fail)?,
            is_read,
            received_at: time(&received)?,
            gone_since: gone.as_deref().map(time).transpose()?,
        },
        subject,
        touched_at: touched.as_deref().map(time).transpose()?,
    })
}

/// A pending `mails` row.
type PendingSqlRow = (
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    u32,
    bool,
    Option<String>,
    bool,
);

/// The columns of [`PendingSqlRow`]; callers append their own conditions.
const PENDING_COLUMNS: &str = "SELECT id, provider_id, location, folder_path, category, action, \
     subject, model, message_key, action_attempts, locked, action_origin, \
     EXISTS (SELECT 1 FROM muted_threads AS muted WHERE muted.account_id = mails.account_id \
     AND muted.thread_id = mails.thread_id) \
     FROM mails WHERE action_status = 'pending'";

fn pending_row(
    (
        id,
        provider_id,
        location,
        path,
        category,
        action,
        subject,
        model,
        key,
        attempts,
        locked,
        origin,
        muted,
    ): PendingSqlRow,
) -> Result<PendingMail, RepositoryError> {
    Ok(PendingMail {
        id: MailId::new(id),
        provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
        message_key: key.map(MessageKey::new).transpose().map_err(fail)?,
        location: Location::from_stored(&location, path.as_deref()).map_err(fail)?,
        category: category
            .as_deref()
            .and_then(|c| TagKey::from_stored(c).ok()),
        action: action
            .as_deref()
            .and_then(PlannedAction::from_code)
            .ok_or_else(|| RepositoryError("stored pending mail is invalid".into()))?,
        subject,
        model,
        attempts,
        locked,
        origin: match origin.as_deref() {
            None => ActionOrigin::ClaudeDecision,
            Some(code) => ActionOrigin::from_code(code)
                .ok_or_else(|| RepositoryError("stored action origin is invalid".into()))?,
        },
        muted,
    })
}

type LockSqlRow = (
    i64,
    i64,
    String,
    Option<String>,
    String,
    bool,
    bool,
    u32,
    Option<String>,
    Option<String>,
);

/// The columns of [`LockSqlRow`]; callers append their own conditions.
const LOCK_COLUMNS: &str = "SELECT id, account_id, provider_id, message_key, subject, locked, \
     locked_remote, lock_tries, lock_changed_at, moved_at FROM mails WHERE gone_since IS NULL";

fn lock_row(
    (id, account, provider_id, key, subject, locked, locked_remote, tries, changed_at, moved_at): LockSqlRow,
) -> Result<LockState, RepositoryError> {
    let time = |raw: Option<String>| {
        raw.map(|raw| from_db(&raw).ok_or_else(|| RepositoryError("stored time is invalid".into())))
            .transpose()
    };
    Ok(LockState {
        id: MailId::new(id),
        account: AccountId::new(account),
        provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
        message_key: key.map(MessageKey::new).transpose().map_err(fail)?,
        subject,
        locked,
        locked_remote,
        lock_tries: tries,
        lock_changed_at: time(changed_at)?,
        moved_at: time(moved_at)?,
    })
}

/// Whether the conversation is muted.
async fn thread_is_muted(
    executor: impl sqlx::SqliteExecutor<'_>,
    account: AccountId,
    thread: &ThreadId,
) -> Result<bool, RepositoryError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM muted_threads WHERE account_id = ? AND thread_id = ?)",
    )
    .bind(account.get())
    .bind(thread.as_str())
    .fetch_one(executor)
    .await
    .map_err(fail)
}

impl Store {
    /// Stores the mail; with `unless_muted`, only when its conversation is
    /// not muted, read in the same transaction.
    async fn insert_mail(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
        unless_muted: bool,
    ) -> Result<Option<Inserted>, RepositoryError> {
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
            return Ok(Some(Inserted::AccountGone));
        }
        if unless_muted
            && let Some(thread) = &meta.thread
            && thread_is_muted(&mut *tx, meta.account, thread).await?
        {
            return Ok(None);
        }
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO mails (account_id, provider_id, message_key, thread_id, received_at, \
             sender, sender_name, recipients, subject, dmarc_passed, body, location, \
             folder_path, source, is_read, locked, locked_remote, category, priority, \
             needs_reply, is_phishing, spam_confidence, summary, reason, classified_at, \
             model, input_tokens, output_tokens, billing, ai_outcome, ai_tried_at, action, \
             action_status, action_origin) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, \
             ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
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
        .bind(mail.ai_tried_at.map(to_db))
        .bind(mail.action.map(|a| a.code()))
        .bind(mail.action_status.map(|s| s.code()))
        .bind(mail.action.map(|_| mail.action_origin.code()))
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(id) = id else {
            return Ok(Some(Inserted::AlreadyKnown));
        };
        if let Some(mut entry) = audit {
            entry.resource_id = Some(id.to_string());
            insert_entry(&mut tx, &entry).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(Some(Inserted::Stored(MailId::new(id))))
    }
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

    async fn pending(
        &self,
        account: AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<PendingMail>, RepositoryError> {
        // Both sides are `to_db` text: the comparison orders instants.
        let sql = format!(
            "{PENDING_COLUMNS} AND account_id = ? \
             AND (action_retry_at IS NULL OR action_retry_at <= ?) ORDER BY id"
        );
        let rows: Vec<PendingSqlRow> = sqlx::query_as(&sql)
            .bind(account.get())
            .bind(to_db(now))
            .fetch_all(self.read())
            .await
            .map_err(fail)?;
        rows.into_iter().map(pending_row).collect()
    }

    async fn pending_mail(&self, id: MailId) -> Result<Option<PendingMail>, RepositoryError> {
        let sql = format!("{PENDING_COLUMNS} AND id = ?");
        let row: Option<PendingSqlRow> = sqlx::query_as(&sql)
            .bind(id.get())
            .fetch_optional(self.read())
            .await
            .map_err(fail)?;
        row.map(pending_row).transpose()
    }

    async fn defer_action(
        &self,
        id: MailId,
        attempts: u32,
        retry_at: DateTime<Utc>,
    ) -> Result<(), RecordError> {
        let changed = sqlx::query(
            "UPDATE mails SET action_attempts = ?, action_retry_at = ? \
             WHERE id = ? AND action_status = 'pending'",
        )
        .bind(attempts)
        .bind(to_db(retry_at))
        .bind(id.get())
        .execute(self.write())
        .await
        .map_err(fail)?
        .rows_affected();
        if changed == 0 {
            return Err(RecordError::NotFound);
        }
        Ok(())
    }

    async fn insert(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Inserted, RepositoryError> {
        let inserted = self.insert_mail(mail, audit, false).await?;
        inserted.ok_or_else(|| RepositoryError("a mail was not stored".into()))
    }

    async fn insert_unless_muted(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Option<Inserted>, RepositoryError> {
        self.insert_mail(mail, audit, true).await
    }

    async fn conversation(&self, id: MailId) -> Result<Option<MailConversation>, RepositoryError> {
        let row: Option<(i64, Option<String>, String)> =
            sqlx::query_as("SELECT account_id, thread_id, subject FROM mails WHERE id = ?")
                .bind(id.get())
                .fetch_optional(self.read())
                .await
                .map_err(fail)?;
        row.map(|(account, thread, subject)| {
            Ok(MailConversation {
                account: AccountId::new(account),
                thread: thread.map(ThreadId::new).transpose().map_err(fail)?,
                subject,
            })
        })
        .transpose()
    }

    async fn is_muted(
        &self,
        account: AccountId,
        thread: &ThreadId,
    ) -> Result<bool, RepositoryError> {
        thread_is_muted(self.read(), account, thread).await
    }

    async fn set_muted(
        &self,
        account: AccountId,
        thread: &ThreadId,
        muted: bool,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        if !account_is_live(&mut tx, account).await.map_err(fail)? {
            return Ok(false);
        }
        let changed = if muted {
            sqlx::query(
                "INSERT INTO muted_threads (account_id, thread_id, created_at) VALUES (?, ?, ?) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(account.get())
            .bind(thread.as_str())
            .bind(to_db(at))
        } else {
            sqlx::query("DELETE FROM muted_threads WHERE account_id = ? AND thread_id = ?")
                .bind(account.get())
                .bind(thread.as_str())
        }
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
             review_at = CASE WHEN ? IS NULL THEN review_at ELSE ? END, \
             touched_at = ?, action_retry_at = NULL \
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
        let mut found: BTreeMap<i64, LockSqlRow> = BTreeMap::new();
        // The rows locked on either side, once, whatever the box says.
        let flagged = sqlx::query_as::<_, LockSqlRow>(&format!(
            "{LOCK_COLUMNS} AND account_id = ? \
             AND (locked <> locked_remote OR (locked = 1 AND location <> 'trash'))"
        ))
        .bind(account.get())
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        found.extend(flagged.into_iter().map(|row| (row.0, row)));
        // The rows the box lists, by chunk.
        for chunk in box_ids.chunks(KNOWN_CHUNK) {
            let sql = format!(
                "{LOCK_COLUMNS} AND account_id = ? AND location <> 'trash' \
                 AND provider_id IN ({})",
                vec!["?"; chunk.len()].join(", ")
            );
            let mut query = sqlx::query_as::<_, LockSqlRow>(&sql).bind(account.get());
            for id in chunk {
                query = query.bind(id.as_str());
            }
            for row in query.fetch_all(self.read()).await.map_err(fail)? {
                found.insert(row.0, row);
            }
        }
        found.into_values().map(lock_row).collect()
    }

    async fn lock_targets(&self, ids: &[MailId]) -> Result<Vec<LockState>, RepositoryError> {
        let mut found: BTreeMap<i64, LockSqlRow> = BTreeMap::new();
        for chunk in ids.chunks(KNOWN_CHUNK) {
            let marks = vec!["?"; chunk.len()].join(", ");
            let sql = format!("{LOCK_COLUMNS} AND id IN ({marks})");
            let mut query = sqlx::query_as::<_, LockSqlRow>(&sql);
            for id in chunk {
                query = query.bind(id.get());
            }
            for row in query.fetch_all(self.read()).await.map_err(fail)? {
                found.insert(row.0, row);
            }
        }
        found.into_values().map(lock_row).collect()
    }

    async fn set_locks(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<u64, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let mut changed = 0;
        for (id, entry) in mails {
            let written = sqlx::query(
                "UPDATE mails SET locked = ?1, locked_remote = 1 - ?1, lock_changed_at = ?2, \
                 lock_tries = 0 \
                 WHERE id = ?3 AND locked <> ?1 AND gone_since IS NULL",
            )
            .bind(locked)
            .bind(to_db(at))
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?
            .rows_affected();
            if written > 0 {
                changed += written;
                insert_entry(&mut tx, &entry).await.map_err(fail)?;
            }
        }
        tx.commit().await.map_err(fail)?;
        Ok(changed)
    }

    async fn lock_sent(
        &self,
        id: MailId,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        sqlx::query(
            "UPDATE mails SET locked_remote = ?, lock_changed_at = ?, lock_tries = 0 \
             WHERE id = ?",
        )
        .bind(locked)
        .bind(to_db(at))
        .bind(id.get())
        .execute(self.write())
        .await
        .map_err(fail)?;
        Ok(())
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
            "UPDATE mails SET locked = ?, locked_remote = ?, lock_tries = 0 \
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

    async fn lock_refused(&self, id: MailId, tries: u32) -> Result<(), RepositoryError> {
        sqlx::query("UPDATE mails SET lock_tries = ? WHERE id = ?")
            .bind(tries)
            .bind(id.get())
            .execute(self.write())
            .await
            .map_err(fail)?;
        Ok(())
    }

    async fn reconcile_rows(
        &self,
        account: AccountId,
        since: DateTime<Utc>,
        listed: &[ProviderMailId],
    ) -> Result<Vec<ReconcileRow>, RepositoryError> {
        const COLUMNS: &str = RECONCILE_COLUMNS;
        let mut found: BTreeMap<i64, ReconcileSqlRow> = BTreeMap::new();
        let window = sqlx::query_as::<_, ReconcileSqlRow>(&format!(
            "{COLUMNS} AND location IN ('inbox', 'junk') AND received_at >= ? \
             AND gone_since IS NULL"
        ))
        .bind(account.get())
        .bind(to_db(since))
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        found.extend(window.into_iter().map(|row| (row.0, row)));
        for chunk in listed.chunks(KNOWN_CHUNK) {
            let sql = format!(
                "{COLUMNS} AND provider_id IN ({})",
                vec!["?"; chunk.len()].join(", ")
            );
            let mut query = sqlx::query_as::<_, ReconcileSqlRow>(&sql).bind(account.get());
            for id in chunk {
                query = query.bind(id.as_str());
            }
            for row in query.fetch_all(self.read()).await.map_err(fail)? {
                found.insert(row.0, row);
            }
        }
        let mut rows = found
            .into_values()
            .map(reconcile_row)
            .collect::<Result<Vec<_>, RepositoryError>>()?;
        rows.sort_by(|a, b| {
            (b.stored.received_at, b.id.get()).cmp(&(a.stored.received_at, a.id.get()))
        });
        Ok(rows)
    }

    async fn inventory_rows(
        &self,
        account: AccountId,
        after: Option<MailId>,
        limit: usize,
    ) -> Result<Vec<ReconcileRow>, RepositoryError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        sqlx::query_as::<_, ReconcileSqlRow>(&format!(
            "{RECONCILE_COLUMNS} AND id > ? ORDER BY id LIMIT ?"
        ))
        .bind(account.get())
        .bind(after.map_or(0, |id| id.get()))
        .bind(limit)
        .fetch_all(self.read())
        .await
        .map_err(fail)?
        .into_iter()
        .map(reconcile_row)
        .collect()
    }

    async fn label_rows(
        &self,
        account: AccountId,
        since: Option<DateTime<Utc>>,
        after: Option<MailId>,
        up_to: MailId,
        limit: usize,
    ) -> Result<Vec<LabelRow>, RepositoryError> {
        type Row = (
            i64,
            String,
            Option<String>,
            String,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
            Option<String>,
            String,
            bool,
        );
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, provider_id, message_key, location, folder_path, category, subject, \
             ai_outcome, ai_tried_at, received_at, \
             EXISTS (SELECT 1 FROM muted_threads AS muted \
             WHERE muted.account_id = mails.account_id AND muted.thread_id = mails.thread_id) \
             FROM mails WHERE account_id = ?1 AND (?2 IS NULL OR received_at >= ?2) \
             AND location <> 'trash' AND source <> 'sent' AND gone_since IS NULL \
             AND action_status IS NOT 'pending' AND id > ?3 AND id <= ?4 \
             ORDER BY id LIMIT ?5",
        )
        .bind(account.get())
        .bind(since.map(to_db))
        .bind(after.map_or(0, |id| id.get()))
        .bind(up_to.get())
        .bind(limit)
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        rows.into_iter()
            .map(
                |(
                    id,
                    provider_id,
                    key,
                    location,
                    path,
                    category,
                    subject,
                    outcome,
                    tried_at,
                    received_at,
                    muted,
                )| {
                    Ok(LabelRow {
                        id: MailId::new(id),
                        provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
                        message_key: key.map(MessageKey::new).transpose().map_err(fail)?,
                        location: Location::from_stored(&location, path.as_deref())
                            .map_err(fail)?,
                        category: category.as_deref().map(category_from_code).transpose()?,
                        subject,
                        ai_outcome: outcome
                            .as_deref()
                            .map(|code| {
                                AiOutcome::from_code(code).ok_or_else(|| {
                                    RepositoryError("stored ai_outcome is invalid".into())
                                })
                            })
                            .transpose()?,
                        ai_tried_at: tried_at
                            .as_deref()
                            .map(|raw| {
                                from_db(raw)
                                    .ok_or_else(|| RepositoryError("stored time is invalid".into()))
                            })
                            .transpose()?,
                        received_at: from_db(&received_at)
                            .ok_or_else(|| RepositoryError("stored time is invalid".into()))?,
                        muted,
                    })
                },
            )
            .collect()
    }

    async fn last_id(&self, account: AccountId) -> Result<Option<MailId>, RepositoryError> {
        let id: Option<i64> = sqlx::query_scalar("SELECT MAX(id) FROM mails WHERE account_id = ?")
            .bind(account.get())
            .fetch_one(self.read())
            .await
            .map_err(fail)?;
        Ok(id.map(MailId::new))
    }

    async fn read_targets(&self, ids: &[MailId]) -> Result<Vec<ReadTarget>, RepositoryError> {
        type Row = (
            i64,
            i64,
            String,
            Option<String>,
            String,
            Option<bool>,
            Option<String>,
        );
        let sql = format!(
            "SELECT id, account_id, provider_id, message_key, subject, is_read, read_asked_at \
             FROM mails WHERE id IN ({}) ORDER BY id",
            vec!["?"; ids.len()].join(", ")
        );
        let mut query = sqlx::query_as::<_, Row>(&sql);
        for id in ids {
            query = query.bind(id.get());
        }
        let rows = query.fetch_all(self.read()).await.map_err(fail)?;
        rows.into_iter()
            .map(
                |(id, account, provider_id, key, subject, is_read, asked_at)| {
                    Ok(ReadTarget {
                        id: MailId::new(id),
                        account: AccountId::new(account),
                        provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
                        message_key: key.map(MessageKey::new).transpose().map_err(fail)?,
                        subject,
                        is_read,
                        read_asked_at: asked_at
                            .as_deref()
                            .map(|raw| {
                                from_db(raw)
                                    .ok_or_else(|| RepositoryError("stored time is invalid".into()))
                            })
                            .transpose()?,
                    })
                },
            )
            .collect()
    }

    async fn set_read(
        &self,
        id: MailId,
        read: bool,
        asked_at: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let changed =
            sqlx::query("UPDATE mails SET is_read = ?1 WHERE id = ?2 AND is_read IS NOT ?1")
                .bind(read)
                .bind(id.get())
                .execute(&mut *tx)
                .await
                .map_err(fail)?
                .rows_affected()
                > 0;
        sqlx::query("UPDATE mails SET read_set_at = ?, read_asked_at = ? WHERE id = ?")
            .bind(to_db(at))
            .bind(to_db(asked_at))
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        if changed {
            insert_entry(&mut tx, &audit).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(changed)
    }

    async fn label_target(&self, id: MailId) -> Result<Option<LabelTarget>, RepositoryError> {
        type Row = (
            String,
            String,
            Option<String>,
            Option<String>,
            bool,
            bool,
            Option<String>,
            bool,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT provider_id, location, folder_path, category, gone_since IS NOT NULL, \
             action_status IS 'pending', touched_at, \
             EXISTS (SELECT 1 FROM muted_threads AS muted \
             WHERE muted.account_id = mails.account_id AND muted.thread_id = mails.thread_id) \
             FROM mails WHERE id = ?",
        )
        .bind(id.get())
        .fetch_optional(self.read())
        .await
        .map_err(fail)?;
        row.map(
            |(provider_id, location, path, category, gone, pending, touched, muted)| {
                Ok(LabelTarget {
                    provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
                    location: Location::from_stored(&location, path.as_deref()).map_err(fail)?,
                    category: category.as_deref().map(category_from_code).transpose()?,
                    gone,
                    pending,
                    muted,
                    touched_at: touched
                        .as_deref()
                        .map(|raw| {
                            from_db(raw)
                                .ok_or_else(|| RepositoryError("stored time is invalid".into()))
                        })
                        .transpose()?,
                })
            },
        )
        .transpose()
    }

    async fn adopt_category(
        &self,
        id: MailId,
        expected: Option<Category>,
        key: TagKey,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let changed = sqlx::query(
            "UPDATE mails SET category = ?1, corrected_from = NULL, corrected_at = NULL, \
             ai_outcome = CASE WHEN ?2 IS NULL THEN 'adopted' ELSE ai_outcome END \
             WHERE id = ?3 AND category IS ?2",
        )
        .bind(key.as_str())
        .bind(expected.as_ref().map(category_code))
        .bind(id.get())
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

    async fn store_classification(
        &self,
        id: MailId,
        answer: StoredClassification,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let classification = answer.classification.as_ref();
        let usage = answer.usage.as_ref();
        let mut tx = self.write().begin().await.map_err(fail)?;
        let changed = sqlx::query(
            "UPDATE mails SET category = ?, priority = ?, needs_reply = ?, \
             is_phishing = is_phishing OR ?, \
             spam_confidence = ?, summary = ?, reason = ?, classified_at = ?, model = ?, \
             input_tokens = input_tokens + ?, output_tokens = output_tokens + ?, \
             billing = ?, ai_outcome = ?, corrected_from = NULL, corrected_at = NULL \
             WHERE id = ? AND category IS NULL",
        )
        .bind(category_code(&answer.category))
        .bind(classification.map(|c| c.priority.as_code()))
        .bind(classification.is_some_and(|c| c.needs_reply))
        .bind(classification.is_some_and(|c| c.is_phishing))
        .bind(classification.map(|c| i64::from(c.spam_confidence.get())))
        .bind(classification.map(|c| c.summary.as_str()))
        .bind(classification.map(|c| c.reason.as_str()))
        .bind(to_db(answer.classified_at))
        .bind(usage.and_then(|u| u.model.as_deref()))
        .bind(usage.map_or(0, |u| u.input_tokens as i64))
        .bind(usage.map_or(0, |u| u.output_tokens as i64))
        .bind(usage.map(|u| u.billing.as_code()))
        .bind(answer.ai_outcome.code())
        .bind(id.get())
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

    async fn remember_rejection(
        &self,
        id: MailId,
        outcome: AiOutcome,
        at: DateTime<Utc>,
        usage: Option<StoredUsage>,
    ) -> Result<bool, RepositoryError> {
        debug_assert!(
            matches!(outcome, AiOutcome::Rejected | AiOutcome::Failed),
            "remember_rejection takes Rejected or Failed, got {outcome:?}"
        );
        let usage = usage.as_ref();
        let changed = sqlx::query(
            "UPDATE mails SET ai_outcome = ?, ai_tried_at = ?, \
             input_tokens = input_tokens + ?, output_tokens = output_tokens + ? \
             WHERE id = ? AND category IS NULL",
        )
        .bind(outcome.code())
        .bind(to_db(at))
        .bind(usage.map_or(0, |u| u.input_tokens as i64))
        .bind(usage.map_or(0, |u| u.output_tokens as i64))
        .bind(id.get())
        .execute(self.write())
        .await
        .map_err(fail)?
        .rows_affected();
        Ok(changed > 0)
    }

    async fn reconcile(
        &self,
        id: MailId,
        expected: &Stored,
        update: &MailUpdate,
        reconcile_from: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let location = update.location.as_ref();
        let review = update.review.map(|r| r.code());
        let mut tx = self.write().begin().await.map_err(fail)?;
        let changed = sqlx::query(
            "UPDATE mails SET \
             location = CASE WHEN ?1 THEN ?2 ELSE location END, \
             folder_path = CASE WHEN ?1 THEN ?3 ELSE folder_path END, \
             is_read = COALESCE(?4, is_read), \
             provider_id = COALESCE(?5, provider_id), \
             message_key = COALESCE(?6, message_key), \
             review = COALESCE(?7, review), \
             review_at = CASE WHEN ?7 IS NULL THEN review_at ELSE ?8 END, \
             gone_since = CASE WHEN ?9 IS NULL THEN gone_since \
                               WHEN ?9 THEN ?8 ELSE NULL END \
             WHERE id = ?10 AND location = ?11 AND folder_path IS ?12 \
             AND provider_id = ?13 AND is_read IS ?14 \
             AND (touched_at IS NULL OR touched_at < ?15) \
             AND (moved_at IS NULL OR moved_at < ?15) \
             AND (?4 IS NULL OR read_set_at IS NULL OR read_set_at < ?15) \
             AND action_status IS NOT 'pending'",
        )
        .bind(location.is_some())
        .bind(location.map(|l| l.code()))
        .bind(
            location
                .and_then(|l| l.folder_path())
                .map(|p| p.to_path_string()),
        )
        .bind(update.is_read)
        .bind(update.provider_id.as_ref().map(|p| p.as_str()))
        .bind(update.message_key.as_ref().map(|k| k.as_str()))
        .bind(review)
        .bind(to_db(at))
        .bind(update.gone)
        .bind(id.get())
        .bind(expected.location.code())
        .bind(expected.location.folder_path().map(|p| p.to_path_string()))
        .bind(expected.provider_id.as_str())
        .bind(expected.is_read)
        .bind(to_db(reconcile_from))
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

    async fn prune(
        &self,
        id: MailId,
        expected_gone_since: DateTime<Utc>,
        reconcile_from: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        // The FTS delete trigger removes the search entry.
        let account: Option<i64> = sqlx::query_scalar(
            "DELETE FROM mails WHERE id = ?1 AND gone_since = ?2 \
             AND action_status IS NOT 'pending' \
             AND (touched_at IS NULL OR touched_at < ?3) \
             AND (moved_at IS NULL OR moved_at < ?3) \
             RETURNING account_id",
        )
        .bind(id.get())
        .bind(to_db(expected_gone_since))
        .bind(to_db(reconcile_from))
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(account) = account else {
            return Ok(false);
        };
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        // The row normally exists (a run is in progress); the mail's
        // account exists in this transaction, so the insert cannot dangle.
        sqlx::query(
            "INSERT INTO resync (account_id, pruned_total) VALUES (?, 1) \
             ON CONFLICT (account_id) DO UPDATE SET pruned_total = pruned_total + 1",
        )
        .bind(account)
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(true)
    }

    async fn repair_received_at(
        &self,
        id: MailId,
        received_at: DateTime<Utc>,
        floor: DateTime<Utc>,
        ceiling: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        // All sides are `to_db` text (fixed width, `Z`): the text
        // comparison orders them as instants.
        let changed = sqlx::query(
            "UPDATE mails SET received_at = ? WHERE id = ? \
             AND (received_at < ? OR received_at > ?)",
        )
        .bind(to_db(received_at))
        .bind(id.get())
        .bind(to_db(floor))
        .bind(to_db(ceiling))
        .execute(self.write())
        .await
        .map_err(fail)?
        .rows_affected();
        Ok(changed > 0)
    }

    async fn mark_gone(
        &self,
        id: MailId,
        at: DateTime<Utc>,
        expected_locked: (bool, bool),
    ) -> Result<bool, RepositoryError> {
        let changed = sqlx::query(
            "UPDATE mails SET gone_since = ? \
             WHERE id = ? AND gone_since IS NULL AND locked = ? AND locked_remote = ?",
        )
        .bind(to_db(at))
        .bind(id.get())
        .bind(expected_locked.0)
        .bind(expected_locked.1)
        .execute(self.write())
        .await
        .map_err(fail)?
        .rows_affected();
        Ok(changed > 0)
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
            ai_tried_at: None,
            action: Some(PlannedAction::Junk),
            action_status: Some(ActionStatus::Pending),
            action_origin: domain::ActionOrigin::ClaudeDecision,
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
    async fn lock_states_reads_the_trash_when_the_two_locks_differ() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store
            .record_action(id, result(Location::Trash, None), None)
            .await
            .unwrap();
        for (locked, remote) in [(true, false), (false, true)] {
            set_lock(&store, id, locked, remote).await;
            let states = store.lock_states(a, &[]).await.unwrap();
            assert_eq!(states.len(), 1, "{locked} {remote}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn set_locks_writes_and_audits_only_what_changes() {
        let (store, _dir, a) = store_with_account().await;
        let mut ids = Vec::new();
        for id in ["m1", "m2", "m3"] {
            ids.push(stored(&store, a, id).await);
        }
        set_lock(&store, ids[1], true, true).await;
        assert!(store.mark_gone(ids[2], t0(), (false, false)).await.unwrap());
        store.lock_refused(ids[0], 2).await.unwrap();
        let asked = |ids: &[MailId]| ids.iter().map(|id| (*id, lock_entry())).collect();
        assert_eq!(store.set_locks(asked(&ids), true, t0()).await.unwrap(), 1);
        assert_eq!(lock_columns(&store, ids[0]).await, (true, false));
        assert_eq!(lock_columns(&store, ids[1]).await, (true, true));
        assert_eq!(lock_columns(&store, ids[2]).await, (false, false));
        assert_eq!(audit_count(&store).await, 1);
        // In id order, without the gone one.
        let rows = store.lock_targets(&[ids[2], ids[1], ids[0]]).await.unwrap();
        let read: Vec<_> = rows
            .iter()
            .map(|r| (r.id, r.account, r.lock_tries, r.lock_changed_at))
            .collect();
        assert_eq!(read, [(ids[0], a, 0, Some(t0())), (ids[1], a, 0, None)]);
        store.close().await;
    }

    #[tokio::test]
    async fn set_locks_writes_nothing_when_an_entry_fails() {
        let (store, _dir, a) = store_with_account().await;
        let first = stored(&store, a, "m1").await;
        let second = stored(&store, a, "m2").await;
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             WHEN (SELECT COUNT(*) FROM audit) = 1 BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        let asked = vec![(first, lock_entry()), (second, lock_entry())];
        assert!(store.set_locks(asked, true, t0()).await.is_err());
        assert_eq!(lock_columns(&store, first).await, (false, false));
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn lock_targets_spans_more_than_one_chunk() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        let mut ids: Vec<_> = (1_000..1_999).map(MailId::new).collect();
        ids.push(id);
        let rows = store.lock_targets(&ids).await.unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [id]);
        store.close().await;
    }

    #[tokio::test]
    async fn lock_sent_leaves_our_lock_and_starts_the_refusals_again() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store.lock_refused(id, 2).await.unwrap();
        // Unlocked here while the mailbox took the lock.
        store.lock_sent(id, true, t0()).await.unwrap();
        let row = store.lock_targets(&[id]).await.unwrap().remove(0);
        assert_eq!((row.locked, row.locked_remote), (false, true));
        assert_eq!((row.lock_tries, row.lock_changed_at), (0, Some(t0())));
        store.close().await;
    }

    #[tokio::test]
    async fn a_lock_set_back_before_it_was_sent_is_still_to_be_sent() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        set_lock(&store, id, true, true).await;
        for locked in [false, true] {
            let asked = vec![(id, lock_entry())];
            assert_eq!(store.set_locks(asked, locked, t0()).await.unwrap(), 1);
            assert_eq!(lock_columns(&store, id).await, (locked, !locked));
        }
        store.close().await;
    }

    #[tokio::test]
    async fn a_pending_mail_carries_our_lock() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        for locked in [false, true] {
            set_lock(&store, id, locked, false).await;
            let row = store.pending_mail(id).await.unwrap().unwrap();
            assert_eq!(row.locked, locked);
        }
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
        assert_eq!(
            states[0].message_key,
            Some(MessageKey::new("<k1@example.test>").unwrap())
        );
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
    async fn refused_lock_pushes_are_counted_until_the_lock_is_mirrored() {
        async fn tries(store: &Store, a: AccountId) -> Vec<u32> {
            let states = store.lock_states(a, &[pid("m2")]).await.unwrap();
            states.iter().map(|s| s.lock_tries).collect()
        }
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        stored(&store, a, "m2").await;
        set_lock(&store, id, true, false).await;
        assert_eq!(tries(&store, a).await, [0, 0]);
        store.lock_refused(id, 3).await.unwrap();
        assert_eq!(tries(&store, a).await, [3, 0]);
        // A stale compare-and-set changes nothing.
        let stale = store.mirror_lock(id, (false, false), true, true, None);
        assert!(!stale.await.unwrap());
        assert_eq!(tries(&store, a).await, [3, 0]);
        let mirrored = store.mirror_lock(id, (true, false), true, true, None);
        assert!(mirrored.await.unwrap());
        assert_eq!(tries(&store, a).await, [0, 0]);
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

        let pending = store.pending(a, t0()).await.unwrap();
        assert_eq!(
            pending,
            vec![PendingMail {
                id: first,
                provider_id: pid("m1"),
                message_key: Some(MessageKey::new("<k1@example.test>").unwrap()),
                location: Location::Inbox,
                category: Some(TagKey::from_stored("spam").unwrap()),
                action: PlannedAction::Junk,
                subject: "Hello".into(),
                model: Some("model-a".into()),
                attempts: 0,
                locked: false,
                origin: ActionOrigin::ClaudeDecision,
                muted: false,
            }]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_deferred_action_is_pending_again_once_due() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store.defer_action(id, 2, at(1)).await.unwrap();

        let early = at(1) - chrono::TimeDelta::milliseconds(1);
        assert!(store.pending(a, early).await.unwrap().is_empty());
        let due = store.pending(a, at(1)).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!((due[0].id, due[0].attempts), (id, 2));
        // Nothing else moved: reconciliation still leaves the row out.
        assert_eq!(due[0].location, Location::Inbox);
        assert!(store.label_target(id).await.unwrap().unwrap().pending);
        assert_eq!(
            store.label_target(id).await.unwrap().unwrap().touched_at,
            None
        );
        store.close().await;
    }

    #[tokio::test]
    async fn only_a_pending_action_is_deferred() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store
            .record_action(id, result(Location::Junk, None), None)
            .await
            .unwrap();
        for id in [id, MailId::new(999)] {
            assert!(matches!(
                store.defer_action(id, 1, at(1)).await,
                Err(RecordError::NotFound)
            ));
        }
        assert!(store.pending(a, at(2)).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_clears_the_next_try() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        store.defer_action(id, 1, at(1)).await.unwrap();
        let next = "SELECT action_retry_at FROM mails";
        let before: Option<String> = sqlx::query_scalar(next)
            .fetch_one(store.read())
            .await
            .unwrap();
        assert!(before.is_some());
        store
            .record_action(id, result(Location::Junk, None), None)
            .await
            .unwrap();
        let after: Option<String> = sqlx::query_scalar(next)
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(after, None);
        store.close().await;
    }

    #[tokio::test]
    async fn a_pending_row_whose_tag_was_deleted_is_still_listed() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        let other = stored(&store, a, "m2").await;
        // What deleting the tag without moving its mails does.
        sqlx::query("UPDATE mails SET category = NULL WHERE id = ?")
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        let rows = store.pending(a, t0()).await.unwrap();
        let seen: Vec<_> = rows.iter().map(|r| (r.id, r.category.clone())).collect();
        let spam = TagKey::from_stored("spam").unwrap();
        assert_eq!(seen, [(id, None), (other, Some(spam))]);
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_turns_pending_into_simulated() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        assert_eq!(store.pending(a, t0()).await.unwrap().len(), 1);
        let mut simulated = result(Location::Inbox, None);
        simulated.status = ActionStatus::Simulated;
        store.record_action(id, simulated, None).await.unwrap();
        assert!(store.pending(a, t0()).await.unwrap().is_empty());
        store.close().await;
    }

    fn at(hours: i64) -> DateTime<Utc> {
        t0() + chrono::TimeDelta::hours(hours)
    }

    fn stored_of(provider: &str, location: Location, is_read: Option<bool>) -> Stored {
        Stored {
            provider_id: pid(provider),
            message_key: Some(MessageKey::new("<k1@example.test>").unwrap()),
            location,
            is_read,
            received_at: t0(),
            gone_since: None,
        }
    }

    fn to_junk() -> MailUpdate {
        MailUpdate {
            location: Some(Location::Junk),
            ..MailUpdate::default()
        }
    }

    async fn row_of(store: &Store, id: MailId) -> (String, Option<String>, Option<bool>, String) {
        sqlx::query_as("SELECT location, folder_path, is_read, provider_id FROM mails WHERE id = ?")
            .bind(id.get())
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    async fn column(store: &Store, id: MailId, name: &str) -> Option<String> {
        sqlx::query_scalar(&format!("SELECT {name} FROM mails WHERE id = ?"))
            .bind(id.get())
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    fn moved_audit(id: MailId) -> AuditEntry {
        AuditEntry::new(
            t0(),
            &Actor::mailbox(
                AccountId::new(1),
                &EmailAddress::parse("alice@example.test").unwrap(),
            ),
            Resource::Mail,
            AuditAction::Moved,
        )
        .resource_id(id.to_string())
    }

    /// Marks every stored row as applied, so reconciliation sees it.
    async fn settle_all(store: &Store) {
        sqlx::query("UPDATE mails SET action_status = 'applied'")
            .execute(store.write())
            .await
            .unwrap();
    }

    async fn settled(store: &Store, a: AccountId, id: &str) -> MailId {
        let id = stored(store, a, id).await;
        settle_all(store).await;
        id
    }

    async fn reconcile_at(
        store: &Store,
        id: MailId,
        expected: &Stored,
        update: &MailUpdate,
        audit: Option<AuditEntry>,
    ) -> bool {
        store
            .reconcile(id, expected, update, at(0), at(2), audit)
            .await
            .unwrap()
    }

    fn unclassified(account: AccountId, id: &str) -> NewMail {
        NewMail {
            category: None,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::NotAsked,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
            ..classified(account, id)
        }
    }

    async fn stored_plain(store: &Store, a: AccountId, id: &str) -> MailId {
        match store.insert(unclassified(a, id), None).await.unwrap() {
            Inserted::Stored(id) => id,
            other => panic!("{other:?}"),
        }
    }

    fn tag(key: &str) -> Category {
        Category::Tag(TagKey::from_stored(key).unwrap())
    }

    #[tokio::test]
    async fn label_rows_filters() {
        let (store, _dir, a) = store_with_account().await;
        let inbox = stored_plain(&store, a, "inbox").await;
        let archive = stored_plain(&store, a, "archive").await;
        let folder = stored_plain(&store, a, "folder").await;
        let junk = stored_plain(&store, a, "junk").await;
        let trash = stored_plain(&store, a, "trash").await;
        let gone = stored_plain(&store, a, "gone").await;
        let pending = stored(&store, a, "pending").await;
        let old = stored_plain(&store, a, "old").await;
        let other = AccountId::new(
            account(store.write(), "gmail", "bob@example.com")
                .await
                .unwrap(),
        );
        let foreign = stored_plain(&store, other, "foreign").await;
        for (id, location, path) in [
            (archive, "archive", None),
            (folder, "folder", Some("Work/Clients")),
            (junk, "junk", None),
            (trash, "trash", None),
        ] {
            sqlx::query("UPDATE mails SET location = ?, folder_path = ? WHERE id = ?")
                .bind(location)
                .bind(path)
                .bind(id.get())
                .execute(store.write())
                .await
                .unwrap();
        }
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(t0()))
            .bind(gone.get())
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE mails SET received_at = ? WHERE id = ?")
            .bind(to_db(t0() - chrono::TimeDelta::days(5)))
            .bind(old.get())
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE mails SET category = 'work' WHERE id = ?")
            .bind(junk.get())
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE mails SET category = 'unknown' WHERE id = ?")
            .bind(archive.get())
            .execute(store.write())
            .await
            .unwrap();
        let since = t0() - chrono::TimeDelta::days(1);
        let rows = store
            .label_rows(a, Some(since), None, MailId::new(i64::MAX), 100)
            .await
            .unwrap();
        let seen: Vec<_> = rows.iter().map(|r| (r.id, r.category.clone())).collect();
        assert_eq!(
            seen,
            [
                (inbox, None),
                (archive, Some(Category::Unknown)),
                (folder, None),
                (junk, Some(tag("work"))),
            ]
        );
        assert_eq!(
            rows[2].location.folder_path().unwrap().to_path_string(),
            "Work/Clients"
        );
        assert_eq!(rows[0].provider_id, pid("inbox"));
        assert_eq!(rows[0].subject, "Hello");
        assert!(rows[0].message_key.is_some());
        let _ = (pending, foreign);

        let first = store
            .label_rows(a, Some(since), None, MailId::new(i64::MAX), 2)
            .await
            .unwrap();
        assert_eq!(
            first.iter().map(|r| r.id).collect::<Vec<_>>(),
            [inbox, archive]
        );
        let second = store
            .label_rows(a, Some(since), Some(archive), MailId::new(i64::MAX), 2)
            .await
            .unwrap();
        assert_eq!(
            second.iter().map(|r| r.id).collect::<Vec<_>>(),
            [folder, junk]
        );
        assert!(
            store
                .label_rows(a, Some(since), Some(junk), MailId::new(i64::MAX), 2)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    /// A sent mail is never classified, so the label check has nothing to
    /// bring back for it (#30).
    #[tokio::test]
    async fn label_rows_skip_sent_mails() {
        let (store, _dir, a) = store_with_account().await;
        let inbox = stored_plain(&store, a, "inbox").await;
        let mut sent = unclassified(a, "sent");
        sent.meta.location = Location::Sent;
        sent.source = Location::Sent;
        let Inserted::Stored(_) = store.insert(sent, None).await.unwrap() else {
            panic!("the sent mail is not stored");
        };
        let rows = store
            .label_rows(a, None, None, MailId::new(i64::MAX), 100)
            .await
            .unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [inbox]);
        store.close().await;
    }

    #[tokio::test]
    async fn label_rows_without_since_reads_the_whole_index() {
        let (store, _dir, a) = store_with_account().await;
        let ancient = stored_plain(&store, a, "ancient").await;
        let recent = stored_plain(&store, a, "recent").await;
        let trash = stored_plain(&store, a, "trash").await;
        let gone = stored_plain(&store, a, "gone").await;
        let _pending = stored(&store, a, "pending").await;
        let now = t0();
        for (id, age) in [(ancient, 3650), (recent, 1), (trash, 3650), (gone, 3650)] {
            sqlx::query("UPDATE mails SET received_at = ? WHERE id = ?")
                .bind(to_db(now - chrono::TimeDelta::days(age)))
                .bind(id.get())
                .execute(store.write())
                .await
                .unwrap();
        }
        sqlx::query("UPDATE mails SET location = 'trash' WHERE id = ?")
            .bind(trash.get())
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(now))
            .bind(gone.get())
            .execute(store.write())
            .await
            .unwrap();
        let all = store
            .label_rows(a, None, None, MailId::new(i64::MAX), 100)
            .await
            .unwrap();
        let seen: Vec<_> = all.iter().map(|r| (r.id, r.received_at)).collect();
        assert_eq!(
            seen,
            [
                (ancient, now - chrono::TimeDelta::days(3650)),
                (recent, now - chrono::TimeDelta::days(1)),
            ]
        );
        let windowed = store
            .label_rows(
                a,
                Some(now - chrono::TimeDelta::days(30)),
                None,
                MailId::new(i64::MAX),
                100,
            )
            .await
            .unwrap();
        assert_eq!(windowed.iter().map(|r| r.id).collect::<Vec<_>>(), [recent]);
        store.close().await;
    }

    #[tokio::test]
    async fn label_rows_stops_at_up_to() {
        let (store, _dir, a) = store_with_account().await;
        let first = stored_plain(&store, a, "a").await;
        let second = stored_plain(&store, a, "b").await;
        let _third = stored_plain(&store, a, "c").await;
        let since = t0() - chrono::TimeDelta::days(1);
        let rows = store
            .label_rows(a, Some(since), None, second, 10)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            [first, second]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn last_id_is_the_largest_id_of_the_account() {
        let (store, _dir, a) = store_with_account().await;
        assert_eq!(store.last_id(a).await.unwrap(), None);
        stored_plain(&store, a, "a").await;
        let last = stored_plain(&store, a, "b").await;
        let other = AccountId::new(
            account(store.write(), "gmail", "bob@example.com")
                .await
                .unwrap(),
        );
        let foreign = stored_plain(&store, other, "c").await;
        assert!(foreign.get() > last.get());
        assert_eq!(store.last_id(a).await.unwrap(), Some(last));
        store.close().await;
    }

    #[tokio::test]
    async fn label_target_reads_the_current_row() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored_plain(&store, a, "m1").await;
        sqlx::query("UPDATE mails SET category = 'work' WHERE id = ?")
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        let expected = stored_of("m1", Location::Inbox, Some(false));
        let update = MailUpdate {
            location: Some(Location::Trash),
            provider_id: Some(pid("m9")),
            ..MailUpdate::default()
        };
        assert!(reconcile_at(&store, id, &expected, &update, None).await);
        let target = store.label_target(id).await.unwrap().unwrap();
        assert_eq!(
            target,
            LabelTarget {
                provider_id: pid("m9"),
                location: Location::Trash,
                category: Some(tag("work")),
                gone: false,
                pending: false,
                muted: false,
                touched_at: None,
            }
        );

        assert!(store.mark_gone(id, t0(), (false, false)).await.unwrap());
        assert!(store.label_target(id).await.unwrap().unwrap().gone);

        let pending = stored(&store, a, "pending").await;
        assert!(store.label_target(pending).await.unwrap().unwrap().pending);
        store
            .record_action(pending, result(Location::Junk, None), None)
            .await
            .unwrap();
        let target = store.label_target(pending).await.unwrap().unwrap();
        assert!(!target.pending);
        assert_eq!(target.touched_at, Some(t0()));

        assert_eq!(
            store.label_target(MailId::new(i64::MAX)).await.unwrap(),
            None
        );
        store.close().await;
    }

    #[tokio::test]
    async fn adopt_category_compare_and_set() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored_plain(&store, a, "m1").await;
        let work = TagKey::from_stored("work").unwrap();
        // A stale expectation changes nothing and writes no audit entry.
        assert!(
            !store
                .adopt_category(
                    id,
                    Some(Category::Unknown),
                    work.clone(),
                    Some(moved_entry(id))
                )
                .await
                .unwrap()
        );
        assert_eq!(column(&store, id, "category").await, None);
        assert_eq!(audit_count(&store).await, 0);
        // A never classified mail adopts the tag.
        assert!(
            store
                .adopt_category(id, None, work.clone(), Some(moved_entry(id)))
                .await
                .unwrap()
        );
        assert_eq!(
            column(&store, id, "category").await.as_deref(),
            Some("work")
        );
        assert_eq!(
            column(&store, id, "ai_outcome").await.as_deref(),
            Some("adopted")
        );
        assert_eq!(audit_count(&store).await, 1);
        // The category changed meanwhile: `Unknown` no longer matches.
        assert!(
            !store
                .adopt_category(
                    id,
                    Some(Category::Unknown),
                    tag_key("news"),
                    Some(moved_entry(id))
                )
                .await
                .unwrap()
        );
        assert_eq!(
            column(&store, id, "category").await.as_deref(),
            Some("work")
        );
        assert_eq!(audit_count(&store).await, 1);
        // A refusal adopts a tag and keeps its outcome.
        let refused = stored_plain(&store, a, "m2").await;
        sqlx::query("UPDATE mails SET category = 'unknown', ai_outcome = 'refused' WHERE id = ?")
            .bind(refused.get())
            .execute(store.write())
            .await
            .unwrap();
        assert!(
            store
                .adopt_category(refused, Some(Category::Unknown), work, None)
                .await
                .unwrap()
        );
        assert_eq!(
            column(&store, refused, "category").await.as_deref(),
            Some("work")
        );
        assert_eq!(
            column(&store, refused, "ai_outcome").await.as_deref(),
            Some("refused")
        );
        // A row that is gone is not found.
        assert!(
            !store
                .adopt_category(MailId::new(999), None, tag_key("work"), None)
                .await
                .unwrap()
        );
        store.close().await;
    }

    fn tag_key(key: &str) -> TagKey {
        TagKey::from_stored(key).unwrap()
    }

    #[tokio::test]
    async fn store_classification_only_when_unclassified() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored_plain(&store, a, "m1").await;
        sqlx::query("UPDATE mails SET input_tokens = 7, output_tokens = 3 WHERE id = ?")
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        let answer = StoredClassification {
            category: tag("spam"),
            classification: classified(a, "x").classification,
            classified_at: t0(),
            usage: classified(a, "x").usage,
            ai_outcome: AiOutcome::Classified,
        };
        assert!(
            store
                .store_classification(id, answer.clone(), Some(classified_entry()))
                .await
                .unwrap()
        );
        let row: (
            String,
            String,
            i64,
            i64,
            i64,
            String,
            String,
            String,
            i64,
            i64,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT category, priority, needs_reply, is_phishing, spam_confidence, summary, \
                 reason, model, input_tokens, output_tokens, billing, ai_outcome \
                 FROM mails WHERE id = ?",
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
                0,
                1,
                93,
                "A summary".into(),
                "A reason".into(),
                "model-a".into(),
                127,
                33,
                "api".into(),
                "classified".into()
            )
        );
        assert_eq!(column(&store, id, "classified_at").await, Some(to_db(t0())));
        assert_eq!(audit_count(&store).await, 1);
        // Categorised meanwhile: nothing changes, no audit entry.
        let mut other = answer;
        other.category = tag("news");
        assert!(
            !store
                .store_classification(id, other.clone(), Some(classified_entry()))
                .await
                .unwrap()
        );
        assert_eq!(
            column(&store, id, "category").await.as_deref(),
            Some("spam")
        );
        assert_eq!(audit_count(&store).await, 1);
        // A refusal is categorised too: it is not classified again.
        let refused = stored_plain(&store, a, "m2").await;
        sqlx::query("UPDATE mails SET category = 'unknown' WHERE id = ?")
            .bind(refused.get())
            .execute(store.write())
            .await
            .unwrap();
        assert!(
            !store
                .store_classification(refused, other, None)
                .await
                .unwrap()
        );
        store.close().await;
    }

    fn rejection_usage() -> Option<StoredUsage> {
        Some(StoredUsage {
            model: Some("model-b".into()),
            input_tokens: 10,
            output_tokens: 5,
            billing: Billing::Subscription,
        })
    }

    #[tokio::test]
    async fn remember_rejection_marks_an_uncategorised_mail() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored_plain(&store, a, "m1").await;
        sqlx::query("UPDATE mails SET input_tokens = 7, output_tokens = 3 WHERE id = ?")
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        let at = t0() + chrono::TimeDelta::hours(2);
        assert!(
            store
                .remember_rejection(id, AiOutcome::Rejected, at, rejection_usage())
                .await
                .unwrap()
        );
        type Row = (
            Option<String>,
            String,
            Option<String>,
            i64,
            i64,
            Option<String>,
            Option<String>,
        );
        let row: Row = sqlx::query_as(
            "SELECT category, ai_outcome, ai_tried_at, input_tokens, output_tokens, model, \
             billing FROM mails WHERE id = ?",
        )
        .bind(id.get())
        .fetch_one(store.read())
        .await
        .unwrap();
        // Model and billing are left alone: the mail stays unclassified.
        assert_eq!(
            row,
            (None, "rejected".into(), Some(to_db(at)), 17, 8, None, None)
        );
        assert_eq!(audit_count(&store).await, 0);
        // Given up later: the outcome and date are replaced, tokens added.
        let later = at + chrono::TimeDelta::hours(1);
        assert!(
            store
                .remember_rejection(id, AiOutcome::Failed, later, None)
                .await
                .unwrap()
        );
        assert_eq!(
            column(&store, id, "ai_outcome").await.as_deref(),
            Some("failed")
        );
        assert_eq!(column(&store, id, "ai_tried_at").await, Some(to_db(later)));
        let tokens: (i64, i64) =
            sqlx::query_as("SELECT input_tokens, output_tokens FROM mails WHERE id = ?")
                .bind(id.get())
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(tokens, (17, 8));
        store.close().await;
    }

    #[tokio::test]
    async fn remember_rejection_leaves_a_categorised_mail() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        assert!(
            !store
                .remember_rejection(id, AiOutcome::Rejected, t0(), rejection_usage())
                .await
                .unwrap()
        );
        let row: (String, String, Option<String>, i64, i64) = sqlx::query_as(
            "SELECT category, ai_outcome, ai_tried_at, input_tokens, output_tokens \
             FROM mails WHERE id = ?",
        )
        .bind(id.get())
        .fetch_one(store.read())
        .await
        .unwrap();
        assert_eq!(row, ("spam".into(), "classified".into(), None, 120, 30));
        store.close().await;
    }

    #[tokio::test]
    async fn remember_rejection_unknown_id() {
        let (store, _dir, _a) = store_with_account().await;
        assert!(
            !store
                .remember_rejection(MailId::new(999), AiOutcome::Failed, t0(), None)
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn label_rows_carries_the_outcome_and_date() {
        let (store, _dir, a) = store_with_account().await;
        let remembered = stored_plain(&store, a, "m1").await;
        let fresh = stored_plain(&store, a, "m2").await;
        let at = t0() + chrono::TimeDelta::hours(2);
        assert!(
            store
                .remember_rejection(remembered, AiOutcome::Rejected, at, None)
                .await
                .unwrap()
        );
        let rows = store
            .label_rows(
                a,
                Some(t0() - chrono::TimeDelta::days(1)),
                None,
                MailId::new(i64::MAX),
                10,
            )
            .await
            .unwrap();
        let seen: Vec<_> = rows
            .iter()
            .map(|r| (r.id, r.ai_outcome, r.ai_tried_at))
            .collect();
        assert_eq!(
            seen,
            [
                (remembered, Some(AiOutcome::Rejected), Some(at)),
                (fresh, Some(AiOutcome::NotAsked), None),
            ]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn label_rows_reads_a_missing_outcome_as_none() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored_plain(&store, a, "m1").await;
        // A mail stored before outcomes were recorded (migration 0009).
        sqlx::query("UPDATE mails SET ai_outcome = NULL WHERE id = ?")
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        let rows = store
            .label_rows(
                a,
                Some(t0() - chrono::TimeDelta::days(1)),
                None,
                MailId::new(i64::MAX),
                10,
            )
            .await
            .unwrap();
        assert_eq!(rows[0].ai_outcome, None);
        store.close().await;
    }

    #[tokio::test]
    async fn insert_stores_ai_tried_at() {
        let (store, _dir, a) = store_with_account().await;
        let at = t0() + chrono::TimeDelta::minutes(5);
        let mail = NewMail {
            ai_outcome: AiOutcome::Rejected,
            ai_tried_at: Some(at),
            ..unclassified(a, "m1")
        };
        let Inserted::Stored(id) = store.insert(mail, None).await.unwrap() else {
            panic!("not stored");
        };
        assert_eq!(column(&store, id, "ai_tried_at").await, Some(to_db(at)));
        let plain = stored_plain(&store, a, "m2").await;
        assert_eq!(column(&store, plain, "ai_tried_at").await, None);
        store.close().await;
    }

    #[tokio::test]
    async fn inventory_rows_pages_by_id_skips_pending_keeps_gone() {
        let (store, _dir, a) = store_with_account().await;
        let m1 = stored(&store, a, "m1").await;
        let _pending = stored(&store, a, "m2").await;
        let m3 = stored(&store, a, "m3").await;
        let m4 = stored(&store, a, "m4").await;
        sqlx::query("UPDATE mails SET action_status = 'applied' WHERE id != ?")
            .bind(_pending.get())
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(t0()))
            .bind(m3.get())
            .execute(store.write())
            .await
            .unwrap();
        let ids = |rows: Vec<ReconcileRow>| rows.iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(store.inventory_rows(a, None, 1).await.unwrap()), [m1]);
        let second = store.inventory_rows(a, Some(m1), 1).await.unwrap();
        assert!(second[0].stored.is_gone());
        assert_eq!(second[0].stored.gone_since, Some(t0()));
        assert_eq!(ids(second), [m3]);
        let third = store.inventory_rows(a, Some(m3), 1).await.unwrap();
        assert_eq!(ids(third), [m4]);
        assert!(
            store
                .inventory_rows(a, Some(m4), 1)
                .await
                .unwrap()
                .is_empty()
        );
        // Another account sees nothing.
        let other = AccountId::new(a.get() + 1);
        assert!(
            store
                .inventory_rows(other, None, 10)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_rows_reads_listed_ids_over_500() {
        let (store, _dir, a) = store_with_account().await;
        for i in 0..600 {
            stored(&store, a, &format!("m{i}")).await;
        }
        settle_all(&store).await;
        // Received before `since`: only the listing brings them in.
        let listed: Vec<_> = (0..600).map(|i| pid(&format!("m{i}"))).collect();
        let rows = store.reconcile_rows(a, at(1), &listed).await.unwrap();
        assert_eq!(rows.len(), 600);
        let row = rows
            .iter()
            .find(|r| r.stored.provider_id == pid("m550"))
            .unwrap();
        assert_eq!(row.subject, "Hello");
        assert_eq!(row.stored, stored_of("m550", Location::Inbox, Some(false)));
        assert_eq!(row.touched_at, None);
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_rows_skips_pending_and_old_unlisted() {
        let (store, _dir, a) = store_with_account().await;
        let old = settled(&store, a, "old").await;
        stored(&store, a, "pending").await;

        // Received before `since`, unlisted: absent.
        assert!(
            store
                .reconcile_rows(a, at(1), &[])
                .await
                .unwrap()
                .is_empty()
        );
        // The same row listed is present; the pending row never is.
        let listed = [pid("old"), pid("pending")];
        let rows = store.reconcile_rows(a, at(1), &listed).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, old);
        // Within the window, unlisted: present.
        let rows = store.reconcile_rows(a, t0(), &[]).await.unwrap();
        assert_eq!(rows.len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_rows_skips_rows_outside_the_listed_folders() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        sqlx::query("UPDATE mails SET location = 'archive' WHERE id = ?")
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.reconcile_rows(a, t0(), &[]).await.unwrap().is_empty());
        assert_eq!(
            store
                .reconcile_rows(a, t0(), &[pid("m1")])
                .await
                .unwrap()
                .len(),
            1
        );
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_rows_skips_gone_unless_listed() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(t0()))
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.reconcile_rows(a, t0(), &[]).await.unwrap().is_empty());
        let rows = store.reconcile_rows(a, t0(), &[pid("m1")]).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].stored.is_gone());
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_rows_come_newest_first_for_one_account() {
        let (store, _dir, a) = store_with_account().await;
        let older = settled(&store, a, "m1").await;
        let newer = settled(&store, a, "m2").await;
        sqlx::query("UPDATE mails SET received_at = ? WHERE id = ?")
            .bind(to_db(at(1)))
            .bind(newer.get())
            .execute(store.write())
            .await
            .unwrap();
        let other = AccountId::new(
            account(store.write(), "gmail", "bob@example.test")
                .await
                .unwrap(),
        );
        stored(&store, other, "m3").await;
        settle_all(&store).await;
        let rows = store.reconcile_rows(a, t0(), &[pid("m3")]).await.unwrap();
        let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![newer, older]);
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_writes_and_audits_in_one_transaction() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        let expected = stored_of("m1", Location::Inbox, Some(false));
        let update = MailUpdate {
            is_read: Some(true),
            ..to_junk()
        };
        assert!(reconcile_at(&store, id, &expected, &update, Some(moved_audit(id))).await);
        let row = row_of(&store, id).await;
        assert_eq!(row, ("junk".into(), None, Some(true), "m1".into()));
        let moved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit WHERE action = 'moved'")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(moved, 1);
        assert_eq!(column(&store, id, "touched_at").await, None);
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_rolls_back_when_the_audit_fails() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        fail_audit(&store).await;
        let expected = stored_of("m1", Location::Inbox, Some(false));
        let done = store
            .reconcile(
                id,
                &expected,
                &to_junk(),
                at(0),
                at(2),
                Some(moved_audit(id)),
            )
            .await;
        assert!(done.is_err());
        assert_eq!(row_of(&store, id).await.0, "inbox");
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_writes_a_folder_provider_id_and_key() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        let folder = Location::Folder(FolderPath::parse("Clients/Acme").unwrap());
        let update = MailUpdate {
            location: Some(folder),
            provider_id: Some(pid("m9")),
            message_key: Some(MessageKey::new("<k9@example.test>").unwrap()),
            ..MailUpdate::default()
        };
        let expected = stored_of("m1", Location::Inbox, Some(false));
        assert!(reconcile_at(&store, id, &expected, &update, None).await);
        let row = row_of(&store, id).await;
        assert_eq!(
            row,
            (
                "folder".into(),
                Some("Clients/Acme".into()),
                Some(false),
                "m9".into()
            )
        );
        assert_eq!(
            column(&store, id, "message_key").await.as_deref(),
            Some("<k9@example.test>")
        );
        // Leaving the folder clears its path.
        let expected = Stored {
            provider_id: pid("m9"),
            location: Location::Folder(FolderPath::parse("Clients/Acme").unwrap()),
            ..expected
        };
        let back = MailUpdate {
            location: Some(Location::Inbox),
            ..MailUpdate::default()
        };
        assert!(reconcile_at(&store, id, &expected, &back, None).await);
        assert_eq!(row_of(&store, id).await.1, None);
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_refuses_a_stale_version() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        // Each guarded field in turn differs from the stored row.
        let stale = [
            stored_of("m1", Location::Junk, Some(false)),
            stored_of("m1", Location::Inbox, Some(true)),
            stored_of("m1", Location::Inbox, None),
            stored_of("other", Location::Inbox, Some(false)),
            stored_of(
                "m1",
                Location::Folder(FolderPath::parse("Work").unwrap()),
                Some(false),
            ),
        ];
        for expected in stale {
            let done = reconcile_at(&store, id, &expected, &to_junk(), Some(moved_audit(id))).await;
            assert!(!done, "{expected:?}");
        }
        assert_eq!(row_of(&store, id).await.0, "inbox");
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_matches_an_unknown_read_state() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        sqlx::query("UPDATE mails SET is_read = NULL")
            .execute(store.write())
            .await
            .unwrap();
        let expected = stored_of("m1", Location::Inbox, None);
        let update = MailUpdate {
            is_read: Some(true),
            ..MailUpdate::default()
        };
        assert!(reconcile_at(&store, id, &expected, &update, None).await);
        assert_eq!(row_of(&store, id).await.2, Some(true));
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_refuses_a_pending_row() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        let expected = stored_of("m1", Location::Inbox, Some(false));
        assert!(!reconcile_at(&store, id, &expected, &to_junk(), None).await);
        assert_eq!(row_of(&store, id).await.0, "inbox");
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_refuses_a_touched_row() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        let mut moved = result(Location::Inbox, None);
        moved.provider_id = pid("m1");
        moved.at = at(1);
        store.record_action(id, moved, None).await.unwrap();
        let expected = stored_of("m1", Location::Inbox, Some(false));
        let audit = Some(moved_audit(id));
        // Reconciliation began before the server's write: refused.
        let done = store
            .reconcile(id, &expected, &to_junk(), at(0), at(2), audit.clone())
            .await
            .unwrap();
        assert!(!done);
        assert_eq!(audit_count(&store).await, 0);
        // It began after: allowed.
        let done = store
            .reconcile(id, &expected, &to_junk(), at(2), at(3), audit)
            .await
            .unwrap();
        assert!(done);
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_sets_and_clears_gone_since() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        let expected = stored_of("m1", Location::Inbox, Some(false));
        let gone = MailUpdate {
            gone: Some(true),
            ..MailUpdate::default()
        };
        assert!(reconcile_at(&store, id, &expected, &gone, None).await);
        assert_eq!(column(&store, id, "gone_since").await, Some(to_db(at(2))));
        let back = MailUpdate {
            gone: Some(false),
            ..MailUpdate::default()
        };
        assert!(reconcile_at(&store, id, &expected, &back, None).await);
        assert_eq!(column(&store, id, "gone_since").await, None);
        // `None` leaves it alone.
        assert!(reconcile_at(&store, id, &expected, &gone, None).await);
        assert!(reconcile_at(&store, id, &expected, &to_junk(), None).await);
        assert_eq!(column(&store, id, "gone_since").await, Some(to_db(at(2))));
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_rescue_sets_review_at() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        sqlx::query("UPDATE mails SET location = 'junk'")
            .execute(store.write())
            .await
            .unwrap();
        let expected = stored_of("m1", Location::Junk, Some(false));
        let update = MailUpdate {
            location: Some(Location::Inbox),
            review: Some(Review::Rescued),
            ..MailUpdate::default()
        };
        assert!(reconcile_at(&store, id, &expected, &update, None).await);
        assert_eq!(
            column(&store, id, "review").await.as_deref(),
            Some("rescued")
        );
        assert_eq!(column(&store, id, "review_at").await, Some(to_db(at(2))));
        // An update without a review keeps it.
        let expected = stored_of("m1", Location::Inbox, Some(false));
        let read = MailUpdate {
            is_read: Some(true),
            ..MailUpdate::default()
        };
        assert!(reconcile_at(&store, id, &expected, &read, None).await);
        assert_eq!(
            column(&store, id, "review").await.as_deref(),
            Some("rescued")
        );
        assert_eq!(column(&store, id, "review_at").await, Some(to_db(at(2))));
        store.close().await;
    }

    #[tokio::test]
    async fn record_action_sets_touched_at() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        assert_eq!(column(&store, id, "touched_at").await, None);
        store
            .record_action(id, result(Location::Junk, None), None)
            .await
            .unwrap();
        assert_eq!(column(&store, id, "touched_at").await, Some(to_db(t0())));
        store.close().await;
    }

    #[tokio::test]
    async fn lock_states_skips_gone_rows() {
        let (store, _dir, a) = store_with_account().await;
        let id = stored(&store, a, "m1").await;
        set_lock(&store, id, true, true).await;
        sqlx::query("UPDATE mails SET gone_since = ?")
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        assert!(store.lock_states(a, &[pid("m1")]).await.unwrap().is_empty());
        store.close().await;
    }

    fn pruned_entry(id: MailId) -> AuditEntry {
        AuditEntry::new(
            at(20),
            &Actor::system(domain::SystemTask::Prune),
            Resource::Mail,
            AuditAction::Pruned,
        )
        .resource_id(id.to_string())
        .resource_label("Hello")
    }

    async fn set_gone(store: &Store, id: MailId, since: DateTime<Utc>) {
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(since))
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
    }

    async fn pruned_total(store: &Store) -> Option<i64> {
        sqlx::query_scalar("SELECT pruned_total FROM resync")
            .fetch_optional(store.read())
            .await
            .unwrap()
    }

    async fn search(store: &Store, query: &str) -> Vec<i64> {
        sqlx::query_scalar("SELECT rowid FROM mails_fts WHERE mails_fts MATCH ?")
            .bind(query)
            .fetch_all(store.read())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn prune_removes_row_fts_entry_writes_audit_and_counts_total() {
        use ports::ResyncRepository;
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_gone(&store, id, at(1)).await;
        assert_eq!(search(&store, "Hello").await, vec![id.get()]);
        let done = store
            .prune(id, at(1), at(15), pruned_entry(id))
            .await
            .unwrap();
        assert!(done);
        assert_eq!(mail_count(&store).await, 0);
        assert!(search(&store, "Hello").await.is_empty());
        let row: (String, String, Option<String>, Option<String>) =
            sqlx::query_as("SELECT action, actor, actor_id, resource_id FROM audit")
                .fetch_one(store.read())
                .await
                .unwrap();
        assert_eq!(
            row,
            (
                "pruned".into(),
                "system".into(),
                Some("prune".into()),
                Some(id.to_string())
            )
        );
        assert_eq!(pruned_total(&store).await, Some(1));
        // No status written yet: the state shows no prune.
        assert_eq!(store.get(a).await.unwrap().prune, None);
        // A second removal adds to the existing row.
        let other = settled(&store, a, "m2").await;
        set_gone(&store, other, at(1)).await;
        assert!(
            store
                .prune(other, at(1), at(15), pruned_entry(other))
                .await
                .unwrap()
        );
        assert_eq!(pruned_total(&store).await, Some(2));
        store.close().await;
    }

    #[tokio::test]
    async fn prune_refuses_each_guard() {
        let (store, _dir, a) = store_with_account().await;
        // Another `gone_since`.
        let id = settled(&store, a, "m1").await;
        set_gone(&store, id, at(2)).await;
        assert!(
            !store
                .prune(id, at(1), at(15), pruned_entry(id))
                .await
                .unwrap()
        );
        // Not gone at all.
        let back = settled(&store, a, "m2").await;
        assert!(
            !store
                .prune(back, at(1), at(15), pruned_entry(back))
                .await
                .unwrap()
        );
        // Pending.
        let pending = stored(&store, a, "m3").await;
        set_gone(&store, pending, at(1)).await;
        assert!(
            !store
                .prune(pending, at(1), at(15), pruned_entry(pending))
                .await
                .unwrap()
        );
        // Touched at or after `reconcile_from`.
        let touched = stored(&store, a, "m4").await;
        let mut moved = result(Location::Inbox, None);
        moved.provider_id = pid("m4");
        moved.at = at(15);
        store.record_action(touched, moved, None).await.unwrap();
        set_gone(&store, touched, at(1)).await;
        assert!(
            !store
                .prune(touched, at(1), at(15), pruned_entry(touched))
                .await
                .unwrap()
        );
        assert_eq!(mail_count(&store).await, 4);
        assert_eq!(audit_count(&store).await, 0);
        assert_eq!(pruned_total(&store).await, None);
        // Touched before `reconcile_from`: removed.
        assert!(
            store
                .prune(touched, at(1), at(16), pruned_entry(touched))
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn prune_rolls_back_when_the_audit_fails() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_gone(&store, id, at(1)).await;
        fail_audit(&store).await;
        assert!(
            store
                .prune(id, at(1), at(15), pruned_entry(id))
                .await
                .is_err()
        );
        assert_eq!(mail_count(&store).await, 1);
        assert_eq!(pruned_total(&store).await, None);
        store.close().await;
    }

    #[tokio::test]
    async fn mark_gone_sets_once_and_checks_lock_state() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_lock(&store, id, false, true).await;
        assert!(!store.mark_gone(id, at(3), (false, false)).await.unwrap());
        assert_eq!(column(&store, id, "gone_since").await, None);
        assert!(store.mark_gone(id, at(3), (false, true)).await.unwrap());
        assert_eq!(column(&store, id, "gone_since").await, Some(to_db(at(3))));
        assert!(!store.mark_gone(id, at(4), (false, true)).await.unwrap());
        assert_eq!(column(&store, id, "gone_since").await, Some(to_db(at(3))));
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn set_read_keeps_its_date_and_audits_only_a_change() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        let entry = || moved_audit(id);
        assert!(
            store
                .set_read(id, true, at(1), at(3), entry())
                .await
                .unwrap()
        );
        assert_eq!(row_of(&store, id).await.2, Some(true));
        assert_eq!(audit_count(&store).await, 1);
        assert!(
            !store
                .set_read(id, true, at(1), at(4), entry())
                .await
                .unwrap()
        );
        assert_eq!(column(&store, id, "read_set_at").await, Some(to_db(at(4))));
        assert_eq!(audit_count(&store).await, 1);
        // The label check takes `touched_at` for a label written.
        assert_eq!(column(&store, id, "touched_at").await, None);
        sqlx::query("UPDATE mails SET is_read = NULL")
            .execute(store.write())
            .await
            .unwrap();
        assert!(
            store
                .set_read(id, true, at(1), at(4), entry())
                .await
                .unwrap()
        );
        assert_eq!(audit_count(&store).await, 2);
        let unknown = MailId::new(999);
        assert!(
            !store
                .set_read(unknown, true, at(1), at(4), entry())
                .await
                .unwrap()
        );
        assert_eq!(audit_count(&store).await, 2);
        store.close().await;
    }

    #[tokio::test]
    async fn read_targets_returns_the_known_ids() {
        let (store, _dir, a) = store_with_account().await;
        let first = settled(&store, a, "m1").await;
        let second = settled(&store, a, "m2").await;
        settled(&store, a, "m3").await;
        let ids = [second, MailId::new(999), first];
        let targets = store.read_targets(&ids).await.unwrap();
        let found: Vec<_> = targets.iter().map(|t| (t.id, t.account)).collect();
        assert_eq!(found, [(first, a), (second, a)]);
        assert_eq!(targets[1].provider_id, pid("m2"));
        let key = MessageKey::new("<k1@example.test>").unwrap();
        assert_eq!(targets[1].message_key, Some(key));
        assert_eq!(targets[1].read_asked_at, None);
        let entry = moved_audit(second);
        store
            .set_read(second, true, at(3), at(4), entry)
            .await
            .unwrap();
        let marked = store.read_targets(&[second]).await.unwrap().remove(0);
        assert_eq!(
            (marked.is_read, marked.read_asked_at),
            (Some(true), Some(at(3)))
        );
        assert!(store.read_targets(&[]).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_listing_older_than_set_read_does_not_undo_it() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        // `reconcile_at` reads a listing asked for at `at(0)`.
        let stored = stored_of("m1", Location::Inbox, Some(true));
        let unread = MailUpdate {
            is_read: Some(false),
            ..MailUpdate::default()
        };
        store
            .set_read(id, true, at(1), at(0), moved_audit(id))
            .await
            .unwrap();
        assert!(!reconcile_at(&store, id, &stored, &unread, None).await);
        // A move alone is still taken.
        assert!(reconcile_at(&store, id, &stored, &to_junk(), None).await);
        let stored = stored_of("m1", Location::Junk, Some(true));
        let before = at(0) - chrono::TimeDelta::milliseconds(1);
        store
            .set_read(id, true, at(1), before, moved_audit(id))
            .await
            .unwrap();
        assert!(reconcile_at(&store, id, &stored, &unread, None).await);
        store.close().await;
    }

    async fn set_received(store: &Store, id: MailId, stored: &str) {
        sqlx::query("UPDATE mails SET received_at = ? WHERE id = ?")
            .bind(stored)
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
    }

    fn day(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    #[tokio::test]
    async fn repair_received_at_rewrites_a_row_below_the_floor() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_received(&store, id, "1970-01-01T00:00:00.000Z").await;
        let changed = store
            .repair_received_at(
                id,
                day(2026, 1, 1),
                domain::received_floor(),
                day(2026, 6, 1),
            )
            .await
            .unwrap();
        assert!(changed);
        assert_eq!(
            column(&store, id, "received_at").await.as_deref(),
            Some("2026-01-01T00:00:00.000Z")
        );
        assert_eq!(audit_count(&store).await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn repair_received_at_leaves_a_plausible_row() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_received(&store, id, "2025-12-31T00:00:00.000Z").await;
        let changed = store
            .repair_received_at(
                id,
                day(2026, 1, 1),
                domain::received_floor(),
                day(2026, 6, 1),
            )
            .await
            .unwrap();
        assert!(!changed);
        assert_eq!(
            column(&store, id, "received_at").await.as_deref(),
            Some("2025-12-31T00:00:00.000Z")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn repair_received_at_leaves_a_row_at_the_floor() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_received(&store, id, "2000-01-01T00:00:00.000Z").await;
        let changed = store
            .repair_received_at(
                id,
                day(2026, 1, 1),
                domain::received_floor(),
                day(2026, 6, 1),
            )
            .await
            .unwrap();
        assert!(!changed);
        assert_eq!(
            column(&store, id, "received_at").await.as_deref(),
            Some("2000-01-01T00:00:00.000Z")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn repair_received_at_rewrites_a_row_above_the_ceiling() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_received(&store, id, "2026-07-01T00:00:00.000Z").await;
        let changed = store
            .repair_received_at(
                id,
                day(2026, 1, 1),
                domain::received_floor(),
                day(2026, 6, 1),
            )
            .await
            .unwrap();
        assert!(changed);
        assert_eq!(
            column(&store, id, "received_at").await.as_deref(),
            Some("2026-01-01T00:00:00.000Z")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn repair_received_at_leaves_a_row_at_the_ceiling() {
        let (store, _dir, a) = store_with_account().await;
        let id = settled(&store, a, "m1").await;
        set_received(&store, id, "2026-06-01T00:00:00.000Z").await;
        let changed = store
            .repair_received_at(
                id,
                day(2026, 1, 1),
                domain::received_floor(),
                day(2026, 6, 1),
            )
            .await
            .unwrap();
        assert!(!changed);
        assert_eq!(
            column(&store, id, "received_at").await.as_deref(),
            Some("2026-06-01T00:00:00.000Z")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn repair_received_at_on_an_unknown_id_is_false() {
        let (store, _dir, _a) = store_with_account().await;
        let changed = store
            .repair_received_at(
                MailId::new(42),
                day(2026, 1, 1),
                domain::received_floor(),
                day(2026, 6, 1),
            )
            .await
            .unwrap();
        assert!(!changed);
        store.close().await;
    }

    fn thread(raw: &str) -> ThreadId {
        ThreadId::new(raw).unwrap()
    }

    fn mute_entry() -> AuditEntry {
        let actor = Actor::system(domain::SystemTask::Sync);
        AuditEntry::new(t0(), &actor, Resource::Mail, AuditAction::Muted)
    }

    async fn mute(store: &Store, account: AccountId, raw: &str, muted: bool) -> bool {
        store
            .set_muted(account, &thread(raw), muted, t0(), mute_entry())
            .await
            .unwrap()
    }

    /// An unclassified mail of the conversation `raw`.
    fn in_thread(account: AccountId, id: &str, raw: Option<&str>) -> NewMail {
        let mut mail = unclassified(account, id);
        mail.meta.thread = raw.map(thread);
        mail
    }

    #[tokio::test]
    async fn a_conversation_is_muted_for_its_account_and_audited_once() {
        let (store, _dir, a) = store_with_account().await;
        let b = account(store.write(), "gmail", "bob@example.test").await;
        let b = AccountId::new(b.unwrap());
        assert!(!mute(&store, a, "t1", false).await);
        assert!(mute(&store, a, "t1", true).await);
        assert!(!mute(&store, a, "t1", true).await);
        assert!(store.is_muted(a, &thread("t1")).await.unwrap());
        assert!(!store.is_muted(b, &thread("t1")).await.unwrap());
        assert!(!store.is_muted(a, &thread("t2")).await.unwrap());
        assert!(mute(&store, a, "t1", false).await);
        assert!(!store.is_muted(a, &thread("t1")).await.unwrap());
        let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM audit")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(entries, 2);
        // Removed meanwhile.
        assert!(!mute(&store, AccountId::new(99), "t1", true).await);
    }

    #[tokio::test]
    async fn a_mute_whose_audit_fails_is_not_written() {
        let (store, _dir, a) = store_with_account().await;
        fail_audit(&store).await;
        let t1 = thread("t1");
        let muted = store.set_muted(a, &t1, true, t0(), mute_entry()).await;
        assert!(muted.is_err());
        assert!(!store.is_muted(a, &thread("t1")).await.unwrap());
    }

    #[tokio::test]
    async fn the_conversation_of_a_mail() {
        let (store, _dir, a) = store_with_account().await;
        for raw in [Some("t1"), None] {
            let mail = in_thread(a, raw.unwrap_or("none"), raw);
            let subject = mail.meta.subject.clone();
            let Inserted::Stored(id) = store.insert(mail, None).await.unwrap() else {
                panic!("not stored");
            };
            let expected = MailConversation {
                account: a,
                thread: raw.map(thread),
                subject,
            };
            assert_eq!(store.conversation(id).await.unwrap(), Some(expected));
        }
        assert_eq!(store.conversation(MailId::new(99)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_insert_that_finds_its_conversation_muted_writes_nothing() {
        let (store, _dir, a) = store_with_account().await;
        mute(&store, a, "t1", true).await;
        let audited = || Some(mute_entry());
        let mail = in_thread(a, "m1", Some("t1"));
        let refused = store.insert_unless_muted(mail.clone(), audited()).await;
        assert_eq!(refused.unwrap(), None);
        assert!(!store.exists(a, &mail.meta.provider_id).await.unwrap());
        for (id, raw) in [("m2", Some("t2")), ("m3", None)] {
            let stored = store.insert_unless_muted(in_thread(a, id, raw), None).await;
            assert!(matches!(stored.unwrap(), Some(Inserted::Stored(_))), "{id}");
        }
        // The write pool holds no transaction, and the caller may insist.
        let stored = store.insert(mail, audited()).await.unwrap();
        assert!(matches!(stored, Inserted::Stored(_)));
    }

    #[tokio::test]
    async fn a_pending_mail_says_who_asked_and_whether_it_is_muted_now() {
        let (store, _dir, a) = store_with_account().await;
        let mut mail = in_thread(a, "m1", Some("t1"));
        mail.action = Some(PlannedAction::Archive);
        mail.action_status = Some(ActionStatus::Pending);
        mail.action_origin = ActionOrigin::Mute;
        let Inserted::Stored(id) = store.insert(mail, None).await.unwrap() else {
            panic!("not stored");
        };
        for muted in [true, false] {
            mute(&store, a, "t1", muted).await;
            let row = store.pending_mail(id).await.unwrap().unwrap();
            assert_eq!((row.origin, row.muted), (ActionOrigin::Mute, muted));
            assert_eq!(row.category, None);
            let target = store.label_target(id).await.unwrap().unwrap();
            assert_eq!(target.muted, muted);
        }
        let origin = column(&store, id, "action_origin").await;
        assert_eq!(origin.as_deref(), Some("mute"));
    }

    #[tokio::test]
    async fn the_label_check_sees_the_muted_mails_and_no_action_has_no_origin() {
        let (store, _dir, a) = store_with_account().await;
        for (id, raw) in [("m1", Some("t1")), ("m2", Some("t2")), ("m3", None)] {
            store.insert(in_thread(a, id, raw), None).await.unwrap();
        }
        mute(&store, a, "t1", true).await;
        let rows = store.label_rows(a, None, None, MailId::new(9), 10).await;
        let muted: Vec<bool> = rows.unwrap().iter().map(|row| row.muted).collect();
        assert_eq!(muted, [true, false, false]);
        assert_eq!(column(&store, MailId::new(1), "action_origin").await, None);
    }
}
