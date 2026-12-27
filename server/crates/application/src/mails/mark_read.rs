//! Marking mails read or unread, in the mailbox then in the index.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use domain::{
    AccountId, Actor, AuditAction, AuditEntry, AuditValue, Changes, JobId, JobKind, JobStatus,
    MailId, Resource,
};
use futures_util::future::{BoxFuture, try_join_all};
use ports::{CredentialsError, MailProvider, MailProviderError, Refused, RepositoryError};
use tracing::Instrument;

use super::apply::ends_pass;
use crate::Deps;
use crate::accounts::{AccountCredentialsSink, MarkForReconnect};
use crate::jobs::{JobError, Progress, StartJob};
use crate::sync::locate::locate_row;

/// The job kind of [`MarkManyRead`].
pub const MARK_READ_JOB: &str = "mails_read";

/// Mails of one account that may find the mailbox out of reach, in a row,
/// before a job leaves its other mails: one failure may be the mail's own,
/// and each costs a timeout when the server is down.
const UNREACHABLE_IN_A_ROW: u32 = 3;

#[derive(Debug, thiserror::Error)]
pub enum MarkReadError {
    /// Unknown mail, one of an account being removed, or one the mailbox
    /// no longer has.
    #[error("not_found")]
    NotFound,
    /// The mailbox cannot be reached, or its account must be reconnected.
    /// `over`: for its other mails too, as [`ends_pass`] tells.
    #[error("provider_unavailable")]
    Unavailable { over: bool },
    /// The mailbox answered, and did not take the change.
    #[error("provider_refused")]
    Refused,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Marks one mail read or unread. The user asked for it, so the dry-run
/// mode does not hold it back (`ActionOrigin::MarkRead`).
pub struct MarkRead(Deps);

impl MarkRead {
    pub fn new(deps: Deps) -> Self {
        MarkRead(deps)
    }

    /// The mailbox first, then the index: an error leaves the index as it
    /// was. The mailbox is written even when the index already agrees,
    /// since the index may be late. Audited as `updated`
    /// (`changes {is_read: [old, new]}`) when the index changed.
    pub async fn execute(
        &self,
        id: MailId,
        read: bool,
        actor: &Actor,
    ) -> Result<(), MarkReadError> {
        let deps = &self.0;
        let asked_at = deps.clock.now();
        let target = deps.mails.read_targets(&[id]).await?.pop();
        let target = target.ok_or(MarkReadError::NotFound)?;
        let provider = open(deps, target.account).await?;
        mark(deps, provider.as_ref(), id, read, actor, asked_at).await
    }
}

/// A job that is stored: `work` runs it to its end and must be spawned by
/// the caller.
pub struct MarkReadStarted {
    pub job_id: JobId,
    pub work: BoxFuture<'static, JobStatus>,
}

/// Marks several mails read or unread, in a [`MARK_READ_JOB`] job.
pub struct MarkManyRead(Deps);

impl MarkManyRead {
    pub fn new(deps: Deps) -> Self {
        MarkManyRead(deps)
    }

    /// Each mail as [`MarkRead`] does, an id given twice once. A mail that
    /// fails, or that no longer exists, counts as failed and the others go
    /// on; once a mailbox must be reconnected, asks to wait or was out of
    /// reach [`UNREACHABLE_IN_A_ROW`] times, its remaining mails fail
    /// without a call. A mail the user marks again while the job runs is
    /// left as they last wanted it. A storage error fails the job.
    pub async fn execute(
        &self,
        ids: &[MailId],
        read: bool,
        actor: &Actor,
    ) -> Result<MarkReadStarted, RepositoryError> {
        let deps = self.0.clone();
        let asked_at = deps.clock.now();
        let mut seen = HashSet::new();
        let ids: Vec<MailId> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        let kind = JobKind::new(MARK_READ_JOB).map_err(|err| RepositoryError(Box::new(err)))?;
        let handle = StartJob::new(deps.clone())
            .execute(kind, Some(ids.len() as u64))
            .await?;
        let job_id = handle.id();
        let actor = actor.clone();
        let work = async move {
            handle
                .run(move |progress| async move {
                    mark_many(&deps, &ids, read, &actor, asked_at, &progress)
                        .await
                        .map_err(|error| {
                            tracing::warn!(%error, "marking mails read or unread failed");
                            JobError("storage_error".to_owned())
                        })
                })
                .await
        }
        .instrument(tracing::info_span!("mails_read"));
        Ok(MarkReadStarted {
            job_id,
            work: Box::pin(work),
        })
    }
}

/// The accounts side by side, the mails of one account in turn.
async fn mark_many(
    deps: &Deps,
    ids: &[MailId],
    read: bool,
    actor: &Actor,
    asked_at: DateTime<Utc>,
    progress: &Arc<Progress>,
) -> Result<(), RepositoryError> {
    let targets = deps.mails.read_targets(ids).await?;
    for _ in targets.len()..ids.len() {
        progress.step(false).await;
    }
    let mut accounts: BTreeMap<i64, Vec<MailId>> = BTreeMap::new();
    for target in targets {
        accounts
            .entry(target.account.get())
            .or_default()
            .push(target.id);
    }
    try_join_all(accounts.into_iter().map(|(account, ids)| async move {
        let mut provider = reachable(open(deps, AccountId::new(account)).await)?;
        let mut unreachable = 0;
        for id in ids {
            let Some(opened) = &provider else {
                progress.step(false).await;
                continue;
            };
            let marked = mark(deps, opened.as_ref(), id, read, actor, asked_at).await;
            progress.step(marked.is_ok()).await;
            match marked {
                Err(MarkReadError::Unavailable { over }) => {
                    unreachable += 1;
                    if over || unreachable == UNREACHABLE_IN_A_ROW {
                        provider = None;
                    }
                }
                Err(MarkReadError::Repository(error)) => return Err(error),
                Ok(()) | Err(MarkReadError::NotFound | MarkReadError::Refused) => unreachable = 0,
            }
        }
        Ok(())
    }))
    .await?;
    Ok(())
}

/// `None` for a mailbox that cannot be opened; only a storage error stops
/// the job.
fn reachable<T>(opened: Result<T, MarkReadError>) -> Result<Option<T>, RepositoryError> {
    match opened {
        Ok(provider) => Ok(Some(provider)),
        Err(MarkReadError::Repository(error)) => Err(error),
        Err(_) => Ok(None),
    }
}

async fn open(deps: &Deps, id: AccountId) -> Result<Arc<dyn MailProvider>, MarkReadError> {
    // An account being removed is gone for the user.
    let account = deps.accounts.get(id).await?;
    let account = account.ok_or(MarkReadError::NotFound)?;
    let credentials = match deps.accounts.credentials(id).await {
        Ok(Some(credentials)) => credentials,
        Ok(None) => return Err(MarkReadError::Unavailable { over: true }),
        Err(CredentialsError::Undecryptable) => {
            MarkForReconnect::new(deps.clone())
                .execute(id, &Refused::Undecryptable, "secret_undecryptable")
                .await?;
            return Err(MarkReadError::Unavailable { over: true });
        }
        Err(CredentialsError::Repository(error)) => return Err(error.into()),
    };
    let entry = deps.mail.get(account.provider);
    let entry = entry.ok_or(MarkReadError::Unavailable { over: true })?;
    let sink = Arc::new(AccountCredentialsSink(deps.accounts.clone()));
    match entry.connector.open(id, credentials, sink).await {
        Ok(provider) => Ok(provider),
        Err(error) => Err(refusal(deps, id, error).await?),
    }
}

/// A state the user asked for after `asked_at` wins over this one: an older
/// job may only now reach the mail.
async fn mark(
    deps: &Deps,
    provider: &dyn MailProvider,
    id: MailId,
    read: bool,
    actor: &Actor,
    asked_at: DateTime<Utc>,
) -> Result<(), MarkReadError> {
    // Read right before the write: during a long job a pass may give the
    // mail another id, and the user may remove the account.
    let target = deps.mails.read_targets(&[id]).await?.pop();
    let target = target.ok_or(MarkReadError::NotFound)?;
    if deps.accounts.get(target.account).await?.is_none() {
        return Err(MarkReadError::NotFound);
    }
    if target.read_asked_at.is_some_and(|last| last > asked_at) {
        return Ok(());
    }
    let mut sent = provider.set_read(&target.provider_id, read).await;
    if matches!(sent, Err(MailProviderError::NotFound)) {
        // Moved since the last pass, under another id: the next pass
        // stores that id.
        let key = target.message_key.as_ref();
        sent = match locate_row(deps, target.account, provider, &target.provider_id, key).await? {
            Ok(located) => provider.set_read(&located.id, read).await,
            Err(error) => Err(error),
        };
    }
    if let Err(error) = sent {
        return Err(refusal(deps, target.account, error).await?);
    }
    // After the mailbox took it: a listing asked for before is older.
    let now = deps.clock.now();
    let before = target.is_read.map_or(AuditValue::Null, AuditValue::from);
    let audit = AuditEntry::new(now, actor, Resource::Mail, AuditAction::Updated)
        .resource_id(target.id.to_string())
        .resource_label(target.subject.clone())
        .account_id(target.account)
        .changes(Changes::diff([("is_read", before, AuditValue::from(read))]));
    deps.mails
        .set_read(target.id, read, asked_at, now, audit)
        .await?;
    Ok(())
}

/// What `error` means for the user. An account whose credentials were
/// refused is marked for a reconnection, as a pass does.
async fn refusal(
    deps: &Deps,
    account: AccountId,
    error: MailProviderError,
) -> Result<MarkReadError, RepositoryError> {
    tracing::warn!(account = account.get(), %error, "mail not marked read or unread");
    let over = ends_pass(&error);
    Ok(match error {
        MailProviderError::NotFound => MarkReadError::NotFound,
        MailProviderError::Unavailable { .. } => MarkReadError::Unavailable { over },
        MailProviderError::Reconnect { detail, refused } => {
            if let Some(refused) = refused {
                MarkForReconnect::new(deps.clone())
                    .execute(account, &Refused::Credentials(refused), &detail)
                    .await?;
            }
            MarkReadError::Unavailable { over }
        }
        MailProviderError::Rejected { .. } | MailProviderError::Failed { .. } => {
            MarkReadError::Refused
        }
    })
}

#[cfg(test)]
mod tests {
    use domain::{DeviceId, DeviceName, Location, MessageKey};
    use ports::{AccountRepository, JobRepository};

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

    async fn one(f: &Fixture, id: MailId, read: bool) -> Result<(), MarkReadError> {
        MarkRead::new(f.deps.clone())
            .execute(id, read, &actor())
            .await
    }

    fn refused() -> MailProviderError {
        MailProviderError::Rejected {
            detail: "invented".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_mailbox_then_the_index_take_the_change_and_the_device_is_audited() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        one(&f, id, true).await.unwrap();
        assert_eq!(f.calls(), ["set_read m1 true"]);
        assert_eq!(f.provider.mail("m1").unwrap().meta.is_read, Some(true));
        assert_eq!(row(&f, id).is_read, Some(true));
        let audit = f.mails.audit();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, AuditAction::Updated);
        assert_eq!(audit[0].resource, Resource::Mail);
        assert_eq!(audit[0].resource_id, Some(id.to_string()));
        assert_eq!(audit[0].resource_label.as_deref(), Some("Invented subject"));
        assert_eq!(audit[0].account_id, Some(f.id()));
        assert_eq!(audit[0].actor, actor());
        assert_eq!(
            audit[0].changes,
            Some(Changes::diff([("is_read", false.into(), true.into())]))
        );
    }

    #[tokio::test]
    async fn a_state_the_index_already_has_is_still_sent_but_not_audited() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        one(&f, id, false).await.unwrap();
        assert_eq!(f.calls(), ["set_read m1 false"]);
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn dry_run_does_not_hold_it_back() {
        let mut f = fixture();
        f.deps.default_mode = domain::Mode::DryRun;
        let id = inbox(&f, "m1").await;
        one(&f, id, true).await.unwrap();
        assert_eq!(f.calls(), ["set_read m1 true"]);
    }

    #[tokio::test]
    async fn an_unknown_mail_or_one_of_an_account_being_removed_is_not_found() {
        let f = fixture();
        let unknown = one(&f, MailId::new(999), true).await;
        assert!(matches!(unknown, Err(MarkReadError::NotFound)));
        let id = inbox(&f, "m1").await;
        f.accounts.begin_removal_now(f.id());
        assert!(matches!(
            one(&f, id, true).await,
            Err(MarkReadError::NotFound)
        ));
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn an_error_of_the_mailbox_leaves_the_index_as_it_was() {
        type Expected = fn(&MarkReadError) -> bool;
        let failed = MailProviderError::Failed {
            detail: "invented".to_owned(),
        };
        let cases: [(MailProviderError, Expected); 4] = [
            (failed, |e| matches!(e, MarkReadError::Refused)),
            (unavailable(None), |e| {
                matches!(e, MarkReadError::Unavailable { .. })
            }),
            (reconnect(), |e| {
                matches!(e, MarkReadError::Unavailable { .. })
            }),
            (refused(), |e| matches!(e, MarkReadError::Refused)),
        ];
        for (error, expected) in cases {
            let f = fixture();
            let id = inbox(&f, "m1").await;
            f.provider.fail_next(error);
            let answer = one(&f, id, true).await.unwrap_err();
            assert!(expected(&answer), "{answer:?}");
            assert_eq!(row(&f, id).is_read, Some(false));
            assert!(f.mails.audit().is_empty());
        }
    }

    #[tokio::test]
    async fn refused_credentials_mark_the_account_wherever_they_are_refused() {
        for on_open in [true, false] {
            let f = fixture();
            let id = inbox(&f, "m1").await;
            if on_open {
                f.connector.fail_next(reconnect());
            } else {
                f.provider.fail_next(reconnect());
            }
            one(&f, id, true).await.unwrap_err();
            assert!(f.accounts.credentials(f.id()).await.unwrap().is_none());
            // Already waiting for the user: nothing is called.
            let calls = f.calls().len();
            let again = one(&f, id, true).await;
            assert!(matches!(again, Err(MarkReadError::Unavailable { .. })));
            assert_eq!(f.calls().len(), calls);
        }
    }

    #[tokio::test]
    async fn credentials_that_cannot_be_decrypted_mark_the_account() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.accounts.set_undecryptable(f.id());
        let answer = one(&f, id, true).await;
        assert!(matches!(answer, Err(MarkReadError::Unavailable { .. })));
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.last_error.as_deref(), Some("secret_undecryptable"));
    }

    #[tokio::test]
    async fn a_mail_moved_under_another_id_is_found_by_its_key() {
        let f = fixture();
        let key = MessageKey::new("<a@example.test>").unwrap();
        let received = t0() - hours(1);
        let id = seed_keyed(
            &f,
            "m1",
            Location::Inbox,
            received,
            Some(false),
            None,
            Some(key),
        )
        .await;
        f.provider.change_id("m1", "m1-new");
        one(&f, id, true).await.unwrap();
        assert_eq!(
            f.calls(),
            ["set_read m1 true", "locate m1", "set_read m1-new true"]
        );
        assert_eq!(row(&f, id).is_read, Some(true));

        f.provider.fail_on("set_read m1-new", refused());
        let answer = one(&f, id, false).await;
        assert!(matches!(answer, Err(MarkReadError::Refused)));
        assert_eq!(row(&f, id).is_read, Some(true));
    }

    #[tokio::test]
    async fn a_mail_the_mailbox_no_longer_has_is_not_found() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.provider.change_id("m1", "another");
        let answer = one(&f, id, true).await;
        assert!(matches!(answer, Err(MarkReadError::NotFound)));
        assert_eq!(row(&f, id).is_read, Some(false));
    }

    /// Runs the job; its status and `(done, failed, total)`.
    async fn many(f: &Fixture, ids: &[MailId]) -> (JobStatus, (u64, u64, Option<u64>)) {
        let started = MarkManyRead::new(f.deps.clone())
            .execute(ids, true, &actor())
            .await
            .unwrap();
        let status = started.work.await;
        let job = f.jobs.get(started.job_id).await.unwrap().unwrap();
        assert_eq!(job.kind.as_str(), "mails_read");
        let progress = job.progress;
        (status, (progress.done, progress.failed, progress.total))
    }

    #[tokio::test]
    async fn a_job_counts_a_failure_or_a_lost_mail_and_goes_on() {
        let f = fixture();
        let a = inbox(&f, "a").await;
        let b = inbox(&f, "b").await;
        let c = inbox(&f, "c").await;
        f.provider.fail_on("set_read a", refused());
        // `b` twice: marked and counted once.
        let (status, counts) = many(&f, &[a, b, MailId::new(999), b, c]).await;
        assert_eq!(status, JobStatus::Succeeded);
        assert_eq!(counts, (4, 2, Some(4)));
        assert_eq!(f.calls().len(), 3);
        // One entry per mail changed, by the device.
        let audit = f.mails.audit();
        assert_eq!(audit.len(), 2);
        assert!(audit.iter().all(|entry| entry.actor == actor()));
        assert_eq!(
            [a, b, c].map(|id| row(&f, id).is_read),
            [Some(false), Some(true), Some(true)]
        );
    }

    async fn inboxes(f: &Fixture, ids: &[&str]) -> Vec<MailId> {
        let mut stored = Vec::new();
        for id in ids {
            stored.push(inbox(f, id).await);
        }
        stored
    }

    #[tokio::test]
    async fn a_mailbox_that_ends_a_pass_fails_its_mails_without_more_calls() {
        for error in [unavailable(Some(t0() + hours(1))), reconnect()] {
            let f = fixture();
            let ids = inboxes(&f, &["a", "b"]).await;
            f.provider.fail_next(error);
            let (status, counts) = many(&f, &ids).await;
            assert_eq!(status, JobStatus::Succeeded);
            assert_eq!(counts, (2, 2, Some(2)));
            assert_eq!(f.calls().len(), 1);
        }
    }

    #[tokio::test]
    async fn a_mailbox_out_of_reach_three_times_in_a_row_is_left() {
        let f = fixture();
        let ids = inboxes(&f, &["a", "b", "c", "d", "e", "g", "h"]).await;
        // `c` works in between: two in a row are not enough.
        for id in ["a", "b", "d", "e", "g"] {
            f.provider
                .fail_on(&format!("set_read {id}"), unavailable(None));
        }
        let (_, counts) = many(&f, &ids).await;
        assert_eq!(counts, (7, 6, Some(7)));
        assert_eq!(f.calls().len(), 6);
        assert_eq!(row(&f, ids[2]).is_read, Some(true));
    }

    /// Runs a job over `a` then `b`, and `meanwhile` right after `a` is
    /// marked in the mailbox. The failures, and `b`.
    async fn with_meanwhile(
        f: &Fixture,
        meanwhile: impl FnOnce(&Fixture, MailId) -> Box<dyn FnOnce() + Send>,
    ) -> (u64, MailId) {
        let ids = inboxes(f, &["a", "b"]).await;
        *f.hooked.after_set_read.lock().unwrap() = Some(meanwhile(f, ids[1]));
        let (status, (_, failed, _)) = many(f, &ids).await;
        assert_eq!(status, JobStatus::Succeeded);
        (failed, ids[1])
    }

    #[tokio::test]
    async fn a_mail_a_pass_gave_another_id_during_the_job_is_marked() {
        let f = fixture();
        let (failed, b) = with_meanwhile(&f, |f, b| {
            let (provider, mails) = (f.provider.clone(), f.mails.clone());
            Box::new(move || {
                provider.change_id("b", "b-new");
                mails.edit(b, |_, now| {
                    now.provider_id = domain::ProviderMailId::new("b-new").unwrap();
                });
            })
        })
        .await;
        assert_eq!(failed, 0);
        assert_eq!(f.calls(), ["set_read a true", "set_read b-new true"]);
        assert_eq!(row(&f, b).is_read, Some(true));
    }

    #[tokio::test]
    async fn a_mail_the_user_marks_again_during_the_job_keeps_that_choice() {
        let f = fixture();
        let (failed, b) = with_meanwhile(&f, |f, b| {
            let mails = f.mails.clone();
            Box::new(move || {
                mails.edit(b, |_, now| {
                    now.is_read = Some(false);
                    now.read_asked_at = Some(t0() + hours(1));
                });
            })
        })
        .await;
        assert_eq!(failed, 0);
        assert_eq!(f.calls(), ["set_read a true"]);
        assert_eq!(row(&f, b).is_read, Some(false));
    }

    #[tokio::test]
    async fn an_undo_wins_over_the_marks_an_older_job_writes_after_it() {
        // Asked for one minute after the job, which marks `b` later still.
        let f = fixture();
        let b = inbox(&f, "b").await;
        f.mails.edit(b, |_, now| {
            now.is_read = Some(true);
            now.read_asked_at = Some(t0());
            now.read_set_at = Some(t0() + hours(2));
        });
        f.clock.advance(hours(1));
        assert_eq!(many(&f, &[b]).await.1, (1, 0, Some(1)));
        assert_eq!(f.calls(), ["set_read b true"]);
    }

    #[tokio::test]
    async fn a_mail_marked_before_the_job_follows_the_job() {
        let f = fixture();
        let id = inbox(&f, "a").await;
        one(&f, id, false).await.unwrap();
        f.clock.advance(hours(1));
        assert_eq!(many(&f, &[id]).await.1, (1, 0, Some(1)));
        assert_eq!(row(&f, id).is_read, Some(true));
    }

    #[tokio::test]
    async fn an_account_removed_during_the_job_is_not_written_any_more() {
        let f = fixture();
        let (failed, _) = with_meanwhile(&f, |f, _| {
            let (accounts, id) = (f.accounts.clone(), f.id());
            Box::new(move || accounts.begin_removal_now(id))
        })
        .await;
        assert_eq!(failed, 1);
        assert_eq!(f.calls(), ["set_read a true"]);
    }

    #[tokio::test]
    async fn an_account_that_does_not_open_leaves_the_others_to_be_marked() {
        let mut f = fixture();
        let a = inbox(&f, "a").await;
        let first = f.account.clone();
        f.account = connect(&f.accounts, "other@example.test").await;
        let b = inbox(&f, "b").await;
        f.accounts.begin_removal_now(first.id);
        let (_, counts) = many(&f, &[a, b]).await;
        assert_eq!(counts, (2, 1, Some(2)));
        assert_eq!(f.calls(), ["set_read b true"]);
    }

    #[tokio::test]
    async fn a_storage_error_fails_the_job() {
        let f = fixture();
        let a = inbox(&f, "a").await;
        f.mails.fail_next(RepositoryError("invented".into()));
        assert_eq!(many(&f, &[a]).await.0, JobStatus::Failed);
    }

    #[tokio::test]
    async fn a_storage_error_after_the_first_mail_fails_the_job() {
        let f = fixture();
        let ids = inboxes(&f, &["a", "b"]).await;
        let mails = f.mails.clone();
        *f.hooked.after_set_read.lock().unwrap() = Some(Box::new(move || {
            mails.fail_next(RepositoryError("invented".into()));
        }));
        assert_eq!(many(&f, &ids).await.0, JobStatus::Failed);

        let f = fixture();
        let ids = inboxes(&f, &["a"]).await;
        f.accounts.fail_next(RepositoryError("invented".into()));
        assert_eq!(many(&f, &ids).await.0, JobStatus::Failed);
    }

    #[tokio::test]
    async fn the_change_is_dated_after_the_mailbox_took_it() {
        // A listing asked for while the mailbox was being written is older.
        let f = fixture();
        let id = inbox(&f, "m1").await;
        let clock = f.clock.clone();
        *f.hooked.after_set_read.lock().unwrap() = Some(Box::new(move || clock.advance(hours(1))));
        one(&f, id, true).await.unwrap();
        assert_eq!(row(&f, id).read_set_at, Some(t0() + hours(1)));
    }

    #[tokio::test]
    async fn a_state_never_known_is_audited_as_such() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.mails.edit(id, |_, now| now.is_read = None);
        one(&f, id, true).await.unwrap();
        assert_eq!(
            f.mails.audit()[0].changes,
            Some(Changes::diff([("is_read", AuditValue::Null, true.into())]))
        );
    }

    #[tokio::test]
    async fn a_reconnection_that_names_no_credentials_marks_no_account() {
        let f = fixture();
        let id = inbox(&f, "m1").await;
        f.provider.fail_next(MailProviderError::Reconnect {
            detail: "token_expired".to_owned(),
            refused: None,
        });
        let answer = one(&f, id, true).await;
        assert!(matches!(answer, Err(MarkReadError::Unavailable { .. })));
        assert!(f.accounts.credentials(f.id()).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn an_account_whose_provider_is_not_configured_is_out_of_reach() {
        let mut f = fixture();
        f.deps.mail = Default::default();
        let id = inbox(&f, "m1").await;
        let answer = one(&f, id, true).await;
        assert!(matches!(answer, Err(MarkReadError::Unavailable { .. })));
    }
}
