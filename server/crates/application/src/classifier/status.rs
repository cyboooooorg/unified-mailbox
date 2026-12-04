use chrono::{DateTime, Utc};
use domain::{Budget, Cost, Month};
use ports::RepositoryError;

use crate::Deps;

/// What the classifier costs this month and whether it is paused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifierStatusView {
    pub month: Month,
    pub spent: Cost,
    pub budget: Budget,
    /// The 80 % alert was raised this month.
    pub warned: bool,
    /// The budget was reached this month.
    pub reached: bool,
    /// The end of the pause, only when in the future.
    pub paused_until: Option<DateTime<Utc>>,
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
        Ok(ClassifierStatusView {
            month,
            spent: spend.spent,
            budget: self.0.classifier.budget(),
            warned: spend.warned_at.is_some(),
            reached: spend.reached_at.is_some(),
            paused_until: self.0.classifier.paused_until(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::TimeZone;
    use ports::{ClassifierError, ClassifyRequest, MailToClassify, MonthSpend};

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
        let clock = Arc::new(FixedClock::new(t0()));
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let bus = Arc::new(RecordingBus::new());
        let classifier = Arc::new(ScriptedClassifier::new());
        let gate = Arc::new(ClassifierGate::new(
            classifier.clone(),
            clock.clone(),
            spend.clone(),
            bus.clone(),
            Budget::from_dollars(5).unwrap(),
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
    async fn status_reports_marks_and_pause() {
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
        }));
        let _ = f.gate.classify(&request()).await;
        let view = f.status.execute().await.unwrap();
        assert_eq!(view.spent, Cost::from_nanodollars(4_500_000_000));
        assert!(view.warned && view.reached);
        assert_eq!(
            view.paused_until,
            Some(t0() + chrono::TimeDelta::minutes(1))
        );
    }
}
