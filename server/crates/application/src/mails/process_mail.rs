use std::sync::Arc;

use chrono::{DateTime, Utc};
use domain::{
    AccountId, ActionOrigin, ActionStatus, Actor, AiOutcome, Category, DecisionInput, Location,
    MailId, PlannedAction, ProviderMailId, SystemTask, Tag, TagKey, decide, muted_thread_move,
};
use ports::{
    ActionResult, Inserted, MailProvider, MailProviderError, NewMail, RecordError, RepositoryError,
};
use tracing::warn;

use super::apply::{Subject, apply_action, location_entry, postpone, unless_muted};
use super::judge::{Judged, Judgment, classified_entry, classify_request, judge, stored_usage};
use crate::Deps;
use crate::codes::offer_code;
use crate::senders::{SenderStanding, Standing};
use crate::settings::{EffectiveLanguage, EffectiveMode};

/// Characters of a body kept: the classifier cuts it further, the
/// database only needs enough to search and to show.
pub(crate) const BODY_MAX_CHARS: usize = 50_000;

/// One mail to process, as the sync found it.
pub struct MailToProcess {
    pub account: AccountId,
    /// The account's mailbox.
    pub provider: Arc<dyn MailProvider>,
    pub id: ProviderMailId,
    /// Start of the window the sync classifies: a mail received before it
    /// is stored, and adopted when it carries a live tag, but Claude is
    /// not asked.
    pub ask_since: DateTime<Utc>,
}

/// Why a mail was not stored: the sync offers it again later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeferReason {
    /// The classifier is paused after a failure.
    Paused { until: DateTime<Utc> },
    /// The classifier is unavailable (not counted against the mail).
    Unavailable,
    /// The classifier's spend could not be read.
    Storage,
    /// The classifier failed on this mail, and has tries left.
    FailedRetry,
}

/// What became of a mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Processed {
    /// Stored already: nothing was fetched.
    AlreadyKnown,
    /// The account was removed meanwhile: nothing was written.
    AccountGone,
    /// Not stored; the sync tries again later.
    Deferred(DeferReason),
    Stored {
        mail: MailId,
        outcome: AiOutcome,
        /// What the code planned; `None` for a mail that was not decided.
        action: Option<PlannedAction>,
        /// How the action stands; `None` when there is no action.
        /// `Pending`: it failed for now, `ResumePendingAction` tries it
        /// again.
        status: Option<ActionStatus>,
        /// The provider error that failed the action, for now or for good,
        /// so the sync can react (`Reconnect` marks the account).
        apply_error: Option<MailProviderError>,
    },
}

/// Why a mail could not be processed at all.
#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    /// The mail could not be read: the sync handles `Reconnect`,
    /// `NotFound` and `Unavailable`.
    #[error(transparent)]
    Provider(MailProviderError),
    #[error(transparent)]
    Storage(RepositoryError),
}

/// Processes one new mail: reads it, adopts its tag or has Claude classify
/// it, lets the code decide the move, stores the decision, then applies it
/// unless the server is in dry-run mode. The mode is read for every mail
/// (stored setting, else `Deps.default_mode`), so a switch applies to the
/// next mail without a restart.
///
/// The decision is stored before the mailbox is touched, so a crash
/// between the two leaves a `pending` row to resume rather than a move
/// that nobody recorded. The model never triggers an action: it answers,
/// and `decide` picks the move.
///
/// A one-time code is kept as soon as the mail is read, before Claude is
/// asked (`Deps::codes`).
///
/// A mail that comes in the inbox in a muted conversation is archived
/// instead, without Claude, in dry-run mode too.
pub struct ProcessMail(Deps);

impl ProcessMail {
    pub fn new(deps: Deps) -> Self {
        ProcessMail(deps)
    }

    pub async fn execute(&self, mail: MailToProcess) -> Result<Processed, ProcessError> {
        let deps = &self.0;
        if deps
            .mails
            .exists(mail.account, &mail.id)
            .await
            .map_err(ProcessError::Storage)?
        {
            return Ok(Processed::AlreadyKnown);
        }
        // Read before any provider or classifier call: an unreadable mode
        // stops the mail untouched.
        let mode = EffectiveMode::new(deps.clone())
            .execute()
            .await
            .map_err(ProcessError::Storage)?;
        let fetched = mail
            .provider
            .fetch(&mail.id)
            .await
            .map_err(ProcessError::Provider)?;
        // Before Claude, who may be slow, paused or out of budget.
        offer_code(deps, &fetched);
        let tags = deps.tags.list().await.map_err(ProcessError::Storage)?;
        let language = EffectiveLanguage::new(deps.clone())
            .execute()
            .await
            .map_err(ProcessError::Storage)?;
        let body: String = fetched.body.chars().take(BODY_MAX_CHARS).collect();
        let meta = &fetched.meta;

        let mut muted = match &meta.thread {
            Some(thread) => deps
                .mails
                .is_muted(meta.account, thread)
                .await
                .map_err(ProcessError::Storage)?,
            None => false,
        };
        let judgment = match adopted(fetched.tag.as_deref(), &tags) {
            _ if muted_thread_move(&meta.location, meta.locked, muted).is_some() => {
                Judgment::without_ai(AiOutcome::NotAsked)
            }
            Some(key) => Judgment {
                category: Some(Category::Tag(key)),
                outcome: AiOutcome::Adopted,
                classification: None,
                usage: None,
            },
            None if meta.received_at < mail.ask_since => Judgment::without_ai(AiOutcome::NotAsked),
            None => {
                let request = classify_request(&fetched, body.clone(), tags, language);
                match judge(deps, (mail.account, mail.id.clone()), &request).await {
                    Judged::Done(judgment) => judgment,
                    Judged::Defer(reason) => return Ok(Processed::Deferred(reason)),
                }
            }
        };

        let now = deps.clock.now();
        // What Claude's answer asks for, and whether it may be done.
        let mut decided = None;
        if let Some(classification) = &judgment.classification {
            let standing = match &meta.sender {
                Some(sender) => SenderStanding::new(deps.clone())
                    // The mail is not stored yet: nothing to leave out.
                    .execute(sender, None)
                    .await
                    .map_err(ProcessError::Storage)?,
                None => Standing {
                    trusted: false,
                    known: false,
                },
            };
            decided = Some(decide(
                &DecisionInput {
                    classification,
                    location: &meta.location,
                    dmarc_passed: meta.dmarc_passed,
                    locked: meta.locked,
                    trusted: standing.trusted,
                    known_sender: standing.known,
                },
                &deps.spam_policy,
            ));
        }
        let plan = |muted: bool| {
            let archived = muted_thread_move(&meta.location, meta.locked, muted);
            let (planned, origin) = match (archived, &decided) {
                (Some(archive), _) => (Some(archive), ActionOrigin::Mute),
                (None, Some(decided)) => (
                    decided.clone().map(|to| unless_muted(to, muted)),
                    ActionOrigin::ClaudeDecision,
                ),
                (None, None) => return (None, None, ActionOrigin::ClaudeDecision),
            };
            let status = if mode.applies(origin) {
                ActionStatus::Pending
            } else {
                ActionStatus::Simulated
            };
            let action = PlannedAction::from_move(planned.as_ref());
            (Some(action), Some(status), origin)
        };

        let served_model = judgment
            .usage
            .as_ref()
            .and_then(|usage| usage.served_model.clone());
        let actor = Actor::claude(&deps.classifier_identity, served_model.as_deref());
        let audit = match (&judgment.category, judgment.outcome) {
            (Some(category), AiOutcome::Classified | AiOutcome::Refused | AiOutcome::Truncated) => {
                Some(classified_entry(
                    now,
                    &actor,
                    &fetched.meta,
                    category,
                    &judgment,
                ))
            }
            _ => None,
        };
        let (mut action, mut action_status, mut origin) = plan(muted);
        let mut new = NewMail {
            meta: fetched.meta.clone(),
            message_key: fetched.message_key.clone(),
            body,
            source: if meta.location == Location::Junk {
                Location::Junk
            } else {
                Location::Inbox
            },
            category: judgment.category.clone(),
            classification: judgment.classification.clone(),
            classified_at: matches!(
                judgment.outcome,
                AiOutcome::Classified | AiOutcome::Refused | AiOutcome::Truncated
            )
            .then_some(now),
            usage: judgment
                .usage
                .as_ref()
                .map(|usage| stored_usage(&deps.classifier_identity, usage)),
            ai_outcome: judgment.outcome,
            // Remembered from arrival, so the label check of a full
            // resync does not ask again before the retry delay.
            ai_tried_at: matches!(judgment.outcome, AiOutcome::Rejected | AiOutcome::Failed)
                .then_some(now),
            action,
            action_status,
            action_origin: origin,
        };
        if deps.sync.is_moving(meta.account, new.message_key.as_ref()) {
            deps.codes.forget_unstored(meta.account, &mail.id);
            return Ok(Processed::AlreadyKnown);
        }
        let mut inserted = None;
        if !muted {
            inserted = deps
                .mails
                .insert_unless_muted(new.clone(), audit.clone())
                .await
                .map_err(ProcessError::Storage)?;
            if inserted.is_none() {
                // Muted while Claude was reading the mail.
                muted = true;
                (action, action_status, origin) = plan(muted);
                new.action = action;
                new.action_status = action_status;
                new.action_origin = origin;
            }
        }
        let inserted = match inserted {
            Some(inserted) => inserted,
            None => deps
                .mails
                .insert(new, audit)
                .await
                .map_err(ProcessError::Storage)?,
        };
        let stored = match inserted {
            Inserted::Stored(id) => id,
            Inserted::AlreadyKnown => {
                deps.codes.forget_unstored(meta.account, &mail.id);
                return Ok(Processed::AlreadyKnown);
            }
            Inserted::AccountGone => return Ok(Processed::AccountGone),
        };
        deps.codes.stored(meta.account, &mail.id, stored);

        if action_status != Some(ActionStatus::Pending) {
            return Ok(Processed::Stored {
                mail: stored,
                outcome: judgment.outcome,
                action,
                status: action_status,
                apply_error: None,
            });
        }

        // The user may have moved the mail as soon as it was listed: what is
        // left to do is then for the next pass.
        let _held = deps.sync.mail(stored).await;
        let planned = deps.mails.pending_mail(stored).await;
        let planned = planned.map_err(ProcessError::Storage)?;
        let as_stored = planned.filter(|row| {
            Some(row.action) == action
                && row.location == fetched.meta.location
                && row.provider_id == mail.id
        });
        let Some(row) = as_stored else {
            return Ok(Processed::Stored {
                mail: stored,
                outcome: judgment.outcome,
                action,
                status: action_status,
                apply_error: None,
            });
        };
        // Locked or unmuted since it was stored: tagged all the same, but it
        // stays.
        let target = action.and_then(PlannedAction::as_move);
        let target = target.map(|to| unless_muted(to, row.muted));
        let blocked = match &target {
            Some(_) if row.locked => Some("pending_locked"),
            Some(_) if origin == ActionOrigin::Mute && !row.muted => Some("pending_unmuted"),
            _ => None,
        };
        // The one stored: the user may have corrected Claude's meanwhile.
        let category = row.category.as_ref();
        let category = category.filter(|_| judgment.classification.is_some());
        let category = category.filter(|_| mode.applies(ActionOrigin::ClaudeDecision));

        let mut applied = apply_action(
            deps,
            mail.provider.as_ref(),
            Subject {
                account: mail.account,
                id: &mail.id,
                key: fetched.message_key.as_ref(),
                from: &fetched.meta.location,
            },
            category,
            target.filter(|_| blocked.is_none()),
        )
        .await;
        if applied.status == ActionStatus::Pending
            && let Some(error) = &applied.error
        {
            if postpone(deps, stored, 0, error)
                .await
                .map_err(ProcessError::Storage)?
            {
                return Ok(Processed::Stored {
                    mail: stored,
                    outcome: judgment.outcome,
                    action,
                    status: Some(ActionStatus::Pending),
                    apply_error: applied.error,
                });
            }
            applied.status = ActionStatus::Failed;
        }
        if let Some(code) = blocked
            && applied.status == ActionStatus::Applied
        {
            warn!(mail = %stored, code, "pending action not applied");
            applied.status = ActionStatus::Failed;
        }
        let moved = applied.status == ActionStatus::Applied && applied.location != meta.location;
        let mover = match origin {
            ActionOrigin::Mute => Actor::system(SystemTask::Mute),
            _ => actor,
        };
        let entry = moved.then(|| {
            location_entry(
                deps.clock.now(),
                &mover,
                stored,
                meta.account,
                &meta.subject,
                &meta.location,
                &applied.location,
                applied.review,
            )
        });
        let result = ActionResult {
            status: applied.status,
            location: applied.location,
            provider_id: applied.provider_id,
            review: applied.review,
            at: deps.clock.now(),
        };
        match deps.mails.record_action(stored, result, entry).await {
            Ok(()) => {}
            Err(RecordError::NotFound) => {
                warn!(mail = %stored, "mail gone before its action was recorded");
            }
            Err(RecordError::Repository(error)) => return Err(ProcessError::Storage(error)),
        }
        Ok(Processed::Stored {
            mail: stored,
            outcome: judgment.outcome,
            action,
            status: Some(applied.status),
            apply_error: applied.error,
        })
    }
}

/// The live tag a mail already carries, whatever its case and however old
/// the mail is: the user, or an earlier run, sorted it.
pub(crate) fn adopted(carried: Option<&str>, live: &[Tag]) -> Option<TagKey> {
    let carried = carried?.trim();
    live.iter()
        .find(|tag| tag.key.as_str().eq_ignore_ascii_case(carried))
        .map(|tag| tag.key.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use chrono::{TimeDelta, TimeZone};
    use domain::{
        AuditAction, AuditEntry, AuditValue, Budget, Classification, ClassifierEngine, Cost,
        EmailAddress, Event, Mode, Month, NoAnswer, Priority, Resource, Review, SpamConfidence,
        SpamPolicy,
    };
    use ports::{
        Billing, ClassifierError, ClassifierOutcome, FetchedMail, MailRepository, MonthSpend, Usage,
    };

    use crate::MailFailures;

    use super::*;
    use crate::testing::{
        FakeMailProvider, FakeSleeper, FixedClock, InMemoryAccounts, InMemoryAudit,
        InMemoryClassifierSpend, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders,
        InMemoryMails, InMemorySettings, InMemoryTags, InMemoryTrustedSenders, RecordingBus,
        ScriptedClassifier, SeqSecrets, SleepMode,
    };

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
    }

    fn key(raw: &str) -> TagKey {
        TagKey::from_stored(raw).unwrap()
    }

    fn pid(raw: &str) -> ProviderMailId {
        ProviderMailId::new(raw).unwrap()
    }

    fn fetched(id: &str, location: Location) -> FetchedMail {
        FetchedMail {
            meta: domain::MailMeta {
                account: AccountId::new(1),
                provider_id: pid(id),
                thread: None,
                received_at: t0(),
                sender: Some(EmailAddress::parse("news@example.test").unwrap()),
                sender_name: Some("News".to_owned()),
                recipients: vec![EmailAddress::parse("me@example.test").unwrap()],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: None,
            has_unsubscribe: true,
        }
    }

    fn usage(served_model: Option<&str>) -> Usage {
        Usage {
            input_tokens: 10,
            output_tokens: 5,
            served_model: served_model.map(str::to_owned),
            billing: Billing::Api,
            cost: None,
        }
    }

    fn answer(tag: &str, spam: i64) -> Result<ClassifierOutcome, ClassifierError> {
        answer_served(tag, spam, None)
    }

    fn answer_served(
        tag: &str,
        spam: i64,
        served_model: Option<&str>,
    ) -> Result<ClassifierOutcome, ClassifierError> {
        Ok(ClassifierOutcome::Classified {
            classification: Classification {
                category: key(tag),
                priority: Priority::Low,
                needs_reply: false,
                is_phishing: false,
                spam_confidence: SpamConfidence::clamped(spam),
                summary: "Invented summary.".to_owned(),
                reason: "Invented reason.".to_owned(),
            },
            usage: usage(served_model),
        })
    }

    fn unavailable() -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Unavailable {
            detail: "overloaded".to_owned(),
            retry_at: None,
            permanent: false,
        })
    }

    fn failed() -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Failed {
            detail: "boom".to_owned(),
        })
    }

    struct Fixture {
        provider: Arc<FakeMailProvider>,
        classifier: Arc<ScriptedClassifier>,
        mails: Arc<InMemoryMails>,
        known: Arc<InMemoryKnownSenders>,
        trusted: Arc<InMemoryTrustedSenders>,
        clock: Arc<FixedClock>,
        spend: Arc<InMemoryClassifierSpend>,
        failures: Arc<MailFailures<(AccountId, ProviderMailId)>>,
        settings: Arc<InMemorySettings>,
        deps: Deps,
    }

    fn fixture_with(mode: Mode, budget: Budget) -> Fixture {
        fixture_for(fetched("m1", Location::Inbox), mode, budget)
    }

    fn fixture_for(mail: FetchedMail, mode: Mode, budget: Budget) -> Fixture {
        let provider = FakeMailProvider::new();
        provider.insert(mail);
        let classifier = Arc::new(ScriptedClassifier::new());
        let mails = InMemoryMails::new();
        let known = Arc::new(InMemoryKnownSenders::with(&[]));
        let trusted = Arc::new(InMemoryTrustedSenders::new());
        let clock = Arc::new(FixedClock::new(t0()));
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let failures = Arc::new(MailFailures::new());
        let gate = Arc::new(crate::ClassifierGate::new(
            classifier.clone(),
            clock.clone(),
            spend.clone(),
            Arc::new(RecordingBus::new()),
            budget,
        ));
        let archive: BTreeSet<TagKey> = [key("newsletter")].into();
        let settings = Arc::new(InMemorySettings::new());
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: clock.clone(),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: Arc::new(RecordingBus::new()),
            settings: settings.clone(),
            tags: Arc::new(InMemoryTags::with_defaults()),
            archive_tags: archive.clone(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: trusted.clone(),
            known_senders: known.clone(),
            trusted_config: Default::default(),
            audit: Arc::new(InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: gate,
            classifier_spend: spend.clone(),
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
            default_mode: mode,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: SpamPolicy {
                threshold: SpamConfidence::new(90).unwrap(),
                archive,
                protect_known_senders: true,
            },
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: failures.clone(),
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
            classifier,
            mails,
            known,
            trusted,
            clock,
            spend,
            failures,
            settings,
            deps,
        }
    }

    fn fixture() -> Fixture {
        fixture_with(Mode::Active, Budget::Unlimited)
    }

    fn fixture_of(edit: impl FnOnce(&mut FetchedMail)) -> Fixture {
        let mut mail = fetched("m1", Location::Inbox);
        edit(&mut mail);
        fixture_for(mail, Mode::Active, Budget::Unlimited)
    }

    impl Fixture {
        async fn process(&self, id: &str, ask: bool) -> Result<Processed, ProcessError> {
            // Mails are received at `t0()`: a window opening a second later
            // leaves them out.
            let ask_since = if ask {
                t0() - TimeDelta::days(3)
            } else {
                t0() + TimeDelta::seconds(1)
            };
            self.process_since(id, ask_since).await
        }

        async fn process_since(
            &self,
            id: &str,
            ask_since: DateTime<Utc>,
        ) -> Result<Processed, ProcessError> {
            ProcessMail::new(self.deps.clone())
                .execute(MailToProcess {
                    account: AccountId::new(1),
                    provider: self.provider.clone(),
                    id: pid(id),
                    ask_since,
                })
                .await
        }

        async fn run(&self) -> Processed {
            self.process("m1", true).await.unwrap()
        }
    }

    fn changes_of(entry: &AuditEntry) -> Vec<(String, AuditValue, AuditValue)> {
        entry.changes.as_ref().unwrap().iter().cloned().collect()
    }

    fn text(raw: &str) -> AuditValue {
        AuditValue::from(raw)
    }

    fn change(
        field: &str,
        before: AuditValue,
        after: AuditValue,
    ) -> (String, AuditValue, AuditValue) {
        (field.to_owned(), before, after)
    }

    fn stored_of(
        processed: &Processed,
    ) -> (AiOutcome, Option<PlannedAction>, Option<ActionStatus>) {
        match processed {
            Processed::Stored {
                outcome,
                action,
                status,
                ..
            } => (*outcome, *action, *status),
            other => panic!("expected a stored mail, got {other:?}"),
        }
    }

    fn unavailable_error() -> MailProviderError {
        MailProviderError::Unavailable {
            detail: "network".to_owned(),
            retry_at: None,
        }
    }

    #[tokio::test]
    async fn already_known_does_not_fetch() {
        let f = fixture();
        f.classifier.push(answer("work", 0));
        f.run().await;
        let calls = f.provider.calls().len();
        assert_eq!(f.run().await, Processed::AlreadyKnown);
        assert_eq!(f.provider.calls().len(), calls);
        assert_eq!(f.classifier.requests().len(), 1);

        let f = fixture();
        assert_eq!(
            f.mails
                .insert(
                    NewMail {
                        meta: fetched("m1", Location::Inbox).meta,
                        message_key: None,
                        body: String::new(),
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
                    None
                )
                .await
                .unwrap(),
            Inserted::Stored(MailId::new(1))
        );
        assert_eq!(f.run().await, Processed::AlreadyKnown);
        assert!(f.provider.calls().is_empty());
    }

    #[tokio::test]
    async fn a_concurrent_insert_is_already_known_and_touches_nothing() {
        let f = fixture();
        f.mails.already_known_on_insert();
        f.classifier.push(answer("newsletter", 0));
        assert_eq!(f.run().await, Processed::AlreadyKnown);
        assert!(
            f.provider
                .calls()
                .iter()
                .all(|c| !c.starts_with("set_tag") && !c.starts_with("move_to"))
        );
        assert!(f.mails.rows().is_empty());
    }

    #[tokio::test]
    async fn a_classified_answer_clears_the_failures() {
        let f = fixture();
        let key = (AccountId::new(1), pid("m1"));
        f.failures.record(key.clone());
        f.failures.record(key.clone());
        f.classifier.push(answer("work", 0));
        f.run().await;
        assert_eq!(f.failures.record(key.clone()), crate::Verdict::Retry);
        assert_eq!(f.failures.record(key), crate::Verdict::Retry);
    }

    #[tokio::test]
    async fn a_refusal_clears_the_failures_and_is_timed() {
        let f = fixture();
        let key = (AccountId::new(1), pid("m1"));
        f.failures.record(key.clone());
        f.failures.record(key.clone());
        f.classifier.push(Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Refused,
            usage: usage(None),
        }));
        f.run().await;
        assert_eq!(f.failures.record(key.clone()), crate::Verdict::Retry);
        assert_eq!(f.failures.record(key), crate::Verdict::Retry);
        assert_eq!(f.mails.rows()[0].1.classified_at, Some(t0()));
    }

    #[test]
    fn a_folder_location_shows_in_the_folder_path_change() {
        let path = domain::FolderPath::parse("Clients/Acme").unwrap();
        let meta = fetched("m1", Location::Inbox).meta;
        let actor = Actor::claude(&crate::testing::classifier_identity(), None);
        let entry = location_entry(
            t0(),
            &actor,
            MailId::new(7),
            meta.account,
            &meta.subject,
            &meta.location,
            &Location::Folder(path),
            None,
        );
        assert_eq!(entry.resource_id.as_deref(), Some("7"));
        assert_eq!(
            changes_of(&entry),
            vec![
                change("location", text("inbox"), text("folder")),
                change("folder_path", AuditValue::Null, text("Clients/Acme")),
            ]
        );
    }

    #[tokio::test]
    async fn adopts_a_live_tag_whatever_case_and_age() {
        let f = fixture_of(|m| m.tag = Some(" Work ".to_owned()));
        let processed = f.process("m1", false).await.unwrap();
        let (outcome, action, status) = stored_of(&processed);
        assert_eq!(outcome, AiOutcome::Adopted);
        assert_eq!((action, status), (None, None));
        let rows = f.mails.rows();
        assert_eq!(rows[0].1.category, Some(Category::Tag(key("work"))));
        assert!(rows[0].1.classification.is_none() && rows[0].1.usage.is_none());
        assert!(f.classifier.requests().is_empty());
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn ignores_a_dead_tag() {
        let f = fixture_of(|m| m.tag = Some("oldtag".to_owned()));
        f.classifier.push(answer("work", 0));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed).0, AiOutcome::Classified);
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(f.provider.mail("m1").unwrap().tag.as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn asks_at_the_window_edge() {
        let f = fixture();
        f.classifier.push(answer("work", 0));
        let processed = f.process_since("m1", t0()).await.unwrap();
        assert_eq!(stored_of(&processed).0, AiOutcome::Classified);
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn does_not_ask_just_past_the_edge() {
        let f = fixture();
        let since = t0() + TimeDelta::seconds(1);
        let processed = f.process_since("m1", since).await.unwrap();
        assert_eq!(stored_of(&processed).0, AiOutcome::NotAsked);
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn not_asked_without_tag() {
        let f = fixture();
        let processed = f.process("m1", false).await.unwrap();
        let (outcome, action, status) = stored_of(&processed);
        assert_eq!((outcome, action, status), (AiOutcome::NotAsked, None, None));
        assert_eq!(f.mails.rows()[0].1.category, None);
        assert!(f.classifier.requests().is_empty());
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn the_request_carries_the_mail_the_tags_and_the_unsubscribe_hint() {
        let f = fixture();
        f.classifier.push(answer("work", 0));
        f.run().await;
        let request = &f.classifier.requests()[0];
        assert!(request.mail.has_unsubscribe);
        assert_eq!(request.mail.subject, "Invented subject");
        assert_eq!(request.mail.body, "Invented body.");
        assert_eq!(request.language, domain::Language::DEFAULT);
        let keys: Vec<&str> = request.tags.iter().map(|t| t.key.as_str()).collect();
        assert!(keys.contains(&"work") && keys.contains(&"newsletter") && keys.contains(&"spam"));
    }

    #[tokio::test]
    async fn classified_and_archived() {
        let f = fixture();
        f.classifier
            .push(answer_served("newsletter", 10, Some("served-model")));
        let processed = f.run().await;
        let Processed::Stored { mail, .. } = &processed else {
            panic!("not stored: {processed:?}");
        };
        assert_eq!(
            stored_of(&processed),
            (
                AiOutcome::Classified,
                Some(PlannedAction::Archive),
                Some(ActionStatus::Applied)
            )
        );
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"newsletter\")".to_owned(),
                "move_to m1 Inbox Archive".to_owned(),
            ]
        );
        let rows = f.mails.rows();
        assert_eq!(rows[0].0, *mail);
        let new = &rows[0].1;
        assert_eq!(new.category, Some(Category::Tag(key("newsletter"))));
        assert_eq!(new.action, Some(PlannedAction::Archive));
        assert_eq!(new.action_status, Some(ActionStatus::Pending));
        assert_eq!(new.source, Location::Inbox);
        assert_eq!(new.classified_at, Some(t0()));
        assert_eq!(
            new.classification.as_ref().unwrap().spam_confidence.get(),
            10
        );
        let used = new.usage.as_ref().unwrap();
        assert_eq!(used.model.as_deref(), Some("served-model"));
        assert_eq!((used.input_tokens, used.output_tokens), (10, 5));
        let result = rows[0].2.as_ref().unwrap();
        assert_eq!(result.status, ActionStatus::Applied);
        assert_eq!(result.location, Location::Archive);
        assert_eq!(result.review, None);

        let audit = f.mails.audit();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[0].action, AuditAction::Classified);
        assert_eq!(audit[0].resource, Resource::Mail);
        assert_eq!(audit[0].resource_id.as_deref(), Some("1"));
        assert_eq!(audit[0].resource_label.as_deref(), Some("Invented subject"));
        assert_eq!(audit[0].account_id, Some(AccountId::new(1)));
        assert_eq!(
            changes_of(&audit[0]),
            vec![
                change("category", AuditValue::Null, text("newsletter")),
                change("priority", AuditValue::Null, text("low")),
                change("needs_reply", AuditValue::Null, AuditValue::Bool(false)),
                change("is_phishing", AuditValue::Null, AuditValue::Bool(false)),
                change("spam_confidence", AuditValue::Null, AuditValue::Int(10)),
            ]
        );
        assert_eq!(audit[1].action, AuditAction::Moved);
        assert_eq!(audit[1].resource_id.as_deref(), Some("1"));
        assert_eq!(
            changes_of(&audit[1]),
            vec![change("location", text("inbox"), text("archive"))]
        );
        let detail: Vec<_> = audit[0]
            .actor
            .detail
            .as_ref()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        assert_eq!(audit[0].actor.kind, domain::ActorKind::Claude);
        assert_eq!(
            detail,
            vec![
                ("engine".to_owned(), text(ClassifierEngine::Api.code())),
                ("model".to_owned(), text("invented-model")),
                ("effort".to_owned(), text("low")),
                ("served_model".to_owned(), text("served-model")),
            ]
        );
    }

    #[tokio::test]
    async fn the_requested_model_is_stored_when_none_was_served() {
        let f = fixture();
        f.classifier.push(answer("work", 0));
        f.run().await;
        let rows = f.mails.rows();
        let used = rows[0].1.usage.as_ref().unwrap();
        assert_eq!(used.model.as_deref(), Some("invented-model"));
    }

    #[tokio::test]
    async fn classified_without_move_still_tags() {
        let f = fixture();
        f.classifier.push(answer("work", 0));
        let processed = f.run().await;
        assert_eq!(
            stored_of(&processed),
            (
                AiOutcome::Classified,
                Some(PlannedAction::None),
                Some(ActionStatus::Applied)
            )
        );
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"work\")".to_owned()
            ]
        );
        assert_eq!(f.mails.audit().len(), 1);
        let rows = f.mails.rows();
        assert_eq!(rows[0].2.as_ref().unwrap().location, Location::Inbox);
    }

    #[tokio::test]
    async fn locked_mail_is_tagged_not_moved() {
        let f = fixture_of(|m| m.meta.locked = true);
        f.classifier.push(answer("spam", 99));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed).1, Some(PlannedAction::None));
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"spam\")".to_owned()
            ]
        );
    }

    /// Locks the first mail stored as soon as it is, as from a phone.
    struct LockWhenStored(Arc<InMemoryMails>);

    impl ports::SyncWaker for LockWhenStored {
        fn wake(&self) {
            self.0.set_lock(MailId::new(1), true, false);
        }
    }

    #[tokio::test]
    async fn a_mail_locked_as_it_was_stored_is_tagged_not_moved() {
        // What was already to stay is not a move given up.
        for (tag, spam, planned, status) in [
            ("spam", 99, PlannedAction::Junk, ActionStatus::Failed),
            ("work", 0, PlannedAction::None, ActionStatus::Applied),
        ] {
            let mut f = fixture();
            let locker = Arc::new(LockWhenStored(f.mails.clone()));
            f.deps.mails = Arc::new(crate::AnnouncedMails::new(f.mails.clone(), locker));
            f.classifier.push(answer(tag, spam));
            let processed = f.run().await;
            assert_eq!(
                stored_of(&processed),
                (AiOutcome::Classified, Some(planned), Some(status))
            );
            assert_eq!(
                f.provider.calls(),
                ["fetch m1".to_owned(), format!("set_tag m1 Some(\"{tag}\")")]
            );
            let recorded = f.mails.recorded();
            assert_eq!(recorded[0].1.status, status);
            assert_eq!(recorded[0].1.location, Location::Inbox);
            assert!(f.mails.recorded_entries()[0].1.is_none());
            // Unlocking it later does not bring the move back.
            f.mails.set_lock(MailId::new(1), false, false);
            let pending = f.mails.pending_mail(MailId::new(1)).await.unwrap();
            assert_eq!(pending, None);
        }
    }

    fn thread() -> domain::ThreadId {
        domain::ThreadId::new("t1").unwrap()
    }

    /// `m1`, of a conversation muted before it came.
    fn muted(mode: Mode, edit: impl FnOnce(&mut FetchedMail)) -> Fixture {
        let mut mail = fetched("m1", Location::Inbox);
        mail.meta.thread = Some(thread());
        edit(&mut mail);
        let f = fixture_for(mail, mode, Budget::Unlimited);
        f.mails.mute(AccountId::new(1), "t1", true);
        f
    }

    #[tokio::test]
    async fn a_mail_of_a_muted_conversation_is_archived_without_claude() {
        // The tag it carries is not looked at either.
        for (mode, tag) in [
            (Mode::Active, None),
            (Mode::DryRun, None),
            (Mode::Active, Some("work")),
        ] {
            let f = muted(mode, |mail| {
                mail.tag = tag.map(str::to_owned);
                mail.meta.is_read = Some(false);
            });
            let processed = f.run().await;
            assert_eq!(
                stored_of(&processed),
                (
                    AiOutcome::NotAsked,
                    Some(PlannedAction::Archive),
                    Some(ActionStatus::Applied)
                )
            );
            assert!(f.classifier.requests().is_empty());
            assert_eq!(f.provider.calls(), ["fetch m1", "move_to m1 Inbox Archive"]);
            let rows = f.mails.rows();
            assert_eq!(rows[0].1.category, None);
            assert_eq!(rows[0].1.action_origin, ActionOrigin::Mute);
            let now = f.mails.now(rows[0].0).unwrap();
            assert_eq!(now.location, Location::Archive);
            assert_eq!(now.is_read, Some(false));

            let audit = f.mails.audit();
            assert_eq!(audit.len(), 1);
            assert_eq!(audit[0].action, AuditAction::Moved);
            assert_eq!(audit[0].actor, Actor::system(domain::SystemTask::Mute));
            assert_eq!(
                changes_of(&audit[0]),
                vec![change("location", text("inbox"), text("archive"))]
            );
        }
    }

    #[tokio::test]
    async fn another_conversation_and_a_mail_without_one_are_sorted_as_usual() {
        for other in [Some("t2"), None] {
            let f = muted(Mode::Active, |mail| {
                mail.meta.thread = other.map(|raw| domain::ThreadId::new(raw).unwrap());
            });
            f.classifier.push(answer("work", 0));
            assert_eq!(stored_of(&f.run().await).0, AiOutcome::Classified);
        }
    }

    #[tokio::test]
    async fn a_mail_locked_in_the_webmail_is_sorted_although_muted() {
        let f = muted(Mode::Active, |mail| mail.meta.locked = true);
        f.classifier.push(answer("newsletter", 0));
        assert_eq!(
            stored_of(&f.run().await),
            (
                AiOutcome::Classified,
                Some(PlannedAction::None),
                Some(ActionStatus::Applied)
            )
        );
        assert_eq!(
            f.provider.calls(),
            ["fetch m1", "set_tag m1 Some(\"newsletter\")"]
        );
    }

    #[tokio::test]
    async fn a_muted_mail_locked_as_it_was_stored_stays() {
        let mut f = muted(Mode::Active, |_| {});
        let locker = Arc::new(LockWhenStored(f.mails.clone()));
        f.deps.mails = Arc::new(crate::AnnouncedMails::new(f.mails.clone(), locker));
        assert_eq!(stored_of(&f.run().await).2, Some(ActionStatus::Failed));
        assert_eq!(f.provider.calls(), ["fetch m1"]);
        assert_eq!(f.mails.recorded()[0].1.location, Location::Inbox);
    }

    /// Unmutes the conversation as soon as a mail is stored.
    struct UnmuteWhenStored(Arc<InMemoryMails>);

    impl ports::SyncWaker for UnmuteWhenStored {
        fn wake(&self) {
            self.0.mute(AccountId::new(1), "t1", false);
        }
    }

    #[tokio::test]
    async fn a_mail_whose_conversation_is_unmuted_as_it_was_stored_stays() {
        let mut f = muted(Mode::Active, |_| {});
        let unmuter = Arc::new(UnmuteWhenStored(f.mails.clone()));
        f.deps.mails = Arc::new(crate::AnnouncedMails::new(f.mails.clone(), unmuter));
        assert_eq!(stored_of(&f.run().await).2, Some(ActionStatus::Failed));
        assert_eq!(f.provider.calls(), ["fetch m1"]);
    }

    /// The user files the mail under `news`, mailbox included, as soon as
    /// it is stored.
    struct CorrectWhenStored(Arc<InMemoryMails>, Arc<FakeMailProvider>);

    impl ports::SyncWaker for CorrectWhenStored {
        fn wake(&self) {
            use futures_util::FutureExt;
            use ports::{CorrectionRepository, MailProvider};
            // Woken again once the planned move is recorded.
            if !self.1.tags("m1").is_empty() {
                return;
            }
            let (id, tag) = (self.0.rows()[0].0, key("news"));
            let entry = AuditEntry::new(
                t0(),
                &Actor::system(SystemTask::Cli),
                Resource::Mail,
                AuditAction::Corrected,
            );
            let box_id = ProviderMailId::new("m1").unwrap();
            let written = self.1.set_tag(&box_id, Some(&tag)).now_or_never();
            written.unwrap().unwrap();
            let stored = self.0.correct_tag(id, Some(&tag), None, t0(), entry);
            stored.now_or_never().unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn a_mail_corrected_as_it_was_stored_keeps_its_tag() {
        // Claude's own move is dropped; the one of a mute is not.
        for (by_mute, calls) in [
            (false, vec!["fetch m1", "set_tag m1 Some(\"news\")"]),
            (
                true,
                vec![
                    "fetch m1",
                    "set_tag m1 Some(\"news\")",
                    "set_tag m1 Some(\"news\")",
                    "move_to m1 Inbox Archive",
                ],
            ),
        ] {
            let mut mail = fetched("m1", Location::Inbox);
            mail.meta.thread = Some(thread());
            let mut f = fixture_for(mail, Mode::Active, Budget::Unlimited);
            if by_mute {
                f.mails.mute_before_insert(AccountId::new(1), "t1");
            }
            let user = Arc::new(CorrectWhenStored(f.mails.clone(), f.provider.clone()));
            f.deps.mails = Arc::new(crate::AnnouncedMails::new(f.mails.clone(), user));
            f.classifier.push(answer("spam", 99));
            f.run().await;
            assert_eq!(f.provider.calls(), calls, "by mute: {by_mute}");
            assert_eq!(f.provider.tags("m1"), ["news"]);
        }
    }

    /// Mutes the conversation as soon as a mail is stored.
    struct MuteWhenStored(Arc<InMemoryMails>);

    impl ports::SyncWaker for MuteWhenStored {
        fn wake(&self) {
            self.0.mute(AccountId::new(1), "t1", true);
        }
    }

    #[tokio::test]
    async fn a_junk_mail_muted_as_it_was_stored_comes_out_to_the_archive() {
        let mut f = muted(Mode::Active, |mail| mail.meta.location = Location::Junk);
        f.mails.mute(AccountId::new(1), "t1", false);
        let muter = Arc::new(MuteWhenStored(f.mails.clone()));
        f.deps.mails = Arc::new(crate::AnnouncedMails::new(f.mails.clone(), muter));
        f.trusted.insert_raw("example.test", t0());
        f.classifier.push(answer("work", 0));
        assert_eq!(stored_of(&f.run().await).1, Some(PlannedAction::Inbox));
        assert_eq!(
            f.provider.calls().last().unwrap(),
            "move_to m1 Junk Archive"
        );
    }

    #[tokio::test]
    async fn a_mail_claude_reads_while_its_conversation_is_muted_is_archived() {
        // Whatever Claude decided; its tag is written, unless dry-run.
        for (mode, tag, spam) in [
            (Mode::Active, "work", 0),
            (Mode::Active, "spam", 99),
            (Mode::DryRun, "work", 0),
        ] {
            let mut mail = fetched("m1", Location::Inbox);
            mail.meta.thread = Some(thread());
            let f = fixture_for(mail, mode, Budget::Unlimited);
            f.mails.mute_before_insert(AccountId::new(1), "t1");
            f.classifier.push(answer(tag, spam));
            assert_eq!(
                stored_of(&f.run().await),
                (
                    AiOutcome::Classified,
                    Some(PlannedAction::Archive),
                    Some(ActionStatus::Applied)
                )
            );
            let mut calls = vec!["fetch m1".to_owned()];
            if mode == Mode::Active {
                calls.push(format!("set_tag m1 Some(\"{tag}\")"));
            }
            calls.push("move_to m1 Inbox Archive".to_owned());
            assert_eq!(f.provider.calls(), calls);
            assert_eq!(f.classifier.requests().len(), 1);
            let rows = f.mails.rows();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].1.category, Some(Category::Tag(key(tag))));
        }
    }

    #[tokio::test]
    async fn a_junk_mail_taken_out_goes_to_the_archive_when_muted() {
        let f = muted(Mode::Active, |mail| mail.meta.location = Location::Junk);
        f.trusted.insert_raw("example.test", t0());
        f.classifier.push(answer("work", 0));
        assert_eq!(stored_of(&f.run().await).1, Some(PlannedAction::Archive));
        assert_eq!(
            f.provider.calls().last().unwrap(),
            "move_to m1 Junk Archive"
        );
        assert_eq!(f.mails.recorded()[0].1.review, Some(Review::Rescued));
        // It stays Claude's decision.
        let f = muted(Mode::DryRun, |mail| mail.meta.location = Location::Junk);
        f.trusted.insert_raw("example.test", t0());
        f.classifier.push(answer("work", 0));
        assert_eq!(stored_of(&f.run().await).2, Some(ActionStatus::Simulated));
        assert_eq!(f.provider.calls(), ["fetch m1"]);
    }

    #[tokio::test]
    async fn a_junk_mail_of_a_muted_conversation_stays_in_the_junk() {
        let f = muted(Mode::Active, |mail| mail.meta.location = Location::Junk);
        f.classifier.push(answer("work", 0));
        assert_eq!(stored_of(&f.run().await).1, Some(PlannedAction::None));
    }

    #[tokio::test]
    async fn trusted_dmarc_junk_mail_is_rescued() {
        let f = fixture_of(|m| m.meta.location = Location::Junk);
        f.trusted.insert_raw("example.test", t0());
        f.classifier.push(answer("work", 0));
        let processed = f.run().await;
        assert_eq!(
            stored_of(&processed),
            (
                AiOutcome::Classified,
                Some(PlannedAction::Inbox),
                Some(ActionStatus::Applied)
            )
        );
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"work\")".to_owned(),
                "move_to m1 Junk Inbox".to_owned(),
            ]
        );
        let rows = f.mails.rows();
        assert_eq!(rows[0].1.source, Location::Junk);
        let result = rows[0].2.as_ref().unwrap();
        assert_eq!(result.review, Some(Review::Rescued));
        assert_eq!(result.location, Location::Inbox);
        let audit = f.mails.audit();
        assert_eq!(audit[1].action, AuditAction::Rescued);
        assert_eq!(audit[1].resource_id.as_deref(), Some("1"));
        assert_eq!(
            changes_of(&audit[1]),
            vec![
                change("location", text("junk"), text("inbox")),
                change("review", AuditValue::Null, text("rescued")),
            ]
        );
    }

    #[tokio::test]
    async fn a_mail_in_a_user_folder_is_only_tagged() {
        let path = domain::FolderPath::parse("Clients/Acme").unwrap();
        let f = fixture_of(|m| m.meta.location = Location::Folder(path.clone()));
        f.classifier.push(answer("newsletter", 0));
        f.run().await;
        // `decide` leaves a mail the user filed in a folder where it is.
        assert_eq!(f.mails.audit().len(), 1);
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("move_to")));
        assert_eq!(
            f.mails.rows()[0].1.source,
            Location::Inbox,
            "only junk is kept apart"
        );
    }

    #[tokio::test]
    async fn archive_folder_mail_is_only_tagged() {
        let f = fixture_of(|m| m.meta.location = Location::Archive);
        f.classifier.push(answer("newsletter", 0));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed).1, Some(PlannedAction::None));
        assert_eq!(f.mails.rows()[0].1.source, Location::Inbox);
        assert_eq!(
            f.provider.calls(),
            vec![
                "fetch m1".to_owned(),
                "set_tag m1 Some(\"newsletter\")".to_owned()
            ]
        );
    }

    #[tokio::test]
    async fn refusal_and_truncation_store_unknown() {
        for (kind, outcome) in [
            (NoAnswer::Refused, AiOutcome::Refused),
            (NoAnswer::Truncated, AiOutcome::Truncated),
        ] {
            let f = fixture();
            f.classifier.push(Ok(ClassifierOutcome::NoAnswer {
                kind,
                usage: usage(None),
            }));
            let processed = f.run().await;
            assert_eq!(stored_of(&processed), (outcome, None, None));
            assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
            let rows = f.mails.rows();
            assert_eq!(rows[0].1.category, Some(Category::Unknown));
            assert!(rows[0].1.classification.is_none());
            assert!(rows[0].1.usage.is_some());
            assert!(rows[0].2.is_none());
            assert_eq!(rows[0].1.classified_at, Some(t0()));
            let audit = f.mails.audit();
            assert_eq!(audit.len(), 1);
            assert_eq!(
                changes_of(&audit[0]),
                vec![change("category", AuditValue::Null, text("unknown"))]
            );
        }
    }

    #[tokio::test]
    async fn unavailable_then_paused_defer_without_storing() {
        let f = fixture();
        f.provider.insert(fetched("m2", Location::Inbox));
        f.classifier.push(unavailable());
        assert_eq!(f.run().await, Processed::Deferred(DeferReason::Unavailable));
        let second = f.process("m2", true).await.unwrap();
        assert!(matches!(
            second,
            Processed::Deferred(DeferReason::Paused { until }) if until > t0()
        ));
        assert_eq!(f.classifier.requests().len(), 1);
        assert!(f.mails.rows().is_empty());
        assert!(f.mails.audit().is_empty());
        assert!(f.provider.calls().iter().all(|c| c.starts_with("fetch")));
    }

    fn with_a_code() -> Fixture {
        fixture_of(|mail| mail.body = "Your code is 481516.".to_owned())
    }

    /// The codes kept: their text and the mail they point to.
    fn codes(f: &Fixture) -> Vec<(String, Option<MailId>)> {
        let live = f.deps.codes.live(&[AccountId::new(1)].into(), t0());
        live.into_iter()
            .map(|c| (c.code.as_str().to_owned(), c.mail))
            .collect()
    }

    #[tokio::test]
    async fn a_code_is_kept_while_claude_is_away_then_points_to_its_mail() {
        let mut f = with_a_code();
        let bus = Arc::new(RecordingBus::new());
        f.deps.events = bus.clone();
        f.classifier.push(unavailable());
        assert_eq!(f.run().await, Processed::Deferred(DeferReason::Unavailable));
        assert_eq!(codes(&f), [("481516".to_owned(), None)]);
        assert!(matches!(bus.events()[..], [Event::CodesChanged]));

        f.clock.advance(TimeDelta::minutes(10));
        f.classifier.push(answer("work", 0));
        let Processed::Stored { mail, .. } = f.run().await else {
            panic!("not stored");
        };
        assert_eq!(codes(&f), [("481516".to_owned(), Some(mail))]);
        // Told once.
        assert!(matches!(bus.events()[..], [Event::CodesChanged]));
    }

    #[tokio::test]
    async fn a_code_is_kept_in_dry_run_and_not_from_the_junk() {
        let mut mail = fetched("m1", Location::Inbox);
        mail.body = "Your code is 481516.".to_owned();
        let f = fixture_for(mail.clone(), Mode::DryRun, Budget::Unlimited);
        f.classifier.push(answer("work", 0));
        f.run().await;
        assert_eq!(codes(&f).len(), 1);

        mail.meta.location = Location::Junk;
        let f = fixture_for(mail, Mode::Active, Budget::Unlimited);
        f.classifier.push(answer("work", 0));
        f.run().await;
        assert_eq!(codes(&f), []);
    }

    #[tokio::test]
    async fn a_mail_the_user_is_moving_leaves_no_code() {
        let mut mail = fetched("m1", Location::Inbox);
        mail.body = "Your code is 481516.".to_owned();
        mail.message_key = Some(domain::MessageKey::new("one@example.test").unwrap());
        let key = mail.message_key.clone().unwrap();
        let f = fixture_for(mail, Mode::Active, Budget::Unlimited);
        f.classifier.push(answer("work", 0));
        let _moving = f.deps.sync.moving(AccountId::new(1), key);
        assert_eq!(f.run().await, Processed::AlreadyKnown);
        assert_eq!(codes(&f), []);
    }

    #[tokio::test]
    async fn a_mail_stored_by_another_run_leaves_no_code_without_a_mail() {
        let f = with_a_code();
        f.mails.already_known_on_insert();
        f.classifier.push(answer("work", 0));
        assert_eq!(f.run().await, Processed::AlreadyKnown);
        assert_eq!(codes(&f), []);
    }

    #[tokio::test]
    async fn an_unreadable_spend_defers() {
        let f = fixture_with(Mode::Active, Budget::from_dollars(1).unwrap());
        f.spend.fail_reads();
        assert_eq!(f.run().await, Processed::Deferred(DeferReason::Storage));
        assert!(f.mails.rows().is_empty());
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn over_budget_is_stored_without_classification() {
        let f = fixture_with(Mode::Active, Budget::from_dollars(1).unwrap());
        f.spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(1_000_000_000),
                ..MonthSpend::default()
            },
        );
        let processed = f.run().await;
        assert_eq!(stored_of(&processed), (AiOutcome::OverBudget, None, None));
        assert!(f.classifier.requests().is_empty());
        assert!(f.mails.audit().is_empty());
        let rows = f.mails.rows();
        assert_eq!(rows[0].1.category, None);
        assert!(rows[0].1.usage.is_none());
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
    }

    #[tokio::test]
    async fn rejected_is_stored_with_its_usage_and_clears_the_failures() {
        let f = fixture();
        let key = (AccountId::new(1), pid("m1"));
        f.failures.record(key.clone());
        f.failures.record(key.clone());
        f.classifier.push(Err(ClassifierError::Rejected {
            detail: "unreadable".to_owned(),
            usage: Some(usage(None)),
        }));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed), (AiOutcome::Rejected, None, None));
        assert!(f.mails.audit().is_empty());
        assert!(f.mails.rows()[0].1.usage.is_some());
        assert_eq!(f.failures.record(key), crate::Verdict::Retry);
    }

    #[tokio::test]
    async fn failed_twice_retries_and_the_third_gives_up() {
        let f = fixture();
        for _ in 0..3 {
            f.classifier.push(failed());
        }
        assert_eq!(f.run().await, Processed::Deferred(DeferReason::FailedRetry));
        f.clock.advance(TimeDelta::days(1));
        assert_eq!(f.run().await, Processed::Deferred(DeferReason::FailedRetry));
        assert!(f.mails.rows().is_empty());
        f.clock.advance(TimeDelta::days(1));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed), (AiOutcome::Failed, None, None));
        assert!(f.mails.audit().is_empty());
        assert_eq!(f.mails.rows()[0].1.category, None);
    }

    #[tokio::test]
    async fn rejected_at_arrival_is_remembered() {
        let f = fixture();
        f.classifier.push(Err(ClassifierError::Rejected {
            detail: "unreadable".to_owned(),
            usage: Some(usage(None)),
        }));
        f.run().await;
        let row = &f.mails.rows()[0].1;
        assert_eq!(row.ai_outcome, AiOutcome::Rejected);
        assert_eq!(row.ai_tried_at, Some(t0()));
    }

    #[tokio::test]
    async fn given_up_at_arrival_is_remembered() {
        let f = fixture();
        for _ in 0..3 {
            f.classifier.push(failed());
        }
        f.run().await;
        f.clock.advance(TimeDelta::days(1));
        f.run().await;
        f.clock.advance(TimeDelta::days(1));
        f.run().await;
        let row = &f.mails.rows()[0].1;
        assert_eq!(row.ai_outcome, AiOutcome::Failed);
        assert_eq!(row.ai_tried_at, Some(t0() + TimeDelta::days(2)));
    }

    #[tokio::test]
    async fn classified_at_arrival_has_no_try_date() {
        let f = fixture();
        f.classifier.push(answer("work", 0));
        f.run().await;
        let f_refused = fixture();
        f_refused.classifier.push(Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Refused,
            usage: usage(None),
        }));
        f_refused.run().await;
        let f_not_asked = fixture();
        f_not_asked.process("m1", false).await.unwrap();
        for (f, outcome) in [
            (&f, AiOutcome::Classified),
            (&f_refused, AiOutcome::Refused),
            (&f_not_asked, AiOutcome::NotAsked),
        ] {
            let row = &f.mails.rows()[0].1;
            assert_eq!(row.ai_outcome, outcome);
            assert_eq!(row.ai_tried_at, None);
        }
    }

    #[tokio::test]
    async fn dry_run_simulates() {
        let f = fixture_with(Mode::DryRun, Budget::Unlimited);
        f.classifier.push(answer("spam", 99));
        let processed = f.run().await;
        assert_eq!(
            stored_of(&processed),
            (
                AiOutcome::Classified,
                Some(PlannedAction::Junk),
                Some(ActionStatus::Simulated)
            )
        );
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        assert_eq!(f.mails.audit().len(), 1);
        let rows = f.mails.rows();
        assert_eq!(rows[0].1.action_status, Some(ActionStatus::Simulated));
        assert!(rows[0].2.is_none());
        assert_eq!(
            f.provider.mail("m1").unwrap().meta.location,
            Location::Inbox
        );
    }

    #[tokio::test]
    async fn mode_switch_applies_without_rebuilding() {
        let f = fixture_with(Mode::DryRun, Budget::Unlimited);
        f.provider.insert(fetched("m2", Location::Inbox));
        f.classifier.push(answer("spam", 99));
        f.classifier.push(answer("spam", 99));
        let process = ProcessMail::new(f.deps.clone());
        let mail = |id: &str| MailToProcess {
            account: AccountId::new(1),
            provider: f.provider.clone(),
            id: pid(id),
            ask_since: t0() - TimeDelta::days(3),
        };
        let first = process.execute(mail("m1")).await.unwrap();
        assert_eq!(stored_of(&first).2, Some(ActionStatus::Simulated));
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
        f.settings.store_mode(Mode::Active);
        let second = process.execute(mail("m2")).await.unwrap();
        assert_eq!(stored_of(&second).2, Some(ActionStatus::Applied));
        assert!(
            f.provider
                .calls()
                .iter()
                .any(|c| c.starts_with("move_to") && c.contains("m2"))
        );
    }

    #[tokio::test]
    async fn stored_mode_wins_over_the_default() {
        let f = fixture_with(Mode::Active, Budget::Unlimited);
        f.settings.store_mode(Mode::DryRun);
        f.classifier.push(answer("spam", 99));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed).2, Some(ActionStatus::Simulated));
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
    }

    #[tokio::test]
    async fn unreadable_mode_stores_nothing_and_asks_no_one() {
        let f = fixture();
        f.settings.store_raw_mode("live");
        f.classifier.push(answer("spam", 99));
        let result = f.process("m1", true).await;
        assert!(matches!(result, Err(ProcessError::Storage(_))));
        assert!(f.mails.rows().is_empty());
        assert!(f.classifier.requests().is_empty());
        assert!(f.provider.calls().is_empty());
    }

    #[tokio::test]
    async fn dry_run_without_a_move_is_simulated_too() {
        let f = fixture_with(Mode::DryRun, Budget::Unlimited);
        f.classifier.push(answer("work", 0));
        let processed = f.run().await;
        assert_eq!(
            stored_of(&processed),
            (
                AiOutcome::Classified,
                Some(PlannedAction::None),
                Some(ActionStatus::Simulated)
            )
        );
        assert_eq!(f.provider.calls(), vec!["fetch m1".to_owned()]);
    }

    #[tokio::test]
    async fn set_tag_failure_skips_move() {
        let f = fixture();
        f.provider.fail_on("set_tag", unavailable_error());
        f.classifier.push(answer("spam", 99));
        let processed = f.run().await;
        let Processed::Stored {
            status,
            apply_error,
            action,
            ..
        } = processed
        else {
            panic!("not stored");
        };
        assert_eq!(status, Some(ActionStatus::Pending));
        assert_eq!(action, Some(PlannedAction::Junk));
        assert_eq!(apply_error, Some(unavailable_error()));
        // No move was sent: there is no answer to look for.
        assert!(
            f.provider
                .calls()
                .iter()
                .all(|c| !c.starts_with("move_to") && !c.starts_with("locate"))
        );
        assert_eq!(f.mails.audit().len(), 1);
        let rows = f.mails.rows();
        assert!(rows[0].2.is_none());
        assert_eq!(
            f.mails.deferred(rows[0].0),
            Some((1, t0() + TimeDelta::minutes(5)))
        );
    }

    /// Runs the fixture's mail, sorted as spam, and gives its status and
    /// error.
    async fn run_spam(f: &Fixture) -> (Option<ActionStatus>, Option<MailProviderError>) {
        f.classifier.push(answer("spam", 99));
        match f.run().await {
            Processed::Stored {
                status,
                apply_error,
                ..
            } => (status, apply_error),
            other => panic!("not stored: {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_unavailable_move_stays_pending() {
        let f = fixture();
        f.provider.fail_on("move_to", unavailable_error());
        assert_eq!(
            run_spam(&f).await,
            (Some(ActionStatus::Pending), Some(unavailable_error()))
        );
        let rows = f.mails.rows();
        assert!(rows[0].2.is_none());
        assert_eq!(
            f.mails.deferred(rows[0].0),
            Some((1, t0() + TimeDelta::minutes(5)))
        );
        // `classified` only.
        assert_eq!(f.mails.audit().len(), 1);
    }

    #[tokio::test]
    async fn the_next_try_waits_for_the_providers_retry_at() {
        // Later than our own wait, then sooner.
        for (asked, next) in [
            (TimeDelta::hours(3), TimeDelta::hours(3)),
            (TimeDelta::minutes(1), TimeDelta::minutes(5)),
        ] {
            let f = fixture();
            f.provider.fail_on(
                "move_to",
                MailProviderError::Unavailable {
                    detail: "throttled".to_owned(),
                    retry_at: Some(t0() + asked),
                },
            );
            run_spam(&f).await;
            assert_eq!(
                f.mails.deferred(f.mails.rows()[0].0),
                Some((1, t0() + next))
            );
            // The service said to wait: it is not asked where the mail is.
            assert!(f.provider.calls().iter().all(|c| !c.starts_with("locate")));
        }
    }

    #[tokio::test]
    async fn a_move_whose_answer_was_lost_is_applied_and_audited() {
        let unreadable = MailProviderError::Failed {
            detail: "unreadable".to_owned(),
        };
        for error in [unavailable_error(), unreadable] {
            let f = fixture();
            f.provider.lose_move_answer(error);
            assert_eq!(run_spam(&f).await, (Some(ActionStatus::Applied), None));
            let calls = f.provider.calls();
            assert_eq!(calls.last().unwrap(), "locate m1");
            assert_eq!(calls.iter().filter(|c| c.starts_with("move_to")).count(), 1);
            let result = f.mails.rows()[0].2.clone().unwrap();
            assert_eq!(result.location, Location::Junk);
            let audit = f.mails.audit();
            assert_eq!(audit.len(), 2);
            assert_eq!(audit[1].action, AuditAction::Moved);
            assert_eq!(audit[1].actor.kind, domain::ActorKind::Claude);
        }
    }

    #[tokio::test]
    async fn a_lost_answer_is_found_under_the_mails_new_id() {
        let mut mail = fetched("m1", Location::Inbox);
        mail.message_key = Some(domain::MessageKey::new("<k1@example.test>").unwrap());
        let f = fixture_for(mail, Mode::Active, Budget::Unlimited);
        f.provider
            .lose_move_answer_and_id(unavailable_error(), "m2");
        assert_eq!(run_spam(&f).await, (Some(ActionStatus::Applied), None));
        let result = f.mails.rows()[0].2.clone().unwrap();
        assert_eq!(result.provider_id, pid("m2"));
        assert_eq!(f.mails.audit()[1].action, AuditAction::Moved);
    }

    #[tokio::test]
    async fn a_lost_answer_nobody_can_check_stays_pending() {
        let f = fixture();
        f.provider.lose_move_answer(unavailable_error());
        f.provider.fail_on("locate", unavailable_error());
        assert_eq!(
            run_spam(&f).await,
            (Some(ActionStatus::Pending), Some(unavailable_error()))
        );
        assert_eq!(f.mails.audit().len(), 1);
    }

    #[tokio::test]
    async fn a_permanent_error_fails_the_action() {
        let detail = || "invalid".to_owned();
        for error in [
            MailProviderError::NotFound,
            MailProviderError::Rejected { detail: detail() },
            MailProviderError::Failed { detail: detail() },
        ] {
            let f = fixture();
            f.provider.fail_on("move_to", error.clone());
            assert_eq!(
                run_spam(&f).await,
                (Some(ActionStatus::Failed), Some(error))
            );
            let rows = f.mails.rows();
            let result = rows[0].2.as_ref().unwrap();
            assert_eq!(result.status, ActionStatus::Failed);
            assert_eq!(result.location, Location::Inbox);
            assert_eq!(result.provider_id, pid("m1"));
            assert_eq!(f.mails.deferred(rows[0].0), None);
            assert_eq!(f.mails.audit().len(), 1);
        }
    }

    #[tokio::test]
    async fn move_failure_returns_reconnect() {
        let f = fixture();
        let reconnect = MailProviderError::Reconnect {
            detail: "revoked".to_owned(),
            refused: None,
        };
        f.provider.fail_on("move_to", reconnect.clone());
        f.classifier.push(answer("spam", 99));
        let Processed::Stored {
            status,
            apply_error,
            ..
        } = f.run().await
        else {
            panic!("not stored");
        };
        // Pending for after the reconnection, no try spent.
        assert_eq!(status, Some(ActionStatus::Pending));
        assert_eq!(apply_error, Some(reconnect));
        assert_eq!(f.mails.audit().len(), 1);
        let rows = f.mails.rows();
        assert!(rows[0].2.is_none());
        assert_eq!(f.mails.deferred(rows[0].0), None);
    }

    #[tokio::test]
    async fn a_mail_gone_before_its_action_is_recorded_still_reports_the_status() {
        let f = fixture();
        f.mails.vanish_on_record();
        f.classifier.push(answer("newsletter", 0));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed).2, Some(ActionStatus::Applied));
    }

    #[tokio::test]
    async fn account_gone_on_insert() {
        let f = fixture();
        f.mails.gone(AccountId::new(1));
        f.classifier.push(answer("newsletter", 0));
        assert_eq!(f.run().await, Processed::AccountGone);
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("set_tag")));
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn body_is_cut_on_a_char_boundary() {
        let f = fixture_of(|m| m.body = format!("{}éé", "a".repeat(49_999)));
        f.classifier.push(answer("work", 0));
        f.run().await;
        let rows = f.mails.rows();
        let body = &rows[0].1.body;
        assert_eq!(body.chars().count(), 50_000);
        assert!(body.ends_with('é') && !body.ends_with("éé"));
    }

    #[tokio::test]
    async fn standing_without_exclude() {
        let f = fixture();
        f.classifier.push(answer("work", 0));
        f.run().await;
        assert_eq!(f.known.excludes(), vec![None]);
    }

    #[tokio::test]
    async fn a_known_sender_is_spared_junk() {
        let f = fixture();
        let known = Arc::new(InMemoryKnownSenders::with(&["news@example.test"]));
        let mut deps = f.deps.clone();
        deps.known_senders = known;
        f.classifier.push(answer("spam", 99));
        let processed = ProcessMail::new(deps)
            .execute(MailToProcess {
                account: AccountId::new(1),
                provider: f.provider.clone(),
                id: pid("m1"),
                ask_since: t0() - TimeDelta::days(3),
            })
            .await
            .unwrap();
        assert_eq!(stored_of(&processed).1, Some(PlannedAction::None));
    }

    #[tokio::test]
    async fn no_sender_is_neither_trusted_nor_known() {
        let f = fixture_of(|m| m.meta.sender = None);
        f.classifier.push(answer("spam", 99));
        let processed = f.run().await;
        assert_eq!(stored_of(&processed).1, Some(PlannedAction::Junk));
        assert_eq!(stored_of(&processed).2, Some(ActionStatus::Applied));
        assert!(f.known.excludes().is_empty());
        assert!(
            f.provider
                .calls()
                .contains(&"move_to m1 Inbox Junk".to_owned())
        );
    }

    #[tokio::test]
    async fn fetch_error_is_returned() {
        let f = fixture();
        f.provider.fail_next(MailProviderError::NotFound);
        let err = f.process("m1", true).await.unwrap_err();
        assert!(matches!(
            err,
            ProcessError::Provider(MailProviderError::NotFound)
        ));
        assert!(f.mails.rows().is_empty());
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn a_storage_failure_before_the_fetch_is_returned() {
        let f = fixture();
        f.mails.fail_next(RepositoryError("down".into()));
        let err = f.process("m1", true).await.unwrap_err();
        assert!(matches!(err, ProcessError::Storage(_)));
        assert!(f.provider.calls().is_empty());
    }
}
