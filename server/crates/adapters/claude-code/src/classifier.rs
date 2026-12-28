//! `ClaudeCodeClassifier`: the `Classifier` port over the Claude Code CLI.

use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use classifier_prompt::render;
use ports::{
    Classifier, ClassifierError, ClassifierOutcome, ClassifyRequest, Clock, SubscriptionUsage,
    UsageWindow,
};

use crate::ClaudeCodeConfig;
use crate::mapping::outcome;
use crate::process::{command, run};

/// Classifies mails by running `claude -p` once per mail, billed to the
/// subscription behind the configured token.
pub struct ClaudeCodeClassifier {
    config: ClaudeCodeConfig,
    clock: Arc<dyn Clock>,
    usage: Mutex<Option<SubscriptionUsage>>,
}

impl ClaudeCodeClassifier {
    pub fn new(config: ClaudeCodeConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            clock,
            usage: Mutex::default(),
        }
    }

    /// Keeps what a run told. A period it did not name stays as last told.
    fn observe(&self, told: &[UsageWindow]) {
        if told.is_empty() {
            return;
        }
        let mut usage = self.usage.lock().unwrap();
        let mut windows = told.to_vec();
        for old in usage.iter().flat_map(|usage| &usage.windows) {
            if !told.iter().any(|window| window.kind == old.kind) {
                windows.push(*old);
            }
        }
        windows.sort_by_key(|window| window.kind);
        *usage = Some(SubscriptionUsage {
            observed_at: self.clock.now(),
            windows,
        });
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
        self.observe(&run.windows);
        outcome(run, &request.tags)
    }

    fn subscription_usage(&self) -> Option<SubscriptionUsage> {
        self.usage.lock().unwrap().clone()
    }
}
