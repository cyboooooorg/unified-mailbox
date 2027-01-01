//! Muting conversations: their next mails skip the inbox.

use domain::{Actor, AuditAction, AuditEntry, MailId, Resource, UserMove};
use ports::RepositoryError;

use super::move_mails::Scope;
use super::{MailJob, MoveMails};
use crate::Deps;

#[derive(Debug, thiserror::Error)]
pub enum MuteError {
    /// Unknown mail, or one of an account being removed.
    #[error("not_found")]
    NotFound,
    /// The mailbox gave the mail no thread id.
    #[error("no_conversation")]
    NoConversation,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// What muting a conversation started.
pub struct Archiving {
    /// The mails the job archives.
    pub mails: Vec<MailId>,
    /// `None` when there is nothing to archive.
    pub job: Option<MailJob>,
}

/// Mutes or unmutes the conversation of a mail. The user asked for it, so
/// the dry-run mode does not hold it back (`ActionOrigin::Mute`).
pub struct MuteConversation(Deps);

impl MuteConversation {
    pub fn new(deps: Deps) -> Self {
        MuteConversation(deps)
    }

    /// Muting archives what the conversation left in the inbox, but the
    /// locked mails, in a [`MOVE_JOB`](super::MOVE_JOB) job that can be
    /// undone; [`ProcessMail`](super::ProcessMail) archives what comes next.
    /// Unmuting moves nothing. Audited as `muted` or `unmuted` when that
    /// changed.
    pub async fn execute(
        &self,
        id: MailId,
        muted: bool,
        actor: &Actor,
    ) -> Result<Archiving, MuteError> {
        let deps = &self.0;
        let mail = deps.mails.conversation(id).await?;
        let mail = mail.ok_or(MuteError::NotFound)?;
        // An account being removed is gone for the user.
        if deps.accounts.get(mail.account).await?.is_none() {
            return Err(MuteError::NotFound);
        }
        let thread = mail.thread.ok_or(MuteError::NoConversation)?;
        let action = if muted {
            AuditAction::Muted
        } else {
            AuditAction::Unmuted
        };
        let now = deps.clock.now();
        let entry = AuditEntry::new(now, actor, Resource::Mail, action)
            .resource_id(id.to_string())
            .resource_label(mail.subject)
            .account_id(mail.account);
        deps.mails
            .set_muted(mail.account, &thread, muted, now, entry)
            .await?;
        // Read once it is muted: a mail stored since is archived as it comes.
        let mails = if muted {
            deps.moves.archivable_in(mail.account, &thread).await?
        } else {
            Vec::new()
        };
        if mails.is_empty() {
            return Ok(Archiving { mails, job: None });
        }
        let moves = MoveMails::new(deps.clone());
        let job = moves
            .run(&mails, UserMove::Archive, actor, Scope::UNLOCKED, None)
            .await?;
        Ok(Archiving {
            mails,
            job: Some(job),
        })
    }
}

#[cfg(test)]
mod tests {
    use domain::{AuditAction, DeviceId, DeviceName, JobStatus, Location, Resource};
    use ports::JobRepository;

    use super::*;
    use crate::UndoMove;
    use crate::sync::account::tests::{
        Fixture, connect, fixture, hours, moves, reconnect, row, seed, t0,
    };

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    /// A mail of the conversation `thread`.
    async fn at(f: &Fixture, id: &str, location: Location, thread: Option<&str>) -> MailId {
        let stored = seed(f, id, location, t0() - hours(1)).await;
        f.mails.edit(stored, |mail, _| {
            mail.meta.thread = thread.map(|raw| domain::ThreadId::new(raw).unwrap());
        });
        stored
    }

    async fn ask(f: &Fixture, id: MailId, muted: bool) -> Result<Archiving, MuteError> {
        let mute = MuteConversation::new(f.deps.clone());
        mute.execute(id, muted, &actor()).await
    }

    /// Mutes, and runs the job: the mails it took.
    async fn mute(f: &Fixture, id: MailId) -> Vec<MailId> {
        let archiving = ask(f, id, true).await.unwrap();
        if let Some(job) = archiving.job {
            assert_eq!(job.work.await, JobStatus::Succeeded);
        }
        archiving.mails
    }

    async fn is_muted(f: &Fixture, thread: &str) -> bool {
        let thread = domain::ThreadId::new(thread).unwrap();
        let mails = &f.deps.mails;
        mails.is_muted(f.id(), &thread).await.unwrap()
    }

    fn actions(f: &Fixture) -> Vec<AuditAction> {
        let audit = f.mails.audit();
        let of_mute = |a: &AuditAction| matches!(a, AuditAction::Muted | AuditAction::Unmuted);
        audit.iter().map(|e| e.action).filter(of_mute).collect()
    }

    #[tokio::test]
    async fn what_the_conversation_left_in_the_inbox_is_archived() {
        let f = fixture();
        let one = at(&f, "m1", Location::Inbox, Some("t1")).await;
        let two = at(&f, "m2", Location::Inbox, Some("t1")).await;
        let other = at(&f, "m3", Location::Inbox, Some("t2")).await;
        let alone = at(&f, "m4", Location::Inbox, None).await;
        let trashed = at(&f, "m5", Location::Trash, Some("t1")).await;
        let gone = at(&f, "m6", Location::Inbox, Some("t1")).await;
        f.mails.edit(gone, |_, now| now.gone_since = Some(t0()));

        assert_eq!(mute(&f, one).await, [one, two]);
        assert!(is_muted(&f, "t1").await && !is_muted(&f, "t2").await);
        for id in [one, two] {
            assert_eq!(row(&f, id).location, Location::Archive);
            assert_eq!(row(&f, id).is_read, Some(false));
        }
        for id in [other, alone, gone] {
            assert_eq!(row(&f, id).location, Location::Inbox);
        }
        assert_eq!(row(&f, trashed).location, Location::Trash);
        assert!(moves(&f).iter().all(|entry| entry.actor == actor()));
    }

    #[tokio::test]
    async fn the_same_thread_id_in_another_account_is_another_conversation() {
        let f = fixture();
        let mine = at(&f, "m1", Location::Inbox, Some("t1")).await;
        let second = connect(&f.accounts, "second@example.test").await;
        let theirs = at(&f, "m2", Location::Inbox, Some("t1")).await;
        f.mails
            .edit(theirs, |mail, _| mail.meta.account = second.id);
        assert_eq!(mute(&f, mine).await, [mine]);
        assert_eq!(row(&f, theirs).location, Location::Inbox);
    }

    #[tokio::test]
    async fn a_locked_mail_stays_even_locked_while_the_job_runs() {
        let f = fixture();
        let one = at(&f, "m1", Location::Inbox, Some("t1")).await;
        let locked = at(&f, "m2", Location::Inbox, Some("t1")).await;
        let late = at(&f, "m3", Location::Inbox, Some("t1")).await;
        // The mailbox does not know of this lock yet.
        f.mails.set_lock(locked, true, false);
        let archiving = ask(&f, one, true).await.unwrap();
        assert_eq!(archiving.mails, [one, late]);
        f.mails.set_lock(late, true, false);
        assert_eq!(archiving.job.unwrap().work.await, JobStatus::Succeeded);
        assert_eq!(row(&f, one).location, Location::Archive);
        for id in [locked, late] {
            assert_eq!(row(&f, id).location, Location::Inbox);
        }
    }

    #[tokio::test]
    async fn it_is_audited_once_on_the_mail_it_was_asked_from() {
        let f = fixture();
        let id = at(&f, "m1", Location::Archive, Some("t1")).await;
        assert!(mute(&f, id).await.is_empty());
        assert!(mute(&f, id).await.is_empty());
        assert_eq!(actions(&f), [AuditAction::Muted]);
        let entry = f.mails.audit().pop().unwrap();
        assert_eq!(entry.actor, actor());
        assert_eq!(entry.resource, Resource::Mail);
        assert_eq!(entry.resource_id, Some(id.to_string()));
        assert_eq!(entry.resource_label.as_deref(), Some("Invented subject"));
        assert_eq!(entry.account_id, Some(f.id()));

        for _ in 0..2 {
            ask(&f, id, false).await.unwrap();
        }
        assert_eq!(actions(&f), [AuditAction::Muted, AuditAction::Unmuted]);
    }

    #[tokio::test]
    async fn nothing_to_archive_starts_no_job() {
        let f = fixture();
        let id = at(&f, "m1", Location::Archive, Some("t1")).await;
        assert!(ask(&f, id, true).await.unwrap().job.is_none());
        assert!(f.jobs.list_running().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn muting_again_archives_what_was_put_back() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox, Some("t1")).await;
        f.mails.mute(f.id(), "t1", true);
        assert_eq!(mute(&f, id).await, [id]);
        assert_eq!(row(&f, id).location, Location::Archive);
    }

    #[tokio::test]
    async fn unmuting_moves_nothing_and_undo_brings_the_mails_back() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox, Some("t1")).await;
        let job = ask(&f, id, true).await.unwrap().job.unwrap();
        let job_id = job.job_id;
        job.work.await;

        let unmuted = ask(&f, id, false).await.unwrap();
        assert!(unmuted.mails.is_empty() && unmuted.job.is_none());
        assert!(!is_muted(&f, "t1").await);
        assert_eq!(row(&f, id).location, Location::Archive);

        let undo = UndoMove::new(f.deps.clone());
        undo.execute(job_id, &actor()).await.unwrap().work.await;
        assert_eq!(row(&f, id).location, Location::Inbox);
    }

    #[tokio::test]
    async fn a_mailbox_out_of_reach_leaves_the_conversation_muted() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox, Some("t1")).await;
        f.provider.fail_on("move_to", reconnect());
        let job = ask(&f, id, true).await.unwrap().job.unwrap();
        let job_id = job.job_id;
        job.work.await;
        let progress = f.jobs.get(job_id).await.unwrap().unwrap().progress;
        assert_eq!(progress.failed, 1);
        assert!(is_muted(&f, "t1").await);
        assert_eq!(row(&f, id).location, Location::Inbox);
    }

    #[tokio::test]
    async fn a_mail_missing_from_its_mailbox_still_names_its_conversation() {
        let f = fixture();
        let id = at(&f, "m1", Location::Inbox, Some("t1")).await;
        f.mails.edit(id, |_, now| now.gone_since = Some(t0()));
        assert!(mute(&f, id).await.is_empty());
        assert!(is_muted(&f, "t1").await);
    }

    #[tokio::test]
    async fn no_conversation_no_mail_no_account() {
        let f = fixture();
        let alone = at(&f, "m1", Location::Inbox, None).await;
        let known = at(&f, "m2", Location::Inbox, Some("t1")).await;
        for muted in [true, false] {
            let refused = ask(&f, alone, muted).await.err().unwrap();
            assert!(matches!(refused, MuteError::NoConversation));
            let refused = ask(&f, MailId::new(404), muted).await.err().unwrap();
            assert!(matches!(refused, MuteError::NotFound));
        }
        f.accounts.begin_removal_now(f.id());
        let refused = ask(&f, known, true).await.err().unwrap();
        assert!(matches!(refused, MuteError::NotFound));
        assert!(!is_muted(&f, "t1").await);
    }
}
