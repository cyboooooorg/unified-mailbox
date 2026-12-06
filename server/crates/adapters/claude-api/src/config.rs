//! Configuration of the Claude API classifier, read once by `app`.

use std::time::Duration;

use classifier_prompt::MaxBodyChars;
use ports::Secret;

use classifier_prompt::{ClaudeModel, Effort};

/// The Anthropic API origin.
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

/// How long one request may take before it is abandoned.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Everything the classifier needs, passed down as values.
///
/// `Debug` never shows the key: `Secret` prints `Secret(***)`.
#[derive(Clone, Debug)]
pub struct ClaudeApiConfig {
    /// `None` when no key is configured: the classifier then reports it.
    pub api_key: Option<Secret>,
    pub model: ClaudeModel,
    pub effort: Effort,
    pub max_body_chars: MaxBodyChars,
    pub base_url: reqwest::Url,
    pub timeout: Duration,
}
