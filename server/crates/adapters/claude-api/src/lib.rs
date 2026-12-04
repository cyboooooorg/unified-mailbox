//! Classifier adapter over the Claude Messages API.

mod config;
mod model;
mod pricing;
#[allow(dead_code)] // used by the classifier (next change)
mod request;

pub use config::{ClaudeApiConfig, DEFAULT_BASE_URL, DEFAULT_TIMEOUT};
pub use model::{ClaudeModel, Effort};
