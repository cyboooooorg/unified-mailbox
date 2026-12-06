//! Folds the CLI's `stream-json` lines into a [`Run`] summary.
//!
//! Pure: no process, no clock. Envelopes allow unknown fields; only the
//! classifier's answer is checked strictly (in `classifier_prompt`).

use std::fmt;

use chrono::{DateTime, Utc};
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
    utilization: Option<f64>,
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
        match info.status.as_deref() {
            Some("rejected") => {
                self.limit_rejected = true;
                self.retry_at = info
                    .resets_at
                    .and_then(|value| value.as_i64())
                    .and_then(|secs| DateTime::from_timestamp(secs, 0));
            }
            Some("allowed_warning") => tracing::info!(
                rate_limit_type = info.rate_limit_type.as_deref().unwrap_or("unknown"),
                utilization = info.utilization,
                "claude code usage warning"
            ),
            _ => {}
        }
    }
}
