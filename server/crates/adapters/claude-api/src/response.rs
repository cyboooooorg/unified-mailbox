//! The Messages API response: what the adapter reads of it.

use serde::Deserialize;

use crate::pricing::ApiUsage;

/// The fields of a successful response the adapter uses; the rest is
/// ignored.
#[derive(Debug, Deserialize)]
pub(crate) struct ApiResponse {
    pub model: String,
    #[serde(default)]
    pub stop_reason: Option<String>,
    pub content: Vec<ContentBlock>,
    pub usage: ApiUsage,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ContentBlock {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
}

impl ApiResponse {
    /// The text of the first `text` block.
    pub fn first_text(&self) -> Option<&str> {
        self.content
            .iter()
            .find(|block| block.kind == "text")
            .and_then(|block| block.text.as_deref())
    }
}

/// The `error` object of a non-2xx response.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct ApiError {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    error: ApiError,
}

impl ApiError {
    /// Reads `{"error": {"type", "message"}}`; an unreadable body gives an
    /// empty error.
    pub fn from_body(body: &[u8]) -> Self {
        serde_json::from_slice::<ErrorEnvelope>(body)
            .map(|envelope| envelope.error)
            .unwrap_or_default()
    }

    /// Whether the account is out of credit (a 400, not a bad request).
    pub fn is_credit_balance(&self) -> bool {
        self.message
            .as_deref()
            .is_some_and(|message| message.to_ascii_lowercase().contains("credit balance"))
    }
}
