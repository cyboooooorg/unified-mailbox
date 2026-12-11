//! `ClaudeCodeClassifier`: the `Classifier` port over the Claude Code CLI.

use std::fmt;

use async_trait::async_trait;
use classifier_prompt::render;
use ports::{Classifier, ClassifierError, ClassifierOutcome, ClassifyRequest};

use crate::ClaudeCodeConfig;
use crate::mapping::outcome;
use crate::process::{command, run};

/// Classifies mails by running `claude -p` once per mail, billed to the
/// subscription behind the configured token.
pub struct ClaudeCodeClassifier {
    config: ClaudeCodeConfig,
}

impl ClaudeCodeClassifier {
    pub fn new(config: ClaudeCodeConfig) -> Self {
        Self { config }
    }
}

impl fmt::Debug for ClaudeCodeClassifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeCodeClassifier")
            .field("model", &self.config.model.as_str())
            .field("effort", &self.config.effort.as_str())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Classifier for ClaudeCodeClassifier {
    async fn classify(
        &self,
        request: &ClassifyRequest,
    ) -> Result<ClassifierOutcome, ClassifierError> {
        let Some(token) = &self.config.token else {
            return Err(ClassifierError::Unavailable {
                detail: "claude_code_token_missing".into(),
                retry_at: None,
                permanent: true,
            });
        };
        if request.tags.is_empty() {
            return Err(ClassifierError::Failed {
                detail: "classifier_no_tags".into(),
            });
        }
        let command = command(&self.config, token, &request.tags, request.language);
        let input = render(&request.mail, self.config.max_body_chars);
        let run = run(command, input, self.config.timeout).await?;
        outcome(run, &request.tags)
    }
}
