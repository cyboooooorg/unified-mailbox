//! Maps a [`Run`] to the `Classifier` port's result.

use classifier_prompt::parse_answer;
use domain::{Classification, NoAnswer, Tag};
use ports::{Billing, ClassifierError, ClassifierOutcome, Usage};

use crate::stream::{ResultLine, Run};

fn unavailable(detail: String, retry_at: Option<chrono::DateTime<chrono::Utc>>) -> ClassifierError {
    ClassifierError::Unavailable {
        detail,
        retry_at,
        permanent: false,
    }
}

/// The key, the account or the credit must change: retrying cannot help.
fn permanent(detail: String) -> ClassifierError {
    ClassifierError::Unavailable {
        detail,
        retry_at: None,
        permanent: true,
    }
}

fn rejected(detail: &str) -> ClassifierError {
    ClassifierError::Rejected {
        detail: detail.into(),
        usage: None,
    }
}

fn usage_of(result: &ResultLine) -> Usage {
    let tokens = result.usage.as_ref();
    let input = tokens.map_or(0, |u| {
        u.input_tokens
            .saturating_add(u.cache_creation_input_tokens)
            .saturating_add(u.cache_read_input_tokens)
    });
    // The first model with the most output tokens: `max_by_key` keeps the
    // last of equals, so scan by hand.
    let mut served: Option<(&str, u64)> = None;
    for (name, tokens) in result.model_usage.iter().flat_map(|m| &m.0) {
        if served.is_none_or(|(_, best)| *tokens > best) {
            served = Some((name, *tokens));
        }
    }
    Usage {
        input_tokens: input,
        output_tokens: tokens.map_or(0, |u| u.output_tokens),
        served_model: served.map(|(name, _)| name.to_owned()),
        billing: Billing::Subscription,
        cost: None,
    }
}

/// Applies the mapping table from the `init` source row down; the rows
/// above it (token, spawn, timeout) belong to the process code.
pub(crate) fn outcome(run: Run, tags: &[Tag]) -> Result<ClassifierOutcome, ClassifierError> {
    if run.init_seen && run.api_key_source.as_deref() != Some("none") {
        return Err(permanent("claude_code_api_key_source".into()));
    }
    // Fail closed: without an `init` line, nothing shows the call was not
    // billed to an API key.
    if run.result.is_some() && !run.init_before_result {
        return Err(permanent("claude_code_api_key_source".into()));
    }
    let assistant_error = run.assistant_error.as_deref();
    if run.limit_rejected || assistant_error == Some("rate_limit") {
        return Err(unavailable("claude_code_usage_limit".into(), run.retry_at));
    }
    match assistant_error {
        Some("invalid_request") => return Err(rejected("claude_code_invalid_request")),
        Some(other @ ("authentication_failed" | "billing_error")) => {
            return Err(permanent(format!("claude_code_{other}")));
        }
        Some(other) => return Err(unavailable(format!("claude_code_{other}"), None)),
        None => {}
    }
    let Some(result) = run.result else {
        return Err(unavailable("claude_code_no_result".into(), None));
    };
    let subtype = result.subtype.as_deref().unwrap_or("unknown");
    if subtype == "success" && result.is_error {
        return Err(match result.api_error_status {
            Some(status @ (400 | 413 | 422)) => rejected(&format!("claude_code_api_{status}")),
            Some(status @ (401 | 403)) => permanent(format!("claude_code_api_{status}")),
            Some(status) => unavailable(format!("claude_code_api_{status}"), None),
            None => unavailable("claude_code_api_error".into(), None),
        });
    }
    let usage = usage_of(&result);
    let reject = |detail: &str| ClassifierError::Rejected {
        detail: detail.into(),
        usage: Some(usage.clone()),
    };
    match subtype {
        "success" => {}
        "error_during_execution" => {
            return Err(ClassifierError::Failed {
                detail: "claude_code_execution".into(),
            });
        }
        "error_max_structured_output_retries" | "error_max_turns" => {
            return Err(reject("claude_code_structured_output"));
        }
        other => {
            return Err(ClassifierError::Failed {
                detail: format!("claude_code_{other}"),
            });
        }
    }
    match result.stop_reason.as_deref() {
        Some("refusal") => {
            return Ok(ClassifierOutcome::NoAnswer {
                kind: NoAnswer::Refused,
                usage,
            });
        }
        Some("max_tokens") => {
            return Ok(ClassifierOutcome::NoAnswer {
                kind: NoAnswer::Truncated,
                usage,
            });
        }
        _ => {}
    }
    let Some(output) = &result.structured_output else {
        return Err(reject("claude_code_structured_output"));
    };
    let text =
        serde_json::to_string(output).map_err(|_| reject("claude_code_structured_output"))?;
    let answer = parse_answer(&text).map_err(|e| reject(&e.to_string()))?;
    let classification =
        Classification::from_answer(answer, tags).map_err(|e| reject(&e.to_string()))?;
    Ok(ClassifierOutcome::Classified {
        classification,
        usage,
    })
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use domain::{Color, NoAnswer, Tag, TagDescription, TagKey, TagName};
    use ports::{Billing, ClassifierError, ClassifierOutcome, Usage};

    use super::outcome;
    use crate::stream::{Run, Step};

    fn tags() -> Vec<Tag> {
        ["newsletter", "spam"]
            .iter()
            .map(|key| {
                Tag::new(
                    TagKey::from_stored(key).unwrap(),
                    Some(TagName::parse(key).unwrap()),
                    Some(TagDescription::parse("Invented description.").unwrap()),
                    Color::default_color(),
                )
                .unwrap()
            })
            .collect()
    }

    fn run_of(text: &str) -> (Run, Vec<Step>) {
        let mut run = Run::default();
        let steps = text.lines().map(|line| run.push(line)).collect();
        (run, steps)
    }

    fn result_of(text: &str) -> Result<ClassifierOutcome, ClassifierError> {
        outcome(run_of(text).0, &tags())
    }

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../tests/fixtures/", $name, ".jsonl"))
        };
    }

    fn unavailable(text: &str) -> (String, Option<chrono::DateTime<Utc>>) {
        let (detail, retry_at, _) = unavailable_full(text);
        (detail, retry_at)
    }

    fn unavailable_full(text: &str) -> (String, Option<chrono::DateTime<Utc>>, bool) {
        match result_of(text) {
            Err(ClassifierError::Unavailable {
                detail,
                retry_at,
                permanent,
            }) => (detail, retry_at, permanent),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn permanent_errors() {
        for (text, detail) in [
            (
                fixture!("authentication_failed"),
                "claude_code_authentication_failed",
            ),
            (fixture!("billing_error"), "claude_code_billing_error"),
            (fixture!("api_error_401"), "claude_code_api_401"),
            (fixture!("api_error_403"), "claude_code_api_403"),
            (fixture!("api_key_source"), "claude_code_api_key_source"),
        ] {
            assert_eq!(
                unavailable_full(text),
                (detail.into(), None, true),
                "{detail}"
            );
        }
    }

    #[test]
    fn transient_errors() {
        for text in [
            fixture!("limit_rejected_with_reset"),
            fixture!("assistant_rate_limit_without_event"),
            fixture!("api_error_529"),
            fixture!("api_error_without_status"),
            fixture!("no_result"),
        ] {
            assert!(!unavailable_full(text).2, "{text}");
        }
    }

    fn rejected(text: &str) -> (String, Option<Usage>) {
        match result_of(text) {
            Err(ClassifierError::Rejected { detail, usage }) => (detail, usage),
            other => panic!("expected Rejected, got {other:?}"),
        }
    }

    fn failed(text: &str) -> String {
        match result_of(text) {
            Err(ClassifierError::Failed { detail }) => detail,
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    fn classified(text: &str) -> (domain::Classification, Usage) {
        match result_of(text) {
            Ok(ClassifierOutcome::Classified {
                classification,
                usage,
            }) => (classification, usage),
            other => panic!("expected Classified, got {other:?}"),
        }
    }

    #[test]
    fn classification() {
        let (classification, usage) = classified(fixture!("classification"));
        assert_eq!(classification.category.as_str(), "newsletter");
        assert_eq!(classification.spam_confidence.get(), 100);
        assert_eq!(usage.input_tokens, 950);
        assert_eq!(usage.output_tokens, 40);
        assert_eq!(usage.served_model.as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(usage.billing, Billing::Subscription);
        assert_eq!(usage.cost, None);
    }

    /// The shape the real CLI 2.1.334 produced on a subscription
    /// (content invented): a `StructuredOutput` tool call, its tool
    /// result, an `allowed` rate-limit event, then a result whose
    /// `stop_reason` is `tool_use`, with nested usage objects.
    #[test]
    fn classification_in_the_real_cli_shape() {
        let (classification, usage) = classified(fixture!("cli_2_1_334_classification"));
        assert_eq!(classification.category.as_str(), "newsletter");
        assert_eq!(classification.spam_confidence.get(), 3);
        assert_eq!(usage.input_tokens, 1861);
        assert_eq!(usage.output_tokens, 256);
        assert_eq!(usage.served_model.as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(usage.billing, Billing::Subscription);
        assert_eq!(usage.cost, None);
    }

    #[test]
    fn refusal_and_truncation_keep_usage() {
        match result_of(fixture!("refusal")) {
            Ok(ClassifierOutcome::NoAnswer { kind, usage }) => {
                assert_eq!(kind, NoAnswer::Refused);
                assert_eq!(usage.output_tokens, 40);
            }
            other => panic!("{other:?}"),
        }
        match result_of(fixture!("max_tokens")) {
            Ok(ClassifierOutcome::NoAnswer { kind, usage }) => {
                assert_eq!(kind, NoAnswer::Truncated);
                assert_eq!(usage.input_tokens, 950);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn exhausted_subtypes_are_rejected_with_usage() {
        for text in [
            fixture!("structured_retries_exhausted"),
            fixture!("max_turns"),
        ] {
            let (detail, usage) = rejected(text);
            assert_eq!(detail, "claude_code_structured_output");
            assert_eq!(usage.unwrap().output_tokens, 40);
        }
    }

    #[test]
    fn unusable_answers_are_rejected_with_usage() {
        let cases = [
            (
                fixture!("success_without_structured_output"),
                "claude_code_structured_output",
            ),
            (
                fixture!("category_outside_tags"),
                "classifier_unknown_category",
            ),
            (fixture!("extra_field"), "classifier_answer_shape"),
            (fixture!("unknown_priority"), "classifier_unknown_priority"),
        ];
        for (text, code) in cases {
            let (detail, usage) = rejected(text);
            assert_eq!(detail, code);
            assert_eq!(usage.unwrap().input_tokens, 950);
        }
    }

    #[test]
    fn usage_limit() {
        let reset = Utc.with_ymd_and_hms(2026, 12, 5, 15, 0, 0).unwrap();
        assert_eq!(
            unavailable(fixture!("limit_rejected_with_reset")),
            ("claude_code_usage_limit".into(), Some(reset))
        );
        assert_eq!(
            unavailable(fixture!("limit_rejected_without_reset")),
            ("claude_code_usage_limit".into(), None)
        );
        assert_eq!(
            unavailable(fixture!("assistant_rate_limit_without_event")),
            ("claude_code_usage_limit".into(), None)
        );
    }

    #[test]
    fn warning_then_classification() {
        classified(fixture!("warning_then_classification"));
    }

    #[test]
    fn assistant_errors() {
        assert_eq!(
            rejected(fixture!("invalid_request")),
            ("claude_code_invalid_request".into(), None)
        );
        assert_eq!(
            unavailable(fixture!("authentication_failed")),
            ("claude_code_authentication_failed".into(), None)
        );
    }

    #[test]
    fn api_errors() {
        for (text, code) in [
            (fixture!("api_error_400"), "claude_code_api_400"),
            (fixture!("api_error_413"), "claude_code_api_413"),
            (fixture!("api_error_422"), "claude_code_api_422"),
        ] {
            assert_eq!(rejected(text), (code.into(), None));
        }
        assert_eq!(
            unavailable(fixture!("api_error_529")),
            ("claude_code_api_529".into(), None)
        );
        assert_eq!(
            unavailable(fixture!("api_error_without_status")),
            ("claude_code_api_error".into(), None)
        );
    }

    #[test]
    fn error_subtypes() {
        assert_eq!(
            failed(fixture!("error_during_execution")),
            "claude_code_execution"
        );
        assert_eq!(
            failed(fixture!("unknown_error_subtype")),
            "claude_code_error_something"
        );
    }

    #[test]
    fn no_result() {
        assert_eq!(
            unavailable(fixture!("no_result")),
            ("claude_code_no_result".into(), None)
        );
    }

    #[test]
    fn api_key_source() {
        let (run, steps) = run_of(fixture!("api_key_source"));
        assert!(matches!(steps[0], Step::Stop));
        assert_eq!(
            unavailable_of(run),
            ("claude_code_api_key_source".into(), None)
        );
        let absent = r#"{"type":"system","subtype":"init","model":"claude-haiku-5-5"}"#;
        let (run, steps) = run_of(absent);
        assert!(matches!(steps[0], Step::Stop));
        assert_eq!(
            unavailable_of(run),
            ("claude_code_api_key_source".into(), None)
        );
        let (_, steps) = run_of(fixture!("no_result"));
        assert!(matches!(steps[0], Step::Continue));
    }

    fn unavailable_of(run: Run) -> (String, Option<chrono::DateTime<Utc>>) {
        match outcome(run, &tags()) {
            Err(ClassifierError::Unavailable {
                detail, retry_at, ..
            }) => (detail, retry_at),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn noise_ignored() {
        let text = format!(
            "not json at all\n{}{{\"type\":\"user\"}}\n{}",
            fixture!("no_result"),
            fixture!("classification").lines().nth(1).unwrap()
        );
        let (_, usage) = classified(&text);
        assert_eq!(usage.input_tokens, 950);
    }

    #[test]
    fn served_model_and_usage_absent() {
        let (_, usage) = classified(fixture!("no_model_usage"));
        assert_eq!(usage.served_model, None);
        assert_eq!(usage.input_tokens, 950);
        let (_, usage) = classified(fixture!("no_usage"));
        assert_eq!((usage.input_tokens, usage.output_tokens), (0, 0));
    }

    #[test]
    fn served_model_tie_takes_first_in_key_order() {
        let text = r#"{"type":"system","subtype":"init","apiKeySource":"none"}
{"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","structured_output":{"category":"spam","priority":"low","needs_reply":false,"is_phishing":false,"spam_confidence":50,"summary":"s","reason":"r"},"modelUsage":{"zeta-model":{"outputTokens":7},"alpha-model":{"outputTokens":7}}}"#;
        let (_, usage) = classified(text);
        assert_eq!(usage.served_model.as_deref(), Some("zeta-model"));
    }

    #[test]
    fn no_init_line() {
        assert_eq!(
            unavailable(fixture!("no_init_line")),
            ("claude_code_api_key_source".into(), None)
        );
        // An `init` that comes after the `result` does not count.
        let late = format!(
            "{}{}",
            fixture!("no_init_line"),
            fixture!("classification").lines().next().unwrap()
        );
        assert_eq!(
            unavailable(&late),
            ("claude_code_api_key_source".into(), None)
        );
    }

    #[test]
    fn input_sums_all_three_terms() {
        let (_, usage) = classified(fixture!("cache_creation"));
        assert_eq!(usage.input_tokens, 50 + 300 + 900);
    }

    #[test]
    fn last_assistant_error_wins() {
        assert_eq!(
            rejected(fixture!("two_assistant_errors")),
            ("claude_code_invalid_request".into(), None)
        );
    }

    #[test]
    fn invalid_reset_gives_no_retry_at() {
        for text in [
            fixture!("limit_rejected_reset_string"),
            fixture!("limit_rejected_reset_out_of_range"),
        ] {
            assert_eq!(unavailable(text), ("claude_code_usage_limit".into(), None));
        }
    }

    #[test]
    fn text_without_structured_output_is_rejected() {
        let (detail, usage) = rejected(fixture!("success_with_text_only"));
        assert_eq!(detail, "claude_code_structured_output");
        assert_eq!(usage.unwrap().input_tokens, 950);
    }

    #[test]
    fn unreadable_result_line_is_no_result() {
        assert_eq!(
            unavailable(fixture!("result_unreadable")),
            ("claude_code_no_result".into(), None)
        );
    }
}
