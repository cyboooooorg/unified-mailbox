//! Trusting the sender of a mail from that mail, and taking its mails out of
//! the junk.

use domain::{Actor, MailId, TrustedPattern, UserMove};
use ports::RepositoryError;

use super::MailJob;
use super::move_mails::{MoveMails, Scope, stop_trusting};
use crate::Deps;
use crate::senders::{AddTrustedSender, SenderUseCaseError, trusted_set};

#[derive(Debug, thiserror::Error)]
pub enum TrustSenderError {
    /// Unknown mail, or one of an account being removed.
    #[error("not_found")]
    NotFound,
    /// The user sent the mail.
    #[error("mail_sent")]
    Sent,
    /// The mail failed DMARC, has no sender or is flagged as phishing: who
    /// it is from may be a lie.
    #[error("sender_not_verified")]
    NotVerified,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// What [`TrustSender::execute`] would do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustPreview {
    /// The domain of the sender, or its address on a public domain.
    pub pattern: TrustedPattern,
    /// Trusting it would change nothing for the mails to come.
    pub trusted: bool,
    /// The mail itself would come back to the inbox.
    pub rescues_mail: bool,
    /// How many other mails would.
    pub others: usize,
}

/// Trusts the sender of a mail, then moves that mail and the others of the
/// sender from the junk to the inbox, in a [`MOVE_JOB`](super::MOVE_JOB)
/// job. The user asked for it, so the dry-run mode does not hold it back
/// (`ActionOrigin::TrustSender`).
pub struct TrustSender(Deps);

struct Plan {
    pattern: TrustedPattern,
    trusted: bool,
    rescues_mail: bool,
    others: Vec<MailId>,
}

impl TrustSender {
    pub fn new(deps: Deps) -> Self {
        TrustSender(deps)
    }

    pub async fn preview(&self, id: MailId) -> Result<TrustPreview, TrustSenderError> {
        let plan = self.plan(id).await?;
        Ok(TrustPreview {
            pattern: plan.pattern,
            trusted: plan.trusted,
            rescues_mail: plan.rescues_mail,
            others: plan.others.len(),
        })
    }

    /// The mail comes back even locked or confirmed as spam, the others as
    /// [`rescuable`](ports::MoveRepository::rescuable) tells, but those
    /// locked by the time their turn comes. A sender already trusted is no
    /// error. The undo of the job stops trusting the sender, unless it was
    /// trusted before. When the job cannot start, the sender is not trusted
    /// either.
    pub async fn execute(&self, id: MailId, actor: &Actor) -> Result<MailJob, TrustSenderError> {
        let deps = &self.0;
        let plan = self.plan(id).await?;
        let added = !plan.trusted && self.add(&plan.pattern, actor).await?;
        let mut ids = plan.others;
        if plan.rescues_mail {
            ids.insert(0, id);
        }
        let scope = Scope {
            spare_locked: true,
            even_locked: Some(id),
            junk_only: true,
        };
        let trusted = added.then_some(&plan.pattern);
        let moves = MoveMails::new(deps.clone());
        let started = moves
            .run(&ids, UserMove::Inbox, actor, scope, trusted)
            .await;
        if started.is_err() && added {
            // Or asking again would find the sender trusted before, and its
            // undo would leave it so.
            let removed = stop_trusting(deps, actor, plan.pattern.as_str()).await;
            if let Err(error) = removed {
                tracing::warn!(%error, "a sender stays trusted without its job");
            }
        }
        Ok(started?)
    }

    async fn plan(&self, id: MailId) -> Result<Plan, TrustSenderError> {
        let deps = &self.0;
        let mail = deps.moves.trust_subject(id).await?;
        let mail = mail.ok_or(TrustSenderError::NotFound)?;
        // An account being removed is gone for the user.
        if deps.accounts.get(mail.account).await?.is_none() {
            return Err(TrustSenderError::NotFound);
        }
        if mail.sent {
            return Err(TrustSenderError::Sent);
        }
        let sender = match mail.sender {
            Some(sender) if mail.authenticated && !mail.phishing => sender,
            _ => return Err(TrustSenderError::NotVerified),
        };
        let pattern = TrustedPattern::for_sender(&sender);
        let mut others = deps.moves.rescuable(&pattern).await?;
        others.retain(|other| *other != id);
        Ok(Plan {
            trusted: trusted_set(deps).await?.covers(&pattern),
            rescues_mail: mail.in_junk,
            pattern,
            others,
        })
    }

    /// Whether the pattern was not there yet.
    async fn add(&self, pattern: &TrustedPattern, actor: &Actor) -> Result<bool, RepositoryError> {
        let add = AddTrustedSender::new(self.0.clone());
        match add.execute(actor, pattern.as_str()).await {
            Ok(_) => Ok(true),
            // Added meanwhile.
            Err(SenderUseCaseError::Exists) => Ok(false),
            Err(SenderUseCaseError::Repository(error)) => Err(error),
            Err(error) => Err(RepositoryError(Box::new(error))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, Utc};
    use domain::{
        AuditAction, AuditEntry, DeviceId, DeviceName, EmailAddress, Event, JobId, JobStatus,
        Location, Review,
    };
    use ports::{
        JobRepository, MailProviderError, StoredPattern, TrustedSenderRepository,
        TrustedSenderWriteError,
    };

    use super::*;
    use crate::mails::{AnnouncedMoves, FlagPhishing, MOVED, SKIPPED, UndoMove, UndoMoveError};
    use crate::senders::RemoveTrustedSender;
    use crate::sync::account::tests::{Fixture, fixture, hours, row, seed, t0};
    use crate::testing::RecordingWaker;

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    fn pat(raw: &str) -> TrustedPattern {
        TrustedPattern::parse(raw).unwrap()
    }

    async fn from(f: &Fixture, id: &str, location: Location, sender: &str) -> MailId {
        let mail = seed(f, id, location, t0() - hours(1)).await;
        let sender = EmailAddress::parse(sender).unwrap();
        f.mails
            .edit(mail, |mail, _| mail.meta.sender = Some(sender));
        mail
    }

    async fn junk(f: &Fixture, id: &str) -> MailId {
        from(f, id, Location::Junk, "news@shop.test").await
    }

    async fn preview(f: &Fixture, id: MailId) -> Result<TrustPreview, TrustSenderError> {
        TrustSender::new(f.deps.clone()).preview(id).await
    }

    async fn counts(f: &Fixture, job: MailJob) -> (JobId, (u64, u64, u64)) {
        assert_eq!(job.work.await, JobStatus::Succeeded);
        let progress = f.jobs.get(job.job_id).await.unwrap().unwrap().progress;
        let count = |name| progress.counters.get(name).copied().unwrap_or(0);
        (job.job_id, (count(MOVED), count(SKIPPED), progress.failed))
    }

    async fn start(f: &Fixture, id: MailId) -> MailJob {
        let trust = TrustSender::new(f.deps.clone());
        trust.execute(id, &actor()).await.unwrap()
    }

    /// Runs the job; its id, and `(moved, skipped, failed)`.
    async fn trust(f: &Fixture, id: MailId) -> (JobId, (u64, u64, u64)) {
        let job = start(f, id).await;
        counts(f, job).await
    }

    async fn undo(f: &Fixture, job: JobId) -> (u64, u64, u64) {
        let undo = UndoMove::new(f.deps.clone()).execute(job, &actor()).await;
        counts(f, undo.unwrap()).await.1
    }

    async fn trusted(f: &Fixture) -> Vec<String> {
        let stored = f.deps.trusted_senders.list().await.unwrap();
        let text = |s: ports::StoredPattern| s.pattern.as_str().to_owned();
        stored.into_iter().map(text).collect()
    }

    fn place(f: &Fixture, id: MailId) -> Location {
        row(f, id).location
    }

    #[tokio::test]
    async fn the_sender_is_trusted_and_its_mails_come_back() {
        let f = fixture();
        let asked = junk(&f, "a").await;
        let sub = from(&f, "b", Location::Junk, "x@mail.shop.test").await;
        let other = from(&f, "c", Location::Junk, "x@notshop.test").await;
        assert_eq!(
            preview(&f, asked).await.unwrap(),
            TrustPreview {
                pattern: pat("shop.test"),
                trusted: false,
                rescues_mail: true,
                others: 1,
            }
        );
        assert!(trusted(&f).await.is_empty());

        assert_eq!(trust(&f, asked).await.1, (2, 0, 0));
        assert_eq!(trusted(&f).await, ["shop.test"]);
        for id in [asked, sub] {
            assert_eq!(place(&f, id), Location::Inbox);
            assert_eq!(row(&f, id).review, Some(Review::Rescued));
        }
        assert_eq!(place(&f, other), Location::Junk);
        let rescued = f.mails.audit();
        assert_eq!(rescued.len(), 2);
        assert!(rescued.iter().all(|e| e.action == AuditAction::Rescued));
    }

    #[tokio::test]
    async fn on_a_public_domain_only_the_address_is_trusted() {
        let f = fixture();
        let asked = from(&f, "a", Location::Junk, "friend@gmail.com").await;
        let other = from(&f, "b", Location::Junk, "other@gmail.com").await;
        assert_eq!(trust(&f, asked).await.1, (1, 0, 0));
        assert_eq!(trusted(&f).await, ["friend@gmail.com"]);
        assert_eq!(place(&f, other), Location::Junk);
    }

    #[tokio::test]
    async fn the_mail_asked_for_comes_back_locked_and_confirmed() {
        let f = fixture();
        let asked = junk(&f, "a").await;
        f.mails.set_lock(asked, true, true);
        f.mails
            .edit(asked, |_, now| now.review = Some(Review::Confirmed));
        assert_eq!(trust(&f, asked).await.1, (1, 0, 0));
        assert_eq!(place(&f, asked), Location::Inbox);
    }

    #[tokio::test]
    async fn a_mail_outside_the_junk_stays_and_the_others_come_back() {
        for location in [Location::Inbox, Location::Archive, Location::Trash] {
            let f = fixture();
            let asked = from(&f, "a", location.clone(), "news@shop.test").await;
            let other = junk(&f, "b").await;
            let seen = preview(&f, asked).await.unwrap();
            assert!(!seen.rescues_mail && seen.others == 1, "{location:?}");
            assert_eq!(trust(&f, asked).await.1, (1, 0, 0));
            assert_eq!(place(&f, asked), location);
            assert_eq!(place(&f, other), Location::Inbox);
        }
    }

    #[tokio::test]
    async fn the_others_stay_when_doubtful_reviewed_or_locked() {
        let f = fixture();
        let asked = junk(&f, "a").await;
        let failed = junk(&f, "dmarc").await;
        f.mails
            .edit(failed, |mail, _| mail.meta.dmarc_passed = false);
        let phishing = junk(&f, "phishing").await;
        let flag = FlagPhishing::new(f.deps.clone());
        flag.execute(phishing, true, &actor()).await.unwrap();
        let confirmed = junk(&f, "confirmed").await;
        f.mails
            .edit(confirmed, |_, now| now.review = Some(Review::Confirmed));
        let locked = junk(&f, "locked").await;
        f.mails.set_lock(locked, true, true);
        assert_eq!(preview(&f, asked).await.unwrap().others, 0);
        assert_eq!(trust(&f, asked).await.1, (1, 0, 0));
        for id in [failed, phishing, confirmed, locked] {
            assert_eq!(place(&f, id), Location::Junk);
        }
    }

    #[tokio::test]
    async fn a_mail_locked_before_its_turn_stays() {
        let f = fixture();
        let asked = junk(&f, "a").await;
        let other = junk(&f, "b").await;
        let job = start(&f, asked).await;
        f.mails.set_lock(asked, true, true);
        f.mails.set_lock(other, true, true);
        assert_eq!(counts(&f, job).await.1, (1, 1, 0));
        assert_eq!(place(&f, asked), Location::Inbox);
        assert_eq!(place(&f, other), Location::Junk);
    }

    #[tokio::test]
    async fn a_mail_taken_out_of_the_junk_from_a_webmail_stays_where_it_is() {
        let f = fixture();
        let asked = junk(&f, "a").await;
        for (id, location) in [("b", Location::Trash), ("d", Location::Archive)] {
            junk(&f, id).await;
            f.provider.set_box_location(id, location);
        }
        let back = junk(&f, "c").await;
        f.provider.set_box_location("c", Location::Inbox);
        assert_eq!(trust(&f, asked).await.1, (2, 2, 0));
        for (id, location) in [("b", Location::Trash), ("d", Location::Archive)] {
            assert_eq!(f.provider.mail(id).unwrap().meta.location, location);
        }
        // Already there: the index learns it.
        assert_eq!(place(&f, back), Location::Inbox);
    }

    #[tokio::test]
    async fn a_sender_that_may_be_a_lie_is_refused() {
        let f = fixture();
        let failed = junk(&f, "a").await;
        f.mails
            .edit(failed, |mail, _| mail.meta.dmarc_passed = false);
        let nobody = junk(&f, "b").await;
        f.mails.edit(nobody, |mail, _| mail.meta.sender = None);
        let phishing = junk(&f, "c").await;
        let flag = FlagPhishing::new(f.deps.clone());
        flag.execute(phishing, true, &actor()).await.unwrap();
        for id in [failed, nobody, phishing] {
            let seen = preview(&f, id).await;
            assert!(matches!(seen, Err(TrustSenderError::NotVerified)));
            let done = TrustSender::new(f.deps.clone()).execute(id, &actor()).await;
            assert!(matches!(done, Err(TrustSenderError::NotVerified)));
        }
        assert!(trusted(&f).await.is_empty());
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn a_mail_sent_unknown_or_of_an_account_being_removed_is_refused() {
        let f = fixture();
        let sent = from(&f, "a", Location::Sent, "news@shop.test").await;
        let seen = preview(&f, sent).await;
        assert!(matches!(seen, Err(TrustSenderError::Sent)));
        let seen = preview(&f, MailId::new(999)).await;
        assert!(matches!(seen, Err(TrustSenderError::NotFound)));
        let mail = junk(&f, "b").await;
        f.accounts.begin_removal_now(f.id());
        let seen = preview(&f, mail).await;
        assert!(matches!(seen, Err(TrustSenderError::NotFound)));
    }

    #[tokio::test]
    async fn a_failure_leaves_that_mail_and_the_others_go_on() {
        let f = fixture();
        let asked = junk(&f, "a").await;
        let other = junk(&f, "b").await;
        let refused = MailProviderError::Rejected {
            detail: "invented".to_owned(),
        };
        f.provider.fail_on("move_to a", refused);
        assert_eq!(trust(&f, asked).await.1, (1, 0, 1));
        assert_eq!(place(&f, asked), Location::Junk);
        assert_eq!(place(&f, other), Location::Inbox);
        assert_eq!(trusted(&f).await, ["shop.test"]);
    }

    #[tokio::test]
    async fn undo_takes_the_mails_and_the_trust_back() {
        let mut f = fixture();
        // As in production.
        let waker = Arc::new(RecordingWaker::new());
        f.deps.moves = Arc::new(AnnouncedMoves::new(f.mails.clone(), waker));
        let asked = junk(&f, "a").await;
        let other = junk(&f, "b").await;
        let (job, _) = trust(&f, asked).await;
        assert_eq!(undo(&f, job).await, (2, 0, 0));
        assert!(trusted(&f).await.is_empty());
        let told = |e: &Event| matches!(e, Event::TrustedSendersChanged);
        assert_eq!(f.bus.events().iter().filter(|e| told(e)).count(), 2);
        for id in [asked, other] {
            assert_eq!(place(&f, id), Location::Junk);
            assert_eq!(row(&f, id).review, None);
        }

        // Trusted again since: a second undo changes nothing.
        trust(&f, asked).await;
        let again = UndoMove::new(f.deps.clone()).execute(job, &actor()).await;
        assert!(matches!(again, Err(UndoMoveError::AlreadyUndone)));
        assert_eq!(trusted(&f).await, ["shop.test"]);
    }

    #[tokio::test]
    async fn undo_works_with_no_mail_to_move_and_a_pattern_gone_or_configured_since() {
        let mut f = fixture();
        let asked = from(&f, "a", Location::Inbox, "news@shop.test").await;
        let (job, moved) = trust(&f, asked).await;
        assert_eq!(moved, (0, 0, 0));
        assert_eq!(undo(&f, job).await, (0, 0, 0));
        assert!(trusted(&f).await.is_empty());

        let (job, _) = trust(&f, asked).await;
        let remove = RemoveTrustedSender::new(f.deps.clone());
        remove.execute(&actor(), "shop.test").await.unwrap();
        assert_eq!(undo(&f, job).await, (0, 0, 0));

        let (job, _) = trust(&f, asked).await;
        f.deps.trusted_config = [pat("shop.test")].into();
        assert_eq!(undo(&f, job).await, (0, 0, 0));
    }

    #[tokio::test]
    async fn a_job_that_cannot_start_trusts_nobody_and_can_be_asked_again() {
        let f = fixture();
        let asked = junk(&f, "a").await;
        f.jobs.fail_next_create();
        let failed = TrustSender::new(f.deps.clone())
            .execute(asked, &actor())
            .await;
        assert!(matches!(failed, Err(TrustSenderError::Repository(_))));
        assert!(trusted(&f).await.is_empty());
        assert_eq!(place(&f, asked), Location::Junk);
        let (job, moved) = trust(&f, asked).await;
        assert_eq!(moved, (1, 0, 0));
        assert_eq!(undo(&f, job).await, (1, 0, 0));
        assert!(trusted(&f).await.is_empty());
    }

    #[tokio::test]
    async fn an_undo_that_cannot_stop_trusting_can_be_asked_again() {
        let mut f = fixture();
        let asked = junk(&f, "a").await;
        let (job, _) = trust(&f, asked).await;
        let real = f.deps.trusted_senders.clone();
        f.deps.trusted_senders = Arc::new(CannotRemove);
        let failed = UndoMove::new(f.deps.clone()).execute(job, &actor()).await;
        assert!(matches!(failed, Err(UndoMoveError::Repository(_))));
        f.deps.trusted_senders = real;
        assert_eq!(undo(&f, job).await, (1, 0, 0));
        assert!(trusted(&f).await.is_empty());
        assert_eq!(place(&f, asked), Location::Junk);
    }

    struct CannotRemove;

    #[async_trait::async_trait]
    impl TrustedSenderRepository for CannotRemove {
        async fn list(&self) -> Result<Vec<StoredPattern>, RepositoryError> {
            Ok(Vec::new())
        }

        async fn insert(
            &self,
            _: &TrustedPattern,
            _: DateTime<Utc>,
            _: &AuditEntry,
        ) -> Result<(), TrustedSenderWriteError> {
            Ok(())
        }

        async fn delete(&self, _: &str, _: &AuditEntry) -> Result<bool, RepositoryError> {
            Err(RepositoryError("invented".into()))
        }
    }

    /// Another device adds the pattern after this one read the list.
    struct AddedMeanwhile(Arc<dyn TrustedSenderRepository>);

    #[async_trait::async_trait]
    impl TrustedSenderRepository for AddedMeanwhile {
        async fn list(&self) -> Result<Vec<StoredPattern>, RepositoryError> {
            Ok(Vec::new())
        }

        async fn insert(
            &self,
            _: &TrustedPattern,
            _: DateTime<Utc>,
            _: &AuditEntry,
        ) -> Result<(), TrustedSenderWriteError> {
            Err(TrustedSenderWriteError::Exists)
        }

        async fn delete(&self, raw: &str, audit: &AuditEntry) -> Result<bool, RepositoryError> {
            self.0.delete(raw, audit).await
        }
    }

    #[tokio::test]
    async fn a_pattern_added_meanwhile_is_no_error_and_outlives_undo() {
        let mut f = fixture();
        let add = AddTrustedSender::new(f.deps.clone());
        add.execute(&actor(), "shop.test").await.unwrap();
        let real = f.deps.trusted_senders.clone();
        f.deps.trusted_senders = Arc::new(AddedMeanwhile(real.clone()));
        let asked = junk(&f, "a").await;
        let (job, moved) = trust(&f, asked).await;
        assert_eq!(moved, (1, 0, 0));
        assert_eq!(undo(&f, job).await, (1, 0, 0));
        f.deps.trusted_senders = real;
        assert_eq!(trusted(&f).await, ["shop.test"]);
    }

    #[tokio::test]
    async fn a_sender_trusted_before_stays_so_after_undo() {
        // Stored, its parent stored, configured.
        for (stored, configured) in [
            (Some("mail.shop.test"), None),
            (Some("shop.test"), None),
            (None, Some("shop.test")),
        ] {
            let mut f = fixture();
            if let Some(raw) = stored {
                let add = AddTrustedSender::new(f.deps.clone());
                add.execute(&actor(), raw).await.unwrap();
            }
            f.deps.trusted_config = configured.map(pat).into_iter().collect();
            let before = trusted(&f).await;
            let asked = from(&f, "a", Location::Junk, "x@mail.shop.test").await;
            assert!(preview(&f, asked).await.unwrap().trusted);
            let (job, moved) = trust(&f, asked).await;
            assert_eq!(moved, (1, 0, 0));
            assert_eq!(f.deps.moves.trusted_by(job).await.unwrap(), None);
            assert_eq!(undo(&f, job).await, (1, 0, 0));
            assert_eq!(trusted(&f).await, before);
        }
    }

    #[tokio::test]
    async fn one_trusted_address_does_not_stand_for_its_domain() {
        let f = fixture();
        let add = AddTrustedSender::new(f.deps.clone());
        add.execute(&actor(), "news@shop.test").await.unwrap();
        let asked = junk(&f, "a").await;
        assert!(!preview(&f, asked).await.unwrap().trusted);
        trust(&f, asked).await;
        assert_eq!(trusted(&f).await, ["news@shop.test", "shop.test"]);
    }

    #[tokio::test]
    async fn dry_run_does_not_hold_it_back() {
        let mut f = fixture();
        f.deps.default_mode = domain::Mode::DryRun;
        let asked = junk(&f, "a").await;
        assert_eq!(trust(&f, asked).await.1, (1, 0, 0));
        assert_eq!(place(&f, asked), Location::Inbox);
    }
}
