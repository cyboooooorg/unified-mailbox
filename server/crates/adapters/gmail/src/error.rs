//! How Google's answers map to `MailProviderError` (spec "Errors and
//! retries"). Every `detail` is a code: never a message from Google, mail
//! content or a secret.

use chrono::{DateTime, TimeDelta, Utc};
use ports::MailProviderError;
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use serde_json::Value;

/// The HTTP client could not be built (for example, no TLS backend).
#[derive(Debug, thiserror::Error)]
#[error("cannot build the HTTP client")]
pub struct ClientBuildError;

/// Why one attempt failed, before the retry policy decides.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Final for this call: not retried.
    Final(MailProviderError),
    /// Worth another attempt when the call is idempotent; after the last
    /// one it becomes `Unavailable { detail, retry_at }`.
    Transient {
        detail: String,
        retry_at: Option<DateTime<Utc>>,
    },
    /// The Gmail API refused the access token (401): the caller refreshes
    /// it once, or reports `Reconnect`.
    Unauthorized,
}

impl Failure {
    /// The error the caller sees when no retry follows.
    pub(crate) fn into_error(self) -> MailProviderError {
        match self {
            Failure::Final(error) => error,
            Failure::Transient { detail, retry_at } => {
                MailProviderError::Unavailable { detail, retry_at }
            }
            Failure::Unauthorized => unauthorized(),
        }
    }
}

pub(crate) fn unauthorized() -> MailProviderError {
    MailProviderError::Reconnect {
        detail: "gmail_unauthorized".into(),
        refused: None,
    }
}

/// A transport error or a timeout. The `reqwest` error is dropped by the
/// caller: it may carry the URL and its query.
pub(crate) fn unreachable() -> Failure {
    Failure::Transient {
        detail: "gmail_unreachable".into(),
        retry_at: None,
    }
}

/// A 2xx answer whose body is not what was expected.
pub(crate) fn unreadable() -> MailProviderError {
    MailProviderError::Failed {
        detail: "gmail_response_unreadable".into(),
    }
}

/// A failed answer of the Gmail API.
pub(crate) fn gmail_failure(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
    now: DateTime<Utc>,
) -> Failure {
    let code = status.as_u16();
    let reasons = gmail_reasons(body);
    let has = |wanted: &[&str]| reasons.iter().any(|r| wanted.contains(&r.as_str()));
    match code {
        401 => Failure::Unauthorized,
        404 => Failure::Final(MailProviderError::NotFound),
        429 => rate_limited(headers, now),
        403 if has(&["insufficientPermissions", "ACCESS_TOKEN_SCOPE_INSUFFICIENT"]) => {
            Failure::Final(MailProviderError::Reconnect {
                detail: "gmail_insufficient_scope".into(),
                refused: None,
            })
        }
        403 if has(&[
            "rateLimitExceeded",
            "userRateLimitExceeded",
            "RATE_LIMIT_EXCEEDED",
        ]) =>
        {
            rate_limited(headers, now)
        }
        403 if has(&["dailyLimitExceeded", "quotaExceeded"]) => {
            Failure::Final(MailProviderError::Unavailable {
                detail: "gmail_quota_exceeded".into(),
                retry_at: retry_at(headers, now),
            })
        }
        _ => by_status(status, headers, reasons.first().map(String::as_str), now),
    }
}

/// A failed answer of the OAuth token endpoint.
pub(crate) fn token_failure(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
    now: DateTime<Utc>,
) -> Failure {
    let reason = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned));
    match (status.as_u16(), reason.as_deref()) {
        (_, Some("invalid_grant")) => Failure::Final(MailProviderError::Reconnect {
            detail: "gmail_invalid_grant".into(),
            refused: None,
        }),
        (401, _) | (_, Some("invalid_client" | "unauthorized_client")) => {
            Failure::Final(MailProviderError::Failed {
                detail: "gmail_oauth_client_rejected".into(),
            })
        }
        (429, _) => rate_limited(headers, now),
        _ => by_status(status, headers, reason.as_deref(), now),
    }
}

/// The mapping shared by both endpoints once the special cases are out.
fn by_status(
    status: StatusCode,
    headers: &HeaderMap,
    reason: Option<&str>,
    now: DateTime<Utc>,
) -> Failure {
    let code = status.as_u16();
    match code {
        500 | 502 | 503 | 504 => Failure::Transient {
            detail: format!("gmail_http_{code}"),
            retry_at: retry_at(headers, now),
        },
        _ if status.is_server_error() => Failure::Final(MailProviderError::Unavailable {
            detail: format!("gmail_http_{code}"),
            retry_at: retry_at(headers, now),
        }),
        _ if status.is_client_error() => Failure::Final(MailProviderError::Rejected {
            detail: match reason.filter(|r| is_code(r)) {
                Some(reason) => format!("gmail_http_{code}_{reason}"),
                None => format!("gmail_http_{code}"),
            },
        }),
        _ => Failure::Final(MailProviderError::Failed {
            detail: format!("gmail_http_{code}"),
        }),
    }
}

fn rate_limited(headers: &HeaderMap, now: DateTime<Utc>) -> Failure {
    Failure::Transient {
        detail: "gmail_rate_limited".into(),
        retry_at: retry_at(headers, now),
    }
}

/// The reasons of a Gmail error body, `error.errors[].reason` first, then
/// `error.details[].reason`; empty when the body is not JSON (an HTML page
/// from a proxy): the status alone decides then.
fn gmail_reasons(body: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let error = &value["error"];
    ["errors", "details"]
        .iter()
        .filter_map(|key| error.get(key).and_then(Value::as_array))
        .flatten()
        .filter_map(|item| item.get("reason").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

/// A reason goes into `detail` only when it looks like a code, so that no
/// free text from the answer reaches a log.
fn is_code(reason: &str) -> bool {
    (1..=64).contains(&reason.len())
        && reason
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `Retry-After`: integer seconds from now, or an HTTP date.
pub(crate) fn retry_at(headers: &HeaderMap, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u32>() {
        return now.checked_add_signed(TimeDelta::seconds(i64::from(seconds)));
    }
    DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|date| date.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_codes_are_filtered() {
        assert!(is_code("invalidArgument"));
        assert!(is_code("invalid_grant"));
        assert!(!is_code(""));
        assert!(!is_code("has space"));
        assert!(!is_code(&"a".repeat(65)));
    }

    #[test]
    fn unparsable_retry_after_is_ignored() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, "soon".parse().unwrap());
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap();
        assert_eq!(retry_at(&headers, now), None);
    }
}
