//! The move repository that tells when a listed mail changed.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, AuditEntry, EmailAddress, JobId, MailId, ThreadId, TrustedPattern, UserMove,
};
use ports::{
    MoveDone, MoveMissed, MoveOrigin, MoveRepository, MoveSubject, RepositoryError, SyncWaker,
    TrustSubject, UndoOpened,
};

/// As [`AnnouncedMails`](super::AnnouncedMails) does: wakes `waker` once a
/// mail is stored at its new place.
pub struct AnnouncedMoves {
    inner: Arc<dyn MoveRepository>,
    waker: Arc<dyn SyncWaker>,
}

impl AnnouncedMoves {
    pub fn new(inner: Arc<dyn MoveRepository>, waker: Arc<dyn SyncWaker>) -> Self {
        AnnouncedMoves { inner, waker }
    }
}

#[async_trait]
impl MoveRepository for AnnouncedMoves {
    async fn create(
        &self,
        job: JobId,
        to: UserMove,
        mails: &[MailId],
    ) -> Result<Vec<(AccountId, MailId)>, RepositoryError> {
        self.inner.create(job, to, mails).await
    }

    async fn archivable_from(&self, sender: &EmailAddress) -> Result<Vec<MailId>, RepositoryError> {
        self.inner.archivable_from(sender).await
    }

    async fn archivable_in(
        &self,
        account: AccountId,
        thread: &ThreadId,
    ) -> Result<Vec<MailId>, RepositoryError> {
        self.inner.archivable_in(account, thread).await
    }

    async fn trust_subject(&self, id: MailId) -> Result<Option<TrustSubject>, RepositoryError> {
        self.inner.trust_subject(id).await
    }

    async fn rescuable(&self, pattern: &TrustedPattern) -> Result<Vec<MailId>, RepositoryError> {
        self.inner.rescuable(pattern).await
    }

    async fn note_trusted(
        &self,
        job: JobId,
        pattern: &TrustedPattern,
    ) -> Result<(), RepositoryError> {
        self.inner.note_trusted(job, pattern).await
    }

    async fn trusted_by(&self, job: JobId) -> Result<Option<String>, RepositoryError> {
        self.inner.trusted_by(job).await
    }

    async fn begin(
        &self,
        job: JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<MoveSubject>, RepositoryError> {
        self.inner.begin(job, id, at).await
    }

    async fn missed(&self, job: JobId, id: MailId, how: MoveMissed) -> Result<(), RepositoryError> {
        self.inner.missed(job, id, how).await
    }

    async fn moved(
        &self,
        job: JobId,
        id: MailId,
        origin: MoveOrigin,
        done: MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError> {
        self.inner.moved(job, id, origin, done, audit).await?;
        self.waker.wake();
        Ok(())
    }

    async fn open_undo(
        &self,
        job: JobId,
        at: DateTime<Utc>,
    ) -> Result<UndoOpened, RepositoryError> {
        self.inner.open_undo(job, at).await
    }

    async fn begin_undo(
        &self,
        job: JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<(MoveSubject, UserMove, MoveOrigin)>, RepositoryError> {
        self.inner.begin_undo(job, id, at).await
    }

    async fn undone(
        &self,
        job: JobId,
        id: MailId,
        done: MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError> {
        self.inner.undone(job, id, done, audit).await?;
        self.waker.wake();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use domain::{Actor, AuditAction, Location, Resource, SystemTask};

    use super::*;
    use crate::sync::account::tests::{fixture, hours, seed, t0};
    use crate::testing::RecordingWaker;

    #[tokio::test]
    async fn only_a_mail_at_its_new_place_is_announced() {
        let f = fixture();
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        let waker = Arc::new(RecordingWaker::new());
        let moves = AnnouncedMoves::new(f.mails.clone(), waker.clone());
        let job = JobId::new(1);
        let entry = || {
            let actor = Actor::system(SystemTask::Sync);
            AuditEntry::new(t0(), &actor, Resource::Mail, AuditAction::Moved)
        };
        let done = |location| MoveDone {
            location,
            provider_id: domain::ProviderMailId::new("m1").unwrap(),
            review: None,
            at: t0(),
        };
        moves.create(job, UserMove::Archive, &[id]).await.unwrap();
        let subject = moves.begin(job, id, t0()).await.unwrap().unwrap();
        assert_eq!(waker.wakes(), 0);
        let origin = MoveOrigin {
            location: subject.location,
            review: None,
        };
        let there = done(Location::Archive);
        moves.moved(job, id, origin, there, entry()).await.unwrap();
        assert_eq!(waker.wakes(), 1);
        moves.open_undo(job, t0()).await.unwrap();
        moves.begin_undo(job, id, t0()).await.unwrap().unwrap();
        assert_eq!(waker.wakes(), 1);
        let back = done(Location::Inbox);
        moves.undone(job, id, back, entry()).await.unwrap();
        assert_eq!(waker.wakes(), 2);
    }
}
