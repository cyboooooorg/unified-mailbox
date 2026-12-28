//! `ClassifierGate`: what stands between the use cases and the classifier.
//!
//! It refuses the call while the classifier is paused after a transient
//! failure (exponential backoff) or when the month's budget is spent, and
//! it records what each answer cost.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeDelta, Utc};
use domain::backoff::{next_delay, pause_end};
use domain::{Budget, BudgetAlert, Cost, Event, Month};
use ports::{
    Billing, Classifier, ClassifierError, ClassifierOutcome, ClassifierSpendRepository,
    ClassifyRequest, Clock, EventBus, RepositoryError, SubscriptionUsage,
};
use tracing::{error, info, warn};

/// Why the gate did not return an outcome.
#[derive(Debug, thiserror::Error)]
pub enum GateError {
    /// The classifier is paused until `until`; it was not called.
    #[error("classifier_paused")]
    Paused { until: DateTime<Utc> },
    /// The month's budget is spent; the classifier was not called.
    #[error("classifier_over_budget")]
    OverBudget,
    /// The classifier was called and failed.
    #[error(transparent)]
    Classifier(ClassifierError),
    /// The spend could not be read: the classifier was not called blind.
    #[error("classifier_spend_storage")]
    Storage(RepositoryError),
}

#[derive(Debug, Default)]
struct PauseState {
    paused_until: Option<DateTime<Utc>>,
    delay: Option<TimeDelta>,
    /// The cause of the running pause: the latest failure sets it.
    permanent: bool,
    detail: Option<String>,
}

/// A running pause and why it started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pause {
    pub until: DateTime<Utc>,
    /// The condition will not pass by itself (the key, the account or
    /// the credit must change); the gate pauses either way.
    pub permanent: bool,
    pub detail: Option<String>,
}

/// The classifier behind a pause and a monthly budget.
pub struct ClassifierGate {
    classifier: Arc<dyn Classifier>,
    clock: Arc<dyn Clock>,
    spend: Arc<dyn ClassifierSpendRepository>,
    events: Arc<dyn EventBus>,
    budget: Budget,
    pause: Mutex<PauseState>,
}

impl ClassifierGate {
    pub fn new(
        classifier: Arc<dyn Classifier>,
        clock: Arc<dyn Clock>,
        spend: Arc<dyn ClassifierSpendRepository>,
        events: Arc<dyn EventBus>,
        budget: Budget,
    ) -> ClassifierGate {
        ClassifierGate {
            classifier,
            clock,
            spend,
            events,
            budget,
            pause: Mutex::new(PauseState::default()),
        }
    }

    /// Classifies one mail, unless paused or over budget.
    pub async fn classify(
        &self,
        request: &ClassifyRequest,
    ) -> Result<ClassifierOutcome, GateError> {
        let now = self.clock.now();
        if let Some(until) = self.pause_end_after(now) {
            return Err(GateError::Paused { until });
        }
        self.check_budget(now).await?;
        // Another call may have failed while the spend was being read.
        if let Some(until) = self.pause_end_after(self.clock.now()) {
            return Err(GateError::Paused { until });
        }

        let result = self.classifier.classify(request).await;

        let cost = match &result {
            Ok(
                ClassifierOutcome::Classified { usage, .. }
                | ClassifierOutcome::NoAnswer { usage, .. },
            )
            | Err(ClassifierError::Rejected {
                usage: Some(usage), ..
            }) => (usage.billing == Billing::Api)
                .then_some(usage.cost)
                .flatten(),
            _ => None,
        };
        if let Some(cost) = cost {
            self.record(cost).await;
        }

        match result {
            Ok(outcome) => {
                self.on_success(self.clock.now());
                Ok(outcome)
            }
            Err(error @ ClassifierError::Rejected { .. }) => {
                self.on_success(self.clock.now());
                Err(GateError::Classifier(error))
            }
            Err(error) => {
                let (retry_at, permanent, detail) = match &error {
                    ClassifierError::Unavailable {
                        retry_at,
                        permanent,
                        detail,
                    } => (*retry_at, *permanent, detail.clone()),
                    ClassifierError::Failed { detail } => (None, false, detail.clone()),
                    ClassifierError::Rejected { detail, .. } => (None, false, detail.clone()),
                };
                let until = self.on_failure(self.clock.now(), retry_at, permanent, detail);
                warn!(%until, %error, "classifier paused after a failure");
                Err(GateError::Classifier(error))
            }
        }
    }

    /// The pause end, only when in the future.
    pub fn paused_until(&self) -> Option<DateTime<Utc>> {
        self.pause().map(|pause| pause.until)
    }

    /// The running pause with its cause, only while it is in the future.
    pub fn pause(&self) -> Option<Pause> {
        let now = self.clock.now();
        let state = self.pause.lock().unwrap();
        let until = state.paused_until.filter(|until| *until > now)?;
        Some(Pause {
            until,
            permanent: state.permanent,
            detail: state.detail.clone(),
        })
    }

    /// The use of the subscription, without the periods that ended: their
    /// use is unknown until the next call. `None` when none is left.
    pub fn subscription_usage(&self) -> Option<SubscriptionUsage> {
        let now = self.clock.now();
        let mut usage = self.classifier.subscription_usage()?;
        usage.windows.retain(|window| window.resets_at > now);
        (!usage.windows.is_empty()).then_some(usage)
    }

    pub fn budget(&self) -> Budget {
        self.budget
    }

    /// Whether the month's budget is spent, read only: nothing is
    /// published or marked. `Ok(false)` without a limit, without reading.
    pub async fn budget_spent(&self) -> Result<bool, RepositoryError> {
        if self.budget.limit().is_none() {
            return Ok(false);
        }
        let spent = self.spend.spend(Month::of(self.clock.now())).await?;
        Ok(self.budget.level(spent.spent) == domain::BudgetLevel::Reached)
    }

    fn pause_end_after(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let state = self.pause.lock().unwrap();
        state.paused_until.filter(|until| *until > now)
    }

    /// Resets the backoff. A pause that a concurrent failure set and that
    /// is still running stays: only a past pause is cleared.
    fn on_success(&self, now: DateTime<Utc>) {
        let mut state = self.pause.lock().unwrap();
        state.delay = None;
        state.paused_until = state.paused_until.filter(|until| *until > now);
        if state.paused_until.is_none() {
            state.permanent = false;
            state.detail = None;
        }
    }

    /// Starts or extends the pause; returns its end.
    fn on_failure(
        &self,
        now: DateTime<Utc>,
        retry_at: Option<DateTime<Utc>>,
        permanent: bool,
        detail: String,
    ) -> DateTime<Utc> {
        let mut state = self.pause.lock().unwrap();
        let delay = next_delay(state.delay);
        state.delay = Some(delay);
        let end = pause_end(now, delay, retry_at);
        // A call that was already in flight must not shorten a pause.
        let until = state.paused_until.map_or(end, |existing| existing.max(end));
        state.paused_until = Some(until);
        state.permanent = permanent;
        state.detail = Some(detail);
        until
    }

    async fn check_budget(&self, now: DateTime<Utc>) -> Result<(), GateError> {
        if self.budget.limit().is_none() {
            return Ok(());
        }
        let month = Month::of(now);
        let spent = self.spend.spend(month).await.map_err(GateError::Storage)?;
        if self.budget.level(spent.spent) == domain::BudgetLevel::Reached {
            if spent.reached_at.is_none() {
                self.mark_and_publish(month, BudgetAlert::Reached, now)
                    .await;
            }
            return Err(GateError::OverBudget);
        }
        Ok(())
    }

    /// Adds the cost to the month of the end of the call and publishes the
    /// alerts it crossed. A storage error is logged: the answer is valid.
    async fn record(&self, cost: Cost) {
        let now = self.clock.now();
        let month = Month::of(now);
        let total = match self.spend.add(month, cost, now).await {
            Ok(total) => total,
            Err(err) => {
                error!(%err, "classifier spend not recorded");
                return;
            }
        };
        for alert in self.budget.level(total.spent).alerts() {
            let marked = match alert {
                BudgetAlert::Warning => total.warned_at.is_some(),
                BudgetAlert::Reached => total.reached_at.is_some(),
            };
            if !marked {
                self.mark_and_publish(month, *alert, now).await;
            }
        }
    }

    async fn mark_and_publish(&self, month: Month, alert: BudgetAlert, at: DateTime<Utc>) {
        match self.spend.mark(month, alert, at).await {
            Ok(true) => {
                info!(?alert, "classifier budget alert published");
                self.events.publish(Event::ClassifierBudget(alert));
            }
            Ok(false) => {}
            Err(err) => error!(%err, ?alert, "classifier budget mark not stored"),
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use chrono::TimeZone;
    use domain::{
        Classification, Color, EmailAddress, Language, NoAnswer, Priority, SpamConfidence, Tag,
        TagDescription, TagKey, TagName,
    };
    use ports::{MailToClassify, MonthSpend, Usage};

    use super::*;
    use crate::testing::{FixedClock, InMemoryClassifierSpend, RecordingBus, ScriptedClassifier};

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 4, 10, 0, 0).unwrap()
    }

    fn december() -> Month {
        Month::of(t0())
    }

    fn january() -> Month {
        Month::of(Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap())
    }

    fn request() -> ClassifyRequest {
        ClassifyRequest {
            mail: MailToClassify {
                sender: Some(EmailAddress::parse("alice@example.com").unwrap()),
                sender_name: Some("Alice".to_owned()),
                recipients: vec![],
                received_at: t0(),
                subject: "Invented subject".to_owned(),
                has_unsubscribe: false,
                body: "Invented body.".to_owned(),
            },
            tags: vec![Tag {
                key: TagKey::from_stored("work").unwrap(),
                name: Some(TagName::parse("Work").unwrap()),
                description: Some(TagDescription::parse("Invented description.").unwrap()),
                color: Color::default_color(),
            }],
            language: Language::En,
        }
    }

    fn usage_of(cost: Option<u64>, billing: Billing) -> Usage {
        Usage {
            input_tokens: 10,
            output_tokens: 5,
            served_model: None,
            billing,
            cost: cost.map(Cost::from_nanodollars),
        }
    }

    fn usage(cost: u64, billing: Billing) -> Usage {
        usage_of(Some(cost), billing)
    }

    fn classified(cost: u64) -> Result<ClassifierOutcome, ClassifierError> {
        let request = request();
        Ok(ClassifierOutcome::Classified {
            classification: Classification {
                category: request.tags[0].key.clone(),
                priority: Priority::Normal,
                needs_reply: false,
                is_phishing: false,
                spam_confidence: SpamConfidence::clamped(0),
                summary: "Invented summary.".to_owned(),
                reason: "Invented reason.".to_owned(),
            },
            usage: usage(cost, Billing::Api),
        })
    }

    fn no_answer(cost: u64) -> Result<ClassifierOutcome, ClassifierError> {
        Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Refused,
            usage: usage(cost, Billing::Api),
        })
    }

    fn rejected(usage: Option<Usage>) -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Rejected {
            detail: "unreadable".to_owned(),
            usage,
        })
    }

    fn unavailable(retry_at: Option<DateTime<Utc>>) -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Unavailable {
            detail: "overloaded".to_owned(),
            retry_at,
            permanent: false,
        })
    }

    fn failed() -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Failed {
            detail: "boom".to_owned(),
        })
    }

    struct Fixture {
        gate: ClassifierGate,
        clock: Arc<FixedClock>,
        classifier: Arc<ScriptedClassifier>,
        spend: Arc<InMemoryClassifierSpend>,
        bus: Arc<RecordingBus>,
    }

    fn fixture_with(budget: Budget) -> Fixture {
        let clock = Arc::new(FixedClock::new(t0()));
        let classifier = Arc::new(ScriptedClassifier::new());
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let bus = Arc::new(RecordingBus::new());
        let gate = ClassifierGate::new(
            classifier.clone(),
            clock.clone(),
            spend.clone(),
            bus.clone(),
            budget,
        );
        Fixture {
            gate,
            clock,
            classifier,
            spend,
            bus,
        }
    }

    fn fixture() -> Fixture {
        fixture_with(Budget::from_dollars(1).unwrap())
    }

    fn seed(f: &Fixture, month: Month, nanos: u64) {
        f.spend.set(
            month,
            MonthSpend {
                spent: Cost::from_nanodollars(nanos),
                ..MonthSpend::default()
            },
        );
    }

    fn minutes(n: i64) -> TimeDelta {
        TimeDelta::minutes(n)
    }

    fn warning() -> BudgetAlert {
        BudgetAlert::Warning
    }

    fn reached() -> BudgetAlert {
        BudgetAlert::Reached
    }

    fn alerts(f: &Fixture) -> Vec<BudgetAlert> {
        f.bus
            .events()
            .into_iter()
            .map(|event| match event {
                Event::ClassifierBudget(alert) => alert,
                other => panic!("unexpected event {other:?}"),
            })
            .collect()
    }

    #[tokio::test]
    async fn records_the_cost_of_every_answer() {
        let f = fixture();
        f.classifier.push(classified(100));
        f.classifier.push(no_answer(200));
        f.classifier.push(rejected(Some(usage(300, Billing::Api))));
        assert!(f.gate.classify(&request()).await.is_ok());
        assert!(f.gate.classify(&request()).await.is_ok());
        assert!(matches!(
            f.gate.classify(&request()).await,
            Err(GateError::Classifier(ClassifierError::Rejected { .. }))
        ));
        assert_eq!(f.spend.get(december()).spent, Cost::from_nanodollars(600));
    }

    #[tokio::test]
    async fn records_nothing_without_an_api_cost() {
        let f = fixture();
        f.classifier.push(rejected(None));
        f.classifier.push(Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Refused,
            usage: usage_of(None, Billing::Api),
        }));
        f.classifier.push(Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Refused,
            usage: usage(500, Billing::Subscription),
        }));
        for _ in 0..3 {
            let _ = f.gate.classify(&request()).await;
        }
        // Only the three pre-check reads.
        assert_eq!(f.spend.calls(), 3);
        assert_eq!(f.spend.get(december()).spent, Cost::from_nanodollars(0));
    }

    #[tokio::test]
    async fn unavailable_pauses_and_blocks_calls() {
        let f = fixture();
        f.classifier.push(unavailable(None));
        assert!(matches!(
            f.gate.classify(&request()).await,
            Err(GateError::Classifier(ClassifierError::Unavailable { .. }))
        ));
        let until = t0() + minutes(1);
        assert_eq!(f.gate.paused_until(), Some(until));
        match f.gate.classify(&request()).await {
            Err(GateError::Paused { until: got }) => assert_eq!(got, until),
            other => panic!("expected Paused, got {other:?}"),
        }
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn delays_grow_to_the_cap() {
        let f = fixture();
        let mut seen = vec![];
        for _ in 0..7 {
            f.classifier.push(unavailable(None));
            let _ = f.gate.classify(&request()).await;
            let until = f.gate.paused_until().expect("paused");
            seen.push((until - f.clock.now()).num_minutes());
            f.clock.set(until);
        }
        assert_eq!(seen, vec![1, 2, 4, 8, 16, 30, 30]);
    }

    #[tokio::test]
    async fn retry_at_wins_without_changing_the_sequence() {
        let f = fixture();
        f.classifier
            .push(unavailable(Some(t0() + TimeDelta::hours(3))));
        let _ = f.gate.classify(&request()).await;
        assert_eq!(f.gate.paused_until(), Some(t0() + TimeDelta::hours(3)));
        f.clock.advance(TimeDelta::hours(3));
        f.classifier.push(unavailable(None));
        let _ = f.gate.classify(&request()).await;
        assert_eq!(f.gate.paused_until(), Some(f.clock.now() + minutes(2)));
    }

    #[tokio::test]
    async fn failed_pauses_rejected_does_not() {
        let f = fixture();
        f.classifier.push(rejected(None));
        let _ = f.gate.classify(&request()).await;
        assert_eq!(f.gate.paused_until(), None);
        f.classifier.push(failed());
        let _ = f.gate.classify(&request()).await;
        assert_eq!(f.gate.paused_until(), Some(t0() + minutes(1)));
    }

    #[tokio::test]
    async fn success_resets_the_delay() {
        let f = fixture();
        f.classifier.push(unavailable(None));
        let _ = f.gate.classify(&request()).await;
        f.clock.advance(minutes(1));
        f.classifier.push(unavailable(None));
        let _ = f.gate.classify(&request()).await;
        assert_eq!(f.gate.paused_until(), Some(f.clock.now() + minutes(2)));
        f.clock.advance(minutes(2));
        f.classifier.push(classified(1));
        assert!(f.gate.classify(&request()).await.is_ok());
        assert_eq!(f.gate.paused_until(), None);
        f.classifier.push(unavailable(None));
        let _ = f.gate.classify(&request()).await;
        assert_eq!(f.gate.paused_until(), Some(f.clock.now() + minutes(1)));
    }

    #[tokio::test]
    async fn missing_api_key_pauses() {
        let f = fixture();
        f.classifier.push(Err(ClassifierError::Unavailable {
            detail: "anthropic_api_key_missing".to_owned(),
            retry_at: None,
            permanent: true,
        }));
        let _ = f.gate.classify(&request()).await;
        assert_eq!(f.gate.paused_until(), Some(t0() + minutes(1)));
    }

    fn unavailable_with(
        detail: &str,
        permanent: bool,
    ) -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Unavailable {
            detail: detail.to_owned(),
            retry_at: None,
            permanent,
        })
    }

    #[tokio::test]
    async fn permanent_error_pauses_with_its_cause() {
        let f = fixture();
        f.classifier.push(unavailable_with("http 401", true));
        let _ = f.gate.classify(&request()).await;
        let pause = f.gate.pause().unwrap();
        assert!(pause.permanent);
        assert_eq!(pause.detail.as_deref(), Some("http 401"));
        assert_eq!(pause.until, t0() + minutes(1));
    }

    #[tokio::test]
    async fn later_transient_failure_makes_the_pause_transient() {
        let f = fixture();
        f.classifier.push(unavailable_with("http 401", true));
        let _ = f.gate.classify(&request()).await;
        f.clock.advance(minutes(1));
        f.classifier.push(unavailable_with("http 529", false));
        let _ = f.gate.classify(&request()).await;
        let pause = f.gate.pause().unwrap();
        assert!(!pause.permanent);
        assert_eq!(pause.detail.as_deref(), Some("http 529"));
    }

    #[tokio::test]
    async fn success_after_the_pause_clears_the_cause() {
        let f = fixture();
        f.classifier.push(unavailable_with("http 401", true));
        let _ = f.gate.classify(&request()).await;
        f.clock.advance(minutes(1));
        f.classifier.push(classified(1));
        f.gate.classify(&request()).await.unwrap();
        assert_eq!(f.gate.pause(), None);
        let state = f.gate.pause.lock().unwrap();
        assert!(!state.permanent);
        assert_eq!(state.detail, None);
    }

    #[test]
    fn success_during_a_running_pause_keeps_its_cause() {
        let f = fixture();
        let now = t0();
        f.gate.on_failure(now, None, true, "http 403".into());
        f.gate.on_success(now);
        let pause = f.gate.pause().unwrap();
        assert!(pause.permanent);
        assert_eq!(pause.detail.as_deref(), Some("http 403"));
    }

    #[tokio::test]
    async fn failed_pause_is_transient() {
        let f = fixture();
        f.classifier.push(unavailable_with("http 401", true));
        let _ = f.gate.classify(&request()).await;
        f.clock.advance(minutes(1));
        f.classifier.push(failed());
        let _ = f.gate.classify(&request()).await;
        let pause = f.gate.pause().unwrap();
        assert!(!pause.permanent);
        assert_eq!(pause.detail.as_deref(), Some("boom"));
    }

    #[test]
    fn concurrent_failure_keeps_the_longer_pause() {
        let f = fixture();
        let now = t0();
        f.gate
            .on_failure(now, Some(now + TimeDelta::hours(3)), false, "x".into());
        f.gate.on_failure(now, None, false, "x".into());
        assert_eq!(f.gate.paused_until(), Some(now + TimeDelta::hours(3)));
    }

    #[tokio::test]
    async fn crossing_80_then_100_publishes_each_once() {
        let f = fixture();
        seed(&f, december(), 700_000_000);
        f.classifier.push(classified(100_000_000));
        f.classifier.push(classified(100_000_000));
        f.classifier.push(classified(200_000_000));
        f.gate.classify(&request()).await.unwrap();
        assert_eq!(alerts(&f), vec![warning()]);
        f.gate.classify(&request()).await.unwrap();
        assert_eq!(alerts(&f), vec![warning()]);
        f.gate.classify(&request()).await.unwrap();
        assert_eq!(alerts(&f), vec![warning(), reached()]);
        assert!(matches!(
            f.gate.classify(&request()).await,
            Err(GateError::OverBudget)
        ));
        assert_eq!(f.classifier.requests().len(), 3);
        assert_eq!(alerts(&f), vec![warning(), reached()]);
    }

    #[tokio::test]
    async fn one_call_can_publish_both() {
        let f = fixture();
        seed(&f, december(), 700_000_000);
        f.classifier.push(classified(400_000_000));
        f.gate.classify(&request()).await.unwrap();
        assert_eq!(alerts(&f), vec![warning(), reached()]);
    }

    #[tokio::test]
    async fn over_budget_at_start_publishes_reached_once() {
        let f = fixture();
        seed(&f, december(), 2_000_000_000);
        for _ in 0..2 {
            assert!(matches!(
                f.gate.classify(&request()).await,
                Err(GateError::OverBudget)
            ));
        }
        assert_eq!(alerts(&f), vec![reached()]);
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn marks_already_set_are_not_published() {
        let f = fixture();
        f.spend.set(
            december(),
            MonthSpend {
                spent: Cost::from_nanodollars(700_000_000),
                warned_at: Some(t0()),
                reached_at: None,
            },
        );
        f.classifier.push(classified(100_000_000));
        f.gate.classify(&request()).await.unwrap();
        assert!(alerts(&f).is_empty());
    }

    #[tokio::test]
    async fn new_month_starts_from_zero() {
        let f = fixture();
        seed(&f, december(), 700_000_000);
        f.classifier.push(classified(400_000_000));
        f.gate.classify(&request()).await.unwrap();
        assert!(matches!(
            f.gate.classify(&request()).await,
            Err(GateError::OverBudget)
        ));
        f.clock
            .set(Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap());
        seed(&f, january(), 700_000_000);
        f.classifier.push(classified(100_000_000));
        f.gate.classify(&request()).await.unwrap();
        assert_eq!(alerts(&f), vec![warning(), reached(), warning()]);
    }

    struct SlowClassifier {
        clock: Arc<FixedClock>,
    }

    #[async_trait]
    impl Classifier for SlowClassifier {
        async fn classify(
            &self,
            _request: &ClassifyRequest,
        ) -> Result<ClassifierOutcome, ClassifierError> {
            self.clock
                .set(Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 1).unwrap());
            no_answer(100)
        }
    }

    #[tokio::test]
    async fn cost_lands_in_the_month_after_the_call() {
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 12, 31, 23, 59, 59).unwrap(),
        ));
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let gate = ClassifierGate::new(
            Arc::new(SlowClassifier {
                clock: clock.clone(),
            }),
            clock,
            spend.clone(),
            Arc::new(RecordingBus::new()),
            Budget::from_dollars(1).unwrap(),
        );
        gate.classify(&request()).await.unwrap();
        assert_eq!(spend.get(january()).spent, Cost::from_nanodollars(100));
        assert_eq!(spend.get(december()).spent, Cost::from_nanodollars(0));
    }

    #[tokio::test]
    async fn unlimited_never_refuses_and_still_records() {
        let f = fixture_with(Budget::Unlimited);
        seed(&f, december(), u64::MAX / 2);
        f.classifier.push(classified(100));
        f.gate.classify(&request()).await.unwrap();
        assert_eq!(f.spend.calls(), 1);
        assert_eq!(
            f.spend.get(december()).spent,
            Cost::from_nanodollars(u64::MAX / 2 + 100)
        );
        assert!(alerts(&f).is_empty());
    }

    #[tokio::test]
    async fn storage_error_before_the_call_defers() {
        let f = fixture();
        f.spend.fail_reads();
        f.classifier.push(classified(100));
        assert!(matches!(
            f.gate.classify(&request()).await,
            Err(GateError::Storage(_))
        ));
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn storage_error_after_the_call_keeps_the_answer() {
        let f = fixture();
        f.spend.fail_adds();
        f.classifier.push(classified(100));
        assert!(matches!(
            f.gate.classify(&request()).await,
            Ok(ClassifierOutcome::Classified { .. })
        ));

        let f = fixture();
        seed(&f, december(), 700_000_000);
        f.spend.fail_marks();
        f.classifier.push(classified(200_000_000));
        assert!(matches!(
            f.gate.classify(&request()).await,
            Ok(ClassifierOutcome::Classified { .. })
        ));
        assert!(alerts(&f).is_empty());
    }

    #[tokio::test]
    async fn budget_spent_without_limit_reads_nothing() {
        let f = fixture_with(Budget::Unlimited);
        f.spend.fail_reads();
        assert!(!f.gate.budget_spent().await.unwrap());
        assert_eq!(f.spend.calls(), 0);
    }

    #[tokio::test]
    async fn budget_spent_below_the_limit() {
        let f = fixture();
        seed(&f, december(), 999_999_999);
        assert!(!f.gate.budget_spent().await.unwrap());
        assert_eq!(f.spend.calls(), 1);
    }

    #[tokio::test]
    async fn budget_spent_at_the_limit() {
        let f = fixture();
        seed(&f, december(), 1_000_000_000);
        assert!(f.gate.budget_spent().await.unwrap());
        // One read: no mark, no event.
        assert_eq!(f.spend.calls(), 1);
        assert_eq!(f.spend.get(december()).reached_at, None);
        assert!(alerts(&f).is_empty());
    }

    #[tokio::test]
    async fn budget_spent_storage_error() {
        let f = fixture();
        f.spend.fail_reads();
        assert!(f.gate.budget_spent().await.is_err());
    }

    #[tokio::test]
    async fn mark_error_still_refuses() {
        let f = fixture();
        seed(&f, december(), 2_000_000_000);
        f.spend.fail_marks();
        assert!(matches!(
            f.gate.classify(&request()).await,
            Err(GateError::OverBudget)
        ));
        assert!(f.classifier.requests().is_empty());
        assert!(alerts(&f).is_empty());
    }

    #[test]
    fn success_in_flight_keeps_a_future_pause() {
        let f = fixture();
        let now = t0();
        f.gate
            .on_failure(now, Some(now + TimeDelta::hours(3)), false, "x".into());
        f.gate.on_success(now);
        assert_eq!(f.gate.paused_until(), Some(now + TimeDelta::hours(3)));
        // The delay was reset: the next failure after the pause lasts 1 min.
        let later = now + TimeDelta::hours(3);
        f.gate.on_failure(later, None, false, "x".into());
        assert_eq!(f.gate.paused_until(), Some(later + minutes(1)));
    }

    #[test]
    fn success_clears_a_past_pause() {
        let f = fixture();
        f.gate.on_failure(t0(), None, false, "x".into());
        f.gate.on_success(t0() + minutes(5));
        assert_eq!(f.gate.paused_until(), None);
    }

    struct PausingClassifier {
        gate: std::sync::OnceLock<Arc<ClassifierGate>>,
        until: DateTime<Utc>,
    }

    #[async_trait]
    impl Classifier for PausingClassifier {
        async fn classify(
            &self,
            _request: &ClassifyRequest,
        ) -> Result<ClassifierOutcome, ClassifierError> {
            // Another call fails while this one is in flight.
            self.gate
                .get()
                .unwrap()
                .on_failure(t0(), Some(self.until), false, "x".into());
            classified(1)
        }
    }

    #[tokio::test]
    async fn a_success_after_a_concurrent_failure_keeps_the_pause() {
        let clock = Arc::new(FixedClock::new(t0()));
        let until = t0() + TimeDelta::hours(3);
        let classifier = Arc::new(PausingClassifier {
            gate: std::sync::OnceLock::new(),
            until,
        });
        let gate = Arc::new(ClassifierGate::new(
            classifier.clone(),
            clock,
            Arc::new(InMemoryClassifierSpend::new()),
            Arc::new(RecordingBus::new()),
            Budget::from_dollars(1).unwrap(),
        ));
        classifier.gate.set(gate.clone()).ok();
        assert!(gate.classify(&request()).await.is_ok());
        assert_eq!(gate.paused_until(), Some(until));
    }

    #[tokio::test]
    async fn rejected_and_no_answer_reset_the_delay() {
        for reset in [rejected(None), no_answer(1)] {
            let f = fixture();
            f.classifier.push(unavailable(None));
            let _ = f.gate.classify(&request()).await;
            f.clock.advance(minutes(1));
            f.classifier.push(unavailable(None));
            let _ = f.gate.classify(&request()).await;
            assert_eq!(f.gate.paused_until(), Some(f.clock.now() + minutes(2)));
            f.clock.advance(minutes(2));
            f.classifier.push(reset);
            let _ = f.gate.classify(&request()).await;
            f.classifier.push(unavailable(None));
            let _ = f.gate.classify(&request()).await;
            assert_eq!(f.gate.paused_until(), Some(f.clock.now() + minutes(1)));
        }
    }

    #[tokio::test]
    async fn pause_is_checked_before_the_budget() {
        let f = fixture();
        seed(&f, december(), 2_000_000_000);
        f.gate.on_failure(t0(), None, false, "x".into());
        match f.gate.classify(&request()).await {
            Err(GateError::Paused { until }) => assert_eq!(until, t0() + minutes(1)),
            other => panic!("expected Paused, got {other:?}"),
        }
        assert_eq!(f.spend.calls(), 0);
        assert!(alerts(&f).is_empty());
    }

    #[tokio::test]
    async fn over_budget_with_reached_mark_set_does_not_mark_again() {
        let f = fixture();
        f.spend.set(
            december(),
            MonthSpend {
                spent: Cost::from_nanodollars(2_000_000_000),
                warned_at: Some(t0()),
                reached_at: Some(t0()),
            },
        );
        assert!(matches!(
            f.gate.classify(&request()).await,
            Err(GateError::OverBudget)
        ));
        assert_eq!(f.spend.calls(), 1);
    }

    #[tokio::test]
    async fn warned_mark_set_does_not_mark_again() {
        let f = fixture();
        f.spend.set(
            december(),
            MonthSpend {
                spent: Cost::from_nanodollars(850_000_000),
                warned_at: Some(t0()),
                reached_at: None,
            },
        );
        f.classifier.push(classified(1_000));
        f.gate.classify(&request()).await.unwrap();
        // The read and the add, no mark.
        assert_eq!(f.spend.calls(), 2);
    }

    struct SlowFailingClassifier {
        clock: Arc<FixedClock>,
    }

    #[async_trait]
    impl Classifier for SlowFailingClassifier {
        async fn classify(
            &self,
            _request: &ClassifyRequest,
        ) -> Result<ClassifierOutcome, ClassifierError> {
            self.clock.advance(TimeDelta::seconds(10));
            unavailable(None)
        }
    }

    #[tokio::test]
    async fn failure_pause_starts_after_the_call() {
        let clock = Arc::new(FixedClock::new(t0()));
        let gate = ClassifierGate::new(
            Arc::new(SlowFailingClassifier {
                clock: clock.clone(),
            }),
            clock,
            Arc::new(InMemoryClassifierSpend::new()),
            Arc::new(RecordingBus::new()),
            Budget::from_dollars(1).unwrap(),
        );
        let _ = gate.classify(&request()).await;
        assert_eq!(
            gate.paused_until(),
            Some(t0() + TimeDelta::seconds(10) + minutes(1))
        );
    }
}
