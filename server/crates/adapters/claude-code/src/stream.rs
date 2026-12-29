//! Folds the CLI's `stream-json` lines into a [`Run`] summary.
//!
//! Pure: no process, no clock. Envelopes allow unknown fields; only the
//! classifier's answer is checked strictly (in `classifier_prompt`).

use std::fmt;

use chrono::{DateTime, Utc};
use ports::{UsageWindow, UsageWindowKind};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

/// What reading a line tells the caller to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Continue,
    /// The `init` line says the CLI would bill an API key: stop reading
    /// and kill the process.
    Stop,
}

/// Tokens of the `result` line; a missing field counts as 0.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct TokenUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

/// `modelUsage`: model name and output tokens, in the line's key order.
#[derive(Debug, Default)]
pub(crate) struct ModelUsage(pub Vec<(String, u64)>);

impl<'de> Deserialize<'de> for ModelUsage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Entry {
            #[serde(default, rename = "outputTokens")]
            output_tokens: u64,
        }
        struct Models;
        impl<'de> Visitor<'de> for Models {
            type Value = ModelUsage;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of model usage")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ModelUsage, A::Error> {
                let mut models = Vec::new();
                while let Some((name, entry)) = map.next_entry::<String, Entry>()? {
                    models.push((name, entry.output_tokens));
                }
                Ok(ModelUsage(models))
            }
        }
        deserializer.deserialize_map(Models)
    }
}

/// The `result` line.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct ResultLine {
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub structured_output: Option<serde_json::Value>,
    #[serde(default)]
    pub api_error_status: Option<u16>,
    #[serde(default)]
    pub usage: Option<TokenUsage>,
    #[serde(default, rename = "modelUsage")]
    pub model_usage: Option<ModelUsage>,
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    subtype: Option<String>,
    #[serde(rename = "apiKeySource")]
    api_key_source: Option<String>,
    rate_limit_info: Option<RateLimitInfo>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct RateLimitInfo {
    status: Option<String>,
    /// Read loosely: a value that is not an integer must not drop the
    /// whole line, only the reset time.
    #[serde(rename = "resetsAt")]
    resets_at: Option<serde_json::Value>,
    #[serde(rename = "rateLimitType")]
    rate_limit_type: Option<String>,
    /// Read loosely too: it only informs.
    utilization: Option<serde_json::Value>,
    /// One entry for each period; older versions of the CLI only name the
    /// period that is near its limit, in the fields above.
    #[serde(rename = "unifiedWindows")]
    unified_windows: Option<serde_json::Value>,
}

/// A Unix time in seconds.
fn unix_time(value: &serde_json::Value) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(value.as_i64()?, 0)
}

fn usage_window(
    kind: &str,
    utilization: Option<&serde_json::Value>,
    resets_at: Option<&serde_json::Value>,
) -> Option<UsageWindow> {
    Some(UsageWindow {
        kind: match kind {
            "five_hour" => UsageWindowKind::FiveHour,
            "seven_day" => UsageWindowKind::SevenDay,
            _ => return None,
        },
        utilization: utilization?.as_f64().filter(|used| *used >= 0.0)?,
        resets_at: unix_time(resets_at?)?,
    })
}

impl RateLimitInfo {
    /// The periods this event tells the use of, `unifiedWindows` last: it
    /// wins over the fields above. What cannot be read is left out.
    fn windows(&self) -> Vec<UsageWindow> {
        let single = self.rate_limit_type.as_deref().and_then(|kind| {
            usage_window(kind, self.utilization.as_ref(), self.resets_at.as_ref())
        });
        let unified = self
            .unified_windows
            .as_ref()
            .and_then(|all| all.as_object());
        let unified = unified.into_iter().flatten().filter_map(|(kind, one)| {
            usage_window(kind, one.get("utilization"), one.get("resetsAt"))
        });
        single.into_iter().chain(unified).collect()
    }
}

/// What the stream said, line by line.
#[derive(Debug, Default)]
pub(crate) struct Run {
    pub init_seen: bool,
    /// Whether an `init` line came before the last `result` line.
    pub init_before_result: bool,
    /// `apiKeySource` of the `init` line; absent counts as not `none`.
    pub api_key_source: Option<String>,
    pub limit_rejected: bool,
    pub retry_at: Option<DateTime<Utc>>,
    /// The last use told of each period.
    pub windows: Vec<UsageWindow>,
    pub assistant_error: Option<String>,
    pub result: Option<ResultLine>,
}

impl Run {
    /// Reads one stdout line. Unknown and non-JSON lines are ignored.
    pub(crate) fn push(&mut self, line: &str) -> Step {
        let Ok(parsed) = serde_json::from_str::<Line>(line) else {
            return Step::Continue;
        };
        match parsed.kind.as_deref() {
            Some("system") if parsed.subtype.as_deref() == Some("init") => {
                self.init_seen = true;
                self.api_key_source = parsed.api_key_source;
                if self.api_key_source.as_deref() != Some("none") {
                    return Step::Stop;
                }
            }
            Some("rate_limit_event") => {
                if let Some(info) = parsed.rate_limit_info {
                    self.rate_limit(info);
                }
            }
            Some("assistant") => {
                if parsed.error.is_some() {
                    self.assistant_error = parsed.error;
                }
            }
            Some("result") => {
                if let Ok(result) = serde_json::from_str::<ResultLine>(line) {
                    self.init_before_result = self.init_seen;
                    self.result = Some(result);
                }
            }
            _ => {}
        }
        Step::Continue
    }

    fn rate_limit(&mut self, info: RateLimitInfo) {
        for window in info.windows() {
            match self.windows.iter_mut().find(|w| w.kind == window.kind) {
                Some(known) => *known = window,
                None => self.windows.push(window),
            }
        }
        match info.status.as_deref() {
            Some("rejected") => {
                self.limit_rejected = true;
                self.retry_at = info.resets_at.as_ref().and_then(unix_time);
            }
            Some("allowed_warning") => tracing::info!(
                rate_limit_type = info.rate_limit_type.as_deref().unwrap_or("unknown"),
                utilization = info.utilization.as_ref().and_then(|used| used.as_f64()),
                "claude code usage warning"
            ),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The periods told by one event, as (kind, use, reset).
    fn windows(info: &str) -> Vec<(UsageWindowKind, f64, i64)> {
        let mut run = Run::default();
        let line = format!(r#"{{"type":"rate_limit_event","rate_limit_info":{info}}}"#);
        assert_eq!(run.push(&line), Step::Continue);
        run.windows
            .iter()
            .map(|w| (w.kind, w.utilization, w.resets_at.timestamp()))
            .collect()
    }

    #[test]
    fn a_window_that_cannot_be_read_is_left_out() {
        use UsageWindowKind::{FiveHour, SevenDay};
        for (info, expected) in [
            (
                r#"{"unifiedWindows":{"five_hour":{"utilization":0,"resetsAt":100},"seven_day":{"utilization":"0.5","resetsAt":200}}}"#,
                vec![(FiveHour, 0.0, 100)],
            ),
            (
                r#"{"unifiedWindows":{"five_hour":{"utilization":-0.1,"resetsAt":100},"seven_day":{"utilization":0.5,"resetsAt":200}}}"#,
                vec![(SevenDay, 0.5, 200)],
            ),
            (
                r#"{"unifiedWindows":{"five_hour":{"utilization":0.1},"seven_day":{"utilization":0.5,"resetsAt":"soon"}}}"#,
                vec![],
            ),
            (
                r#"{"unifiedWindows":{"seven_day_opus":{"utilization":0.1,"resetsAt":100},"five_hour":null}}"#,
                vec![],
            ),
            (r#"{"unifiedWindows":[1]}"#, vec![]),
            (r#"{"rateLimitType":"five_hour","resetsAt":100}"#, vec![]),
            (
                r#"{"rateLimitType":"overage","utilization":0.5,"resetsAt":100}"#,
                vec![],
            ),
            (
                r#"{"rateLimitType":"seven_day","utilization":0.5,"resetsAt":100}"#,
                vec![(SevenDay, 0.5, 100)],
            ),
            // Both shapes: the one with every period wins.
            (
                r#"{"rateLimitType":"five_hour","utilization":0.9,"resetsAt":100,"unifiedWindows":{"five_hour":{"utilization":0.4,"resetsAt":200}}}"#,
                vec![(FiveHour, 0.4, 200)],
            ),
        ] {
            assert_eq!(windows(info), expected, "{info}");
        }
    }

    /// What only informs never hides that the limit was reached.
    #[test]
    fn a_rejection_is_read_whatever_the_usage_holds() {
        let mut run = Run::default();
        run.push(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":100,"utilization":"full","unifiedWindows":"none"}}"#,
        );
        assert!(run.limit_rejected);
        assert_eq!(run.retry_at.unwrap().timestamp(), 100);
        assert!(run.windows.is_empty());
    }
}
