//! Finishing the actions a crash or a transient failure left `pending`.

use domain::{
    AccountId, ActionOrigin, ActionStatus, Actor, Location, ProviderMailId, Review, SystemTask,
};
use ports::{
    ActionResult, FetchedMail, MailProvider, MailProviderError, PendingMail, RecordError,
    RepositoryError,
};
use tracing::warn;

use crate::Deps;
use crate::mails::adopted;
use crate::mails::apply::{
    Subject, apply_action, ends_pass, is_at, location_entry, postpone, rescue, unless_muted,
};
use crate::settings::EffectiveMode;
use crate::sync::locate::locate_row;

/// How a resumed row ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resumed {
    /// Dry-run: nothing was sent to the mailbox.
    Simulated,
    Applied,
    /// Not done: the mail is gone, or the user changed it since.
    Failed,
    /// An error failed it for good.
    GaveUp,
    /// A write failed for now: the row stays `pending` for a later try.
    Postponed,
}

/// Why a row could not be resumed.
#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    /// The mail could not be read, or the mailbox asked to wait or for a
    /// reconnection ([`ends_pass`]): the row stays `pending`, unless this
    /// was its last try.
    #[error(transparent)]
    Provider(MailProviderError),
    #[error(transparent)]
    Storage(RepositoryError),
}

/// Applies the move a crash or a transient failure left `pending` for one
/// stored mail, unless the user changed the mail since. The mail is read
/// first, so a move already done is not done again. A mail the provider
/// gave a new id is found again by its message key. A failure worth
/// another try leaves the row `pending`, until the last one.
pub struct ResumePendingAction(Deps);

impl ResumePendingAction {
    pub fn new(deps: Deps) -> Self {
        ResumePendingAction(deps)
    }

    pub async fn execute(
        &self,
        provider: &dyn MailProvider,
        account: AccountId,
        row: PendingMail,
    ) -> Result<Resumed, ResumeError> {
        let deps = &self.0;
        let _held = deps.sync.mail(row.id).await;
        // The user may have moved the mail since the rows were read.
        let row = deps.mails.pending_mail(row.id).await;
        let Some(row) = row.map_err(ResumeError::Storage)? else {
            return Ok(Resumed::Failed);
        };
        let mode = EffectiveMode::new(deps.clone())
            .execute()
            .await
            .map_err(ResumeError::Storage)?;
        let applies = mode.applies(row.origin);
        let by_mute = row.origin == ActionOrigin::Mute;
        let decided = row.action.as_move();
        let target = decided.clone().map(|to| unless_muted(to, row.muted));
        // A try that failed may still have moved the mail.
        if !applies
            && row.attempts > 0
            && let Some(target) = &target
            && !is_at(&row.location, target)
            && let Some((provider_id, fetched)) = self.read_pending(provider, account, &row).await?
            && is_at(&fetched.meta.location, target)
        {
            let location = fetched.meta.location;
            let review = rescue(&row.location, target);
            let entry = self.moved_entry(&row, account, &location, review);
            let result = result_of(deps, ActionStatus::Applied, location, provider_id, review);
            self.record(&row, result, Some(entry)).await?;
            return Ok(Resumed::Applied);
        }
        if !applies {
            let result = result_of(
                deps,
                ActionStatus::Simulated,
                row.location.clone(),
                row.provider_id.clone(),
                None,
            );
            self.record(&row, result, None).await?;
            return Ok(Resumed::Simulated);
        }

        let Some((provider_id, fetched)) = self.read_pending(provider, account, &row).await? else {
            warn!(mail = %row.id, code = "pending_not_found", "pending mail not found");
            let result = result_of(
                deps,
                ActionStatus::Failed,
                row.location.clone(),
                row.provider_id.clone(),
                None,
            );
            self.record(&row, result, None).await?;
            return Ok(Resumed::Failed);
        };

        let current = fetched.meta.location;
        // Already out of the junk when a crash came after the move, or when
        // its failure was not one.
        let came_out = current == Location::Inbox
            && row.location == Location::Junk
            && decided == Some(domain::Move::Inbox);
        let locked = fetched.meta.locked || row.locked;
        // Muted since, it goes on to the archive, unless it is locked.
        let target = if came_out && locked { decided } else { target };
        let done = target.as_ref().is_some_and(|t| is_at(&current, t));
        let live = deps.tags.list().await.map_err(ResumeError::Storage)?;
        // Our own tag, or none the server knows: a live one is the user's.
        let relabelled = adopted(fetched.tag.as_deref(), &live)
            .is_some_and(|key| Some(&key) != row.category.as_ref());
        let tags = mode.applies(ActionOrigin::ClaudeDecision);
        let category = row.category.as_ref().filter(|_| !relabelled && tags);
        // What the user did since wins over Claude's earlier decision: the
        // mail stays, with its tag when that is still wanted.
        let blocked = if done {
            None
        } else if relabelled && !by_mute {
            Some("pending_relabelled")
        } else if category.is_none() && !by_mute {
            Some("pending_untagged")
        } else if target.is_none() {
            None
        } else if by_mute && !row.muted {
            Some("pending_unmuted")
        } else if locked {
            // Ours can be ahead of the mailbox's.
            Some("pending_locked")
        } else if current != row.location && !came_out {
            Some("pending_moved")
        } else {
            None
        };
        let planned_move = target.is_some();
        let planned = target.filter(|_| blocked.is_none() && !done);
        let subject = Subject {
            account,
            id: &provider_id,
            key: row.message_key.as_ref(),
            from: &current,
        };
        let mut applied = apply_action(deps, provider, subject, category, planned).await;
        if applied.status == ActionStatus::Pending
            && let Some(error) = &applied.error
        {
            if self.postpone(&row, error).await? {
                return if ends_pass(error) {
                    Err(ResumeError::Provider(error.clone()))
                } else {
                    Ok(Resumed::Postponed)
                };
            }
            applied.status = ActionStatus::Failed;
        }
        if let Some(code) = blocked
            && applied.status == ActionStatus::Applied
        {
            warn!(mail = %row.id, code, "pending action not applied");
            applied.status = ActionStatus::Failed;
        }
        // The crash came after a rescue out of the junk folder: the move
        // is done, its review is still owed.
        if came_out && applied.status == ActionStatus::Applied {
            applied.review = Some(Review::Rescued);
        }

        let moved = planned_move && applied.status == ActionStatus::Applied;
        let entry = (moved && applied.location != row.location)
            .then(|| self.moved_entry(&row, account, &applied.location, applied.review));
        let status = applied.status;
        // A place the user chose is left to reconciliation, which audits
        // it as theirs.
        let location = if entry.is_some() {
            applied.location
        } else {
            row.location.clone()
        };
        let result = result_of(deps, status, location, applied.provider_id, applied.review);
        self.record(&row, result, entry).await?;
        // The last try, and the service asked to wait.
        if let Some(error) = applied.error
            && ends_pass(&error)
        {
            return Err(ResumeError::Provider(error));
        }
        Ok(match status {
            ActionStatus::Applied => Resumed::Applied,
            _ if blocked.is_some() => Resumed::Failed,
            _ => Resumed::GaveUp,
        })
    }

    /// [`fetch_pending`](Self::fetch_pending), an error of which counts as
    /// a failed try: a mail that cannot be read must not stay `pending`
    /// forever.
    async fn read_pending(
        &self,
        provider: &dyn MailProvider,
        account: AccountId,
        row: &PendingMail,
    ) -> Result<Option<(ProviderMailId, FetchedMail)>, ResumeError> {
        let result = self.fetch_pending(provider, account, row).await;
        if let Err(ResumeError::Provider(error)) = &result
            && !self.postpone(row, error).await?
        {
            let failed = result_of(
                &self.0,
                ActionStatus::Failed,
                row.location.clone(),
                row.provider_id.clone(),
                None,
            );
            self.record(row, failed, None).await?;
        }
        result
    }

    async fn postpone(
        &self,
        row: &PendingMail,
        error: &MailProviderError,
    ) -> Result<bool, ResumeError> {
        postpone(&self.0, row.id, row.attempts, error)
            .await
            .map_err(ResumeError::Storage)
    }

    /// The entry of the row's move to `location`, by who asked for it.
    fn moved_entry(
        &self,
        row: &PendingMail,
        account: AccountId,
        location: &Location,
        review: Option<Review>,
    ) -> domain::AuditEntry {
        let actor = match row.origin {
            ActionOrigin::Mute => Actor::system(SystemTask::Mute),
            _ => Actor::claude(&self.0.classifier_identity, row.model.as_deref()),
        };
        location_entry(
            self.0.clock.now(),
            &actor,
            row.id,
            account,
            &row.subject,
            &row.location,
            location,
            review,
        )
    }

    /// The pending row's mail and the id the mailbox has it under now,
    /// `None` when the mailbox no longer has it.
    async fn fetch_pending(
        &self,
        provider: &dyn MailProvider,
        account: AccountId,
        row: &PendingMail,
    ) -> Result<Option<(ProviderMailId, FetchedMail)>, ResumeError> {
        match provider.fetch(&row.provider_id).await {
            Ok(fetched) => return Ok(Some((row.provider_id.clone(), fetched))),
            Err(MailProviderError::NotFound) => {}
            Err(error) => return Err(ResumeError::Provider(error)),
        }
        let Some(key) = row.message_key.as_ref() else {
            return Ok(None);
        };
        let located = locate_row(&self.0, account, provider, &row.provider_id, Some(key))
            .await
            .map_err(ResumeError::Storage)?;
        let id = match located {
            Ok(located) => located.id,
            Err(MailProviderError::NotFound) => return Ok(None),
            Err(error) => return Err(ResumeError::Provider(error)),
        };
        match provider.fetch(&id).await {
            Ok(fetched) => Ok(Some((id, fetched))),
            Err(MailProviderError::NotFound) => Ok(None),
            Err(error) => Err(ResumeError::Provider(error)),
        }
    }

    async fn record(
        &self,
        row: &PendingMail,
        result: ActionResult,
        entry: Option<domain::AuditEntry>,
    ) -> Result<(), ResumeError> {
        match self.0.mails.record_action(row.id, result, entry).await {
            Ok(()) => Ok(()),
            Err(RecordError::NotFound) => {
                warn!(mail = %row.id, "mail gone before its action was recorded");
                Ok(())
            }
            Err(RecordError::Repository(error)) => Err(ResumeError::Storage(error)),
        }
    }
}

fn result_of(
    deps: &Deps,
    status: ActionStatus,
    location: Location,
    provider_id: ProviderMailId,
    review: Option<Review>,
) -> ActionResult {
    ActionResult {
        status,
        location,
        provider_id,
        review,
        at: deps.clock.now(),
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use chrono::{DateTime, TimeDelta, TimeZone, Utc};
    use domain::{AiOutcome, MessageKey, PlannedAction};
    use domain::{
        AuditAction, Budget, EmailAddress, MailId, Mode, SpamConfidence, SpamPolicy, TagKey,
    };
    use ports::{MailRepository, NewMail};

    use super::*;
    use crate::MailFailures;
    use crate::testing::{
        FakeMailProvider, FakeSleeper, FixedClock, InMemoryAccounts, InMemoryAudit,
        InMemoryClassifierSpend, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders,
        InMemoryMails, InMemorySettings, InMemoryTags, InMemoryTrustedSenders, RecordingBus,
        ScriptedClassifier, SeqSecrets, SleepMode,
    };

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
    }

    fn pid(raw: &str) -> ProviderMailId {
        ProviderMailId::new(raw).unwrap()
    }

    fn unavailable() -> MailProviderError {
        MailProviderError::Unavailable {
            detail: "down".to_owned(),
            retry_at: None,
        }
    }

    fn reconnect() -> MailProviderError {
        MailProviderError::Reconnect {
            detail: "token_expired".to_owned(),
            refused: None,
        }
    }

    struct Fixture {
        provider: Arc<FakeMailProvider>,
        mails: Arc<InMemoryMails>,
        settings: Arc<InMemorySettings>,
        deps: Deps,
    }

    fn fixture(location: Location) -> Fixture {
        let provider = FakeMailProvider::new();
        provider.insert(FetchedMail {
            meta: domain::MailMeta {
                account: AccountId::new(1),
                provider_id: pid("m1"),
                thread: None,
                received_at: t0(),
                sender: Some(EmailAddress::parse("news@example.test").unwrap()),
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: None,
            has_unsubscribe: false,
        });
        let classifier = Arc::new(ScriptedClassifier::new());
        let mails = InMemoryMails::new();
        let clock = Arc::new(FixedClock::new(t0()));
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let gate = Arc::new(crate::ClassifierGate::new(
            classifier,
            clock.clone(),
            spend.clone(),
            Arc::new(RecordingBus::new()),
            Budget::Unlimited,
        ));
        let settings = Arc::new(InMemorySettings::new());
        let archive: BTreeSet<TagKey> = BTreeSet::new();
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock,
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: Arc::new(RecordingBus::new()),
            settings: settings.clone(),
            tags: Arc::new(InMemoryTags::with_defaults()),
            archive_tags: archive.clone(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: gate,
            classifier_spend: spend,
            mail: crate::mail::MailConnectors::default(),
            accounts: InMemoryAccounts::new(),
            pending: Arc::new(crate::PendingAuthorizations::new()),
            sleeper: FakeSleeper::new(SleepMode::Never),
            mails: mails.clone(),
            moves: mails.clone(),
            corrections: mails.clone(),
            mail_queries: crate::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(crate::testing::PlainSanitizer),
            remote_images: crate::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: Mode::Active,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: SpamPolicy {
                threshold: SpamConfidence::new(90).unwrap(),
                archive,
                protect_known_senders: true,
            },
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: Arc::new(MailFailures::new()),
            sync_state: crate::testing::InMemorySyncState::new(),
            resync: crate::testing::InMemoryResync::new(),
            sync_policy: crate::testing::sync_policy(),
            sync: Default::default(),
            waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            resync_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            history_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
        };
        Fixture {
            provider,
            mails,
            settings,
            deps,
        }
    }

    impl Fixture {
        fn pending(&self, stored: Location, action: PlannedAction) -> PendingMail {
            let row = PendingMail {
                id: MailId::new(7),
                provider_id: pid("m1"),
                message_key: None,
                location: stored,
                category: Some(TagKey::from_stored("work").unwrap()),
                action,
                subject: "Invented subject".to_owned(),
                model: Some("served-model".to_owned()),
                attempts: 0,
                locked: false,
                origin: domain::ActionOrigin::ClaudeDecision,
                muted: false,
            };
            self.mails.set_pending(row.clone());
            row
        }

        async fn resume(&self, row: PendingMail) -> Result<Resumed, ResumeError> {
            // Read again by the use case.
            self.mails.set_pending(row.clone());
            ResumePendingAction::new(self.deps.clone())
                .execute(self.provider.as_ref(), AccountId::new(1), row)
                .await
        }
    }

    fn key() -> MessageKey {
        MessageKey::new("<k1@example.test>").unwrap()
    }

    /// A pending archive of `m1` with a key, whose mail the box now has
    /// as `m2` at `location`.
    fn changed_id(location: Location) -> (Fixture, PendingMail) {
        let f = fixture(location);
        let mut mail = f.provider.mail("m1").unwrap();
        mail.message_key = Some(key());
        f.provider.remove_from_box("m1");
        f.provider.insert(mail);
        f.provider.change_id("m1", "m2");
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.message_key = Some(key());
        (f, row)
    }

    fn recorded(f: &Fixture) -> ActionResult {
        f.mails.recorded().pop().expect("a result was recorded").1
    }

    #[tokio::test]
    async fn dry_run_records_simulated_without_provider_call() {
        let f = fixture(Location::Inbox);
        f.settings.store_mode(Mode::DryRun);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Simulated);
        assert!(f.provider.calls().is_empty());
        let result = recorded(&f);
        assert_eq!(result.status, ActionStatus::Simulated);
        assert_eq!(result.location, Location::Inbox);
        assert_eq!(result.provider_id, pid("m1"));
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn a_rescue_goes_to_the_archive_once_the_conversation_is_muted() {
        let f = fixture(Location::Junk);
        let mut row = f.pending(Location::Junk, PlannedAction::Inbox);
        row.muted = true;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(
            f.provider.calls().last().unwrap(),
            "move_to m1 Junk Archive"
        );
        let result = recorded(&f);
        assert_eq!(result.location, Location::Archive);
        assert_eq!(result.review, Some(Review::Rescued));
    }

    /// A mail Claude read while its conversation was muted.
    #[tokio::test]
    async fn the_tag_of_a_muted_mail_is_written_unless_dry_run() {
        for (mode, tagged) in [(Mode::Active, true), (Mode::DryRun, false)] {
            let f = fixture(Location::Inbox);
            f.settings.store_mode(mode);
            let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
            (row.origin, row.muted) = (ActionOrigin::Mute, true);
            assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
            let calls = f.provider.calls();
            assert_eq!(calls.iter().any(|c| c.starts_with("set_tag")), tagged);
            assert_eq!(calls.last().unwrap(), "move_to m1 Inbox Archive");
        }
    }

    #[tokio::test]
    async fn a_muted_mail_the_user_tagged_is_archived_with_that_tag() {
        let f = fixture(Location::Inbox);
        let personal = TagKey::from_stored("personal").unwrap();
        f.provider
            .set_tag(&pid("m1"), Some(&personal))
            .await
            .unwrap();
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        (row.origin, row.muted) = (ActionOrigin::Mute, true);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(f.provider.tags("m1"), ["personal"]);
        assert_eq!(
            f.provider.calls().last().unwrap(),
            "move_to m1 Inbox Archive"
        );
    }

    #[tokio::test]
    async fn active_tags_and_moves_and_records_moved() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"work\")".to_owned(),
                "move_to m1 Inbox Archive".to_owned(),
            ]
        );
        let result = recorded(&f);
        assert_eq!(result.status, ActionStatus::Applied);
        assert_eq!(result.location, Location::Archive);
        let (_, entry) = f.mails.recorded_entries().pop().unwrap();
        let entry = entry.expect("an entry");
        assert_eq!(entry.action, AuditAction::Moved);
        assert_eq!(entry.resource_id.as_deref(), Some("7"));
        assert_eq!(entry.actor.kind, domain::ActorKind::Claude);
    }

    #[tokio::test]
    async fn crash_after_the_move_tags_only_and_records_the_move() {
        let f = fixture(Location::Archive);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"work\")".to_owned()
            ]
        );
        let result = recorded(&f);
        assert_eq!(result.status, ActionStatus::Applied);
        assert_eq!(result.location, Location::Archive);
        // The crash came after the move: the location did change from the
        // stored one, so the entry is still owed.
        let entry = f.mails.recorded_entries().pop().unwrap().1;
        assert_eq!(entry.expect("entry").action, AuditAction::Moved);
    }

    #[tokio::test]
    async fn already_at_target_tags_only_applied_no_entry() {
        let f = fixture(Location::Archive);
        let row = f.pending(Location::Archive, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"work\")".to_owned()
            ]
        );
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn no_planned_move_tags_only_without_entry() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::None);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"work\")".to_owned()
            ]
        );
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn junk_to_inbox_is_rescued_with_review() {
        let f = fixture(Location::Junk);
        let row = f.pending(Location::Junk, PlannedAction::Inbox);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        let result = recorded(&f);
        assert_eq!(result.location, Location::Inbox);
        assert_eq!(result.review, Some(Review::Rescued));
        let entry = f.mails.recorded_entries().pop().unwrap().1.unwrap();
        assert_eq!(entry.action, AuditAction::Rescued);
    }

    #[tokio::test]
    async fn crash_after_the_rescue_records_rescued() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Junk, PlannedAction::Inbox);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("move_to")));
        let result = recorded(&f);
        assert_eq!(result.location, Location::Inbox);
        assert_eq!(result.review, Some(Review::Rescued));
        let entry = f.mails.recorded_entries().pop().unwrap().1.unwrap();
        assert_eq!(entry.action, AuditAction::Rescued);
    }

    /// The rescue was done but not recorded, and the user muted since: the
    /// mute could not find the mail in the inbox.
    #[tokio::test]
    async fn a_rescue_not_recorded_goes_on_to_the_archive_when_muted_since() {
        for (locked, place) in [(false, Location::Archive), (true, Location::Inbox)] {
            let f = fixture(Location::Inbox);
            let mut row = f.pending(Location::Junk, PlannedAction::Inbox);
            (row.muted, row.locked) = (true, locked);
            assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
            let moves = f.provider.calls();
            let moves: Vec<_> = moves.iter().filter(|c| c.starts_with("move_to")).collect();
            assert_eq!(moves.is_empty(), locked);
            assert_eq!(f.provider.mail("m1").unwrap().meta.location, place);
            let result = recorded(&f);
            assert_eq!(result.location, place);
            assert_eq!(result.review, Some(Review::Rescued));
            let entry = f.mails.recorded_entries().pop().unwrap().1.unwrap();
            assert_eq!(entry.action, AuditAction::Rescued);
        }
    }

    #[tokio::test]
    async fn locked_since_tags_without_move_failed() {
        let f = fixture(Location::Inbox);
        f.provider.set_locked(&pid("m1"), true).await.unwrap();
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        let calls = f.provider.calls();
        assert_eq!(calls[1..], ["fetch m1", "set_tag m1 Some(\"work\")"]);
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn a_lock_the_mailbox_does_not_hold_yet_stops_the_move_too() {
        let f = fixture(Location::Inbox);
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.locked = true;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        let calls = f.provider.calls();
        assert_eq!(calls, ["fetch m1", "set_tag m1 Some(\"work\")"]);
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn moved_by_user_since_is_failed_without_move() {
        let f = fixture(Location::Trash);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("move_to")));
        let result = recorded(&f);
        assert_eq!(result.status, ActionStatus::Failed);
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn not_found_is_failed() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.provider.fail_next(MailProviderError::NotFound);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        let result = recorded(&f);
        assert_eq!(result.status, ActionStatus::Failed);
        assert_eq!(result.location, Location::Inbox);
    }

    #[tokio::test]
    async fn a_pending_mail_under_a_new_id_is_resumed() {
        let (f, row) = changed_id(Location::Inbox);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "locate m1".to_owned(),
                "fetch m2".to_owned(),
                "set_tag m2 Some(\"work\")".to_owned(),
                "move_to m2 Inbox Archive".to_owned(),
            ]
        );
        let result = recorded(&f);
        assert_eq!(result.provider_id, pid("m2"));
        assert_eq!(result.location, Location::Archive);
    }

    #[tokio::test]
    async fn a_pending_mail_already_moved_under_a_new_id_is_applied() {
        let (f, row) = changed_id(Location::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("move_to")));
        let result = recorded(&f);
        assert_eq!(result.provider_id, pid("m2"));
        assert_eq!(result.location, Location::Archive);
    }

    #[tokio::test]
    async fn a_pending_mail_without_a_key_still_fails() {
        let (f, mut row) = changed_id(Location::Inbox);
        row.message_key = None;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        assert_eq!(recorded(&f).provider_id, pid("m1"));
    }

    #[tokio::test]
    async fn a_pending_mail_the_box_no_longer_has_fails() {
        let (f, row) = changed_id(Location::Inbox);
        f.provider.remove_from_box("m2");
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert_eq!(
            f.provider.calls(),
            vec!["fetch m1".to_owned(), "locate m1".to_owned()]
        );
        assert_eq!(recorded(&f).provider_id, pid("m1"));
    }

    #[tokio::test]
    async fn a_pending_mail_gone_after_it_was_located_fails() {
        let (f, row) = changed_id(Location::Inbox);
        f.provider.fail_on("fetch m2", MailProviderError::NotFound);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert_eq!(recorded(&f).provider_id, pid("m1"));
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
    }

    #[tokio::test]
    async fn a_pending_mail_never_takes_another_rows_id() {
        let (f, row) = changed_id(Location::Inbox);
        let mail = f.provider.mail("m2").unwrap();
        f.mails
            .insert(
                NewMail {
                    meta: mail.meta,
                    message_key: mail.message_key,
                    body: mail.body,
                    source: Location::Inbox,
                    category: None,
                    classification: None,
                    classified_at: None,
                    usage: None,
                    ai_outcome: AiOutcome::NotAsked,
                    ai_tried_at: None,
                    action: None,
                    action_status: None,
                    action_origin: domain::ActionOrigin::ClaudeDecision,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert!(f.provider.calls().iter().all(|c| !c.ends_with("m2")));
        assert_eq!(recorded(&f).provider_id, pid("m1"));
    }

    #[tokio::test]
    async fn a_pending_mail_the_known_check_cannot_read_stays_pending() {
        let (f, row) = changed_id(Location::Inbox);
        let mails = f.mails.clone();
        // The next repository call after the lookup is `known`.
        f.provider.on_fetch("m1", move || {
            mails.fail_next(RepositoryError("disk full".into()))
        });
        assert!(matches!(f.resume(row).await, Err(ResumeError::Storage(_))));
        assert!(f.mails.recorded().is_empty());
    }

    #[tokio::test]
    async fn a_pending_locate_outage_keeps_the_row_pending() {
        // At the lookup itself, then at the fetch that follows it.
        for call in ["locate", "fetch m2"] {
            let (f, row) = changed_id(Location::Inbox);
            f.provider.fail_on(call, unavailable());
            match f.resume(row).await {
                Err(ResumeError::Provider(got)) => assert_eq!(got, unavailable()),
                other => panic!("unexpected {other:?}"),
            }
            assert!(f.mails.recorded().is_empty());
            assert_eq!(
                f.mails.deferred(MailId::new(7)),
                Some((1, t0() + TimeDelta::minutes(5)))
            );
        }
    }

    #[tokio::test]
    async fn reconnect_and_unavailable_leave_it_pending() {
        for error in [reconnect(), unavailable()] {
            let f = fixture(Location::Inbox);
            let row = f.pending(Location::Inbox, PlannedAction::Archive);
            f.provider.fail_next(error.clone());
            match f.resume(row).await {
                Err(ResumeError::Provider(got)) => assert_eq!(got, error),
                other => panic!("unexpected {other:?}"),
            }
            assert!(f.mails.recorded().is_empty());
            assert!(f.mails.audit().is_empty());
            // Only a reconnection spends no try.
            let counted = (error == unavailable()).then(|| (1, t0() + TimeDelta::minutes(5)));
            assert_eq!(f.mails.deferred(MailId::new(7)), counted);
        }
    }

    #[tokio::test]
    async fn set_tag_failure_is_postponed_without_move() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.provider.fail_on("set_tag", unavailable());
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Postponed);
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("move_to")));
        assert!(f.mails.recorded().is_empty());
    }

    #[tokio::test]
    async fn a_move_refused_for_good_is_failed_without_entry() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.provider.fail_on(
            "move_to",
            MailProviderError::Rejected {
                detail: "invalid".to_owned(),
            },
        );
        assert_eq!(f.resume(row).await.unwrap(), Resumed::GaveUp);
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn the_last_failure_gives_the_action_up() {
        // The write, then the read before it.
        for call in ["move_to", "fetch"] {
            let f = fixture(Location::Inbox);
            let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
            row.attempts = 5;
            f.provider.fail_on(call, unavailable());
            let resumed = f.resume(row).await;
            if call == "fetch" {
                assert!(matches!(resumed, Err(ResumeError::Provider(_))));
            } else {
                assert_eq!(resumed.unwrap(), Resumed::GaveUp);
            }
            let result = recorded(&f);
            assert_eq!(result.status, ActionStatus::Failed);
            assert_eq!(result.location, Location::Inbox);
            assert!(f.mails.audit().is_empty());
            assert_eq!(f.mails.deferred(MailId::new(7)), None);
        }
    }

    #[tokio::test]
    async fn a_mail_that_cannot_be_read_spends_its_tries() {
        let f = fixture(Location::Inbox);
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.attempts = 1;
        let error = MailProviderError::Failed {
            detail: "unreadable".to_owned(),
        };
        f.provider.fail_on("fetch", error);
        assert!(matches!(
            f.resume(row).await,
            Err(ResumeError::Provider(MailProviderError::Failed { .. }))
        ));
        assert_eq!(
            f.mails.deferred(MailId::new(7)),
            Some((2, t0() + TimeDelta::minutes(30)))
        );
    }

    #[tokio::test]
    async fn a_write_told_to_wait_reports_it() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        let wait = MailProviderError::Unavailable {
            detail: "throttled".to_owned(),
            retry_at: Some(t0() + TimeDelta::hours(1)),
        };
        f.provider.fail_on("move_to", wait.clone());
        match f.resume(row).await {
            Err(ResumeError::Provider(got)) => assert_eq!(got, wait),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            f.mails.deferred(MailId::new(7)),
            Some((1, t0() + TimeDelta::hours(1)))
        );
    }

    #[tokio::test]
    async fn a_reconnect_at_the_write_reports_it_and_spends_no_try() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.provider.fail_on("move_to", reconnect());
        match f.resume(row).await {
            Err(ResumeError::Provider(got)) => assert_eq!(got, reconnect()),
            other => panic!("unexpected {other:?}"),
        }
        assert!(f.mails.recorded().is_empty());
        assert_eq!(f.mails.deferred(MailId::new(7)), None);
    }

    fn throttled() -> MailProviderError {
        MailProviderError::Unavailable {
            detail: "throttled".to_owned(),
            retry_at: Some(t0() + TimeDelta::hours(1)),
        }
    }

    #[tokio::test]
    async fn a_last_try_told_to_wait_is_recorded_and_reported() {
        let f = fixture(Location::Inbox);
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.attempts = 5;
        f.provider.fail_on("move_to", throttled());
        match f.resume(row).await {
            Err(ResumeError::Provider(got)) => assert_eq!(got, throttled()),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
    }

    #[tokio::test]
    async fn a_lookup_told_to_wait_or_to_reconnect_is_heard() {
        // The move says nothing of when to come back; the lookup does.
        for (error, deferred) in [
            (throttled(), Some((1, t0() + TimeDelta::hours(1)))),
            (reconnect(), None),
        ] {
            let f = fixture(Location::Inbox);
            let row = f.pending(Location::Inbox, PlannedAction::Archive);
            f.provider.fail_on("move_to", unavailable());
            f.provider.fail_on("locate", error.clone());
            match f.resume(row).await {
                Err(ResumeError::Provider(got)) => assert_eq!(got, error),
                other => panic!("unexpected {other:?}"),
            }
            assert!(f.mails.recorded().is_empty());
            assert_eq!(f.mails.deferred(MailId::new(7)), deferred);
        }
    }

    #[tokio::test]
    async fn a_lost_answer_under_a_new_id_is_applied() {
        let (f, row) = changed_id(Location::Inbox);
        f.provider.lose_move_answer_and_id(unavailable(), "m3");
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        let result = recorded(&f);
        assert_eq!(result.provider_id, pid("m3"));
        assert_eq!(result.location, Location::Archive);
        let entry = f.mails.recorded_entries().pop().unwrap().1.unwrap();
        assert_eq!(entry.action, AuditAction::Moved);
    }

    #[tokio::test]
    async fn a_mail_gone_before_its_deferral_is_postponed_quietly() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.mails.vanish_on_record();
        f.provider.fail_on("move_to", unavailable());
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Postponed);
        assert!(f.mails.recorded().is_empty());
    }

    #[tokio::test]
    async fn a_mail_whose_tag_was_deleted_is_left_alone() {
        let f = fixture(Location::Inbox);
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.category = None;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
    }

    #[tokio::test]
    async fn a_move_done_before_its_tag_was_deleted_is_applied() {
        let f = fixture(Location::Archive);
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.category = None;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_some());
    }

    #[tokio::test]
    async fn a_mail_the_user_relabelled_keeps_its_label_and_place() {
        let f = fixture(Location::Inbox);
        let personal = TagKey::from_stored("personal").unwrap();
        f.provider
            .set_tag(&pid("m1"), Some(&personal))
            .await
            .unwrap();
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert_eq!(f.provider.tags("m1"), ["personal"]);
        assert_eq!(f.provider.calls().last().unwrap(), "fetch m1");
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
    }

    #[tokio::test]
    async fn the_label_of_a_deleted_tag_does_not_stop_the_action() {
        let f = fixture(Location::Inbox);
        let dead = TagKey::from_stored("retired").unwrap();
        f.provider.set_tag(&pid("m1"), Some(&dead)).await.unwrap();
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(f.provider.tags("m1"), ["work"]);
    }

    #[tokio::test]
    async fn a_move_done_then_locked_is_applied_and_audited() {
        let f = fixture(Location::Inbox);
        f.provider.set_locked(&pid("m1"), true).await.unwrap();
        let row = f.pending(Location::Junk, PlannedAction::Inbox);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(recorded(&f).review, Some(Review::Rescued));
        let entry = f.mails.recorded_entries().pop().unwrap().1.unwrap();
        assert_eq!(entry.action, AuditAction::Rescued);
    }

    #[tokio::test]
    async fn a_users_move_is_not_claudes_when_only_a_tag_was_owed() {
        let f = fixture(Location::Archive);
        let row = f.pending(Location::Inbox, PlannedAction::None);
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(f.provider.tags("m1"), ["work"]);
        // The stored place stays: reconciliation audits the user's move.
        assert_eq!(recorded(&f).location, Location::Inbox);
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn dry_run_after_a_failed_try_counts_a_read_that_fails() {
        let f = fixture(Location::Inbox);
        f.settings.store_mode(Mode::DryRun);
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.attempts = 1;
        f.provider.fail_on("fetch", unavailable());
        assert!(matches!(f.resume(row).await, Err(ResumeError::Provider(_))));
        assert!(f.mails.recorded().is_empty());
        assert_eq!(
            f.mails.deferred(MailId::new(7)),
            Some((2, t0() + TimeDelta::minutes(30)))
        );
    }

    #[tokio::test]
    async fn dry_run_reads_nothing_for_a_mail_stored_at_its_target() {
        let f = fixture(Location::Archive);
        f.settings.store_mode(Mode::DryRun);
        let mut row = f.pending(Location::Archive, PlannedAction::Archive);
        row.attempts = 1;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Simulated);
        assert!(f.provider.calls().is_empty());
    }

    #[tokio::test]
    async fn dry_run_after_a_lost_answer_keeps_the_new_id() {
        let (f, mut row) = changed_id(Location::Archive);
        f.settings.store_mode(Mode::DryRun);
        row.attempts = 1;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(recorded(&f).provider_id, pid("m2"));
    }

    #[tokio::test]
    async fn dry_run_after_a_lost_answer_records_the_move() {
        let f = fixture(Location::Archive);
        f.settings.store_mode(Mode::DryRun);
        let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
        row.attempts = 1;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        // Read only: nothing is written in dry-run.
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        assert_eq!(recorded(&f).location, Location::Archive);
        let entry = f.mails.recorded_entries().pop().unwrap().1.unwrap();
        assert_eq!(entry.action, AuditAction::Moved);
    }

    #[tokio::test]
    async fn dry_run_after_a_lost_rescue_records_rescued() {
        let f = fixture(Location::Inbox);
        f.settings.store_mode(Mode::DryRun);
        let mut row = f.pending(Location::Junk, PlannedAction::Inbox);
        row.attempts = 1;
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
        assert_eq!(recorded(&f).review, Some(Review::Rescued));
        let entry = f.mails.recorded_entries().pop().unwrap().1.unwrap();
        assert_eq!(entry.action, AuditAction::Rescued);
    }

    #[tokio::test]
    async fn dry_run_after_a_failed_move_is_simulated() {
        // Still in place, then moved elsewhere by the user.
        for location in [Location::Inbox, Location::Trash] {
            let f = fixture(location);
            f.settings.store_mode(Mode::DryRun);
            let mut row = f.pending(Location::Inbox, PlannedAction::Archive);
            row.attempts = 1;
            assert_eq!(f.resume(row).await.unwrap(), Resumed::Simulated);
            assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
            let result = recorded(&f);
            assert_eq!(result.status, ActionStatus::Simulated);
            assert_eq!(result.location, Location::Inbox);
            assert!(f.mails.audit().is_empty());
        }
    }

    #[tokio::test]
    async fn an_unavailable_move_is_postponed_without_entry() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.provider.fail_on("move_to", unavailable());
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Postponed);
        assert!(f.mails.recorded().is_empty());
        assert!(f.mails.audit().is_empty());
        assert_eq!(
            f.mails.deferred(MailId::new(7)),
            Some((1, t0() + TimeDelta::minutes(5)))
        );
    }

    #[tokio::test]
    async fn mail_gone_before_recording_is_failed_quietly() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.mails.vanish_on_record();
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
    }

    #[tokio::test]
    async fn a_mail_the_user_moved_since_the_rows_were_read_is_left_to_them() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.mails.set_pending(PendingMail {
            action: PlannedAction::None,
            ..row.clone()
        });
        let resume = ResumePendingAction::new(f.deps.clone());
        let resumed = resume.execute(f.provider.as_ref(), AccountId::new(1), row.clone());
        assert_eq!(resumed.await.unwrap(), Resumed::Applied);
        // Its tag is still written.
        assert_eq!(
            f.provider.calls(),
            ["fetch m1", "set_tag m1 Some(\"work\")"]
        );
        // Not pending any more: nothing at all.
        let resumed = resume.execute(f.provider.as_ref(), AccountId::new(1), row);
        assert_eq!(resumed.await.unwrap(), Resumed::Failed);
        assert_eq!(f.provider.calls().len(), 2);
    }

    #[tokio::test]
    async fn waits_for_the_user_to_be_done_with_the_mail() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        let held = f.deps.sync.mail(row.id).await;
        let mut resume = Box::pin(f.resume(row));
        assert!((&mut resume).now_or_never().is_none());
        assert!(f.provider.calls().is_empty());
        drop(held);
        assert_eq!(resume.await.unwrap(), Resumed::Applied);
    }
}
