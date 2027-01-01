//! `MoveRepository` over SQLite: the moves the user asked for.

use chrono::{DateTime, Utc};
use domain::{
    AccountId, AuditEntry, EmailAddress, JobId, Location, MailId, MessageKey, ProviderMailId,
    Review, Reviewed, ThreadId, TrustedPattern, UserMove,
};
use ports::{
    MoveDone, MoveMissed, MoveOrigin, MoveRepository, MoveSubject, RepositoryError, TrustSubject,
    UndoOpened,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqliteConnection};

use crate::audit::insert_entry;
use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn corrupt() -> RepositoryError {
    RepositoryError("stored move is invalid".into())
}

fn location(row: &SqliteRow, code: &str, path: &str) -> Result<Location, RepositoryError> {
    let code: String = row.try_get(code).map_err(fail)?;
    let path: Option<String> = row.try_get(path).map_err(fail)?;
    Location::from_stored(&code, path.as_deref()).map_err(fail)
}

fn reviewed(row: &SqliteRow, code: &str, at: &str) -> Result<Reviewed, RepositoryError> {
    let code: Option<String> = row.try_get(code).map_err(fail)?;
    let at: Option<String> = row.try_get(at).map_err(fail)?;
    match (code, at) {
        (Some(code), Some(at)) => Ok(Some((
            Review::from_code(&code).ok_or_else(corrupt)?,
            from_db(&at).ok_or_else(corrupt)?,
        ))),
        _ => Ok(None),
    }
}

fn path_of(location: &Location) -> Option<String> {
    location.folder_path().map(|path| path.to_path_string())
}

/// Drops the move planned for the mail, not its tag, and stamps it moved.
/// `None` when the mail is gone.
async fn take(
    conn: &mut SqliteConnection,
    id: MailId,
    at: DateTime<Utc>,
) -> Result<Option<MoveSubject>, RepositoryError> {
    let row = sqlx::query(
        "UPDATE mails SET moved_at = ?, \
         action = CASE WHEN action_status = 'pending' THEN 'none' ELSE action END \
         WHERE id = ? \
         RETURNING account_id, provider_id, message_key, subject, location, folder_path, \
         source = 'sent' AS sent, review, review_at",
    )
    .bind(to_db(at))
    .bind(id.get())
    .fetch_optional(conn)
    .await
    .map_err(fail)?;
    row.map(|row| {
        let key: Option<String> = row.try_get("message_key").map_err(fail)?;
        let provider_id: String = row.try_get("provider_id").map_err(fail)?;
        Ok(MoveSubject {
            id,
            account: AccountId::new(row.try_get("account_id").map_err(fail)?),
            provider_id: ProviderMailId::new(provider_id).map_err(fail)?,
            message_key: key.map(MessageKey::new).transpose().map_err(fail)?,
            subject: row.try_get("subject").map_err(fail)?,
            location: location(&row, "location", "folder_path")?,
            sent: row.try_get("sent").map_err(fail)?,
            review: reviewed(&row, "review", "review_at")?,
        })
    })
    .transpose()
}

/// Where the mail is now, its new id and its verdict.
async fn place(
    conn: &mut SqliteConnection,
    id: MailId,
    done: &MoveDone,
) -> Result<(), RepositoryError> {
    sqlx::query(
        "UPDATE mails SET location = ?, folder_path = ?, provider_id = ?, review = ?, \
         review_at = ?, moved_at = ?, gone_since = NULL WHERE id = ?",
    )
    .bind(done.location.code())
    .bind(path_of(&done.location))
    .bind(done.provider_id.as_str())
    .bind(done.review.map(|(review, _)| review.code()))
    .bind(done.review.map(|(_, at)| to_db(at)))
    .bind(to_db(done.at))
    .bind(id.get())
    .execute(conn)
    .await
    .map_err(fail)?;
    Ok(())
}

async fn mails_in(
    conn: &mut SqliteConnection,
    job: JobId,
    states: &str,
) -> Result<Vec<(AccountId, MailId)>, RepositoryError> {
    let rows: Vec<(i64, i64)> = sqlx::query_as(&format!(
        "SELECT mails.account_id, mails.id FROM mail_moves \
         JOIN mails ON mails.id = mail_moves.mail_id \
         WHERE job_id = ? AND state IN ({states}) ORDER BY mails.account_id, mails.id"
    ))
    .bind(job.get())
    .fetch_all(conn)
    .await
    .map_err(fail)?;
    Ok(rows
        .into_iter()
        .map(|(account, id)| (AccountId::new(account), MailId::new(id)))
        .collect())
}

#[async_trait::async_trait]
impl MoveRepository for Store {
    async fn create(
        &self,
        job: JobId,
        to: UserMove,
        mails: &[MailId],
    ) -> Result<Vec<(AccountId, MailId)>, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        sqlx::query("INSERT INTO move_jobs (job_id, target) VALUES (?, ?)")
            .bind(job.get())
            .bind(to.code())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        for id in mails {
            sqlx::query(
                "INSERT INTO mail_moves (job_id, mail_id, state) \
                 SELECT ?, id, 'waiting' FROM mails WHERE id = ?",
            )
            .bind(job.get())
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        }
        let stored = mails_in(&mut tx, job, "'waiting'").await?;
        tx.commit().await.map_err(fail)?;
        Ok(stored)
    }

    async fn archivable_from(&self, sender: &EmailAddress) -> Result<Vec<MailId>, RepositoryError> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM mails WHERE sender = ? COLLATE NOCASE AND location = 'inbox' \
             AND locked = 0 AND gone_since IS NULL AND source <> 'sent' ORDER BY id",
        )
        .bind(sender.as_str())
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        Ok(ids.into_iter().map(MailId::new).collect())
    }

    async fn archivable_in(
        &self,
        account: AccountId,
        thread: &ThreadId,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM mails WHERE account_id = ? AND thread_id = ? AND location = 'inbox' \
             AND locked = 0 AND gone_since IS NULL AND source <> 'sent' ORDER BY id",
        )
        .bind(account.get())
        .bind(thread.as_str())
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        Ok(ids.into_iter().map(MailId::new).collect())
    }

    async fn trust_subject(&self, id: MailId) -> Result<Option<TrustSubject>, RepositoryError> {
        let row = sqlx::query(
            "SELECT account_id, sender, dmarc_passed, is_phishing, source = 'sent' AS sent, \
             location = 'junk' AND gone_since IS NULL AS in_junk FROM mails WHERE id = ?",
        )
        .bind(id.get())
        .fetch_optional(self.read())
        .await
        .map_err(fail)?;
        row.map(|row| {
            let sender: Option<String> = row.try_get("sender").map_err(fail)?;
            Ok(TrustSubject {
                account: AccountId::new(row.try_get("account_id").map_err(fail)?),
                sender: sender
                    .map(|raw| EmailAddress::parse(&raw))
                    .transpose()
                    .map_err(fail)?,
                authenticated: row.try_get("dmarc_passed").map_err(fail)?,
                phishing: row.try_get("is_phishing").map_err(fail)?,
                sent: row.try_get("sent").map_err(fail)?,
                in_junk: row.try_get("in_junk").map_err(fail)?,
            })
        })
        .transpose()
    }

    async fn rescuable(&self, pattern: &TrustedPattern) -> Result<Vec<MailId>, RepositoryError> {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, sender FROM mails WHERE location = 'junk' AND sender IS NOT NULL \
             AND dmarc_passed = 1 AND is_phishing = 0 AND review IS NULL AND locked = 0 \
             AND gone_since IS NULL AND source <> 'sent' ORDER BY id",
        )
        .fetch_all(self.read())
        .await
        .map_err(fail)?;
        let mut ids = Vec::new();
        for (id, sender) in rows {
            if pattern.matches(&EmailAddress::parse(&sender).map_err(fail)?) {
                ids.push(MailId::new(id));
            }
        }
        Ok(ids)
    }

    async fn note_trusted(
        &self,
        job: JobId,
        pattern: &TrustedPattern,
    ) -> Result<(), RepositoryError> {
        sqlx::query("UPDATE move_jobs SET trusted = ? WHERE job_id = ?")
            .bind(pattern.as_str())
            .bind(job.get())
            .execute(self.write())
            .await
            .map_err(fail)?;
        Ok(())
    }

    async fn trusted_by(&self, job: JobId) -> Result<Option<String>, RepositoryError> {
        let pattern: Option<Option<String>> =
            sqlx::query_scalar("SELECT trusted FROM move_jobs WHERE job_id = ?")
                .bind(job.get())
                .fetch_optional(self.read())
                .await
                .map_err(fail)?;
        Ok(pattern.flatten())
    }

    async fn begin(
        &self,
        job: JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<MoveSubject>, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let taken = sqlx::query(
            "UPDATE mail_moves SET state = 'moving' \
             WHERE job_id = ? AND mail_id = ? AND state = 'waiting'",
        )
        .bind(job.get())
        .bind(id.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?
        .rows_affected();
        if taken == 0 {
            return Ok(None);
        }
        let subject = take(&mut tx, id, at).await?;
        tx.commit().await.map_err(fail)?;
        Ok(subject)
    }

    async fn missed(&self, job: JobId, id: MailId, how: MoveMissed) -> Result<(), RepositoryError> {
        let state = match how {
            MoveMissed::Skipped => "skipped",
            MoveMissed::Failed => "failed",
        };
        sqlx::query("UPDATE mail_moves SET state = ? WHERE job_id = ? AND mail_id = ?")
            .bind(state)
            .bind(job.get())
            .bind(id.get())
            .execute(self.write())
            .await
            .map_err(fail)?;
        Ok(())
    }

    async fn moved(
        &self,
        job: JobId,
        id: MailId,
        origin: MoveOrigin,
        done: MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        sqlx::query(
            "UPDATE mail_moves SET state = 'moved', from_location = ?, from_folder = ?, \
             from_review = ?, from_review_at = ? WHERE job_id = ? AND mail_id = ?",
        )
        .bind(origin.location.code())
        .bind(path_of(&origin.location))
        .bind(origin.review.map(|(review, _)| review.code()))
        .bind(origin.review.map(|(_, at)| to_db(at)))
        .bind(job.get())
        .bind(id.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        place(&mut tx, id, &done).await?;
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)
    }

    async fn open_undo(
        &self,
        job: JobId,
        at: DateTime<Utc>,
    ) -> Result<UndoOpened, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let opened = sqlx::query(
            "UPDATE move_jobs SET undone_at = ? WHERE job_id = ? AND undone_at IS NULL",
        )
        .bind(to_db(at))
        .bind(job.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?
        .rows_affected();
        if opened == 0 {
            let known: Option<i64> =
                sqlx::query_scalar("SELECT job_id FROM move_jobs WHERE job_id = ?")
                    .bind(job.get())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(fail)?;
            return Ok(match known {
                Some(_) => UndoOpened::AlreadyUndone,
                None => UndoOpened::Unknown,
            });
        }
        sqlx::query(
            "UPDATE mail_moves SET state = 'dropped' WHERE job_id = ? AND state = 'waiting'",
        )
        .bind(job.get())
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        let moved = mails_in(&mut tx, job, "'moving', 'moved'").await?;
        tx.commit().await.map_err(fail)?;
        Ok(UndoOpened::Opened(moved))
    }

    async fn begin_undo(
        &self,
        job: JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<(MoveSubject, UserMove, MoveOrigin)>, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        let row = sqlx::query(
            "SELECT target, from_location, from_folder, from_review, from_review_at \
             FROM mail_moves JOIN move_jobs USING (job_id) \
             WHERE job_id = ? AND mail_id = ? AND state = 'moved'",
        )
        .bind(job.get())
        .bind(id.get())
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let target: String = row.try_get("target").map_err(fail)?;
        let target = UserMove::from_code(&target).ok_or_else(corrupt)?;
        let origin = MoveOrigin {
            location: location(&row, "from_location", "from_folder")?,
            review: reviewed(&row, "from_review", "from_review_at")?,
        };
        let subject = take(&mut tx, id, at).await?;
        tx.commit().await.map_err(fail)?;
        Ok(subject.map(|subject| (subject, target, origin)))
    }

    async fn undone(
        &self,
        job: JobId,
        id: MailId,
        done: MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        sqlx::query("UPDATE mail_moves SET state = 'undone' WHERE job_id = ? AND mail_id = ?")
            .bind(job.get())
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        place(&mut tx, id, &done).await?;
        insert_entry(&mut tx, &audit).await.map_err(fail)?;
        tx.commit().await.map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, TimeZone};
    use domain::{
        ActionStatus, Actor, AiOutcome, AuditAction, Category, DeviceId, DeviceName, FolderPath,
        JobKind, MailMeta, PlannedAction, Resource, TagKey,
    };
    use ports::{Inserted, JobRepository, MailRepository, NewJob, NewMail};

    use super::*;
    use crate::store::test_store;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap()
    }

    async fn open() -> (Store, tempfile::TempDir) {
        let (store, dir) = test_store().await;
        for (id, email) in [(1, "a@example.test"), (2, "b@example.test")] {
            sqlx::query(
                "INSERT INTO accounts (id, provider, email, created_at) \
                 VALUES (?, 'gmail', ?, ?)",
            )
            .bind(id)
            .bind(email)
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        }
        (store, dir)
    }

    fn new_mail(account: i64, id: &str, location: Location) -> NewMail {
        NewMail {
            meta: MailMeta {
                account: AccountId::new(account),
                provider_id: ProviderMailId::new(id).unwrap(),
                thread: None,
                received_at: t0() - TimeDelta::days(1),
                sender: Some(EmailAddress::parse("News@Example.test").unwrap()),
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: Some(false),
                locked: false,
                location,
            },
            message_key: Some(MessageKey::new(format!("<{id}@example.test>")).unwrap()),
            body: "Invented body.".to_owned(),
            source: Location::Inbox,
            category: Some(Category::Tag(TagKey::from_stored("work").unwrap())),
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::Adopted,
            ai_tried_at: None,
            action: Some(PlannedAction::Archive),
            action_status: Some(ActionStatus::Pending),
            action_origin: domain::ActionOrigin::ClaudeDecision,
        }
    }

    async fn insert(store: &Store, mail: NewMail) -> MailId {
        match store.insert(mail, None).await.unwrap() {
            Inserted::Stored(id) => id,
            other => panic!("{other:?}"),
        }
    }

    async fn job_of_moves(store: &Store) -> JobId {
        let new = NewJob {
            kind: JobKind::new("mails_move").unwrap(),
            total: None,
            created_at: t0(),
        };
        JobRepository::create(store, new).await.unwrap().id
    }

    fn entry(id: MailId) -> AuditEntry {
        let actor = Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap());
        AuditEntry::new(t0(), &actor, Resource::Mail, AuditAction::Moved)
            .resource_id(id.to_string())
    }

    fn done(id: &str, location: Location, review: Reviewed) -> MoveDone {
        MoveDone {
            location,
            provider_id: ProviderMailId::new(id).unwrap(),
            review,
            at: t0(),
        }
    }

    fn bills() -> Location {
        Location::Folder(FolderPath::parse("Bills/Power").unwrap())
    }

    async fn audited(store: &Store) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM audit")
            .fetch_one(store.read())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_mail_moves_and_comes_back_with_all_it_had() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail(1, "m1", bills())).await;
        sqlx::query("UPDATE mails SET gone_since = ?, action_retry_at = ?")
            .bind(to_db(t0()))
            .bind(to_db(t0() + TimeDelta::hours(6)))
            .execute(store.write())
            .await
            .unwrap();
        let job = job_of_moves(&store).await;
        let asked = [id, MailId::new(999)];
        let mails = MoveRepository::create(&store, job, UserMove::Trash, &asked);
        assert_eq!(mails.await.unwrap(), [(AccountId::new(1), id)]);

        let taken = store.begin(job, id, t0()).await.unwrap().unwrap();
        let subject = MoveSubject {
            id,
            account: AccountId::new(1),
            provider_id: ProviderMailId::new("m1").unwrap(),
            message_key: Some(MessageKey::new("<m1@example.test>").unwrap()),
            subject: "Invented subject".to_owned(),
            location: bills(),
            sent: false,
            review: None,
        };
        assert_eq!(taken, subject);
        // Being moved: nobody else takes it.
        assert_eq!(store.begin(job, id, t0()).await.unwrap(), None);
        // The planned move is dropped, not the tag; found though deferred.
        let pending = store.pending_mail(id).await.unwrap().unwrap();
        assert_eq!(pending.action, PlannedAction::None);
        assert_eq!(pending.category.unwrap().as_str(), "work");
        assert!(
            store
                .pending(AccountId::new(1), t0())
                .await
                .unwrap()
                .is_empty()
        );

        let verdict = Some((Review::Rescued, t0() - TimeDelta::days(2)));
        let origin = MoveOrigin {
            location: bills(),
            review: verdict,
        };
        let moved = done("m1-trash", Location::Trash, None);
        store
            .moved(job, id, origin.clone(), moved, entry(id))
            .await
            .unwrap();
        assert_eq!(audited(&store).await, 1);
        let row: (String, Option<String>, String, Option<String>, String) = sqlx::query_as(
            "SELECT location, folder_path, provider_id, gone_since, moved_at FROM mails",
        )
        .fetch_one(store.read())
        .await
        .unwrap();
        assert_eq!(
            row,
            ("trash".into(), None, "m1-trash".into(), None, to_db(t0()))
        );

        let opened = store.open_undo(job, t0()).await.unwrap();
        assert_eq!(opened, UndoOpened::Opened(vec![(AccountId::new(1), id)]));
        let (subject, to, from) = store.begin_undo(job, id, t0()).await.unwrap().unwrap();
        assert_eq!(subject.location, Location::Trash);
        assert_eq!((to, from), (UserMove::Trash, origin));
        let back = done("m1-back", bills(), verdict);
        store.undone(job, id, back, entry(id)).await.unwrap();
        assert_eq!(audited(&store).await, 2);
        let next = job_of_moves(&store).await;
        MoveRepository::create(&store, next, UserMove::Junk, &[id])
            .await
            .unwrap();
        let now = store.begin(next, id, t0()).await.unwrap().unwrap();
        assert_eq!((now.location, now.review), (bills(), verdict));
        // Back already.
        assert_eq!(store.begin_undo(job, id, t0()).await.unwrap(), None);
        store.close().await;
    }

    #[tokio::test]
    async fn an_undo_drops_what_waits_and_takes_what_moves_once() {
        let (store, _dir) = open().await;
        let mut ids = Vec::new();
        for (account, id) in [(2, "a"), (1, "b"), (1, "c"), (1, "d"), (1, "e")] {
            ids.push(insert(&store, new_mail(account, id, Location::Inbox)).await);
        }
        let [moved, moving, waiting, skipped, failed] = ids[..] else {
            panic!("five mails");
        };
        let job = job_of_moves(&store).await;
        MoveRepository::create(&store, job, UserMove::Archive, &ids)
            .await
            .unwrap();
        for id in [moved, moving, skipped, failed] {
            store.begin(job, id, t0()).await.unwrap().unwrap();
        }
        let origin = MoveOrigin {
            location: Location::Inbox,
            review: None,
        };
        let at = done("a", Location::Archive, None);
        store
            .moved(job, moved, origin, at, entry(moved))
            .await
            .unwrap();
        store
            .missed(job, skipped, MoveMissed::Skipped)
            .await
            .unwrap();
        store.missed(job, failed, MoveMissed::Failed).await.unwrap();

        let opened = store.open_undo(job, t0()).await.unwrap();
        let expected = vec![(AccountId::new(1), moving), (AccountId::new(2), moved)];
        assert_eq!(opened, UndoOpened::Opened(expected));
        assert_eq!(store.begin(job, waiting, t0()).await.unwrap(), None);
        for id in [moving, waiting, skipped, failed] {
            assert_eq!(store.begin_undo(job, id, t0()).await.unwrap(), None);
        }
        let again = store.open_undo(job, t0()).await.unwrap();
        assert_eq!(again, UndoOpened::AlreadyUndone);
        let unknown = store.open_undo(JobId::new(999), t0()).await.unwrap();
        assert_eq!(unknown, UndoOpened::Unknown);
        store.close().await;
    }

    #[tokio::test]
    async fn archive_all_takes_one_address_in_the_inbox() {
        let (store, _dir) = open().await;
        let here = insert(&store, new_mail(1, "a", Location::Inbox)).await;
        let there = insert(&store, new_mail(2, "b", Location::Inbox)).await;
        insert(&store, new_mail(1, "c", Location::Archive)).await;
        insert(&store, new_mail(1, "d", bills())).await;
        let mut other = new_mail(1, "e", Location::Inbox);
        other.meta.sender = Some(EmailAddress::parse("other@example.test").unwrap());
        insert(&store, other).await;
        let mut locked = new_mail(1, "f", Location::Inbox);
        locked.meta.locked = true;
        insert(&store, locked).await;
        let mut sent = new_mail(1, "g", Location::Inbox);
        sent.source = Location::Sent;
        insert(&store, sent).await;
        let gone = insert(&store, new_mail(1, "h", Location::Inbox)).await;
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(t0()))
            .bind(gone.get())
            .execute(store.write())
            .await
            .unwrap();
        // Left out of the statistics: archived with the others.
        sqlx::query("UPDATE mails SET left_out = 1 WHERE id = ?")
            .bind(there.get())
            .execute(store.write())
            .await
            .unwrap();
        let sender = EmailAddress::parse("news@example.test").unwrap();
        assert_eq!(store.archivable_from(&sender).await.unwrap(), [here, there]);
        store.close().await;
    }

    async fn set(store: &Store, id: MailId, what: &str) {
        sqlx::query(&format!("UPDATE mails SET {what} WHERE id = ?"))
            .bind(id.get())
            .execute(store.write())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn trusting_takes_only_the_safe_mails_of_the_sender() {
        let (store, _dir) = open().await;
        let from = |account, id: &str, sender: &str| {
            let mut mail = new_mail(account, id, Location::Junk);
            mail.meta.sender = Some(EmailAddress::parse(sender).unwrap());
            mail
        };
        let here = insert(&store, from(1, "a", "news@shop.test")).await;
        let there = insert(&store, from(2, "b", "billing@mail.shop.test")).await;
        insert(&store, from(1, "c", "news@notshop.test")).await;
        let left = [
            "location = 'inbox'",
            "location = 'trash'",
            "dmarc_passed = 0",
            "is_phishing = 1",
            "review = 'confirmed', review_at = '2026-01-01T00:00:00Z'",
            "review = 'rescued', review_at = '2026-01-01T00:00:00Z'",
            "locked = 1",
            "gone_since = '2026-01-01T00:00:00Z'",
            "source = 'sent'",
            "sender = NULL",
        ];
        for (n, what) in left.iter().enumerate() {
            let id = insert(&store, from(1, &format!("left{n}"), "news@shop.test")).await;
            set(&store, id, what).await;
        }
        let taken = async |raw| {
            let pattern = TrustedPattern::parse(raw).unwrap();
            store.rescuable(&pattern).await.unwrap()
        };
        assert_eq!(taken("shop.test").await, [here, there]);
        assert_eq!(taken("news@shop.test").await, [here]);
        store.close().await;
    }

    #[tokio::test]
    async fn what_trusting_from_a_mail_needs_to_know() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail(1, "a", Location::Junk)).await;
        let plain = TrustSubject {
            account: AccountId::new(1),
            sender: Some(EmailAddress::parse("news@example.test").unwrap()),
            authenticated: true,
            phishing: false,
            sent: false,
            in_junk: true,
        };
        let now = async || store.trust_subject(id).await.unwrap().unwrap();
        assert_eq!(now().await, plain);
        set(&store, id, "gone_since = '2026-01-01T00:00:00Z'").await;
        assert!(!now().await.in_junk);
        set(&store, id, "gone_since = NULL, location = 'archive'").await;
        assert!(!now().await.in_junk);
        set(
            &store,
            id,
            "sender = NULL, dmarc_passed = 0, is_phishing = 1, source = 'sent'",
        )
        .await;
        let other = TrustSubject {
            sender: None,
            authenticated: false,
            phishing: true,
            sent: true,
            in_junk: false,
            ..plain
        };
        assert_eq!(now().await, other);
        let unknown = store.trust_subject(MailId::new(999)).await.unwrap();
        assert_eq!(unknown, None);
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_keeps_the_pattern_it_began_to_trust() {
        let (store, _dir) = open().await;
        let plain = job_of_moves(&store).await;
        let trusting = job_of_moves(&store).await;
        for job in [plain, trusting] {
            MoveRepository::create(&store, job, UserMove::Inbox, &[])
                .await
                .unwrap();
        }
        let pattern = TrustedPattern::parse("shop.test").unwrap();
        store.note_trusted(trusting, &pattern).await.unwrap();
        let of = async |job| store.trusted_by(job).await.unwrap();
        assert_eq!(of(trusting).await.as_deref(), Some("shop.test"));
        assert_eq!(of(plain).await, None);
        assert_eq!(of(JobId::new(999)).await, None);
        store.close().await;
    }

    #[tokio::test]
    async fn a_failed_entry_rolls_the_move_back() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail(1, "m1", Location::Inbox)).await;
        let job = job_of_moves(&store).await;
        MoveRepository::create(&store, job, UserMove::Archive, &[id])
            .await
            .unwrap();
        store.begin(job, id, t0()).await.unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .execute(store.write())
        .await
        .unwrap();
        let origin = MoveOrigin {
            location: Location::Inbox,
            review: None,
        };
        let at = done("m1", Location::Archive, None);
        assert!(store.moved(job, id, origin, at, entry(id)).await.is_err());
        let row: (String, String) = sqlx::query_as(
            "SELECT location, state FROM mails JOIN mail_moves ON mail_id = mails.id",
        )
        .fetch_one(store.read())
        .await
        .unwrap();
        assert_eq!(row, ("inbox".into(), "moving".into()));
        store.close().await;
    }

    #[tokio::test]
    async fn a_listing_from_before_the_move_neither_moves_nor_removes_the_mail() {
        let (store, _dir) = open().await;
        let id = insert(&store, new_mail(1, "m1", Location::Inbox)).await;
        let job = job_of_moves(&store).await;
        MoveRepository::create(&store, job, UserMove::Archive, &[id])
            .await
            .unwrap();
        store.begin(job, id, t0()).await.unwrap();
        // The label check takes `touched_at` for a label written.
        let target = store.label_target(id).await.unwrap().unwrap();
        assert_eq!(target.touched_at, None);

        sqlx::query("UPDATE mails SET gone_since = ?, action_status = 'applied'")
            .bind(to_db(t0()))
            .execute(store.write())
            .await
            .unwrap();
        let (is_read, received_at): (Option<bool>, String) =
            sqlx::query_as("SELECT is_read, received_at FROM mails")
                .fetch_one(store.read())
                .await
                .unwrap();
        let expected = domain::Stored {
            provider_id: ProviderMailId::new("m1").unwrap(),
            message_key: None,
            location: Location::Inbox,
            is_read,
            received_at: from_db(&received_at).unwrap(),
            gone_since: Some(t0()),
        };
        let update = domain::MailUpdate {
            location: Some(Location::Junk),
            ..Default::default()
        };
        let later = t0() + chrono::TimeDelta::seconds(1);
        for (asked, done) in [(t0(), false), (later, true)] {
            let written = store.reconcile(id, &expected, &update, asked, later, None);
            assert_eq!(written.await.unwrap(), done);
            let pruned = store.prune(id, t0(), asked, entry(id));
            assert_eq!(pruned.await.unwrap(), done);
        }
        store.close().await;
    }

    #[tokio::test]
    async fn the_rows_go_with_their_mail_and_their_job() {
        let (store, _dir) = open().await;
        let a = insert(&store, new_mail(1, "a", Location::Inbox)).await;
        let b = insert(&store, new_mail(2, "b", Location::Inbox)).await;
        let job = job_of_moves(&store).await;
        MoveRepository::create(&store, job, UserMove::Archive, &[a, b])
            .await
            .unwrap();
        let count = async || -> i64 {
            sqlx::query_scalar("SELECT COUNT(*) FROM mail_moves")
                .fetch_one(store.read())
                .await
                .unwrap()
        };
        sqlx::query("DELETE FROM mails WHERE id = ?")
            .bind(a.get())
            .execute(store.write())
            .await
            .unwrap();
        assert_eq!(count().await, 1);
        store
            .finish(
                job,
                domain::JobStatus::Succeeded,
                Default::default(),
                None,
                t0(),
            )
            .await
            .unwrap();
        let deleted = store
            .delete_finished_before(t0() + TimeDelta::days(30))
            .await;
        assert_eq!(deleted.unwrap(), 1);
        assert_eq!(count().await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn muting_archives_the_inbox_mails_of_the_conversation_only() {
        let (store, _dir) = open().await;
        let thread = |raw: &str| ThreadId::new(raw).unwrap();
        let of = |account, id, location, raw: Option<&str>| {
            let mut mail = new_mail(account, id, location);
            mail.meta.thread = raw.map(thread);
            mail
        };
        let one = insert(&store, of(1, "m1", Location::Inbox, Some("t1"))).await;
        let two = insert(&store, of(1, "m2", Location::Inbox, Some("t1"))).await;
        for (id, location) in [("m3", Location::Archive), ("m4", Location::Junk)] {
            insert(&store, of(1, id, location, Some("t1"))).await;
        }
        insert(&store, of(1, "m5", Location::Inbox, Some("t2"))).await;
        insert(&store, of(1, "m6", Location::Inbox, None)).await;
        insert(&store, of(2, "m7", Location::Inbox, Some("t1"))).await;
        let mut locked = of(1, "m8", Location::Inbox, Some("t1"));
        locked.meta.locked = true;
        insert(&store, locked).await;
        let mut sent = of(1, "m9", Location::Inbox, Some("t1"));
        sent.source = Location::Sent;
        insert(&store, sent).await;
        let gone = insert(&store, of(1, "m10", Location::Inbox, Some("t1"))).await;
        sqlx::query("UPDATE mails SET gone_since = ? WHERE id = ?")
            .bind(to_db(t0()))
            .bind(gone.get())
            .execute(store.write())
            .await
            .unwrap();
        let account = AccountId::new(1);
        let found = store.archivable_in(account, &thread("t1")).await.unwrap();
        assert_eq!(found, [one, two]);
    }
}
