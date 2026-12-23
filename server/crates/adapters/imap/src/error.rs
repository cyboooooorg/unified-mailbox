//! The adapter's errors. A server's own text never goes into one.

use chrono::{DateTime, Utc};
use ports::MailProviderError;

pub(crate) fn unavailable(detail: &str) -> MailProviderError {
    unavailable_until(detail, None)
}

pub(crate) fn unavailable_until(
    detail: &str,
    retry_at: Option<DateTime<Utc>>,
) -> MailProviderError {
    MailProviderError::Unavailable {
        detail: detail.into(),
        retry_at,
    }
}

pub(crate) fn failed(detail: &str) -> MailProviderError {
    MailProviderError::Failed {
        detail: detail.into(),
    }
}

pub(crate) fn rejected(detail: &str) -> MailProviderError {
    MailProviderError::Rejected {
        detail: detail.into(),
    }
}

/// Whether a refused login carries a code that says it is not about the
/// credentials (RFC 5530).
pub(crate) fn is_temporary_refusal(text: &str) -> bool {
    let text = text.to_uppercase();
    ["UNAVAILABLE", "INUSE", "LIMIT", "SERVERBUG"]
        .iter()
        .any(|code| text.contains(&format!("[{code}]")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_code_makes_a_refusal_temporary() {
        for code in ["UNAVAILABLE", "INUSE", "LIMIT", "SERVERBUG"] {
            let text = format!("code: None, info: Some(\"[{code}] later\")");
            assert!(is_temporary_refusal(&text), "{code}");
        }
        assert!(!is_temporary_refusal(
            "[AUTHENTICATIONFAILED] limit reached"
        ));
    }
}
