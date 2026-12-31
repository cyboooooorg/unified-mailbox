use chrono::{DateTime, Utc};
use domain::{Budget, BudgetLevel, ClassifierIdentity, Cost, Month};
use ports::{RepositoryError, SubscriptionUsage};

use crate::Deps;

/// What the classifier costs this month and whether it is paused.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassifierStatusView {
    /// What is configured.
    pub identity: ClassifierIdentity,
    pub month: Month,
    pub spent: Cost,
    pub budget: Budget,
    /// The month's spend is at 80 % of the budget or more.
    pub warned: bool,
    /// The month's spend has reached the budget.
    pub reached: bool,
    /// The end of the pause, only when in the future.
    pub paused_until: Option<DateTime<Utc>>,
    /// The periods still running; `None` when nothing is known.
    pub usage: Option<SubscriptionUsage>,
}

/// Reads the classifier's budget and pause, without changing anything.
pub struct ClassifierStatus(Deps);

impl ClassifierStatus {
    pub fn new(deps: Deps) -> Self {
        ClassifierStatus(deps)
    }

    pub async fn execute(&self) -> Result<ClassifierStatusView, RepositoryError> {
        let month = Month::of(self.0.clock.now());
        let spend = self.0.classifier_spend.spend(month).await?;
        let budget = self.0.classifier.budget();
        let level = budget.level(spend.spent);
        Ok(ClassifierStatusView {
            identity: self.0.classifier_identity.clone(),
            month,
            spent: spend.spent,
            budget,
            warned: level != BudgetLevel::Under,
            reached: level == BudgetLevel::Reached,
            paused_until: self.0.classifier.paused_until(),
            usage: self.0.classifier.subscription_usage(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{TimeDelta, TimeZone};
    use ports::{
        ClassifierError, ClassifyRequest, MailToClassify, MonthSpend, UsageWindow, UsageWindowKind,
    };

    use super::*;
    use crate::ClassifierGate;
    use crate::testing::{
        FixedClock, InMemoryAudit, InMemoryClassifierSpend, InMemoryDevices, InMemoryJobs,
        InMemoryKnownSenders, InMemorySettings, InMemoryTags, InMemoryTrustedSenders, RecordingBus,
        ScriptedClassifier, SeqSecrets,
    };

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 4, 10, 0, 0).unwrap()
    }

    struct Fixture {
        status: ClassifierStatus,
        spend: Arc<InMemoryClassifierSpend>,
        classifier: Arc<ScriptedClassifier>,
        gate: Arc<ClassifierGate>,
    }

    fn fixture() -> Fixture {
        fixture_with(Budget::from_dollars(5).unwrap())
    }

    fn fixture_with(budget: Budget) -> Fixture {
        let clock = Arc::new(FixedClock::new(t0()));
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let bus = Arc::new(RecordingBus::new());
        let classifier = Arc::new(ScriptedClassifier::new());
        let gate = Arc::new(ClassifierGate::new(
            classifier.clone(),
            clock.clone(),
            spend.clone(),
            bus.clone(),
            budget,
        ));
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock,
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: bus,
            settings: Arc::new(InMemorySettings::new()),
            tags: Arc::new(InMemoryTags::new()),
            archive_tags: Default::default(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: gate.clone(),
            classifier_spend: spend.clone(),
            mail: crate::mail::MailConnectors::default(),
            accounts: crate::testing::InMemoryAccounts::new(),
            pending: std::sync::Arc::new(crate::PendingAuthorizations::new()),
            sleeper: crate::testing::FakeSleeper::new(crate::testing::SleepMode::Never),
            mails: crate::testing::InMemoryMails::new(),
            moves: crate::testing::InMemoryMails::new(),
            corrections: crate::testing::InMemoryMails::new(),
            mail_queries: crate::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(crate::testing::PlainSanitizer),
            remote_images: crate::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: domain::Mode::DryRun,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: crate::testing::spam_policy(),
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: Default::default(),
            sync_state: crate::testing::InMemorySyncState::new(),
            resync: crate::testing::InMemoryResync::new(),
            sync_policy: crate::testing::sync_policy(),
            sync: Default::default(),
            waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            resync_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            history_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
        };
        Fixture {
            status: ClassifierStatus::new(deps),
            spend,
            classifier,
            gate,
        }
    }

    fn request() -> ClassifyRequest {
        ClassifyRequest {
            mail: MailToClassify {
                sender: None,
                sender_name: None,
                recipients: vec![],
                received_at: t0(),
                subject: "Invented subject".to_owned(),
                has_unsubscribe: false,
                body: "Invented body.".to_owned(),
            },
            tags: vec![],
            language: domain::Language::En,
        }
    }

    #[tokio::test]
    async fn status_reads_without_writing() {
        let f = fixture();
        let view = f.status.execute().await.unwrap();
        assert_eq!(view.month, Month::of(t0()));
        assert_eq!(view.spent, Cost::from_nanodollars(0));
        assert_eq!(view.budget, Budget::from_dollars(5).unwrap());
        assert!(!view.warned && !view.reached);
        assert_eq!(view.paused_until, None);
        // One read, nothing written: the month is still empty.
        assert_eq!(f.spend.calls(), 1);
        assert_eq!(f.spend.get(view.month), MonthSpend::default());
    }

    #[tokio::test]
    async fn usage_leaves_out_the_periods_that_ended() {
        let f = fixture();
        assert_eq!(f.status.execute().await.unwrap().usage, None);
        let window = |kind, resets_at| UsageWindow {
            kind,
            utilization: 0.5,
            resets_at,
        };
        let usage = |five_hour, seven_day| SubscriptionUsage {
            observed_at: t0() - TimeDelta::hours(1),
            windows: vec![
                window(UsageWindowKind::FiveHour, five_hour),
                window(UsageWindowKind::SevenDay, seven_day),
            ],
        };
        let later = t0() + TimeDelta::seconds(1);
        f.classifier.set_usage(usage(later, later));
        let view = f.status.execute().await.unwrap();
        assert_eq!(view.usage, Some(usage(later, later)));

        f.classifier.set_usage(usage(t0(), later));
        let view = f.status.execute().await.unwrap();
        assert_eq!(
            view.usage.unwrap().windows,
            [window(UsageWindowKind::SevenDay, later)]
        );

        f.classifier.set_usage(usage(t0(), t0()));
        assert_eq!(f.status.execute().await.unwrap().usage, None);
    }

    #[tokio::test]
    async fn stored_marks_do_not_count_without_a_budget() {
        let f = fixture_with(Budget::Unlimited);
        f.spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(4_500_000_000),
                warned_at: Some(t0()),
                reached_at: Some(t0()),
            },
        );
        let view = f.status.execute().await.unwrap();
        assert!(!view.warned && !view.reached);
    }

    #[tokio::test]
    async fn warned_at_85_percent_without_marks() {
        let f = fixture();
        f.spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(4_250_000_000),
                ..MonthSpend::default()
            },
        );
        let view = f.status.execute().await.unwrap();
        assert!(view.warned && !view.reached);
    }

    #[tokio::test]
    async fn reached_when_spent_reaches_the_budget() {
        let f = fixture();
        f.spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(5_000_000_000),
                ..MonthSpend::default()
            },
        );
        let view = f.status.execute().await.unwrap();
        assert!(view.warned && view.reached);
    }

    #[tokio::test]
    async fn status_reports_level_and_pause() {
        let f = fixture();
        f.spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(4_500_000_000),
                warned_at: Some(t0()),
                reached_at: Some(t0()),
            },
        );
        f.classifier.push(Err(ClassifierError::Unavailable {
            detail: "overloaded".to_owned(),
            retry_at: None,
            permanent: false,
        }));
        let _ = f.gate.classify(&request()).await;
        let view = f.status.execute().await.unwrap();
        assert_eq!(view.spent, Cost::from_nanodollars(4_500_000_000));
        assert!(view.warned && !view.reached);
        assert_eq!(
            view.paused_until,
            Some(t0() + chrono::TimeDelta::minutes(1))
        );
    }
}
