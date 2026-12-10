//! The classifier step shared by [`super::ProcessMail`] and the label
//! check of a full resync: the request built from a fetched mail, the
//! call through the gate, and the audit entry of a classification.

use chrono::{DateTime, Utc};
use domain::{
    AccountId, Actor, AiOutcome, AuditAction, AuditEntry, AuditValue, Category, Changes,
    Classification, ClassifierIdentity, Language, ProviderMailId, Resource, Tag, TagKey,
};
use ports::{
    ClassifierError, ClassifierOutcome, ClassifyRequest, FetchedMail, MailToClassify, StoredUsage,
    Usage,
};

use super::process_mail::DeferReason;
use crate::Deps;
use crate::classifier::{GateError, Verdict};

/// What the classifier step settled, before anything is stored.
pub(crate) struct Judgment {
    pub(crate) category: Option<Category>,
    pub(crate) outcome: AiOutcome,
    /// Set for a classified mail only: the one `decide` runs on.
    pub(crate) classification: Option<Classification>,
    /// Set whenever the classifier answered, even to refuse.
    pub(crate) usage: Option<Usage>,
}

impl Judgment {
    pub(crate) fn without_ai(outcome: AiOutcome) -> Judgment {
        Judgment {
            category: None,
            outcome,
            classification: None,
            usage: None,
        }
    }
}

pub(crate) enum Judged {
    Done(Judgment),
    Defer(DeferReason),
}

/// The request for `fetched`, with `body` already cut to what is kept.
pub(crate) fn classify_request(
    fetched: &FetchedMail,
    body: String,
    tags: Vec<Tag>,
    language: Language,
) -> ClassifyRequest {
    let meta = &fetched.meta;
    ClassifyRequest {
        mail: MailToClassify {
            sender: meta.sender.clone(),
            sender_name: meta.sender_name.clone(),
            recipients: meta.recipients.clone(),
            received_at: meta.received_at,
            subject: meta.subject.clone(),
            has_unsubscribe: fetched.has_unsubscribe,
            body,
        },
        tags,
        language,
    }
}

/// Asks the classifier, through the gate, and maps its answer or its
/// failure to what is stored or deferred. `key` names the mail in the
/// per-mail failure count.
pub(crate) async fn judge(
    deps: &Deps,
    key: (AccountId, ProviderMailId),
    request: &ClassifyRequest,
) -> Judged {
    match deps.classifier.classify(request).await {
        Ok(ClassifierOutcome::Classified {
            classification,
            usage,
        }) => {
            deps.mail_failures.clear(&key);
            Judged::Done(Judgment {
                category: Some(Category::Tag(classification.category.clone())),
                outcome: AiOutcome::Classified,
                classification: Some(classification),
                usage: Some(usage),
            })
        }
        Ok(ClassifierOutcome::NoAnswer { kind, usage }) => {
            deps.mail_failures.clear(&key);
            Judged::Done(Judgment {
                category: Some(Category::Unknown),
                outcome: match kind {
                    domain::NoAnswer::Refused => AiOutcome::Refused,
                    domain::NoAnswer::Truncated => AiOutcome::Truncated,
                },
                classification: None,
                usage: Some(usage),
            })
        }
        Err(GateError::Paused { until }) => Judged::Defer(DeferReason::Paused { until }),
        Err(GateError::Storage(_)) => Judged::Defer(DeferReason::Storage),
        Err(GateError::OverBudget) => Judged::Done(Judgment::without_ai(AiOutcome::OverBudget)),
        Err(GateError::Classifier(error)) => match error {
            ClassifierError::Unavailable { .. } => Judged::Defer(DeferReason::Unavailable),
            ClassifierError::Rejected { usage, .. } => {
                deps.mail_failures.clear(&key);
                Judged::Done(Judgment {
                    usage,
                    ..Judgment::without_ai(AiOutcome::Rejected)
                })
            }
            ClassifierError::Failed { .. } => match deps.mail_failures.record(key) {
                Verdict::Retry => Judged::Defer(DeferReason::FailedRetry),
                Verdict::GiveUp => Judged::Done(Judgment::without_ai(AiOutcome::Failed)),
            },
        },
    }
}

/// The usage stored with a classification: the served model, else the
/// configured one.
pub(crate) fn stored_usage(identity: &ClassifierIdentity, usage: &Usage) -> StoredUsage {
    StoredUsage {
        model: usage
            .served_model
            .clone()
            .or_else(|| Some(identity.model.clone())),
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        billing: usage.billing,
    }
}

/// The `classified` entry of a classification: the category, and the
/// answer's fields when there is one.
pub(crate) fn classified_entry(
    at: DateTime<Utc>,
    actor: &Actor,
    meta: &domain::MailMeta,
    category: &Category,
    judgment: &Judgment,
) -> AuditEntry {
    let category_code = match category {
        Category::Tag(key) => key.as_str(),
        Category::Unknown => TagKey::RESERVED,
    };
    let mut fields = vec![("category", AuditValue::from(category_code))];
    if let Some(c) = &judgment.classification {
        fields.push(("priority", AuditValue::from(c.priority.as_code())));
        fields.push(("needs_reply", AuditValue::from(c.needs_reply)));
        fields.push(("is_phishing", AuditValue::from(c.is_phishing)));
        fields.push((
            "spam_confidence",
            AuditValue::from(i64::from(c.spam_confidence.get())),
        ));
    }
    AuditEntry::new(at, actor, Resource::Mail, AuditAction::Classified)
        .resource_label(meta.subject.clone())
        .account_id(meta.account)
        .changes(Changes::created(fields))
}
