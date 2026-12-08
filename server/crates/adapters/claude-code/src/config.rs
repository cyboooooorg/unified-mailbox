//! Configuration of the Claude Code classifier, read once by `app`.

use std::path::PathBuf;
use std::time::Duration;

use classifier_prompt::{ClaudeModel, Effort, MaxBodyChars};
use ports::Secret;

/// The CLI program, looked up in `search_path`.
pub const DEFAULT_PROGRAM: &str = "claude";

/// How long one run may take before it is killed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Everything the classifier needs, passed down as values.
///
/// `Debug` never shows the token: `Secret` prints `Secret(***)`.
#[derive(Clone, Debug)]
pub struct ClaudeCodeConfig {
    /// `None` when no token is configured: the classifier then reports it.
    pub token: Option<Secret>,
    pub program: PathBuf,
    pub model: ClaudeModel,
    pub effort: Effort,
    pub max_body_chars: MaxBodyChars,
    /// The home directory given to the CLI, where it keeps its state.
    pub home: PathBuf,
    /// The `PATH` given to the CLI, read by `app`: no other crate reads
    /// the environment.
    pub search_path: Option<String>,
    pub timeout: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_token() {
        let config = ClaudeCodeConfig {
            token: Some(Secret::new("test-token-not-real".into())),
            program: PathBuf::from(DEFAULT_PROGRAM),
            model: ClaudeModel::DEFAULT,
            effort: Effort::DEFAULT,
            max_body_chars: MaxBodyChars::DEFAULT,
            home: PathBuf::from("/tmp/home"),
            search_path: None,
            timeout: DEFAULT_TIMEOUT,
        };
        assert!(!format!("{config:?}").contains("test-token-not-real"));
    }
}
