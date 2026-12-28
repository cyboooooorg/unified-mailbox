//! [`Classifier`]: classifies one mail, whatever model answers.
//!
//! Nothing here is specific to a provider: the Claude API, the Claude Code
//! CLI and an OpenAI-compatible server implement the same port. Token usage
//! and cost live here, not in `domain`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{Classification, EmailAddress, Language, NoAnswer, Tag};
use thiserror::Error;

/// How a classifier call is paid for. Codes are the storage codes of
/// `mails.billing`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Billing {
    /// Billed per token by the provider's API.
    Api,
    /// Covered by a subscription: no cost per call.
    Subscription,
}

impl Billing {
    pub fn as_code(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Subscription => "subscription",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "api" => Some(Self::Api),
            "subscription" => Some(Self::Subscription),
            _ => None,
        }
    }
}

pub use domain::Cost;

/// What one classifier call used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The model that actually answered, when the backend says (it may
    /// differ from the configured one).
    pub served_model: Option<String>,
    pub billing: Billing,
    /// Priced by the adapter on the served model; `None` when the backend
    /// has no price, such as a local model.
    pub cost: Option<Cost>,
}

/// The parts of a mail the classifier sees. Mail content is untrusted
/// data: the adapter fences it in the prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailToClassify {
    pub sender: Option<EmailAddress>,
    pub sender_name: Option<String>,
    pub recipients: Vec<EmailAddress>,
    pub received_at: DateTime<Utc>,
    pub subject: String,
    /// Whether the mail carries an unsubscribe link.
    pub has_unsubscribe: bool,
    /// Plain text, whole: the adapter cuts it to its configured length.
    pub body: String,
}

/// One classification request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifyRequest {
    pub mail: MailToClassify,
    /// The live tags: the answer must name one of their keys.
    pub tags: Vec<Tag>,
    /// The language `summary` and `reason` are written in.
    pub language: Language,
}

/// What a classifier returns when the call itself worked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClassifierOutcome {
    /// Built with `Classification::from_answer` against `request.tags`,
    /// never field by field: that check is what keeps a category outside
    /// the live tags from reaching the caller.
    Classified {
        classification: Classification,
        usage: Usage,
    },
    /// Refused or truncated: stored as `Category::Unknown` by the caller.
    /// The tokens were used all the same.
    NoAnswer { kind: NoAnswer, usage: Usage },
}

/// Why a classifier call failed. `detail` is for logs: it never holds
/// mail content or a secret.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ClassifierError {
    /// The mail's fault (unreadable answer, category outside the tags,
    /// request refused as invalid): retrying will not help. `usage` is set
    /// when the service answered, since those tokens were billed.
    #[error("classifier rejected the mail: {detail}")]
    Rejected {
        detail: String,
        usage: Option<Usage>,
    },
    /// The service's fault (network, rate limit, overload, credentials,
    /// usage limit): the mail is not counted and is tried again later,
    /// not before `retry_at` when the service says when it comes back.
    #[error("classifier unavailable: {detail}")]
    Unavailable {
        detail: String,
        retry_at: Option<DateTime<Utc>>,
        /// The condition will not pass by itself (the key, the account or
        /// the credit must change); the gate pauses either way.
        permanent: bool,
    },
    /// Anything else: the caller counts it against the mail.
    #[error("classifier failed: {detail}")]
    Failed { detail: String },
}

/// A period a subscription limits the use of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UsageWindowKind {
    FiveHour,
    SevenDay,
}

/// How much of one period's limit is used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UsageWindow {
    pub kind: UsageWindowKind,
    /// 0 to 1, or more past the limit.
    pub utilization: f64,
    /// When the period ends and the use starts again from 0.
    pub resets_at: DateTime<Utc>,
}

/// What the service last said of the subscription's use.
#[derive(Clone, Debug, PartialEq)]
pub struct SubscriptionUsage {
    pub observed_at: DateTime<Utc>,
    /// At most one for each kind, in the order of the kinds.
    pub windows: Vec<UsageWindow>,
}

/// Classifies one mail. The code decides every action from the result;
/// the model never triggers one.
#[async_trait]
pub trait Classifier: Send + Sync {
    async fn classify(
        &self,
        request: &ClassifyRequest,
    ) -> Result<ClassifierOutcome, ClassifierError>;

    /// The use of the subscription as the last calls told it, kept in
    /// memory; it may hold periods that ended since. `None` until a call
    /// tells it, and always for a service billed by the token.
    fn subscription_usage(&self) -> Option<SubscriptionUsage> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn billing_codes_round_trip() {
        for billing in [Billing::Api, Billing::Subscription] {
            assert_eq!(Billing::from_code(billing.as_code()), Some(billing));
        }
        assert_eq!(Billing::Api.as_code(), "api");
        assert_eq!(Billing::Subscription.as_code(), "subscription");
        // Until batches exist.
        assert_eq!(Billing::from_code("batch"), None);
    }

    #[test]
    fn cost_keeps_nanodollars() {
        assert_eq!(Cost::from_nanodollars(100).nanodollars(), 100);
    }
}
