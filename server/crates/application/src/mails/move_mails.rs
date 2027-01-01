//! Moving mails the user picked, and putting them back.

use std::collections::HashSet;
use std::sync::Arc;

use domain::{
    AccountId, Actor, AuditAction, AuditEntry, EmailAddress, JobId, JobKind, Location, MailId,
    Move, ProviderKind, ProviderMailId, Resource, Review, TrustedPattern, UserMove,
};
use ports::{
    MailProvider, MoveDone, MoveMissed, MoveOrigin, MoveSubject, RepositoryError, UndoOpened,
};
use tracing::Instrument;

use super::MailJob;
use super::apply::{Subject, apply_action, move_changes};
use super::mailbox::{self, MailboxError};
use crate::Deps;
use crate::jobs::{JobError, JobHandle, Progress, StartJob};
use crate::senders::{RemoveTrustedSender, SenderUseCaseError};
use crate::sync::locate::locate_row;
use crate::sync::runtime::Moving;

/// The job kind of [`MoveMails`] and [`ArchiveSender`].
pub const MOVE_JOB: &str = "mails_move";

/// The job kind of [`UndoMove`].
pub const UNDO_MOVE_JOB: &str = "mails_move_undo";

/// The job counter of the mails that moved.
pub const MOVED: &str = "moved";

/// The job counter of the mails left alone: the move does not apply to
/// them. Neither moved nor failed.
pub const SKIPPED: &str = "skipped";

/// Moves mails, in a [`MOVE_JOB`] job. The user asked for it, so neither
/// the dry-run mode (`ActionOrigin::Move`) nor a lock holds it back.
pub struct MoveMails(Deps);

impl MoveMails {
    pub fn new(deps: Deps) -> Self {
        MoveMails(deps)
    }

    /// Each mail once. [`UserMove::skips`] tells which ones stay. A mail
    /// that fails, or that no longer exists, counts as failed, is not tried
    /// again, and the others go on. The move Claude had planned for a mail
    /// is dropped, whatever becomes of this one. A storage error fails the
    /// job.
    pub async fn execute(
        &self,
        ids: &[MailId],
        to: UserMove,
        actor: &Actor,
    ) -> Result<MailJob, RepositoryError> {
        self.run(ids, to, actor, Scope::default(), None).await
    }

    /// `trusted`: what the undo of the job stops trusting.
    pub(super) async fn run(
        &self,
        ids: &[MailId],
        to: UserMove,
        actor: &Actor,
        scope: Scope,
        trusted: Option<&TrustedPattern>,
    ) -> Result<MailJob, RepositoryError> {
        let deps = self.0.clone();
        let mut seen = HashSet::new();
        let ids: Vec<MailId> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        let handle = start(&deps, MOVE_JOB, ids.len()).await?;
        let job = handle.id();
        // Before the answer: Undo may follow at once.
        let mails = match deps.moves.create(job, to, &ids, trusted).await {
            Ok(mails) => mails,
            Err(error) => {
                handle.run(|_| async { Err(storage_error()) }).await;
                return Err(error);
            }
        };
        let actor = actor.clone();
        Ok(spawnable(handle, async move |progress: Arc<Progress>| {
            for _ in mails.len()..ids.len() {
                progress.step(false).await;
            }
            mailbox::for_each(&deps, mails, |provider, id| {
                let (deps, actor, progress) = (&deps, &actor, &progress);
                async move {
                    let outcome = move_one(deps, provider, job, id, (to, scope), actor).await;
                    report(progress, outcome).await
                }
            })
            .await
        }))
    }
}

/// What a job leaves alone, told when the turn of each mail comes.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Scope {
    /// The locked mails stay.
    pub spare_locked: bool,
    /// But for this one, which the user pointed at.
    pub even_locked: Option<MailId>,
    /// A mail its mailbox has in neither the junk nor the inbox stays.
    pub junk_only: bool,
}

impl Scope {
    /// Every mail but the locked ones.
    pub(super) const UNLOCKED: Scope = Scope {
        spare_locked: true,
        even_locked: None,
        junk_only: false,
    };
}

/// Archives what a sender left in the inbox, in a [`MOVE_JOB`] job.
pub struct ArchiveSender(Deps);

impl ArchiveSender {
    pub fn new(deps: Deps) -> Self {
        ArchiveSender(deps)
    }

    /// How many mails [`execute`](Self::execute) would take.
    pub async fn count(&self, sender: &EmailAddress) -> Result<usize, RepositoryError> {
        Ok(self.0.moves.archivable_from(sender).await?.len())
    }

    /// The mails of this address in the inbox of every account, but the
    /// locked ones, those locked while the job runs included.
    pub async fn execute(
        &self,
        sender: &EmailAddress,
        actor: &Actor,
    ) -> Result<MailJob, RepositoryError> {
        let ids = self.0.moves.archivable_from(sender).await?;
        MoveMails::new(self.0.clone())
            .run(&ids, UserMove::Archive, actor, Scope::UNLOCKED, None)
            .await
    }
}

#[derive(Debug, thiserror::Error)]
pub enum UndoMoveError {
    #[error("not_found")]
    NotFound,
    #[error("already_undone")]
    AlreadyUndone,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Puts back the mails a [`MOVE_JOB`] job moved, in an [`UNDO_MOVE_JOB`]
/// job.
pub struct UndoMove(Deps);

impl UndoMove {
    pub fn new(deps: Deps) -> Self {
        UndoMove(deps)
    }

    /// Once per job. The mails it has not reached yet stay where they are.
    /// One that is not where the job put it any more is left alone. The
    /// sender the job began to trust is trusted no more.
    pub async fn execute(&self, moved: JobId, actor: &Actor) -> Result<MailJob, UndoMoveError> {
        let deps = self.0.clone();
        // First: opening the undo works once, and this can be asked again.
        if let Some(pattern) = deps.moves.trusted_by(moved).await? {
            stop_trusting(&deps, actor, &pattern).await?;
        }
        let mails = match deps.moves.open_undo(moved, deps.clock.now()).await? {
            UndoOpened::Unknown => return Err(UndoMoveError::NotFound),
            UndoOpened::AlreadyUndone => return Err(UndoMoveError::AlreadyUndone),
            UndoOpened::Opened(mails) => mails,
        };
        let handle = start(&deps, UNDO_MOVE_JOB, mails.len()).await?;
        let actor = actor.clone();
        Ok(spawnable(handle, async move |progress: Arc<Progress>| {
            mailbox::for_each(&deps, mails, |provider, id| {
                let (deps, actor, progress) = (&deps, &actor, &progress);
                async move {
                    let outcome = undo_one(deps, provider, moved, id, actor).await;
                    report(progress, outcome).await
                }
            })
            .await
        }))
    }
}

/// The user may have removed the pattern by hand, or configured it, since.
pub(super) async fn stop_trusting(
    deps: &Deps,
    actor: &Actor,
    pattern: &str,
) -> Result<(), RepositoryError> {
    let remove = RemoveTrustedSender::new(deps.clone());
    match remove.execute(actor, pattern).await {
        Err(SenderUseCaseError::Repository(error)) => Err(error),
        Ok(()) | Err(_) => Ok(()),
    }
}

async fn start(deps: &Deps, kind: &str, total: usize) -> Result<JobHandle, RepositoryError> {
    let kind = JobKind::new(kind).map_err(|err| RepositoryError(Box::new(err)))?;
    StartJob::new(deps.clone())
        .execute(kind, Some(total as u64))
        .await
}

fn storage_error() -> JobError {
    JobError("storage_error".to_owned())
}

fn spawnable<F, Fut>(handle: JobHandle, work: F) -> MailJob
where
    F: FnOnce(Arc<Progress>) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), RepositoryError>> + Send + 'static,
{
    let job_id = handle.id();
    let work = async move {
        handle
            .run(move |progress| async move {
                work(progress).await.map_err(|error| {
                    tracing::warn!(%error, "moving mails failed");
                    storage_error()
                })
            })
            .await
    }
    .instrument(tracing::info_span!("mails_move"));
    MailJob {
        job_id,
        work: Box::pin(work),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Moved,
    Skipped,
}

async fn report(
    progress: &Progress,
    outcome: Result<Outcome, MailboxError>,
) -> Result<(), MailboxError> {
    // The counter first: a client that sees every mail done sees what
    // became of them.
    match &outcome {
        Ok(Outcome::Moved) => progress.count(MOVED, 1).await,
        Ok(Outcome::Skipped) => progress.count(SKIPPED, 1).await,
        Err(_) => {}
    }
    progress.step(outcome.is_ok()).await;
    outcome.map(|_| ())
}

async fn move_one(
    deps: &Deps,
    provider: Option<Arc<dyn MailProvider>>,
    job: JobId,
    id: MailId,
    (to, scope): (UserMove, Scope),
    actor: &Actor,
) -> Result<Outcome, MailboxError> {
    let _held = deps.sync.mail(id).await;
    let Some(subject) = deps.moves.begin(job, id, deps.clock.now()).await? else {
        // Undone before its turn, or gone with its account.
        return Ok(Outcome::Skipped);
    };
    let locked = scope.spare_locked && scope.even_locked != Some(id) && {
        let rows = deps.mails.lock_targets(&[id]).await?;
        rows.iter().any(|row| row.locked)
    };
    if subject.sent || locked {
        deps.moves.missed(job, id, MoveMissed::Skipped).await?;
        return Ok(Outcome::Skipped);
    }
    let sent = match send(deps, provider, &subject, to, scope).await {
        Ok(sent) => sent,
        Err(error) => {
            deps.moves.missed(job, id, MoveMissed::Failed).await?;
            return Err(error);
        }
    };
    // It counts as being moved until that is stored.
    let Some(Sent {
        from,
        provider_id,
        _moving,
    }) = sent
    else {
        deps.moves.missed(job, id, MoveMissed::Skipped).await?;
        return Ok(Outcome::Skipped);
    };
    let now = deps.clock.now();
    let review = to.review(&from, subject.review, now);
    let rescued = from == Location::Junk && to == UserMove::Inbox;
    let done = MoveDone {
        location: to.location(),
        provider_id,
        review,
        at: now,
    };
    let origin = MoveOrigin {
        location: from,
        review: subject.review,
    };
    let entry = entry(actor, &subject, &subject.location, &done, rescued);
    deps.moves.moved(job, id, origin, done, entry).await?;
    Ok(Outcome::Moved)
}

async fn undo_one(
    deps: &Deps,
    provider: Option<Arc<dyn MailProvider>>,
    job: JobId,
    id: MailId,
    actor: &Actor,
) -> Result<Outcome, MailboxError> {
    let _held = deps.sync.mail(id).await;
    let taken = deps.moves.begin_undo(job, id, deps.clock.now()).await?;
    let Some((subject, target, origin)) = taken else {
        // It was being moved when Undo came, and did not move after all.
        return Ok(Outcome::Skipped);
    };
    let (provider, kind, _moving) = reach(deps, provider, &subject).await?;
    let provider = provider.as_ref();
    let key = subject.message_key.as_ref();
    let account = subject.account;
    // The mailbox knows best whether the mail moved since.
    let located = match locate_row(deps, account, provider, &subject.provider_id, key).await? {
        Ok(located) => located,
        Err(error) => return Err(mailbox::refusal(deps, account, error).await?),
    };
    let there = target.location();
    let archived = target == UserMove::Archive && reads_archived(kind, &located.location);
    if located.location != there && !archived {
        return Ok(Outcome::Skipped);
    }
    // It was there before the job, unknown to the index.
    if origin.location == there {
        return Ok(Outcome::Skipped);
    }
    let Some(back) = Move::back_to(&origin.location) else {
        return Ok(Outcome::Skipped);
    };
    let from = Subject {
        account,
        id: &located.id,
        key,
        from: &there,
    };
    let applied = apply_action(deps, provider, from, None, Some(back)).await;
    if let Some(error) = applied.error {
        return Err(mailbox::refusal(deps, account, error).await?);
    }
    let done = MoveDone {
        location: applied.location,
        provider_id: applied.provider_id,
        review: origin.review,
        at: deps.clock.now(),
    };
    let entry = entry(actor, &subject, &there, &done, false);
    deps.moves.undone(job, id, done, entry).await?;
    Ok(Outcome::Moved)
}

/// Whether a mail the server archived is still so, read at `location`. Gmail
/// has no archive folder: an archived mail reads as being in one of its
/// other labels, or sent when the user wrote it to themselves.
fn reads_archived(kind: ProviderKind, location: &Location) -> bool {
    match location {
        Location::Archive => true,
        Location::Folder(_) | Location::Sent => kind == ProviderKind::Gmail,
        _ => false,
    }
}

/// The mailbox to call for this mail, which counts as being moved as long
/// as the last value lives.
async fn reach(
    deps: &Deps,
    provider: Option<Arc<dyn MailProvider>>,
    subject: &MoveSubject,
) -> Result<(Arc<dyn MailProvider>, ProviderKind, Option<Moving>), MailboxError> {
    let provider = provider.ok_or(MailboxError::Unavailable { over: true })?;
    // The user may remove the account during a long job.
    let account = deps.accounts.get(subject.account).await?;
    let account = account.ok_or(MailboxError::Gone)?;
    let key = subject.message_key.clone();
    let moving = key.map(|key| deps.sync.moving(subject.account, key));
    Ok((provider, account.provider, moving))
}

/// A mail the mailbox has where it was asked to be.
struct Sent {
    /// Where it was.
    from: Location,
    provider_id: ProviderMailId,
    _moving: Option<Moving>,
}

/// Moves the mail in its mailbox, which is asked first where it is: the
/// index can be days late on a mail moved from a webmail, and Undo must
/// find the real place. `None` when the mail is to stay.
async fn send(
    deps: &Deps,
    provider: Option<Arc<dyn MailProvider>>,
    subject: &MoveSubject,
    to: UserMove,
    scope: Scope,
) -> Result<Option<Sent>, MailboxError> {
    let (provider, kind, _moving) = reach(deps, provider, subject).await?;
    let provider = provider.as_ref();
    let account = subject.account;
    let key = subject.message_key.as_ref();
    let mut located = match locate_row(deps, account, provider, &subject.provider_id, key).await? {
        Ok(located) => located,
        Err(error) => return Err(mailbox::refusal(deps, account, error).await?),
    };
    if subject.location == Location::Archive && reads_archived(kind, &located.location) {
        located.location = Location::Archive;
    }
    if scope.junk_only && !matches!(located.location, Location::Junk | Location::Inbox) {
        return Ok(None);
    }
    if to.skips(&located.location, false) {
        // Already there, and the index did not know: it learns it now.
        let late = located.location == to.location() && subject.location != located.location;
        return Ok(late.then_some(Sent {
            from: located.location,
            provider_id: located.id,
            _moving,
        }));
    }
    let mail = Subject {
        account,
        id: &located.id,
        key,
        from: &located.location,
    };
    let applied = apply_action(deps, provider, mail, None, Some(to.as_move())).await;
    if let Some(error) = applied.error {
        return Err(mailbox::refusal(deps, account, error).await?);
    }
    Ok(Some(Sent {
        from: located.location,
        provider_id: applied.provider_id,
        _moving,
    }))
}

fn entry(
    actor: &Actor,
    subject: &MoveSubject,
    from: &Location,
    done: &MoveDone,
    rescued: bool,
) -> AuditEntry {
    let action = if rescued {
        AuditAction::Rescued
    } else {
        AuditAction::Moved
    };
    let code = |review: domain::Reviewed| -> Option<Review> { review.map(|(review, _)| review) };
    let account: AccountId = subject.account;
    AuditEntry::new(done.at, actor, Resource::Mail, action)
        .resource_id(subject.id.to_string())
        .resource_label(subject.subject.clone())
        .account_id(account)
        .changes(move_changes(
            (from, code(subject.review)),
            (&done.location, code(done.review)),
        ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use chrono::{DateTime, Utc};
    use domain::{
        ActionStatus, DeviceId, DeviceName, FolderPath, JobProgress, JobStatus, MessageKey,
        PlannedAction,
    };
    use futures_util::FutureExt;
    use ports::{AccountRepository, JobRepository, MailProviderError, MailRepository};

    use super::*;
    use crate::sync::account::tests::{
        Fixture, answer, connect, connect_to, fixture, hours, moves, reconnect, row, seed,
        seed_keyed, seed_with, t0, unavailable,
    };

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    fn refused() -> MailProviderError {
        MailProviderError::Rejected {
            detail: "invented".to_owned(),
        }
    }

    fn folder(path: &str) -> Location {
        Location::Folder(FolderPath::parse(path).unwrap())
    }

    async fn at(f: &Fixture, id: &str, location: Location) -> MailId {
        seed(f, id, location, t0() - hours(1)).await
    }

    async fn keyed(f: &Fixture, id: &str, location: Location) -> MailId {
        let key = Some(MessageKey::new(format!("<{id}@example.test>")).unwrap());
        seed_keyed(f, id, location, t0() - hours(1), Some(false), None, key).await
    }

    fn new_job() -> ports::NewJob {
        ports::NewJob {
            kind: JobKind::new(MOVE_JOB).unwrap(),
            total: None,
            created_at: t0(),
        }
    }

    fn in_box(f: &Fixture, id: &str) -> Location {
        f.provider.mail(id).unwrap().meta.location
    }

    async fn start(f: &Fixture, ids: &[MailId], to: UserMove) -> MailJob {
        let moves = MoveMails::new(f.deps.clone());
        moves.execute(ids, to, &actor()).await.unwrap()
    }

    /// Runs the job; its id, and `(moved, skipped, failed)`.
    async fn finish(f: &Fixture, job: MailJob) -> (JobId, (u64, u64, u64)) {
        assert_eq!(job.work.await, JobStatus::Succeeded);
        let progress = f.jobs.get(job.job_id).await.unwrap().unwrap().progress;
        let JobProgress {
            done,
            failed,
            total,
            counters,
        } = progress;
        assert_eq!(total, Some(done));
        let count = |name| counters.get(name).copied().unwrap_or(0);
        assert_eq!(count(MOVED) + count(SKIPPED) + failed, done);
        (job.job_id, (count(MOVED), count(SKIPPED), failed))
    }

    async fn send_to(f: &Fixture, ids: &[MailId], to: UserMove) -> (JobId, (u64, u64, u64)) {
        let job = start(f, ids, to).await;
        finish(f, job).await
    }

    async fn undo(f: &Fixture, job: JobId) -> (u64, u64, u64) {
        let undo = UndoMove::new(f.deps.clone()).execute(job, &actor()).await;
        finish(f, undo.unwrap()).await.1
    }

    #[tokio::test]
    async fn each_mail_goes_where_asked_and_comes_back_from_there() {
        use Location::{Archive, Inbox, Junk, Trash};
        for to in [
            UserMove::Archive,
            UserMove::Inbox,
            UserMove::Junk,
            UserMove::Trash,
        ] {
            for from in [Inbox, Archive, Junk, Trash, folder("Bills/Power")] {
                let f = fixture();
                let id = at(&f, "m1", from.clone()).await;
                let (job, counts) = send_to(&f, &[id], to).await;
                if to.skips(&from, false) {
                    assert_eq!(counts, (0, 1, 0), "{from:?} {to:?}");
                    assert_eq!(f.calls(), ["locate m1"]);
                    assert_eq!(undo(&f, job).await, (0, 0, 0));
                    continue;
                }
                assert_eq!(counts, (1, 0, 0), "{from:?} {to:?}");
                assert_eq!(in_box(&f, "m1"), to.location());
                assert_eq!(row(&f, id).location, to.location());
                assert_eq!(row(&f, id).moved_at, Some(t0()));
                // The label check takes `touched_at` for a label written.
                assert_eq!(row(&f, id).touched_at, None);
                assert_eq!(undo(&f, job).await, (1, 0, 0), "{from:?} {to:?}");
                assert_eq!(in_box(&f, "m1"), from);
                assert_eq!(row(&f, id).location, from);
                assert_eq!(row(&f, id).review, None, "{from:?} {to:?}");
            }
        }
    }

    #[tokio::test]
    async fn the_device_is_audited_for_the_move_and_for_its_undo() {
        let f = fixture();
        let id = at(&f, "m1", Location::Junk).await;
        let (job, _) = send_to(&f, &[id], UserMove::Inbox).await;
        undo(&f, job).await;
        let audit = moves(&f);
        let [there, back] = audit.as_slice() else {
            panic!("{audit:?}");
        };
        assert_eq!(there.action, AuditAction::Rescued);
        assert_eq!(back.action, AuditAction::Moved);
        for entry in [there, back] {
            assert_eq!(entry.actor, actor());
            assert_eq!(entry.resource, Resource::Mail);
            assert_eq!(entry.resource_id, Some(id.to_string()));
            assert_eq!(entry.resource_label.as_deref(), Some("Invented subject"));
            assert_eq!(entry.account_id, Some(f.id()));
        }
        let changes = |from: &str, to: &str, before: domain::AuditValue, after| {
            Some(domain::Changes::diff([
                ("location", from.into(), to.into()),
                ("review", before, after),
            ]))
        };
        let null = domain::AuditValue::Null;
        assert_eq!(
            there.changes,
            changes("junk", "inbox", null.clone(), "rescued".into())
        );
        assert_eq!(
            back.changes,
            changes("inbox", "junk", "rescued".into(), null)
        );
    }

    #[tokio::test]
    async fn the_former_verdict_comes_back_with_its_date() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let (confirmed, _) = send_to(&f, &[id], UserMove::Junk).await;
        assert_eq!(row(&f, id).review, Some(Review::Confirmed));
        let first = row(&f, id).review_at;
        assert_eq!(first, Some(t0()));

        f.clock.advance(hours(2));
        let (rescued, _) = send_to(&f, &[id], UserMove::Inbox).await;
        assert_eq!(row(&f, id).review, Some(Review::Rescued));
        assert_eq!(undo(&f, rescued).await, (1, 0, 0));
        assert_eq!(row(&f, id).review, Some(Review::Confirmed));
        assert_eq!(row(&f, id).review_at, first);

        // Undoing "spam" is no rescue: the sender stays unknown.
        assert_eq!(undo(&f, confirmed).await, (1, 0, 0));
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert_eq!(row(&f, id).review, None);
        assert_eq!(row(&f, id).review_at, None);
    }

    #[tokio::test]
    async fn a_mail_the_user_sent_never_moves() {
        let f = fixture();
        let sent = at(&f, "m1", Location::Sent).await;
        // Archived since from a webmail.
        f.mails
            .edit(sent, |_, now| now.location = Location::Archive);
        for to in [UserMove::Trash, UserMove::Inbox] {
            assert_eq!(send_to(&f, &[sent], to).await.1, (0, 1, 0));
        }
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn neither_dry_run_nor_a_lock_holds_it_back() {
        let mut f = fixture();
        f.deps.default_mode = domain::Mode::DryRun;
        let id = at(&f, "m1", Location::Inbox).await;
        f.mails.set_lock(id, true, true);
        assert_eq!(send_to(&f, &[id], UserMove::Trash).await.1, (1, 0, 0));
        assert_eq!(f.calls(), ["locate m1", "move_to m1 Inbox Trash"]);
    }

    #[tokio::test]
    async fn an_id_twice_counts_once_and_an_unknown_one_fails() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let ids = [id, MailId::new(999), id];
        assert_eq!(send_to(&f, &ids, UserMove::Archive).await.1, (1, 0, 1));
        assert_eq!(f.calls().len(), 2);
    }

    #[tokio::test]
    async fn a_refusal_leaves_the_mail_and_the_others_go_on() {
        let f = fixture();
        let a = at(&f, "a", Location::Inbox).await;
        let b = at(&f, "b", Location::Inbox).await;
        f.provider.fail_on("move_to a", refused());
        let (job, counts) = send_to(&f, &[a, b], UserMove::Archive).await;
        assert_eq!(counts, (1, 0, 1));
        assert_eq!(row(&f, a).location, Location::Inbox);
        assert_eq!(moves(&f).len(), 1);
        // Only what moved comes back.
        assert_eq!(undo(&f, job).await, (1, 0, 0));
    }

    #[tokio::test]
    async fn a_mailbox_out_of_reach_three_times_is_left_and_the_others_go_on() {
        let f = fixture();
        let mut ids = Vec::new();
        for id in ["a", "b", "c", "d", "e"] {
            ids.push(at(&f, id, Location::Inbox).await);
            // The move, then where the mail is after it.
            f.provider
                .fail_on(&format!("move_to {id}"), unavailable(None));
        }
        assert_eq!(send_to(&f, &ids, UserMove::Archive).await.1, (0, 0, 5));
        let sent = f
            .calls()
            .iter()
            .filter(|c| c.starts_with("move_to"))
            .count();
        assert_eq!(sent, 3);
    }

    #[tokio::test]
    async fn an_account_to_reconnect_is_marked_and_not_called_again() {
        let f = fixture();
        let a = at(&f, "a", Location::Inbox).await;
        let b = at(&f, "b", Location::Inbox).await;
        f.provider.fail_next(reconnect());
        assert_eq!(send_to(&f, &[a, b], UserMove::Archive).await.1, (0, 0, 2));
        assert_eq!(f.calls().len(), 1);
        assert!(f.accounts.credentials(f.id()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_mails_of_an_account_being_removed_fail() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        f.accounts.begin_removal_now(f.id());
        assert_eq!(send_to(&f, &[id], UserMove::Archive).await.1, (0, 0, 1));
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn an_account_removed_during_the_job_is_not_called_any_more() {
        let f = fixture();
        let a = at(&f, "a", Location::Inbox).await;
        let b = at(&f, "b", Location::Inbox).await;
        let held = f.deps.sync.mail(b).await;
        let mut job = start(&f, &[a, b], UserMove::Archive).await;
        assert!((&mut job.work).now_or_never().is_none());
        f.accounts.begin_removal_now(f.id());
        drop(held);
        assert_eq!(finish(&f, job).await.1, (1, 0, 1));
        assert_eq!(in_box(&f, "b"), Location::Inbox);
    }

    #[tokio::test]
    async fn a_lost_answer_is_looked_up() {
        let f = fixture();
        let id = keyed(&f, "m1", Location::Inbox).await;
        f.provider
            .lose_move_answer_and_id(unavailable(None), "m1-new");
        let (job, counts) = send_to(&f, &[id], UserMove::Archive).await;
        assert_eq!(counts, (1, 0, 0));
        assert_eq!(row(&f, id).provider_id.as_str(), "m1-new");
        assert_eq!(undo(&f, job).await, (1, 0, 0));
        assert_eq!(in_box(&f, "m1-new"), Location::Inbox);
    }

    #[tokio::test]
    async fn a_mail_goes_back_where_it_really_was() {
        // Moved from a webmail since the last pass, under another id or not.
        for new in ["m1", "m1-new"] {
            let f = fixture();
            let id = keyed(&f, "m1", Location::Inbox).await;
            f.provider.set_box_location("m1", folder("Bills"));
            f.provider.change_id("m1", new);
            let (job, counts) = send_to(&f, &[id], UserMove::Archive).await;
            assert_eq!(counts, (1, 0, 0));
            assert_eq!(row(&f, id).provider_id.as_str(), new);
            assert_eq!(undo(&f, job).await, (1, 0, 0));
            assert_eq!(in_box(&f, new), folder("Bills"));
            assert_eq!(row(&f, id).location, folder("Bills"));
        }
    }

    #[tokio::test]
    async fn what_applies_is_told_by_the_mailbox_not_by_a_late_index() {
        let f = fixture();
        // The index has it archived, the mailbox in the inbox.
        let back = at(&f, "a", Location::Archive).await;
        f.provider.set_box_location("a", Location::Inbox);
        assert_eq!(send_to(&f, &[back], UserMove::Archive).await.1, (1, 0, 0));
        assert_eq!(in_box(&f, "a"), Location::Archive);

        // The other way round: nothing to move, and the index learns it.
        let there = at(&f, "b", Location::Inbox).await;
        f.provider.set_box_location("b", Location::Archive);
        let (job, counts) = send_to(&f, &[there], UserMove::Archive).await;
        assert_eq!(counts, (1, 0, 0));
        assert_eq!(row(&f, there).location, Location::Archive);
        assert_eq!(undo(&f, job).await, (0, 1, 0));
        assert_eq!(in_box(&f, "b"), Location::Archive);

        // In the trash of the mailbox: it stays there.
        let trashed = at(&f, "c", Location::Inbox).await;
        f.provider.set_box_location("c", Location::Trash);
        assert_eq!(send_to(&f, &[trashed], UserMove::Junk).await.1, (0, 1, 0));
        assert_eq!(in_box(&f, "c"), Location::Trash);

        // Nowhere any more.
        let lost = keyed(&f, "d", Location::Inbox).await;
        f.provider.remove_from_box("d");
        assert_eq!(send_to(&f, &[lost], UserMove::Archive).await.1, (0, 0, 1));
        assert_eq!(row(&f, lost).location, Location::Inbox);
    }

    async fn pending(f: &Fixture, id: &str) -> MailId {
        let status = Some(ActionStatus::Pending);
        let received = t0() - hours(1);
        let id = seed_with(f, id, Location::Inbox, received, Some(false), status).await;
        let work = domain::TagKey::from_stored("work").unwrap();
        f.mails.edit(id, |mail, _| {
            mail.category = Some(domain::Category::Tag(work))
        });
        id
    }

    async fn planned(f: &Fixture, id: MailId) -> Option<PlannedAction> {
        let row = f.mails.pending_mail(id).await.unwrap();
        row.map(|row| row.action)
    }

    #[tokio::test]
    async fn what_claude_planned_is_dropped_whatever_becomes_of_the_move() {
        let f = fixture();
        let [there, moved, fails, other] = ["a", "b", "c", "d"];
        let ids = [
            pending(&f, there).await,
            pending(&f, moved).await,
            pending(&f, fails).await,
        ];
        let other = pending(&f, other).await;
        f.provider.fail_on("move_to c", refused());
        // "Leave it here."
        assert_eq!(send_to(&f, &ids[..1], UserMove::Inbox).await.1, (0, 1, 0));
        assert_eq!(send_to(&f, &ids[1..], UserMove::Trash).await.1, (1, 0, 1));
        for id in ids {
            // Still pending, for its tag.
            assert_eq!(planned(&f, id).await, Some(PlannedAction::None));
        }
        assert_eq!(planned(&f, other).await, Some(PlannedAction::Archive));
        f.pass().await;
        assert_eq!(in_box(&f, "a"), Location::Inbox);
        assert_eq!(in_box(&f, "b"), Location::Trash);
        assert_eq!(in_box(&f, "c"), Location::Inbox);
        assert_eq!(in_box(&f, "d"), Location::Archive);
    }

    #[tokio::test]
    async fn waits_for_a_pass_that_is_moving_the_mail() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let held = f.deps.sync.mail(id).await;
        let mut job = start(&f, &[id], UserMove::Trash).await;
        assert!((&mut job.work).now_or_never().is_none());
        assert!(f.calls().is_empty());
        // The pass archived it.
        f.provider.set_box_location("m1", Location::Archive);
        f.mails.edit(id, |_, now| now.location = Location::Archive);
        drop(held);
        let (job, counts) = finish(&f, job).await;
        assert_eq!(counts, (1, 0, 0));
        assert_eq!(undo(&f, job).await, (1, 0, 0));
        assert_eq!(in_box(&f, "m1"), Location::Archive);
    }

    #[tokio::test]
    async fn undoing_a_running_job_stops_it_and_takes_back_what_it_did() {
        let f = fixture();
        let a = at(&f, "a", Location::Inbox).await;
        let b = at(&f, "b", Location::Inbox).await;
        let c = at(&f, "c", Location::Inbox).await;
        // `b` cannot start: `a` is moved, `b` and `c` wait.
        let held = f.deps.sync.mail(b).await;
        let mut job = start(&f, &[a, b, c], UserMove::Archive).await;
        assert!((&mut job.work).now_or_never().is_none());
        assert_eq!(in_box(&f, "a"), Location::Archive);
        assert_eq!(undo(&f, job.job_id).await, (1, 0, 0));
        drop(held);
        assert_eq!(finish(&f, job).await.1, (1, 2, 0));
        for id in ["a", "b", "c"] {
            assert_eq!(in_box(&f, id), Location::Inbox, "{id}");
        }
    }

    #[tokio::test]
    async fn an_undo_before_the_first_mail_moves_nothing() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let job = start(&f, &[id], UserMove::Archive).await;
        assert_eq!(undo(&f, job.job_id).await, (0, 0, 0));
        assert_eq!(finish(&f, job).await.1, (0, 1, 0));
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn a_mail_that_moved_since_stays_where_it_is() {
        let f = fixture();
        let here = at(&f, "a", Location::Inbox).await;
        let webmail = at(&f, "b", Location::Inbox).await;
        let (job, _) = send_to(&f, &[here, webmail], UserMove::Archive).await;
        send_to(&f, &[here], UserMove::Trash).await;
        // The index does not know yet.
        f.provider.set_box_location("b", Location::Trash);
        assert_eq!(undo(&f, job).await, (0, 2, 0));
        assert_eq!(in_box(&f, "a"), Location::Trash);
        assert_eq!(in_box(&f, "b"), Location::Trash);
    }

    #[tokio::test]
    async fn a_gmail_mail_read_elsewhere_once_archived_is_still_archived() {
        // Another label it had, or a mail the user wrote to themselves.
        for read_at in [folder("Friends"), Location::Sent] {
            let f = fixture();
            let id = at(&f, "m1", Location::Inbox).await;
            let (job, _) = send_to(&f, &[id], UserMove::Archive).await;
            f.provider.set_box_location("m1", read_at.clone());
            assert_eq!(send_to(&f, &[id], UserMove::Archive).await.1, (0, 1, 0));
            assert_eq!(in_box(&f, "m1"), read_at);
            assert_eq!(undo(&f, job).await, (1, 0, 0));
            assert_eq!(in_box(&f, "m1"), Location::Inbox);
            // From the archive: that other label is kept.
            assert_eq!(f.calls().last().unwrap(), "move_to m1 Archive Inbox");
        }
    }

    #[tokio::test]
    async fn only_an_archived_mail_may_be_read_elsewhere() {
        let f = fixture();
        for to in [UserMove::Trash, UserMove::Junk] {
            let id = at(&f, to.code(), Location::Inbox).await;
            let (job, _) = send_to(&f, &[id], to).await;
            f.provider.set_box_location(to.code(), folder("Bills"));
            assert_eq!(undo(&f, job).await, (0, 1, 0));
            assert_eq!(in_box(&f, to.code()), folder("Bills"));
        }
    }

    #[tokio::test]
    async fn an_outlook_mail_filed_since_stays_in_its_folder() {
        let f = fixture();
        let kind = domain::ProviderKind::Outlook;
        let account = connect_to(&f.accounts, kind, "me@example.test").await;
        let id = at(&f, "m1", Location::Inbox).await;
        f.mails.edit(id, |mail, _| mail.meta.account = account.id);
        let (job, counts) = send_to(&f, &[id], UserMove::Archive).await;
        assert_eq!(counts, (1, 0, 0));
        f.provider.set_box_location("m1", folder("Bills"));
        assert_eq!(undo(&f, job).await, (0, 1, 0));
        assert_eq!(in_box(&f, "m1"), folder("Bills"));
    }

    #[tokio::test]
    async fn an_undo_that_fails_says_so_and_leaves_the_mail() {
        let f = fixture();
        let a = at(&f, "a", Location::Inbox).await;
        let b = at(&f, "b", Location::Inbox).await;
        let (job, _) = send_to(&f, &[a, b], UserMove::Trash).await;
        f.provider.fail_on("move_to a", refused());
        assert_eq!(undo(&f, job).await, (1, 0, 1));
        assert_eq!(row(&f, a).location, Location::Trash);
        assert_eq!(row(&f, b).location, Location::Inbox);
    }

    #[tokio::test]
    async fn an_undo_of_a_mail_lost_since_fails() {
        let f = fixture();
        let id = keyed(&f, "m1", Location::Inbox).await;
        let (job, _) = send_to(&f, &[id], UserMove::Archive).await;
        f.provider.remove_from_box("m1");
        assert_eq!(undo(&f, job).await, (0, 0, 1));
        assert_eq!(row(&f, id).location, Location::Archive);
    }

    #[tokio::test]
    async fn an_undo_waits_for_the_mail_it_finds_moving() {
        // The move ends well, or is refused: nothing to put back then.
        for (error, moved, undone) in [
            (None, (1, 0, 0), (1, 0, 0)),
            (Some(refused()), (0, 0, 1), (0, 1, 0)),
        ] {
            let f = fixture();
            let id = at(&f, "m1", Location::Inbox).await;
            f.hooked.hold_moves.store(true, Ordering::SeqCst);
            let mut job = start(&f, &[id], UserMove::Archive).await;
            assert!((&mut job.work).now_or_never().is_none());
            let undoing = UndoMove::new(f.deps.clone());
            let mut undoing = undoing.execute(job.job_id, &actor()).await.unwrap();
            assert!((&mut undoing.work).now_or_never().is_none());
            assert_eq!(f.calls(), ["locate m1"]);
            if let Some(error) = error {
                f.provider.fail_on("move_to m1", error);
            }
            f.hooked.hold_moves.store(false, Ordering::SeqCst);
            assert_eq!(finish(&f, job).await.1, moved);
            assert_eq!(finish(&f, undoing).await.1, undone);
            assert_eq!(in_box(&f, "m1"), Location::Inbox);
        }
    }

    #[tokio::test]
    async fn an_undo_waits_for_whoever_holds_the_mail() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let (job, _) = send_to(&f, &[id], UserMove::Archive).await;
        let calls = f.calls().len();
        let held = f.deps.sync.mail(id).await;
        let undoing = UndoMove::new(f.deps.clone());
        let mut undoing = undoing.execute(job, &actor()).await.unwrap();
        assert!((&mut undoing.work).now_or_never().is_none());
        assert_eq!(f.calls().len(), calls);
        drop(held);
        assert_eq!(finish(&f, undoing).await.1, (1, 0, 0));
    }

    #[tokio::test]
    async fn a_pass_leaves_alone_a_mail_the_user_moved_as_it_was_stored() {
        // Claude planned the junk folder, or only a tag.
        for (tag, spam) in [("spam", 99), ("work", 0)] {
            let f = fixture();
            let new = crate::sync::account::tests::mail("m1", Location::Inbox, t0() - hours(1));
            f.provider.insert(new);
            f.classifier.push(answer(tag, spam));
            // The first mail stored gets this id.
            let id = MailId::new(1);
            let held = f.deps.sync.mail(id).await;
            let mut pass = Box::pin(f.pass());
            assert!((&mut pass).now_or_never().is_none());
            let job = f.jobs.create(new_job()).await.unwrap().id;
            let moves = &f.deps.moves;
            moves
                .create(job, UserMove::Archive, &[id], None)
                .await
                .unwrap();
            let subject = moves.begin(job, id, t0()).await.unwrap().unwrap();
            let origin = MoveOrigin {
                location: Location::Inbox,
                review: None,
            };
            let done = MoveDone {
                location: Location::Archive,
                provider_id: ProviderMailId::new("m1-new").unwrap(),
                review: None,
                at: t0(),
            };
            f.provider.set_box_location("m1", Location::Archive);
            f.provider.change_id("m1", "m1-new");
            let entry = entry(&actor(), &subject, &Location::Inbox, &done, false);
            moves.moved(job, id, origin, done, entry).await.unwrap();
            drop(held);
            pass.await;
            let calls = f.calls();
            let wrote = |call: &String| call.starts_with("move_to") || call.starts_with("set_tag");
            assert!(!calls.iter().any(wrote), "{tag}: {calls:?}");
            assert_eq!(row(&f, id).location, Location::Archive, "{tag}");
            assert_eq!(row(&f, id).provider_id.as_str(), "m1-new", "{tag}");
        }
    }

    #[tokio::test]
    async fn a_job_is_undone_once_and_only_a_move_is() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let (job, _) = send_to(&f, &[id], UserMove::Archive).await;
        undo(&f, job).await;
        let undo = UndoMove::new(f.deps.clone());
        let again = undo.execute(job, &actor()).await;
        assert!(matches!(again, Err(UndoMoveError::AlreadyUndone)));
        let unknown = undo.execute(JobId::new(999), &actor()).await;
        assert!(matches!(unknown, Err(UndoMoveError::NotFound)));
    }

    #[tokio::test]
    async fn a_listing_asked_for_before_the_move_changes_nothing() {
        let f = fixture();
        let id = keyed(&f, "m1", Location::Inbox).await;
        let asked: DateTime<Utc> = t0() - hours(1);
        let (_, counts) = send_to(&f, &[id], UserMove::Archive).await;
        assert_eq!(counts, (1, 0, 0));
        let now = row(&f, id);
        let expected = domain::Stored {
            provider_id: now.provider_id.clone(),
            message_key: now.message_key.clone(),
            location: now.location.clone(),
            is_read: now.is_read,
            received_at: t0() - hours(1),
            gone_since: None,
        };
        let update = domain::MailUpdate {
            location: Some(Location::Inbox),
            ..Default::default()
        };
        let written = f.mails.reconcile(id, &expected, &update, asked, t0(), None);
        assert!(!written.await.unwrap());
    }

    #[tokio::test]
    async fn a_pass_that_lists_the_new_id_first_does_not_store_the_mail_twice() {
        let f = fixture();
        let key = MessageKey::new("<m1@example.test>").unwrap();
        let mut twin =
            crate::sync::account::tests::mail("m1-new", Location::Inbox, t0() - hours(1));
        twin.message_key = Some(key.clone());
        twin.tag = Some("work".to_owned());
        f.provider.insert(twin);
        let moving = f.deps.sync.moving(f.id(), key.clone());
        f.pass().await;
        assert!(f.mails.rows().is_empty());
        assert!(!f.deps.sync.is_moving(f.id(), None));
        drop(moving);
        assert!(!f.deps.sync.is_moving(f.id(), Some(&key)));
        f.pass().await;
        assert_eq!(f.mails.rows().len(), 1);
    }

    #[tokio::test]
    async fn a_storage_error_fails_the_job() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let boom = || RepositoryError("invented".into());
        f.mails.fail_next(boom());
        let moves = MoveMails::new(f.deps.clone());
        let answer = moves.execute(&[id], UserMove::Archive, &actor()).await;
        assert!(answer.is_err());
        // The job it had started does not stay running.
        assert!(f.jobs.list_running().await.unwrap().is_empty());

        let job = start(&f, &[id], UserMove::Archive).await;
        f.mails.fail_next(boom());
        assert_eq!(job.work.await, JobStatus::Failed);
    }

    #[tokio::test]
    async fn a_mail_counts_as_being_moved_until_its_new_place_is_stored() {
        struct Watch(Arc<crate::sync::SyncRuntime>, AccountId, MessageKey);
        impl ports::SyncWaker for Watch {
            fn wake(&self) {
                assert!(self.0.is_moving(self.1, Some(&self.2)));
            }
        }
        let mut f = fixture();
        let id = keyed(&f, "m1", Location::Inbox).await;
        let key = row(&f, id).message_key.unwrap();
        let watch = Arc::new(Watch(f.deps.sync.clone(), f.id(), key.clone()));
        f.deps.moves = Arc::new(crate::AnnouncedMoves::new(f.mails.clone(), watch));
        let (job, counts) = send_to(&f, &[id], UserMove::Archive).await;
        assert_eq!(counts, (1, 0, 0));
        assert_eq!(undo(&f, job).await, (1, 0, 0));
        assert!(!f.deps.sync.is_moving(f.id(), Some(&key)));
    }

    #[tokio::test]
    async fn a_storage_error_lets_the_other_accounts_finish_their_mail() {
        let f = fixture();
        let first = at(&f, "a", Location::Inbox).await;
        let next = at(&f, "b", Location::Inbox).await;
        let other = at(&f, "c", Location::Inbox).await;
        let second = connect(&f.accounts, "second@example.test").await;
        f.mails.edit(other, |mail, _| mail.meta.account = second.id);
        let held = f.deps.sync.mail(first).await;
        let mut job = start(&f, &[first, next, other], UserMove::Archive).await;
        f.mails.fail_next(RepositoryError("invented".into()));
        assert!((&mut job.work).now_or_never().is_none());
        drop(held);
        assert_eq!(job.work.await, JobStatus::Failed);
        assert_eq!(row(&f, first).location, Location::Archive);
        for id in ["b", "c"] {
            assert_eq!(in_box(&f, id), Location::Inbox, "{id}");
        }
    }

    #[tokio::test]
    async fn archive_all_takes_the_inbox_of_every_account_but_the_locked_mails() {
        let f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let here = at(&f, "a", Location::Inbox).await;
        let there = at(&f, "b", Location::Inbox).await;
        f.mails.edit(there, |mail, _| mail.meta.account = second.id);
        let locked = at(&f, "c", Location::Inbox).await;
        f.mails.set_lock(locked, true, true);
        let gone = at(&f, "d", Location::Inbox).await;
        f.mails.edit(gone, |_, now| now.gone_since = Some(t0()));
        let other = at(&f, "e", Location::Inbox).await;
        let stranger = EmailAddress::parse("other@example.test").unwrap();
        f.mails
            .edit(other, |mail, _| mail.meta.sender = Some(stranger));
        at(&f, "f", folder("Bills")).await;

        let sender = f.mails.rows()[0].1.meta.sender.clone().unwrap();
        let shouted = EmailAddress::parse(&sender.as_str().to_uppercase()).unwrap();
        let archive = ArchiveSender::new(f.deps.clone());
        assert_eq!(archive.count(&shouted).await.unwrap(), 2);
        let job = archive.execute(&shouted, &actor()).await.unwrap();
        assert_eq!(finish(&f, job).await.1, (2, 0, 0));
        for (id, location) in [
            (here, Location::Archive),
            (there, Location::Archive),
            (locked, Location::Inbox),
            (gone, Location::Inbox),
            (other, Location::Inbox),
        ] {
            assert_eq!(row(&f, id).location, location);
        }
        assert_eq!(archive.count(&sender).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn archive_all_leaves_a_mail_locked_while_it_runs() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox).await;
        let sender = f.mails.rows()[0].1.meta.sender.clone().unwrap();
        let archive = ArchiveSender::new(f.deps.clone());
        let job = archive.execute(&sender, &actor()).await.unwrap();
        f.mails.set_lock(id, true, false);
        assert_eq!(finish(&f, job).await.1, (0, 1, 0));
        assert_eq!(in_box(&f, "m1"), Location::Inbox);
        assert!(f.calls().is_empty());
    }
}
