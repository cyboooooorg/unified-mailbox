//! Classifier adapter over the Claude Messages API.

mod classifier;
mod config;
mod model;
mod pricing;
mod request;
mod response;

pub use classifier::{ClaudeApiClassifier, ClientBuildError};
pub use config::{ClaudeApiConfig, DEFAULT_BASE_URL, DEFAULT_TIMEOUT};
pub use model::{ClaudeModel, Effort};
