//! Classifier adapter over the Claude Code CLI.

mod classifier;
mod config;
mod mapping;
mod process;
mod stream;

pub use classifier::ClaudeCodeClassifier;
pub use classifier_prompt::{ClaudeModel, Effort};
pub use config::{ClaudeCodeConfig, DEFAULT_PROGRAM, DEFAULT_TIMEOUT};
