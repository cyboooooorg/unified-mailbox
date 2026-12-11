//! `ClaudeApiClassifier`: the `Classifier` port over the Messages API.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use classifier_prompt::parse_answer;
use domain::{Classification, NoAnswer};
use ports::{
    Billing, Classifier, ClassifierError, ClassifierOutcome, ClassifyRequest, Clock, Usage,
};
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, RETRY_AFTER};

use crate::ClaudeApiConfig;
use crate::pricing::price;
use crate::request::{headers, request_body};
use crate::response::{ApiError, ApiResponse};

/// The HTTP client could not be built (for example, no TLS backend).
#[derive(Debug, thiserror::Error)]
#[error("cannot build the HTTP client")]
pub struct ClientBuildError;

/// Classifies mails through the Anthropic Messages API.
pub struct ClaudeApiClassifier {
    config: ClaudeApiConfig,
    client: reqwest::Client,
    clock: Arc<dyn Clock>,
}

impl ClaudeApiClassifier {
    /// Builds the HTTP client once, with the configured timeout.
    pub fn new(config: ClaudeApiConfig, clock: Arc<dyn Clock>) -> Result<Self, ClientBuildError> {
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            // The source error is dropped on purpose: keep any text it
            // carries out of logs.
            .map_err(|_| ClientBuildError)?;
        Ok(Self {
            config,
            client,
            clock,
        })
    }

    fn endpoint(&self) -> Result<reqwest::Url, ClassifierError> {
        self.config
            .base_url
            .join("v1/messages")
            .map_err(|_| failed("claude_base_url_invalid"))
    }

    fn error_for_status(
        &self,
        status: StatusCode,
        response_headers: &HeaderMap,
        body: &[u8],
    ) -> ClassifierError {
        let error = ApiError::from_body(body);
        let detail = match &error.kind {
            Some(kind) => format!("http {} {kind}", status.as_u16()),
            None => format!("http {}", status.as_u16()),
        };
        match status.as_u16() {
            400 if error.is_credit_balance() => ClassifierError::Unavailable {
                detail,
                retry_at: None,
                permanent: true,
            },
            400 | 413 | 422 => ClassifierError::Rejected {
                detail,
                usage: None,
            },
            401 | 403 | 429 | 503 | 529 => ClassifierError::Unavailable {
                permanent: matches!(status.as_u16(), 401 | 403),
                detail,
                retry_at: self.retry_at(response_headers),
            },
            _ => ClassifierError::Failed { detail },
        }
    }

    /// `retry-after`: integer seconds from now, or an HTTP date.
    fn retry_at(&self, response_headers: &HeaderMap) -> Option<DateTime<Utc>> {
        let value = response_headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
        if let Ok(seconds) = value.parse::<u32>() {
            return self
                .clock
                .now()
                .checked_add_signed(TimeDelta::seconds(i64::from(seconds)));
        }
        DateTime::parse_from_rfc2822(value)
            .ok()
            .map(|date| date.with_timezone(&Utc))
    }

    fn outcome(
        response: &ApiResponse,
        request: &ClassifyRequest,
    ) -> Result<ClassifierOutcome, ClassifierError> {
        let usage = Usage {
            input_tokens: response
                .usage
                .input_tokens
                .saturating_add(response.usage.cache_creation_input_tokens)
                .saturating_add(response.usage.cache_read_input_tokens),
            output_tokens: response.usage.output_tokens,
            served_model: Some(response.model.clone()),
            billing: Billing::Api,
            cost: Some(price(&response.model, &response.usage)),
        };
        let reject = |detail: String| ClassifierError::Rejected {
            detail,
            usage: Some(usage.clone()),
        };
        match response.stop_reason.as_deref() {
            Some("refusal") => Ok(ClassifierOutcome::NoAnswer {
                kind: NoAnswer::Refused,
                usage,
            }),
            Some("max_tokens") => Ok(ClassifierOutcome::NoAnswer {
                kind: NoAnswer::Truncated,
                usage,
            }),
            Some("end_turn") => {
                let text = response
                    .first_text()
                    .ok_or_else(|| reject("claude_no_text".into()))?;
                let answer = parse_answer(text).map_err(|e| reject(e.to_string()))?;
                let classification = Classification::from_answer(answer, &request.tags)
                    .map_err(|e| reject(e.to_string()))?;
                Ok(ClassifierOutcome::Classified {
                    classification,
                    usage,
                })
            }
            other => Err(reject(format!("claude_stop_{}", other.unwrap_or("none")))),
        }
    }
}

fn failed(detail: &str) -> ClassifierError {
    ClassifierError::Failed {
        detail: detail.into(),
    }
}

impl fmt::Debug for ClaudeApiClassifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeApiClassifier")
            .field("model", &self.config.model.as_str())
            .field("effort", &self.config.effort.as_str())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Classifier for ClaudeApiClassifier {
    async fn classify(
        &self,
        request: &ClassifyRequest,
    ) -> Result<ClassifierOutcome, ClassifierError> {
        let Some(key) = &self.config.api_key else {
            return Err(ClassifierError::Unavailable {
                detail: "anthropic_api_key_missing".into(),
                retry_at: None,
                permanent: true,
            });
        };
        if request.tags.is_empty() {
            return Err(failed("classifier_no_tags"));
        }
        let result = async {
            let response = self
                .client
                .post(self.endpoint()?)
                .headers(headers(&self.config, key))
                .json(&request_body(&self.config, request))
                .send()
                .await
                .map_err(|_| ClassifierError::Unavailable {
                    detail: "claude_api_unreachable".into(),
                    retry_at: None,
                    permanent: false,
                })?;
            let status = response.status();
            let response_headers = response.headers().clone();
            let body = response
                .bytes()
                .await
                .map_err(|_| ClassifierError::Unavailable {
                    detail: "claude_api_unreachable".into(),
                    retry_at: None,
                    permanent: false,
                })?;
            if !status.is_success() {
                return Err(self.error_for_status(status, &response_headers, &body));
            }
            let parsed: ApiResponse =
                serde_json::from_slice(&body).map_err(|_| failed("claude_response_unreadable"))?;
            Self::outcome(&parsed, request)
        }
        .await;
        match &result {
            Ok(ClassifierOutcome::Classified { .. }) => tracing::debug!("claude call classified"),
            Ok(ClassifierOutcome::NoAnswer { kind, .. }) => {
                tracing::debug!(?kind, "claude call gave no answer");
            }
            Err(error) => tracing::debug!(%error, "claude call failed"),
        }
        result
    }
}
