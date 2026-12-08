//! How an account connection attempt ended.

/// The outcome of an OAuth connection attempt, shown to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectOutcome {
    Connected,
    Reconnected,
    Denied,
    Expired,
    ScopeMissing,
    AccountMismatch,
    AccountRemoving,
    Unavailable,
    Failed,
}

impl ConnectOutcome {
    /// Stable code, used in the redirect after the callback.
    pub fn as_code(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Reconnected => "reconnected",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::ScopeMissing => "scope_missing",
            Self::AccountMismatch => "account_mismatch",
            Self::AccountRemoving => "account_removing",
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn codes_are_snake_case_and_distinct() {
        let all = [
            ConnectOutcome::Connected,
            ConnectOutcome::Reconnected,
            ConnectOutcome::Denied,
            ConnectOutcome::Expired,
            ConnectOutcome::ScopeMissing,
            ConnectOutcome::AccountMismatch,
            ConnectOutcome::AccountRemoving,
            ConnectOutcome::Unavailable,
            ConnectOutcome::Failed,
        ];
        assert_eq!(
            ConnectOutcome::AccountRemoving.as_code(),
            "account_removing"
        );
        let codes: HashSet<_> = all.iter().map(|o| o.as_code()).collect();
        assert_eq!(codes.len(), all.len());
    }
}
