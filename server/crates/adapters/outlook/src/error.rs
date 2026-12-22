//! How Microsoft's answers map to `MailProviderError` (spec "Errors and
//! retries"). Every `detail` is a code: never a message from Microsoft,
//! mail content or a secret.

use chrono::{DateTime, TimeDelta, Utc};
use ports::{MailProviderError, ProviderCredentials};
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use serde_json::Value;

/// The HTTP client could not be built (for example, no TLS backend).
#[derive(Debug, thiserror::Error)]
#[error("cannot build the HTTP client")]
pub struct ClientBuildError;

/// Why one attempt failed, before the retry policy decides.
#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    /// Final for this call: not retried.
    Final(MailProviderError),
    /// Worth another attempt when the call may be replayed; after the last
    /// one it becomes `Unavailable { detail, retry_at }`.
    Transient {
        detail: String,
        retry_at: Option<DateTime<Utc>>,
        /// A 429: Microsoft did not act on the request, so even a POST
        /// may be sent again.
        throttled: bool,
    },
    /// Graph refused the access token (401): the caller refreshes it once,
    /// or reports `Reconnect`.
    Unauthorized,
}

impl Failure {
    /// The error the caller sees when no retry follows.
    pub(crate) fn into_error(self) -> MailProviderError {
        match self {
            Failure::Final(error) => error,
            Failure::Transient {
                detail, retry_at, ..
            } => MailProviderError::Unavailable { detail, retry_at },
            Failure::Unauthorized => unauthorized(),
        }
    }

    /// Names `credentials` as the refused ones when the failure asks for a
    /// reconnection; a transient one stays as it is.
    pub(crate) fn refusing(self, credentials: &ProviderCredentials) -> Self {
        match self {
            Failure::Unauthorized => Failure::Final(unauthorized().refusing(credentials)),
            Failure::Final(error) => Failure::Final(error.refusing(credentials)),
            transient => transient,
        }
    }
}

pub(crate) fn unauthorized() -> MailProviderError {
    MailProviderError::Reconnect {
        detail: "outlook_unauthorized".into(),
        refused: None,
    }
}

/// A transport error or a timeout. The `reqwest` error is dropped by the
/// caller: it may carry the URL and its query.
pub(crate) fn unreachable() -> Failure {
    Failure::Transient {
        detail: "outlook_unreachable".into(),
        retry_at: None,
        throttled: false,
    }
}

/// A 2xx answer whose body is not what was expected.
pub(crate) fn unreadable() -> MailProviderError {
    MailProviderError::Failed {
        detail: "outlook_response_unreadable".into(),
    }
}

/// A failed answer of the Graph API. Only the status and `error.code` are
/// read: `error.message` may quote mail data.
pub(crate) fn graph_failure(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
    now: DateTime<Utc>,
) -> Failure {
    let value = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let reason = value["error"]["code"].as_str();
    match (status.as_u16(), reason) {
        (401, _) => Failure::Unauthorized,
        (429, _) => throttled(headers, now),
        (403, Some("Authorization_RequestDenied")) => {
            Failure::Final(MailProviderError::Reconnect {
                detail: "outlook_insufficient_scope".into(),
                refused: None,
            })
        }
        (400..=499, Some("MailboxNotEnabledForRESTAPI" | "MailboxNotSupported")) => {
            Failure::Final(MailProviderError::Rejected {
                detail: "outlook_mailbox_unsupported".into(),
            })
        }
        // A missing destination folder must not read as a missing mail.
        (404, Some("ErrorFolderNotFound" | "ErrorToFolderNotFound")) => {
            by_status(status, headers, reason, now)
        }
        (404, _) | (400..=499, Some("ErrorItemNotFound")) => {
            Failure::Final(MailProviderError::NotFound)
        }
        _ => by_status(status, headers, reason, now),
    }
}

/// Whether a move was refused because its destination is no folder any
/// more: nothing was moved.
pub(crate) fn is_missing_destination(error: &MailProviderError) -> bool {
    matches!(
        error,
        MailProviderError::Rejected { detail } if matches!(
            detail.as_str(),
            "outlook_http_404_ErrorFolderNotFound"
                | "outlook_http_404_ErrorToFolderNotFound"
                | "outlook_http_400_ErrorInvalidIdMalformed"
        )
    )
}

/// A failed answer of the OAuth token endpoint.
pub(crate) fn token_failure(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
    now: DateTime<Utc>,
) -> Failure {
    let value = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let reason = value["error"].as_str();
    match (status.as_u16(), reason) {
        (_, Some("invalid_grant" | "interaction_required" | "consent_required")) => {
            Failure::Final(MailProviderError::Reconnect {
                detail: "outlook_invalid_grant".into(),
                refused: None,
            })
        }
        (401, _) | (_, Some("invalid_client" | "unauthorized_client")) => {
            Failure::Final(MailProviderError::Failed {
                detail: "outlook_oauth_client_rejected".into(),
            })
        }
        (429, _) => throttled(headers, now),
        _ => by_status(status, headers, reason, now),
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
            detail: format!("outlook_http_{code}"),
            retry_at: retry_at(headers, now),
            throttled: false,
        },
        _ if status.is_server_error() => Failure::Final(MailProviderError::Unavailable {
            detail: format!("outlook_http_{code}"),
            retry_at: retry_at(headers, now),
        }),
        _ if status.is_client_error() => Failure::Final(MailProviderError::Rejected {
            detail: match reason.filter(|r| is_code(r)) {
                Some(reason) => format!("outlook_http_{code}_{reason}"),
                None => format!("outlook_http_{code}"),
            },
        }),
        _ => Failure::Final(MailProviderError::Failed {
            detail: format!("outlook_http_{code}"),
        }),
    }
}

fn throttled(headers: &HeaderMap, now: DateTime<Utc>) -> Failure {
    Failure::Transient {
        detail: "outlook_throttled".into(),
        retry_at: retry_at(headers, now),
        throttled: true,
    }
}

/// A code name goes into `detail` only when it is a plain identifier, so
/// that no free text from the answer reaches a log.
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

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_767_225_600, 0).unwrap()
    }

    fn transient(detail: &str) -> Failure {
        Failure::Transient {
            detail: detail.into(),
            retry_at: None,
            throttled: detail == "outlook_throttled",
        }
    }

    fn reconnect(detail: &str) -> Failure {
        Failure::Final(MailProviderError::Reconnect {
            detail: detail.into(),
            refused: None,
        })
    }

    fn rejected(detail: &str) -> Failure {
        Failure::Final(MailProviderError::Rejected {
            detail: detail.into(),
        })
    }

    fn failed(detail: &str) -> Failure {
        Failure::Final(MailProviderError::Failed {
            detail: detail.into(),
        })
    }

    fn graph_body(code: &str) -> String {
        serde_json::json!({"error": {"code": code, "message": "mail of user@example.com"}})
            .to_string()
    }

    #[test]
    fn graph_answers_map_to_errors() {
        let not_found = || Failure::Final(MailProviderError::NotFound);
        let cases = [
            (
                401,
                graph_body("InvalidAuthenticationToken"),
                Failure::Unauthorized,
            ),
            (
                403,
                graph_body("Authorization_RequestDenied"),
                reconnect("outlook_insufficient_scope"),
            ),
            (
                403,
                graph_body("ErrorAccessDenied"),
                rejected("outlook_http_403_ErrorAccessDenied"),
            ),
            (404, graph_body("ResourceNotFound"), not_found()),
            (404, String::new(), not_found()),
            (
                404,
                graph_body("ErrorFolderNotFound"),
                rejected("outlook_http_404_ErrorFolderNotFound"),
            ),
            (
                404,
                graph_body("ErrorToFolderNotFound"),
                rejected("outlook_http_404_ErrorToFolderNotFound"),
            ),
            (
                400,
                graph_body("ErrorInvalidIdMalformed"),
                rejected("outlook_http_400_ErrorInvalidIdMalformed"),
            ),
            (400, graph_body("ErrorItemNotFound"), not_found()),
            (
                400,
                graph_body("ErrorInvalidRequest"),
                rejected("outlook_http_400_ErrorInvalidRequest"),
            ),
            (
                400,
                graph_body("bad code <x>"),
                rejected("outlook_http_400"),
            ),
            (
                404,
                graph_body("MailboxNotEnabledForRESTAPI"),
                rejected("outlook_mailbox_unsupported"),
            ),
            (
                400,
                graph_body("MailboxNotSupported"),
                rejected("outlook_mailbox_unsupported"),
            ),
            (
                429,
                graph_body("TooManyRequests"),
                transient("outlook_throttled"),
            ),
            (500, String::new(), transient("outlook_http_500")),
            (502, String::new(), transient("outlook_http_502")),
            (
                503,
                "<html>down</html>".into(),
                transient("outlook_http_503"),
            ),
            (504, String::new(), transient("outlook_http_504")),
            (
                501,
                String::new(),
                Failure::Final(MailProviderError::Unavailable {
                    detail: "outlook_http_501".into(),
                    retry_at: None,
                }),
            ),
            (302, String::new(), failed("outlook_http_302")),
        ];
        for (status, body, expected) in cases {
            let failure = graph_failure(
                StatusCode::from_u16(status).unwrap(),
                &HeaderMap::new(),
                body.as_bytes(),
                now(),
            );
            assert_eq!(failure, expected, "{status} {body}");
        }
    }

    #[test]
    fn token_answers_map_to_errors() {
        let invalid_grant = || reconnect("outlook_invalid_grant");
        let client_rejected = || failed("outlook_oauth_client_rejected");
        let cases = [
            (400, "invalid_grant", invalid_grant()),
            (400, "interaction_required", invalid_grant()),
            (400, "consent_required", invalid_grant()),
            (401, "invalid_client", client_rejected()),
            (400, "invalid_client", client_rejected()),
            (400, "unauthorized_client", client_rejected()),
            (401, "something_else", client_rejected()),
            (
                429,
                "temporarily_unavailable",
                transient("outlook_throttled"),
            ),
            (
                503,
                "temporarily_unavailable",
                transient("outlook_http_503"),
            ),
            (
                400,
                "invalid_scope",
                rejected("outlook_http_400_invalid_scope"),
            ),
        ];
        for (status, error, expected) in cases {
            let body = serde_json::json!({"error": error, "error_description": "user@example.com"});
            let failure = token_failure(
                StatusCode::from_u16(status).unwrap(),
                &HeaderMap::new(),
                body.to_string().as_bytes(),
                now(),
            );
            assert_eq!(failure, expected, "{status} {error}");
        }
    }

    #[test]
    fn reason_codes_are_filtered() {
        assert!(is_code("ErrorInvalidRequest"));
        assert!(is_code("invalid_grant"));
        assert!(!is_code(""));
        assert!(!is_code("has space"));
        assert!(!is_code(&"a".repeat(65)));
    }

    #[test]
    fn unparsable_retry_after_is_ignored() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, "soon".parse().unwrap());
        assert_eq!(retry_at(&headers, now()), None);
    }
}
