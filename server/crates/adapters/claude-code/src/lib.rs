//! Classifier adapter over the Claude Code CLI.

mod config;
mod mapping;
mod stream;

pub use classifier_prompt::{ClaudeModel, Effort};
pub use config::{ClaudeCodeConfig, DEFAULT_PROGRAM, DEFAULT_TIMEOUT};
