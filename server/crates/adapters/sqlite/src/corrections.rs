//! `CorrectionRepository` over SQLite: what the user corrects in the sorting
//! of a mail, and what they leave out of the statistics.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use domain::{
    AccountId, AuditEntry, Correction, MailId, MessageKey, ProviderMailId, Sorting, TagKey,
};
use ports::{CorrectionRepository, CorrectionSubject, RepositoryError, TagCorrected};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::audit::insert_entry;
use crate::mails::{category_code, category_from_code};
use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

/// The planned action, once a move Claude had not applied yet is dropped:
/// the user corrected the mail where it is. The archiving of a mute stays.
const KEPT_ACTION: &str = "CASE WHEN action_status = 'pending' \
     AND action_origin = 'claude_decision' THEN 'none' ELSE action END";

fn sorting(row: &SqliteRow) -> Result<Sorting, RepositoryError> {
    let category = |name: &str| {
        let code: Option<String> = row.try_get(name).map_err(fail)?;
        code.as_deref().map(category_from_code).transpose()
    };
    let at: Option<String> = row.try_get("corrected_at").map_err(fail)?;
    let correction = match at {
        Some(at) => Some(Correction {
            from: category("corrected_from")?,
            at: from_db(&at).ok_or_else(|| RepositoryError("stored time is invalid".into()))?,
        }),
        None => None,
    };
    Ok(Sorting {
        category: category("category")?,
        is_phishing: row.try_get("is_phishing").map_err(fail)?,
        correction,
    })
}

fn subject(row: SqliteRow) -> Result<CorrectionSubject, RepositoryError> {
    let provider_id: String = row.try_get("provider_id").map_err(fail)?;
    let key: Option<String> = row.try_get("message_key").map_err(fail)?;
    Ok(CorrectionSubject {
        id: MailId::new(row.try_get("id").map_err(fail)?),
        account: AccountId::new(row.try_get("account_id").map_err(fail)?),
        provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
        message_key: key.map(MessageKey::new).transpose().map_err(fail)?,
        subject: row.try_get("subject").map_err(fail)?,
        sent: row.try_get("sent").map_err(fail)?,
        sorting: sorting(&row)?,
        pending: row.try_get("pending").map_err(fail)?,
    })
}

#[async_trait::async_trait]
impl CorrectionRepository for Store {
    async fn correction_subjects(
        &self,
        ids: &[MailId],
    ) -> Result<Vec<CorrectionSubject>, RepositoryError> {
        let sql = format!(
            "SELECT id, account_id, provider_id, message_key, subject, source = 'sent' AS sent, \
             category, is_phishing, corrected_from, corrected_at, \
             action_status IS 'pending' AS pending \
             FROM mails WHERE gone_since IS NULL AND id IN ({}) ORDER BY id",
            vec!["?"; ids.len()].join(", ")
        );
        let mut query = sqlx::query(&sql);
        for id in ids {
            query = query.bind(id.get());
        }
        let rows = query.fetch_all(self.read()).await.map_err(fail)?;
        rows.into_iter().map(subject).collect()
    }

    async fn correct_tag(
        &self,
        id: MailId,
        tag: Option<&TagKey>,
        is_phishing: Option<bool>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<TagCorrected, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let row = sqlx::query(
            "SELECT category, is_phishing, corrected_from, corrected_at FROM mails WHERE id = ?",
        )
        .bind(id.get())
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(row) = row else {
            return Ok(TagCorrected::MailGone);
        };
        if let Some(tag) = tag {
            let live: Option<i64> = sqlx::query_scalar("SELECT 1 FROM tags WHERE key = ?")
                .bind(tag.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(fail)?;
            if live.is_none() {
                return Ok(TagCorrected::TagRefused);
            }
        }
        let before = sorting(&row)?;
        let Some(after) = before.choose(tag, is_phishing, at) else {
            return Ok(TagCorrected::TagRefused);
        };
        let first = after.correction.as_ref().and_then(|c| c.from.as_ref());
        // The label is written already: only a mute has something left to do.
        let sql = format!(
            "UPDATE mails SET category = ?, is_phishing = ?, corrected_from = ?, \
             corrected_at = ?, touched_at = ?, action = {KEPT_ACTION}, \
             action_retry_at = CASE WHEN action_status = 'pending' \
             AND action_origin = 'claude_decision' THEN NULL ELSE action_retry_at END, \
             action_status = CASE WHEN action_status = 'pending' \
             AND action_origin = 'claude_decision' THEN 'applied' ELSE action_status END \
             WHERE id = ?"
        );
        sqlx::query(&sql)
            .bind(after.category.as_ref().map(category_code))
            .bind(after.is_phishing)
            .bind(first.map(category_code))
            .bind(after.correction.as_ref().map(|c| to_db(c.at)))
            .bind(to_db(at))
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        let changes = before.changes(&after);
        if !changes.is_empty() {
            insert_entry(&mut tx, &audit.changes(changes))
                .await
                .map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(TagCorrected::Over(before))
    }

    async fn flag_phishing(
        &self,
        id: MailId,
        phishing: bool,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let sql = format!(
            "UPDATE mails SET is_phishing = ?1, action = {KEPT_ACTION} \
             WHERE id = ?2 AND is_phishing <> ?1"
        );
        let changed = sqlx::query(&sql)
            .bind(phishing)
            .bind(id.get())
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

    async fn confirm_spam(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        confirmed: bool,
        at: DateTime<Utc>,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let sql = if confirmed {
            format!(
                "UPDATE mails SET review = 'confirmed', review_at = ?1, action = {KEPT_ACTION} \
                 WHERE id = ?2 AND location = 'junk' AND source <> 'sent' \
                 AND gone_since IS NULL AND review IS NOT 'confirmed'"
            )
        } else {
            format!(
                "UPDATE mails SET review = NULL, review_at = NULL, action = {KEPT_ACTION} \
                 WHERE id = ?2 AND location = 'junk' AND gone_since IS NULL \
                 AND review = 'confirmed' AND ?1 IS NOT NULL"
            )
        };
        let mut tx = self.write().begin().await.map_err(fail)?;
        let mut changed = Vec::new();
        for (id, entry) in mails {
            let written = sqlx::query(&sql)
                .bind(to_db(at))
                .bind(id.get())
                .execute(&mut *tx)
                .await
                .map_err(fail)?
                .rows_affected();
            if written > 0 {
                insert_entry(&mut tx, &entry).await.map_err(fail)?;
                changed.push(id);
            }
        }
        tx.commit().await.map_err(fail)?;
        Ok(changed)
    }

    async fn leave_out(
        &self,
        ids: &[MailId],
        left_out: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let ids: Vec<i64> = ids.iter().map(|id| id.get()).collect();
        let mut tx = self.write().begin().await.map_err(fail)?;
        let mut rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "UPDATE mails SET left_out = ?1 \
             WHERE id IN (SELECT value FROM json_each(?2)) AND left_out <> ?1 \
             AND location <> 'sent' \
             AND account_id NOT IN (SELECT id FROM accounts WHERE removing_at IS NOT NULL) \
             RETURNING id, account_id, subject",
        )
        .bind(left_out)
        .bind(serde_json::json!(ids).to_string())
        .fetch_all(&mut *tx)
        .await
        .map_err(fail)?;
        // `RETURNING` promises no order.
        rows.sort_unstable_by_key(|row| row.0);
        let mut changed = Vec::with_capacity(rows.len());
        for (id, account, subject) in rows {
            let entry = audit
                .clone()
                .resource_id(id.to_string())
                .resource_label(subject)
                .account_id(AccountId::new(account));
            insert_entry(&mut tx, &entry).await.map_err(fail)?;
            changed.push(MailId::new(id));
        }
        tx.commit().await.map_err(fail)?;
        Ok(changed)
    }

    async fn settle(
        &self,
        ids: &[MailId],
        settled: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let named: HashSet<i64> = ids.iter().map(|id| id.get()).collect();
        let asked = serde_json::json!(named).to_string();
        // Marking takes the earlier mails of the conversation along.
        let earlier = "UNION SELECT earlier.id FROM json_each(?2) AS asked \
             JOIN mails AS named ON named.id = asked.value \
             JOIN mails AS earlier ON earlier.account_id = named.account_id \
             AND earlier.thread_id = named.thread_id \
             AND earlier.received_at <= named.received_at";
        let sql = format!(
            "UPDATE mails SET settled = ?1 WHERE settled <> ?1 \
             AND id IN (SELECT value FROM json_each(?2) {}) \
             AND account_id NOT IN (SELECT id FROM accounts WHERE removing_at IS NOT NULL) \
             RETURNING id, account_id, subject",
            if settled { earlier } else { "" }
        );
        let mut tx = self.write().begin().await.map_err(fail)?;
        let mut rows: Vec<(i64, i64, String)> = sqlx::query_as(&sql)
            .bind(settled)
            .bind(asked)
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?;
        // `RETURNING` promises no order.
        rows.sort_unstable_by_key(|row| row.0);
        let mut changed = Vec::with_capacity(rows.len());
        for (id, account, subject) in rows {
            changed.push(MailId::new(id));
            if !named.contains(&id) {
                continue;
            }
            let entry = audit
                .clone()
                .resource_id(id.to_string())
                .resource_label(subject)
                .account_id(AccountId::new(account));
            insert_entry(&mut tx, &entry).await.map_err(fail)?;
        }
        tx.commit().await.map_err(fail)?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, TimeZone};
    use domain::{
        ActionOrigin, ActionStatus, Actor, AiOutcome, AuditAction, Category, DeviceId, DeviceName,
        EmailAddress, Location, MailMeta, PlannedAction, Resource,
    };
    use ports::{
        Inserted, KnownSenders, MailQueries, MailRepository, NewMail, StoredClassification,
        TagRepository,
    };

    use super::*;
    use crate::store::test_store;

    const SENDER: &str = "News@Example.test";

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap()
    }

    fn key(raw: &str) -> TagKey {
        TagKey::from_stored(raw).unwrap()
    }

    fn tag(raw: &str) -> Option<Category> {
        Some(Category::Tag(key(raw)))
    }

    async fn open() -> (Store, tempfile::TempDir) {
        let (store, dir) = test_store().await;
        sqlx::query(
            "INSERT INTO accounts (id, provider, email, created_at) \
             VALUES (1, 'gmail', 'a@example.test', ?)",
        )
        .bind(to_db(t0()))
        .execute(store.write())
        .await
        .unwrap();
        for (position, tag) in ["spam", "work", "news"].iter().enumerate() {
            sqlx::query(
                "INSERT INTO tags (key, position, name, name_folded, description, color, \
                 created_at) VALUES (?1, ?2, ?1, ?1, 'Invented', '#112233', ?3)",
            )
            .bind(tag)
            .bind(position as i64)
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        }
        (store, dir)
    }

    /// A mail classified `category` whose junk move is still pending.
    fn new_mail(id: &str, category: Option<Category>, location: Location) -> NewMail {
        NewMail {
            meta: MailMeta {
                account: AccountId::new(1),
                provider_id: ProviderMailId::new(id).unwrap(),
                thread: None,
                received_at: t0() - TimeDelta::days(1),
                sender: Some(EmailAddress::parse(SENDER).unwrap()),
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: Some(false),
                locked: false,
                location: location.clone(),
            },
            message_key: Some(MessageKey::new(format!("<{id}@example.test>")).unwrap()),
            body: "Invented body.".to_owned(),
            source: location,
            category,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::Classified,
            ai_tried_at: None,
            action: Some(PlannedAction::Junk),
            action_status: Some(ActionStatus::Pending),
            action_origin: ActionOrigin::ClaudeDecision,
        }
    }

    async fn insert(store: &Store, mail: NewMail) -> MailId {
        match MailRepository::insert(store, mail, None).await.unwrap() {
            Inserted::Stored(id) => id,
            other => panic!("{other:?}"),
        }
    }

    fn entry(id: MailId, action: AuditAction) -> AuditEntry {
        let actor = Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap());
        AuditEntry::new(t0(), &actor, Resource::Mail, action).resource_id(id.to_string())
    }

    async fn correct(store: &Store, id: MailId, tag: Option<&str>) -> TagCorrected {
        let tag = tag.map(key);
        let entry = entry(id, AuditAction::Corrected);
        store
            .correct_tag(id, tag.as_ref(), None, t0(), entry)
            .await
            .unwrap()
    }

    async fn sorting_of(store: &Store, id: MailId) -> Sorting {
        let mut rows = store.correction_subjects(&[id]).await.unwrap();
        rows.remove(0).sorting
    }

    async fn actions(store: &Store) -> Vec<(String, Option<String>)> {
        sqlx::query_as("SELECT action, changes FROM audit ORDER BY id")
            .fetch_all(store.read())
            .await
            .unwrap()
    }

    async fn text(store: &Store, id: MailId, column: &str) -> Option<String> {
        sqlx::query_scalar(&format!("SELECT {column} FROM mails WHERE id = ?"))
            .bind(id.get())
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    async fn is_known(store: &Store) -> bool {
        // Under another case than the stored one.
        let sender = EmailAddress::parse("news@example.test").unwrap();
        store.is_known(&sender, None).await.unwrap()
    }

    #[tokio::test]
    async fn a_corrected_tag_is_stored_with_the_first_one_and_audited() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", tag("spam"), Location::Inbox)).await;
        store
            .flag_phishing(id, true, entry(id, AuditAction::PhishingFlagged))
            .await
            .unwrap();
        let before = sorting_of(&store, id).await;
        assert_eq!(
            correct(&store, id, Some("work")).await,
            TagCorrected::Over(before)
        );
        let now = sorting_of(&store, id).await;
        assert_eq!(now.category, tag("work"));
        assert!(!now.is_phishing);
        let first = now.correction.unwrap();
        assert_eq!((first.from, first.at), (tag("spam"), t0()));
        assert_eq!(text(&store, id, "touched_at").await, Some(to_db(t0())));
        let audit = actions(&store).await;
        assert_eq!(audit[1].0, "corrected");
        assert_eq!(
            audit[1].1.as_deref(),
            Some(r#"{"category":["spam","work"],"is_phishing":[true,false]}"#)
        );
        // The same one again: nothing to say.
        correct(&store, id, Some("work")).await;
        assert_eq!(actions(&store).await.len(), 2);
        store.close().await;
    }

    #[tokio::test]
    async fn a_mail_without_a_tag_remembers_it_and_goes_back_to_it() {
        let (store, _dir) = open().await;
        for (id, first) in [("m1", None), ("m2", Some(Category::Unknown))] {
            let id = insert(&store, new_mail(id, first.clone(), Location::Inbox)).await;
            correct(&store, id, Some("work")).await;
            let now = sorting_of(&store, id).await;
            assert_eq!(now.correction.unwrap().from, first);
            assert!(matches!(
                correct(&store, id, None).await,
                TagCorrected::Over(_)
            ));
            let back = sorting_of(&store, id).await;
            assert_eq!((back.category, back.correction), (first, None));
        }
        store.close().await;
    }

    #[tokio::test]
    async fn a_refused_tag_writes_nothing() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", tag("news"), Location::Inbox)).await;
        let before = sorting_of(&store, id).await;
        // No such tag; and no tag, for a mail that had one.
        for refused in [Some("deleted"), None] {
            assert_eq!(correct(&store, id, refused).await, TagCorrected::TagRefused);
        }
        assert_eq!(sorting_of(&store, id).await, before);
        assert_eq!(
            text(&store, id, "action").await.as_deref(),
            Some("junk"),
            "the planned move stays"
        );
        assert_eq!(
            correct(&store, MailId::new(99), Some("work")).await,
            TagCorrected::MailGone
        );
        assert!(actions(&store).await.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_correction_drops_the_move_of_claude_and_keeps_the_one_of_a_mute() {
        let (store, _dir) = open().await;
        for (origin, junk) in [
            (ActionOrigin::ClaudeDecision, "none"),
            (ActionOrigin::Mute, "junk"),
        ] {
            let name = origin.code();
            let mut ids = Vec::new();
            for step in ["tag", "phishing", "confirm"] {
                let mut mail = new_mail(&format!("{name}-{step}"), tag("news"), Location::Junk);
                mail.action_origin = origin;
                let id = insert(&store, mail).await;
                store.defer_action(id, 2, t0()).await.unwrap();
                ids.push(id);
            }
            correct(&store, ids[0], Some("work")).await;
            let flagged = entry(ids[1], AuditAction::PhishingFlagged);
            assert!(store.flag_phishing(ids[1], true, flagged).await.unwrap());
            let confirmed = vec![(ids[2], entry(ids[2], AuditAction::SpamConfirmed))];
            store.confirm_spam(confirmed, true, t0()).await.unwrap();
            for id in &ids {
                let action = text(&store, *id, "action").await;
                assert_eq!(action.as_deref(), Some(junk), "{name}");
            }
            // The tag of the other two is still to be written.
            let status = match origin {
                ActionOrigin::Mute => "pending",
                _ => "applied",
            };
            let read = async |id: MailId| text(&store, id, "action_status").await.unwrap();
            assert_eq!(read(ids[0]).await, status, "{name}");
            assert_eq!(read(ids[1]).await, "pending", "{name}");
            assert_eq!(read(ids[2]).await, "pending", "{name}");
            let retry = text(&store, ids[0], "action_retry_at").await;
            assert_eq!(retry.is_some(), origin == ActionOrigin::Mute, "{name}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn taking_a_confirmation_back_drops_the_move_of_claude_too() {
        let (store, _dir) = open().await;
        let one = insert(&store, new_mail("m1", tag("spam"), Location::Junk)).await;
        let gone = insert(&store, new_mail("m2", tag("spam"), Location::Junk)).await;
        sqlx::query("UPDATE mails SET review = 'confirmed', review_at = ?1")
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        sqlx::query("UPDATE mails SET gone_since = ?1 WHERE id = ?2")
            .bind(to_db(t0()))
            .bind(gone.get())
            .execute(store.write())
            .await
            .unwrap();
        assert_eq!(text(&store, one, "action").await.as_deref(), Some("junk"));
        let mails = [one, gone].map(|id| (id, entry(id, AuditAction::SpamUnconfirmed)));
        let changed = store.confirm_spam(mails.into(), false, t0()).await.unwrap();
        assert_eq!(changed, [one]);
        assert_eq!(text(&store, one, "action").await.as_deref(), Some("none"));
        assert_eq!(text(&store, gone, "action").await.as_deref(), Some("junk"));
        store.close().await;
    }

    #[tokio::test]
    async fn an_action_already_ended_is_left_as_it_was() {
        let (store, _dir) = open().await;
        let mut mail = new_mail("m1", tag("news"), Location::Junk);
        mail.action_status = Some(ActionStatus::Simulated);
        let id = insert(&store, mail).await;
        correct(&store, id, Some("work")).await;
        let flagged = entry(id, AuditAction::PhishingFlagged);
        store.flag_phishing(id, true, flagged).await.unwrap();
        assert_eq!(text(&store, id, "action").await.as_deref(), Some("junk"));
        assert_eq!(
            text(&store, id, "action_status").await.as_deref(),
            Some("simulated")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_phishing_flag_is_written_once() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", tag("news"), Location::Inbox)).await;
        let set = async |phishing: bool, action: AuditAction| {
            let entry = entry(id, action);
            store.flag_phishing(id, phishing, entry).await.unwrap()
        };
        assert!(!set(false, AuditAction::PhishingCleared).await);
        assert!(set(true, AuditAction::PhishingFlagged).await);
        assert!(!set(true, AuditAction::PhishingFlagged).await);
        assert_eq!(sorting_of(&store, id).await.category, tag("news"));
        assert!(set(false, AuditAction::PhishingCleared).await);
        let names: Vec<String> = actions(&store).await.into_iter().map(|a| a.0).collect();
        assert_eq!(names, ["phishing_flagged", "phishing_cleared"]);
        store.close().await;
    }

    #[tokio::test]
    async fn only_received_mails_of_the_junk_are_confirmed() {
        let (store, _dir) = open().await;
        let junk = insert(&store, new_mail("junk", tag("spam"), Location::Junk)).await;
        let inbox = insert(&store, new_mail("inbox", tag("spam"), Location::Inbox)).await;
        let mut sent = new_mail("sent", None, Location::Junk);
        sent.source = Location::Sent;
        let sent = insert(&store, sent).await;
        let gone = insert(&store, new_mail("gone", tag("spam"), Location::Junk)).await;
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(t0()))
            .bind(gone.get())
            .execute(store.write())
            .await
            .unwrap();
        let ask = async |confirmed: bool, at: DateTime<Utc>| {
            let action = if confirmed {
                AuditAction::SpamConfirmed
            } else {
                AuditAction::SpamUnconfirmed
            };
            let ids = [junk, inbox, sent, gone, MailId::new(99)];
            let mails = ids.iter().map(|id| (*id, entry(*id, action))).collect();
            store.confirm_spam(mails, confirmed, at).await.unwrap()
        };
        let shown = async |id: MailId| {
            let detail = MailQueries::detail(&store, id, &crate::mail_queries::tests::window())
                .await
                .unwrap()
                .unwrap();
            detail.mail.spam_confirmed
        };
        assert!(!shown(junk).await);
        assert_eq!(ask(true, t0()).await, [junk]);
        assert!(shown(junk).await);
        assert!(!shown(inbox).await);
        // Again, later: the delay before the trash does not start again.
        assert!(ask(true, t0() + TimeDelta::hours(5)).await.is_empty());
        assert_eq!(text(&store, junk, "review_at").await, Some(to_db(t0())));
        // Taken out of the junk by a webmail that keeps the verdict.
        let place = async |location: &str| {
            sqlx::query("UPDATE mails SET location = ? WHERE id = ?")
                .bind(location)
                .bind(junk.get())
                .execute(store.write())
                .await
                .unwrap();
        };
        place("archive").await;
        assert!(!shown(junk).await);
        assert!(ask(false, t0()).await.is_empty());
        place("junk").await;
        assert_eq!(ask(false, t0()).await, [junk]);
        assert_eq!(text(&store, junk, "review").await, None);
        assert_eq!(text(&store, junk, "review_at").await, None);
        let names: Vec<String> = actions(&store).await.into_iter().map(|a| a.0).collect();
        assert_eq!(names, ["spam_confirmed", "spam_unconfirmed"]);
        store.close().await;
    }

    #[tokio::test]
    async fn mails_are_left_out_wherever_they_are_but_in_the_sent_folder() {
        let (store, _dir) = open().await;
        let inbox = insert(&store, new_mail("inbox", tag("news"), Location::Inbox)).await;
        let mut trash = new_mail("trash", None, Location::Trash);
        trash.source = Location::Inbox;
        let trash = insert(&store, trash).await;
        let gone = insert(&store, new_mail("gone", None, Location::Inbox)).await;
        let mut sent = new_mail("sent", None, Location::Sent);
        sent.source = Location::Sent;
        let sent = insert(&store, sent).await;
        // Sent, then filed: it counts as any mail of its folder.
        let folder = Location::Folder(domain::FolderPath::parse("Bills").unwrap());
        let mut filed = new_mail("filed", None, folder);
        filed.source = Location::Sent;
        let filed = insert(&store, filed).await;
        let removed = insert(&store, new_mail("removed", None, Location::Inbox)).await;
        let run = async |sql: &str, id: MailId| {
            let query = sqlx::query(sql).bind(id.get());
            query.execute(store.write()).await.unwrap();
        };
        let at = "'2026-12-29T10:00:00.000Z'";
        run(
            &format!("UPDATE mails SET gone_since = {at} WHERE id = ?"),
            gone,
        )
        .await;
        sqlx::query(&format!(
            "INSERT INTO accounts (id, provider, email, created_at, removing_at) \
             VALUES (2, 'gmail', 'b@example.test', {at}, {at})"
        ))
        .execute(store.write())
        .await
        .unwrap();
        run("UPDATE mails SET account_id = 2 WHERE id = ?", removed).await;
        run("UPDATE mails SET locked = 1 WHERE id = ?", inbox).await;
        // One conversation: only the mail asked for is marked.
        for id in [inbox, trash] {
            run("UPDATE mails SET thread_id = 't1' WHERE id = ?", id).await;
        }
        let ask = async |ids: &[MailId], left_out: bool| {
            let action = if left_out {
                AuditAction::LeftOut
            } else {
                AuditAction::CountedAgain
            };
            let actor = Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap());
            let entry = AuditEntry::new(t0(), &actor, Resource::Mail, action);
            store.leave_out(ids, left_out, entry).await.unwrap()
        };
        assert_eq!(ask(&[trash], true).await, [trash]);
        let all = [
            filed,
            gone,
            sent,
            removed,
            trash,
            inbox,
            inbox,
            MailId::new(99),
        ];
        assert_eq!(ask(&all, true).await, [inbox, gone, filed]);
        assert!(ask(&all, true).await.is_empty());
        assert_eq!(ask(&[inbox], false).await, [inbox]);
        // It is no correction: what was planned stays.
        assert_eq!(text(&store, inbox, "action").await.as_deref(), Some("junk"));

        type Entry = (String, String, Option<String>, Option<i64>);
        let audit: Vec<Entry> = sqlx::query_as(
            "SELECT action, resource_id, resource_label, account_id FROM audit ORDER BY id",
        )
        .fetch_all(store.read())
        .await
        .unwrap();
        let entry = |action: &str, id: MailId| {
            let subject = Some("Invented subject".to_owned());
            (action.to_owned(), id.to_string(), subject, Some(1))
        };
        assert_eq!(
            audit,
            [
                entry("left_out", trash),
                entry("left_out", inbox),
                entry("left_out", gone),
                entry("left_out", filed),
                entry("counted_again", inbox),
            ]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_failed_entry_leaves_no_mail_out() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", None, Location::Inbox)).await;
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        let entry = entry(id, AuditAction::LeftOut);
        assert!(store.leave_out(&[id], true, entry).await.is_err());
        let detail = MailQueries::detail(&store, id, &crate::mail_queries::tests::window())
            .await
            .unwrap()
            .unwrap();
        assert!(!detail.mail.left_out);
        store.close().await;
    }

    #[tokio::test]
    async fn a_mail_left_out_stays_so_whatever_happens_to_it() {
        let (store, _dir) = open().await;
        let mut mail = new_mail("m1", tag("news"), Location::Inbox);
        (mail.action, mail.action_status) = (None, None);
        let id = insert(&store, mail).await;
        let left_out = async || {
            let detail = MailQueries::detail(&store, id, &crate::mail_queries::tests::window())
                .await
                .unwrap()
                .unwrap();
            (detail.mail.left_out, detail.mail.location)
        };
        let marked = entry(id, AuditAction::LeftOut);
        assert_eq!(store.leave_out(&[id], true, marked).await.unwrap(), [id]);
        correct(&store, id, Some("work")).await;
        assert_eq!(left_out().await, (true, Location::Inbox));

        // A resync finds it elsewhere, under a new id, then lists it again.
        let stored = domain::Stored {
            provider_id: ProviderMailId::new("m1").unwrap(),
            message_key: None,
            location: Location::Inbox,
            is_read: Some(false),
            received_at: t0(),
            gone_since: None,
        };
        let update = domain::MailUpdate {
            location: Some(Location::Archive),
            provider_id: Some(ProviderMailId::new("m2").unwrap()),
            ..Default::default()
        };
        let from = t0() + TimeDelta::hours(1);
        let written = store.reconcile(id, &stored, &update, from, from, None);
        assert!(written.await.unwrap());
        let mut again = new_mail("m2", None, Location::Archive);
        again.source = Location::Inbox;
        let again = MailRepository::insert(&store, again, None).await.unwrap();
        assert!(!matches!(again, Inserted::Stored(_)));
        assert_eq!(left_out().await, (true, Location::Archive));

        // The user moves it.
        let new = ports::NewJob {
            kind: domain::JobKind::new("mails_move").unwrap(),
            total: None,
            created_at: t0(),
        };
        let job = ports::JobRepository::create(&store, new).await.unwrap().id;
        let to = domain::UserMove::Trash;
        ports::MoveRepository::create(&store, job, to, &[id], None)
            .await
            .unwrap();
        ports::MoveRepository::begin(&store, job, id, from)
            .await
            .unwrap();
        let origin = ports::MoveOrigin {
            location: Location::Archive,
            review: None,
        };
        let done = ports::MoveDone {
            location: Location::Trash,
            provider_id: ProviderMailId::new("m3").unwrap(),
            review: None,
            at: from,
        };
        ports::MoveRepository::moved(&store, job, id, origin, done, entry(id, AuditAction::Moved))
            .await
            .unwrap();
        assert_eq!(left_out().await, (true, Location::Trash));
        store.close().await;
    }

    #[tokio::test]
    async fn taking_a_confirmation_back_leaves_a_rescue() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", tag("spam"), Location::Junk)).await;
        sqlx::query("UPDATE mails SET review = 'rescued', review_at = ?")
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        let mails = vec![(id, entry(id, AuditAction::SpamUnconfirmed))];
        let changed = store.confirm_spam(mails, false, t0()).await.unwrap();
        assert!(changed.is_empty());
        assert_eq!(text(&store, id, "review").await.as_deref(), Some("rescued"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_mail_corrected_away_from_spam_makes_its_sender_known() {
        let (store, _dir) = open().await;
        let mut mail = new_mail("m1", tag("spam"), Location::Junk);
        // Whatever its own DMARC: `decide` asks for the one of the new mail.
        mail.meta.dmarc_passed = false;
        let id = insert(&store, mail).await;
        assert!(!is_known(&store).await);
        correct(&store, id, Some("work")).await;
        assert!(is_known(&store).await);
        // The mail being judged does not speak for itself.
        let own = ProviderMailId::new("m1").unwrap();
        let sender = EmailAddress::parse(SENDER).unwrap();
        let alone = store.is_known(&sender, Some((AccountId::new(1), &own)));
        assert!(!alone.await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn what_ends_the_effect_of_a_correction_on_its_sender() {
        for (name, undo) in [
            ("spam again", "category = 'spam'"),
            ("phishing", "is_phishing = 1"),
            ("confirmed", "review = 'confirmed', review_at = 'x'"),
            ("another first tag", "corrected_from = 'news'"),
        ] {
            let (store, _dir) = open().await;
            let mut mail = new_mail("m1", tag("spam"), Location::Junk);
            mail.meta.dmarc_passed = false;
            let id = insert(&store, mail).await;
            correct(&store, id, Some("work")).await;
            assert!(is_known(&store).await, "{name}");
            sqlx::query(&format!("UPDATE mails SET {undo}"))
                .execute(store.write())
                .await
                .unwrap();
            assert!(!is_known(&store).await, "{name}");
            store.close().await;
        }
    }

    #[tokio::test]
    async fn an_account_being_removed_makes_no_sender_known() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", tag("spam"), Location::Junk)).await;
        correct(&store, id, Some("work")).await;
        sqlx::query("UPDATE accounts SET removing_at = ?")
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        assert!(!is_known(&store).await);
        store.close().await;
    }

    #[tokio::test]
    async fn deleting_a_tag_keeps_the_correction_unless_the_first_tag_is_back() {
        let (store, _dir) = open().await;
        let spam = insert(&store, new_mail("m1", tag("spam"), Location::Inbox)).await;
        let news = insert(&store, new_mail("m2", tag("news"), Location::Inbox)).await;
        let none = insert(&store, new_mail("m3", None, Location::Inbox)).await;
        for id in [spam, news, none] {
            correct(&store, id, Some("work")).await;
        }
        let audit = entry(spam, AuditAction::Deleted);
        store
            .delete(&key("work"), Some(&key("news")), audit)
            .await
            .unwrap();
        let first = async |id: MailId| sorting_of(&store, id).await.correction.map(|c| c.from);
        assert_eq!(first(spam).await, Some(tag("spam")));
        assert_eq!(first(news).await, None);
        assert_eq!(first(none).await, Some(None));
        // Refiled to nothing: the one that had nothing is as it was.
        let audit = entry(spam, AuditAction::Deleted);
        store.delete(&key("news"), None, audit).await.unwrap();
        assert_eq!(first(spam).await, Some(tag("spam")));
        assert_eq!(first(none).await, None);
        store.close().await;
    }

    #[tokio::test]
    async fn a_mail_sorted_again_is_no_longer_corrected() {
        let (store, _dir) = open().await;
        for (raw, by_claude) in [("m1", true), ("m2", false)] {
            let id = insert(&store, new_mail(raw, tag("spam"), Location::Inbox)).await;
            correct(&store, id, Some("work")).await;
            // Its tag was deleted.
            sqlx::query("UPDATE mails SET category = NULL WHERE id = ?")
                .bind(id.get())
                .execute(store.write())
                .await
                .unwrap();
            let written = if by_claude {
                let answer = StoredClassification {
                    category: Category::Tag(key("news")),
                    classification: None,
                    classified_at: t0(),
                    usage: None,
                    ai_outcome: AiOutcome::Classified,
                };
                store.store_classification(id, answer, None).await
            } else {
                store.adopt_category(id, None, key("news"), None).await
            };
            assert!(written.unwrap());
            assert_eq!(sorting_of(&store, id).await.correction, None, "{raw}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn an_answer_that_sees_no_phishing_leaves_the_flag() {
        let (store, _dir) = open().await;
        for flagged in [true, false] {
            let id = insert(
                &store,
                new_mail(&format!("m-{flagged}"), None, Location::Inbox),
            )
            .await;
            let audit = entry(id, AuditAction::PhishingFlagged);
            store.flag_phishing(id, flagged, audit).await.unwrap();
            let answer = StoredClassification {
                category: Category::Unknown,
                classification: None,
                classified_at: t0(),
                usage: None,
                ai_outcome: AiOutcome::Refused,
            };
            assert!(store.store_classification(id, answer, None).await.unwrap());
            assert_eq!(sorting_of(&store, id).await.is_phishing, flagged);
        }
        store.close().await;
    }

    #[tokio::test]
    async fn the_open_mail_says_what_it_was_and_who_said_so() {
        let (store, _dir) = open().await;
        for (raw, first, outcome, expected) in [
            (
                "m1",
                tag("spam"),
                AiOutcome::Classified,
                (Some("spam"), true),
            ),
            ("m2", tag("spam"), AiOutcome::Adopted, (Some("spam"), false)),
            (
                "m3",
                Some(Category::Unknown),
                AiOutcome::Refused,
                (None, false),
            ),
            ("m4", None, AiOutcome::NotAsked, (None, false)),
            // Its tag was deleted after the answer.
            ("m5", None, AiOutcome::Classified, (None, false)),
        ] {
            let mut mail = new_mail(raw, first, Location::Inbox);
            mail.ai_outcome = outcome;
            let id = insert(&store, mail).await;
            let detail = async || {
                MailQueries::detail(&store, id, &crate::mail_queries::tests::window())
                    .await
                    .unwrap()
                    .unwrap()
            };
            assert_eq!(detail().await.corrected, None, "{raw}");
            correct(&store, id, Some("work")).await;
            let corrected = detail().await.corrected.unwrap();
            let from = corrected.from.as_ref().map(TagKey::as_str);
            assert_eq!((from, corrected.by_claude), expected, "{raw}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn subjects_leave_out_the_unknown_and_the_gone() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", tag("news"), Location::Inbox)).await;
        let gone = insert(&store, new_mail("m2", tag("news"), Location::Inbox)).await;
        sqlx::query("UPDATE mails SET gone_since = ?, action_status = 'failed' WHERE id = ?")
            .bind(to_db(t0()))
            .bind(gone.get())
            .execute(store.write())
            .await
            .unwrap();
        let ids = [MailId::new(99), gone, id];
        let rows = store.correction_subjects(&ids).await.unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [id]);
        assert!(rows[0].pending);
        assert!(!rows[0].sent);
        store.close().await;
    }

    #[tokio::test]
    async fn settling_takes_the_earlier_mails_and_undoing_only_those_named() {
        let (store, _dir) = open().await;
        let mut ids = Vec::new();
        for name in [
            "first",
            "second",
            "third",
            "elsewhere",
            "alone",
            "alone too",
        ] {
            ids.push(insert(&store, new_mail(name, None, Location::Inbox)).await);
        }
        let [first, second, third, elsewhere, alone, alone_too] = ids[..] else {
            unreachable!()
        };
        sqlx::query(
            "INSERT INTO accounts (id, provider, email, created_at) \
             VALUES (2, 'gmail', 'b@example.test', '2026-12-01T09:00:00.000Z')",
        )
        .execute(store.write())
        .await
        .unwrap();
        for (id, account, thread, day) in [
            (first, 1, Some("t1"), 1),
            (second, 1, Some("t1"), 2),
            (third, 1, Some("t1"), 3),
            (elsewhere, 2, Some("t1"), 1),
            (alone, 1, None, 1),
            (alone_too, 1, None, 1),
        ] {
            sqlx::query(
                "UPDATE mails SET account_id = ?, thread_id = ?, received_at = ? WHERE id = ?",
            )
            .bind(account)
            .bind(thread)
            .bind(format!("2026-12-0{day}T09:00:00.000Z"))
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
        }
        let ask = async |ids: &[MailId], settled: bool| {
            let action = if settled {
                AuditAction::Settled
            } else {
                AuditAction::Unsettled
            };
            let actor = Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap());
            let entry = AuditEntry::new(t0(), &actor, Resource::Mail, action);
            store.settle(ids, settled, entry).await.unwrap()
        };
        // Neither the later mail nor the other account.
        let twice = [second, second, MailId::new(99)];
        assert_eq!(ask(&twice, true).await, [first, second]);
        assert!(ask(&[second], true).await.is_empty());
        assert_eq!(ask(&[third], true).await, [third]);
        assert_eq!(ask(&[alone], true).await, [alone]);
        assert_eq!(ask(&[second, elsewhere], false).await, [second]);
        assert_eq!(ask(&[first, third], false).await, [first, third]);

        let audit: Vec<(String, String, Option<String>, Option<i64>)> = sqlx::query_as(
            "SELECT action, resource_id, resource_label, account_id FROM audit ORDER BY id",
        )
        .fetch_all(store.read())
        .await
        .unwrap();
        let entry = |action: &str, id: MailId| {
            let subject = Some("Invented subject".to_owned());
            (action.to_owned(), id.to_string(), subject, Some(1))
        };
        // The first mail was settled along with the second: no entry.
        assert_eq!(
            audit,
            [
                entry("settled", second),
                entry("settled", third),
                entry("settled", alone),
                entry("unsettled", second),
                entry("unsettled", first),
                entry("unsettled", third),
            ]
        );
        sqlx::query("UPDATE accounts SET removing_at = created_at WHERE id = 2")
            .execute(store.write())
            .await
            .unwrap();
        assert!(ask(&[elsewhere], true).await.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn settling_takes_the_twin_of_the_same_instant() {
        let (store, _dir) = open().await;
        let one = insert(&store, new_mail("one", None, Location::Inbox)).await;
        let two = insert(&store, new_mail("two", None, Location::Inbox)).await;
        sqlx::query("UPDATE mails SET thread_id = 't1', received_at = '2026-12-01T09:00:00.000Z'")
            .execute(store.write())
            .await
            .unwrap();
        let entry = entry(two, AuditAction::Settled);
        assert_eq!(store.settle(&[two], true, entry).await.unwrap(), [one, two]);
        store.close().await;
    }

    #[tokio::test]
    async fn a_failed_entry_settles_no_mail() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail("m1", None, Location::Inbox)).await;
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        let entry = entry(id, AuditAction::Settled);
        assert!(store.settle(&[id], true, entry).await.is_err());
        let settled: i64 = sqlx::query_scalar("SELECT settled FROM mails WHERE id = ?")
            .bind(id.get())
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(settled, 0);
        store.close().await;
    }
}
