//! Finishing the actions a crash left `pending`.

use domain::{AccountId, ActionOrigin, ActionStatus, Actor, Location, Move};
use ports::{
    ActionResult, MailProvider, MailProviderError, PendingMail, RecordError, RepositoryError,
};
use tracing::warn;

use crate::Deps;
use crate::mails::apply::{apply_action, location_entry};
use crate::settings::EffectiveMode;

/// How a resumed row ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resumed {
    /// Dry-run: nothing was sent to the mailbox.
    Simulated,
    Applied,
    Failed,
}

/// Why a row could not be resumed.
#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    /// The mail could not be read (`Reconnect`, `Unavailable`): the row
    /// stays `pending`.
    #[error(transparent)]
    Provider(MailProviderError),
    #[error(transparent)]
    Storage(RepositoryError),
}

/// Applies the move a crash left `pending` for one stored mail, unless
/// the user changed the mail since.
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
        let mode = EffectiveMode::new(deps.clone())
            .execute()
            .await
            .map_err(ResumeError::Storage)?;
        if !mode.applies(ActionOrigin::ClaudeDecision) {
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

        let fetched = match provider.fetch(&row.provider_id).await {
            Ok(fetched) => fetched,
            Err(MailProviderError::NotFound) => {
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
            }
            Err(error) => return Err(ResumeError::Provider(error)),
        };

        let current = fetched.meta.location;
        let target = row.action.as_move();
        // The user's lock, or a move made in the webmail since, wins over
        // Claude's earlier decision: the tag is written, the mail stays.
        let blocked = if fetched.meta.locked {
            Some("pending_locked")
        } else if current != row.location && target.as_ref().is_some_and(|t| !is_at(&current, t)) {
            Some("pending_moved")
        } else {
            None
        };
        // Junk to inbox, already done when a crash came after the move.
        let rescued_before = row.location == Location::Junk
            && current == Location::Inbox
            && target == Some(Move::Inbox);
        let planned = if blocked.is_some() || target.as_ref().is_some_and(|t| is_at(&current, t)) {
            None
        } else {
            target
        };
        let mut applied =
            apply_action(provider, &row.provider_id, &current, &row.category, planned).await;
        if let Some(code) = blocked
            && applied.status == ActionStatus::Applied
        {
            warn!(mail = %row.id, code, "pending action not applied");
            applied.status = ActionStatus::Failed;
        }
        // The crash came after a rescue out of the junk folder: the move
        // is done, its review is still owed.
        if rescued_before && applied.status == ActionStatus::Applied {
            applied.review = Some(domain::Review::Rescued);
        }

        let entry = (applied.status == ActionStatus::Applied && applied.location != row.location)
            .then(|| {
                location_entry(
                    deps.clock.now(),
                    &Actor::claude(&deps.classifier_identity, row.model.as_deref()),
                    row.id,
                    account,
                    &row.subject,
                    &row.location,
                    &applied.location,
                    applied.review,
                )
            });
        let status = applied.status;
        let result = result_of(
            deps,
            status,
            applied.location,
            applied.provider_id,
            applied.review,
        );
        self.record(&row, result, entry).await?;
        Ok(match status {
            ActionStatus::Applied => Resumed::Applied,
            _ => Resumed::Failed,
        })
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
    provider_id: domain::ProviderMailId,
    review: Option<domain::Review>,
) -> ActionResult {
    ActionResult {
        status,
        location,
        provider_id,
        review,
        at: deps.clock.now(),
    }
}

/// Whether the mail already sits where the move would put it.
fn is_at(current: &Location, target: &Move) -> bool {
    match (current, target) {
        (Location::Inbox, Move::Inbox)
        | (Location::Archive, Move::Archive)
        | (Location::Junk, Move::Junk)
        | (Location::Trash, Move::Trash) => true,
        (Location::Folder(at), Move::Folder(to)) => at == to,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use chrono::{DateTime, TimeZone, Utc};
    use domain::PlannedAction;
    use domain::{
        AuditAction, Budget, EmailAddress, MailId, Mode, ProviderMailId, Review, SpamConfidence,
        SpamPolicy, TagKey,
    };
    use ports::FetchedMail;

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
            default_mode: Mode::Active,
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
                location: stored,
                category: TagKey::from_stored("work").unwrap(),
                action,
                subject: "Invented subject".to_owned(),
                model: Some("served-model".to_owned()),
            };
            self.mails.set_pending(row.clone());
            row
        }

        async fn resume(&self, row: PendingMail) -> Result<Resumed, ResumeError> {
            ResumePendingAction::new(self.deps.clone())
                .execute(self.provider.as_ref(), AccountId::new(1), row)
                .await
        }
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
        }
    }

    #[tokio::test]
    async fn set_tag_failure_is_failed_without_move() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.provider.fail_on("set_tag", unavailable());
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("move_to")));
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn move_failure_is_failed_without_entry() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.provider.fail_on("move_to", unavailable());
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Failed);
        assert_eq!(recorded(&f).status, ActionStatus::Failed);
        assert!(f.mails.recorded_entries().pop().unwrap().1.is_none());
    }

    #[tokio::test]
    async fn mail_gone_before_recording_is_failed_quietly() {
        let f = fixture(Location::Inbox);
        let row = f.pending(Location::Inbox, PlannedAction::Archive);
        f.mails.vanish_on_record();
        assert_eq!(f.resume(row).await.unwrap(), Resumed::Applied);
    }
}
