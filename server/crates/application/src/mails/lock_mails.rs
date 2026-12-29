//! Locking mails: Claude no longer moves them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use domain::{Actor, JobKind, MailId};
use ports::{LockState, LockWritten, MailProvider, MailProviderError, RepositoryError};
use tracing::Instrument;

use super::MailJob;
use super::mailbox::{self, MailboxError};
use crate::Deps;
use crate::jobs::{JobError, Progress, StartJob};
use crate::sync::locate::locate_row;
use crate::sync::locks::lock_entry;

/// The job kind of [`LockManyMails`].
pub const LOCK_JOB: &str = "mails_lock";

/// The job counter of the mails whose mailbox did not take the lock yet.
pub const LOCK_WAITING: &str = "waiting";

/// The job counter of the mails whose mailbox cannot hold a lock.
pub const LOCK_UNSUPPORTED: &str = "unsupported";

/// Where the mailbox stands on a lock the server holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockInMailbox {
    /// It holds the same.
    Written,
    /// It could not be written now: the lock mirror tries again at each
    /// pass.
    Waiting,
    /// It cannot hold it where the mail is. The mirror tries again too, in
    /// case the mail moves.
    Unsupported,
}

#[derive(Debug, thiserror::Error)]
pub enum LockMailError {
    /// Unknown mail, one missing from its mailbox, or one of an account
    /// being removed.
    #[error("not_found")]
    NotFound,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Locks or unlocks one mail. The user asked for it, so the dry-run mode
/// does not hold it back (`ActionOrigin::LockPush`).
pub struct LockMail(Deps);

impl LockMail {
    pub fn new(deps: Deps) -> Self {
        LockMail(deps)
    }

    /// The index first, then the mailbox: the lock holds even when the
    /// mailbox does not take it. Audited as `locked` or `unlocked` when the
    /// index changed.
    pub async fn execute(
        &self,
        id: MailId,
        locked: bool,
        actor: &Actor,
    ) -> Result<LockInMailbox, LockMailError> {
        let deps = &self.0;
        let row = store(deps, &[id], locked, actor).await?.pop();
        let row = row.ok_or(LockMailError::NotFound)?;
        let provider = match mailbox::open(deps, row.account).await {
            Ok(provider) => Some(provider),
            Err(MailboxError::Repository(error)) => return Err(error.into()),
            Err(MailboxError::Gone) => return Err(LockMailError::NotFound),
            Err(_) => None,
        };
        match send(deps, provider, id).await {
            Ok(sent) => Ok(sent),
            Err(MailboxError::Repository(error)) => Err(error.into()),
            Err(MailboxError::Gone) => Err(LockMailError::NotFound),
            Err(_) => Ok(LockInMailbox::Waiting),
        }
    }
}

/// Locks or unlocks several mails, in a [`LOCK_JOB`] job.
pub struct LockManyMails(Deps);

impl LockManyMails {
    pub fn new(deps: Deps) -> Self {
        LockManyMails(deps)
    }

    /// Each mail as [`LockMail`] does, an id given twice once. All of them
    /// are locked here before this returns; the job is about their
    /// mailboxes. Only a mail not found counts as failed. Once a mailbox
    /// must be reconnected, asks to wait or was out of reach three times in
    /// a row, its remaining mails wait without a call. A storage error
    /// fails the job.
    pub async fn execute(
        &self,
        ids: &[MailId],
        locked: bool,
        actor: &Actor,
    ) -> Result<MailJob, RepositoryError> {
        let deps = self.0.clone();
        let mut seen = HashSet::new();
        let ids: Vec<MailId> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        let kind = JobKind::new(LOCK_JOB).map_err(|err| RepositoryError(Box::new(err)))?;
        let handle = StartJob::new(deps.clone())
            .execute(kind, Some(ids.len() as u64))
            .await?;
        let job_id = handle.id();
        let rows = match store(&deps, &ids, locked, actor).await {
            Ok(rows) => rows,
            Err(error) => {
                handle.run(|_| async { Err(storage_error()) }).await;
                return Err(error);
            }
        };
        let work = async move {
            handle
                .run(move |progress| async move {
                    send_many(&deps, ids.len(), rows, &progress)
                        .await
                        .map_err(|error| {
                            tracing::warn!(%error, "locking mails failed");
                            storage_error()
                        })
                })
                .await
        }
        .instrument(tracing::info_span!("mails_lock"));
        Ok(MailJob {
            job_id,
            work: Box::pin(work),
        })
    }
}

fn storage_error() -> JobError {
    JobError("storage_error".to_owned())
}

/// Writes the lock in the index. Returns the mails found, those already in
/// that state included.
async fn store(
    deps: &Deps,
    ids: &[MailId],
    locked: bool,
    actor: &Actor,
) -> Result<Vec<LockState>, RepositoryError> {
    let mut rows = Vec::new();
    let mut accounts = HashMap::new();
    for row in deps.mails.lock_targets(ids).await? {
        let connected = match accounts.get(&row.account) {
            Some(connected) => *connected,
            None => {
                // An account being removed is gone for the user.
                let connected = deps.accounts.get(row.account).await?.is_some();
                accounts.insert(row.account, connected);
                connected
            }
        };
        if connected {
            rows.push(row);
        }
    }
    let now = deps.clock.now();
    let entries = rows
        .iter()
        // Those already so too: the row may change before the write.
        .map(|row| (row.id, lock_entry(now, actor, row, locked)))
        .collect();
    deps.mails.set_locks(entries, locked, now).await?;
    Ok(rows)
}

async fn send_many(
    deps: &Deps,
    asked: usize,
    rows: Vec<LockState>,
    progress: &Arc<Progress>,
) -> Result<(), RepositoryError> {
    for _ in rows.len()..asked {
        progress.step(false).await;
    }
    let mails = rows.into_iter().map(|row| (row.account, row.id)).collect();
    mailbox::for_each(deps, mails, |provider, id| async move {
        let sent = send(deps, provider, id).await;
        // The counter first: a client that sees every mail done sees what
        // became of them.
        match &sent {
            Ok(LockInMailbox::Written) => {}
            Ok(LockInMailbox::Unsupported) => progress.count(LOCK_UNSUPPORTED, 1).await,
            Err(MailboxError::Repository(_)) => return sent.map(|_| ()),
            // Nothing is left to try again.
            Err(MailboxError::Gone) => {
                progress.step(false).await;
                return sent.map(|_| ());
            }
            Ok(LockInMailbox::Waiting) | Err(_) => progress.count(LOCK_WAITING, 1).await,
        }
        progress.step(true).await;
        sent.map(|_| ())
    })
    .await
}

/// Sends the mailbox the lock the index holds now, unless it was sent
/// already: of two requests that cross, the last one stays on both sides.
/// `Gone` when the mail is not stored any more, or its account.
async fn send(
    deps: &Deps,
    provider: Option<Arc<dyn MailProvider>>,
    id: MailId,
) -> Result<LockInMailbox, MailboxError> {
    let _held = deps.sync.mail(id).await;
    let row = deps.mails.lock_targets(&[id]).await?.pop();
    let row = row.ok_or(MailboxError::Gone)?;
    if row.locked == row.locked_remote {
        return Ok(LockInMailbox::Written);
    }
    // The user may remove the account during a long job.
    if deps.accounts.get(row.account).await?.is_none() {
        return Err(MailboxError::Gone);
    }
    let provider = provider.ok_or(MailboxError::Unavailable { over: true })?;
    let mut sent = provider.set_locked(&row.provider_id, row.locked).await;
    if matches!(sent, Err(MailProviderError::NotFound)) {
        // Moved since the last pass, under another id: the next pass
        // stores that id.
        let key = row.message_key.as_ref();
        let provider = provider.as_ref();
        sent = match locate_row(deps, row.account, provider, &row.provider_id, key).await? {
            Ok(located) => provider.set_locked(&located.id, row.locked).await,
            Err(error) => Err(error),
        };
    }
    match sent {
        Ok(LockWritten::Yes) => {
            // After the mailbox took it: a listing asked for before is older.
            let now = deps.clock.now();
            deps.mails.lock_sent(id, row.locked, now).await?;
            Ok(LockInMailbox::Written)
        }
        Ok(LockWritten::Unsupported) => Ok(LockInMailbox::Unsupported),
        Err(error) => Err(mailbox::refusal(deps, row.account, error).await?),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use domain::{
        AuditAction, AuditValue, Changes, DeviceId, DeviceName, JobStatus, Location, MessageKey,
        Mode, Resource,
    };
    use futures_util::FutureExt;
    use ports::{AccountRepository, JobRepository, MailRepository};

    use super::*;
    use crate::sync::account::tests::{
        Fixture, connect, fixture, hours, reconnect, row, seed, seed_keyed, t0, unavailable,
    };

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    async fn inbox(f: &Fixture, id: &str) -> MailId {
        seed(f, id, Location::Inbox, t0() - hours(1)).await
    }

    async fn one(f: &Fixture, id: MailId, locked: bool) -> LockInMailbox {
        let lock = LockMail::new(f.deps.clone());
        lock.execute(id, locked, &actor()).await.unwrap()
    }

    async fn start(f: &Fixture, ids: &[MailId], locked: bool) -> MailJob {
        let lock = LockManyMails::new(f.deps.clone());
        lock.execute(ids, locked, &actor()).await.unwrap()
    }

    /// Runs the job; `(waiting, unsupported, failed)`.
    async fn finish(f: &Fixture, job: MailJob) -> (u64, u64, u64) {
        assert_eq!(job.work.await, JobStatus::Succeeded);
        let progress = f.jobs.get(job.job_id).await.unwrap().unwrap().progress;
        assert_eq!(progress.total, Some(progress.done));
        let count = |name| progress.counters.get(name).copied().unwrap_or(0);
        (
            count(LOCK_WAITING),
            count(LOCK_UNSUPPORTED),
            progress.failed,
        )
    }

    fn in_box(f: &Fixture, id: &str) -> bool {
        f.provider.mail(id).unwrap().meta.locked
    }

    fn sent(f: &Fixture) -> Vec<String> {
        let calls = f.calls().into_iter();
        calls.filter(|c| c.starts_with("set_locked")).collect()
    }

    fn refused() -> MailProviderError {
        MailProviderError::Rejected {
            detail: "invented".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_index_and_the_mailbox_take_the_lock_and_the_device_is_audited() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        for (n, locked, action) in [
            (1, true, AuditAction::Locked),
            (2, false, AuditAction::Unlocked),
        ] {
            assert_eq!(one(&f, id, locked).await, LockInMailbox::Written);
            assert_eq!(f.mails.lock(id), (locked, locked));
            assert_eq!(in_box(&f, "m1"), locked);
            let audit = f.mails.audit();
            assert_eq!(audit.len(), n);
            let entry = &audit[n - 1];
            assert_eq!(entry.action, action);
            assert_eq!(entry.resource, Resource::Mail);
            assert_eq!(entry.resource_id, Some(id.to_string()));
            assert_eq!(entry.resource_label.as_deref(), Some("Invented subject"));
            assert_eq!(entry.account_id, Some(f.id()));
            assert_eq!(entry.actor, actor());
            let changes: (_, AuditValue, AuditValue) = ("locked", (!locked).into(), locked.into());
            assert_eq!(entry.changes, Some(Changes::diff([changes])));
        }
    }

    #[tokio::test]
    async fn a_state_the_mail_already_has_changes_nothing() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        one(&f, id, true).await;
        f.clock.advance(hours(1));
        assert_eq!(one(&f, id, true).await, LockInMailbox::Written);
        assert_eq!(sent(&f), ["set_locked m1 true"]);
        assert_eq!(f.mails.audit().len(), 1);
        let row = f.mails.lock_targets(&[id]).await.unwrap().remove(0);
        assert_eq!(row.lock_changed_at, Some(t0()));
    }

    #[tokio::test]
    async fn any_mail_can_be_locked_wherever_it_is() {
        for place in [
            Location::Archive,
            Location::Junk,
            Location::Trash,
            Location::Sent,
        ] {
            let f = fixture();
            let id = seed(&f, "m1", place.clone(), t0() - hours(1)).await;
            assert_eq!(one(&f, id, true).await, LockInMailbox::Written, "{place:?}");
            assert_eq!(f.mails.lock(id), (true, true), "{place:?}");
        }
    }

    #[tokio::test]
    async fn a_mailbox_that_fails_leaves_the_lock_here_for_the_next_pass() {
        for error in [unavailable(None), refused()] {
            // In dry-run and in the trash too.
            for place in [Location::Inbox, Location::Trash] {
                let f = fixture();
                f.settings.store_mode(Mode::DryRun);
                let id = seed(&f, "m1", place, t0() - hours(1)).await;
                f.provider.fail_on("set_locked m1", error.clone());
                assert_eq!(one(&f, id, true).await, LockInMailbox::Waiting);
                assert_eq!(f.mails.lock(id), (true, false));
                f.clock.advance(hours(1));
                f.pass().await;
                assert_eq!(f.mails.lock(id), (true, true));
                assert!(in_box(&f, "m1"));
                // The pass adds no entry: it sent what the user asked.
                assert_eq!(f.mails.audit().len(), 1);
            }
        }
    }

    #[tokio::test]
    async fn an_account_to_reconnect_is_marked_and_the_lock_holds() {
        for on_open in [true, false] {
            let f = fixture();
            let id = inbox(&f, "m1").await;
            if on_open {
                f.connector.fail_next(reconnect());
            } else {
                f.provider.fail_next(reconnect());
            }
            assert_eq!(one(&f, id, true).await, LockInMailbox::Waiting);
            assert_eq!(f.mails.lock(id), (true, false));
            assert!(f.accounts.credentials(f.id()).await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn a_mailbox_that_cannot_hold_the_lock_is_tried_again_at_each_pass() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.provider.refuse_locks("m1", true);
        assert_eq!(one(&f, id, true).await, LockInMailbox::Unsupported);
        for _ in 0..2 {
            f.clock.advance(hours(1));
            assert!(!f.pass().await.locks_failed);
            // Never taken for a mail unlocked in the mailbox.
            assert_eq!(f.mails.lock(id), (true, false));
        }
        f.provider.refuse_locks("m1", false);
        f.clock.advance(hours(1));
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert_eq!(f.mails.audit().len(), 1);
    }

    #[tokio::test]
    async fn a_mail_under_another_id_is_found_by_its_key() {
        let f = fixture();
        let key = Some(MessageKey::new("<m1@example.test>").unwrap());
        let received = t0() - hours(1);
        let id = seed_keyed(&f, "m1", Location::Inbox, received, Some(false), None, key).await;
        f.provider.change_id("m1", "m1-new");
        assert_eq!(one(&f, id, true).await, LockInMailbox::Written);
        assert!(in_box(&f, "m1-new"));
        assert_eq!(f.mails.lock(id), (true, true));

        // Nowhere any more: it waits, the reconciliation says it is gone.
        f.provider.remove_from_box("m1-new");
        assert_eq!(one(&f, id, false).await, LockInMailbox::Waiting);
        assert_eq!(f.mails.lock(id), (false, true));
        assert_eq!(row(&f, id).gone_since, None);
    }

    #[tokio::test]
    async fn an_unknown_mail_a_missing_one_or_one_of_a_removed_account_is_not_found() {
        let f = fixture();
        let gone = inbox(&f, "m1").await;
        f.mails.edit(gone, |_, now| now.gone_since = Some(t0()));
        let removed = inbox(&f, "m2").await;
        let lock = LockMail::new(f.deps.clone());
        for id in [MailId::new(999), gone] {
            let answer = lock.execute(id, true, &actor()).await;
            assert!(matches!(answer, Err(LockMailError::NotFound)));
        }
        f.accounts.begin_removal_now(f.id());
        let answer = lock.execute(removed, true, &actor()).await;
        assert!(matches!(answer, Err(LockMailError::NotFound)));
        assert_eq!(f.mails.lock(gone), (false, false));
        assert_eq!(f.mails.lock(removed), (false, false));
        assert!(f.calls().is_empty() && f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn of_two_requests_that_cross_the_last_one_stays_on_both_sides() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.hooked.hold_locks.store(true, Ordering::SeqCst);
        let mut locking = Box::pin(one(&f, id, true));
        assert!((&mut locking).now_or_never().is_none());
        // Asked while the mailbox takes the first one.
        let mut unlocking = Box::pin(one(&f, id, false));
        assert!((&mut unlocking).now_or_never().is_none());
        assert_eq!(f.mails.lock(id), (false, true));
        f.hooked.hold_locks.store(false, Ordering::SeqCst);
        assert_eq!(locking.await, LockInMailbox::Written);
        assert_eq!(unlocking.await, LockInMailbox::Written);
        assert_eq!(sent(&f), ["set_locked m1 true", "set_locked m1 false"]);
        assert_eq!(f.mails.lock(id), (false, false));
        assert!(!in_box(&f, "m1"));
    }

    #[tokio::test]
    async fn an_undo_is_sent_even_when_the_first_answer_was_lost() {
        for locked in [true, false] {
            let f = fixture();
            let id = inbox(&f, "m1").await;
            f.mails.set_lock(id, !locked, !locked);
            f.provider.set_box_lock("m1", !locked);
            f.provider.fail_on("set_locked m1", unavailable(None));
            assert_eq!(one(&f, id, locked).await, LockInMailbox::Waiting);
            // The mailbox had taken it all the same.
            f.provider.set_box_lock("m1", locked);
            assert_eq!(one(&f, id, !locked).await, LockInMailbox::Written);
            assert_eq!(in_box(&f, "m1"), !locked);
            assert_eq!(f.mails.lock(id), (!locked, !locked));
        }
    }

    #[tokio::test]
    async fn a_listing_started_before_the_mailbox_took_the_lock_is_older() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.hooked.hold_locks.store(true, Ordering::SeqCst);
        let mut locking = Box::pin(one(&f, id, true));
        assert!((&mut locking).now_or_never().is_none());
        f.clock.advance(hours(1));
        f.hooked.hold_locks.store(false, Ordering::SeqCst);
        assert_eq!(locking.await, LockInMailbox::Written);
        let row = f.mails.lock_targets(&[id]).await.unwrap().remove(0);
        assert_eq!(row.lock_changed_at, Some(t0() + hours(1)));
    }

    #[tokio::test]
    async fn a_mail_or_an_account_removed_meanwhile_is_not_found() {
        for account in [true, false] {
            let f = fixture();
            let id = inbox(&f, "m1").await;
            let held = f.deps.sync.mail(id).await;
            let lock = LockMail::new(f.deps.clone());
            let by = actor();
            let mut locking = Box::pin(lock.execute(id, true, &by));
            assert!((&mut locking).now_or_never().is_none());
            if account {
                f.accounts.begin_removal_now(f.id());
            } else {
                f.mails.remove(id);
            }
            drop(held);
            assert!(matches!(locking.await, Err(LockMailError::NotFound)));
            assert!(sent(&f).is_empty());
        }
    }

    #[tokio::test]
    async fn a_mail_unlocked_between_the_reading_and_the_write_is_locked() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.mails.set_lock(id, true, true);
        f.mails.change_lock_after_read(id, false, false);
        assert_eq!(one(&f, id, true).await, LockInMailbox::Written);
        assert_eq!(f.mails.lock(id), (true, true));
        assert!(in_box(&f, "m1"));
        let changes: (_, AuditValue, AuditValue) = ("locked", false.into(), true.into());
        let audit = f.mails.audit();
        assert_eq!(audit[0].changes, Some(Changes::diff([changes])));
    }

    #[tokio::test]
    async fn an_older_job_sends_what_was_asked_last() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        let job = start(&f, &[id], true).await;
        one(&f, id, false).await;
        assert_eq!(finish(&f, job).await, (0, 0, 0));
        assert_eq!(f.mails.lock(id), (false, false));
        assert!(!in_box(&f, "m1"));
    }

    #[tokio::test]
    async fn several_mails_are_all_locked_before_the_answer() {
        let f = fixture();
        let mut ids = Vec::new();
        for id in ["m1", "m2", "m3"] {
            ids.push(inbox(&f, id).await);
        }
        one(&f, ids[0], true).await;
        f.provider.refuse_locks("m3", true);
        // One given twice, and one that is not stored.
        ids.extend([ids[1], MailId::new(999)]);
        let job = start(&f, &ids, true).await;
        assert_eq!(sent(&f).len(), 1);
        for id in &ids[..3] {
            assert!(f.mails.lock(*id).0);
        }
        assert_eq!(f.mails.audit().len(), 3);
        assert_eq!(finish(&f, job).await, (0, 1, 1));
        assert_eq!(sent(&f)[1..], ["set_locked m2 true", "set_locked m3 true"]);
        assert_eq!(f.mails.lock(ids[1]), (true, true));
        assert_eq!(f.mails.lock(ids[2]), (true, false));
    }

    #[tokio::test]
    async fn a_mailbox_out_of_reach_three_times_is_left_alone_and_its_mails_wait() {
        let f = fixture();
        let other = connect(&f.accounts, "other@example.test").await;
        let mut ids = Vec::new();
        for n in 1..=5 {
            ids.push(inbox(&f, &format!("m{n}")).await);
            f.provider
                .fail_on(&format!("set_locked m{n}"), unavailable(None));
        }
        let elsewhere = inbox(&f, "o1").await;
        f.mails
            .edit(elsewhere, |mail, _| mail.meta.account = other.id);
        ids.push(elsewhere);
        let job = start(&f, &ids, true).await;
        assert_eq!(finish(&f, job).await, (5, 0, 0));
        let of_first = sent(&f).iter().filter(|c| c.contains(" m")).count();
        assert_eq!(of_first, 3);
        for id in &ids[..5] {
            assert_eq!(f.mails.lock(*id), (true, false));
        }
        assert_eq!(f.mails.lock(elsewhere), (true, true));
    }

    #[tokio::test]
    async fn a_mail_or_an_account_removed_during_the_job_is_not_called() {
        for account in [true, false] {
            let f = fixture();
            let id = inbox(&f, "m1").await;
            let mut job = start(&f, &[id], true).await;
            // The job has opened the mailbox, and waits for the mail.
            let held = f.deps.sync.mail(id).await;
            assert!((&mut job.work).now_or_never().is_none());
            if account {
                f.accounts.begin_removal_now(f.id());
            } else {
                f.mails.remove(id);
            }
            drop(held);
            assert_eq!(finish(&f, job).await, (0, 0, 1));
            assert!(sent(&f).is_empty());
        }
    }

    #[tokio::test]
    async fn a_storage_error_fails_the_job() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        let boom = || RepositoryError("invented".into());
        f.mails.fail_next(boom());
        let lock = LockManyMails::new(f.deps.clone());
        assert!(lock.execute(&[id], true, &actor()).await.is_err());
        // The job it had started does not stay running.
        assert!(f.jobs.list_running().await.unwrap().is_empty());

        let job = start(&f, &[id], true).await;
        f.mails.fail_next(boom());
        let job_id = job.job_id;
        assert_eq!(job.work.await, JobStatus::Failed);
        let progress = f.jobs.get(job_id).await.unwrap().unwrap().progress;
        assert_eq!(progress.done, 0);
        assert!(progress.counters.is_empty());
        // The lock was stored before.
        assert_eq!(f.mails.lock(id), (true, false));
    }
}
