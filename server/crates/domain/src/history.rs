//! History indexing state of an account and the rule that says when its
//! next pass is due.

use chrono::{DateTime, TimeDelta, Utc};

/// How long after a complete pass the next one starts.
pub const HISTORY_RESCAN: TimeDelta = TimeDelta::days(1);

/// How long after an aborted pass the next one starts.
pub const HISTORY_RETRY: TimeDelta = TimeDelta::minutes(30);

/// Why a history pass ended with a problem. A closed list of stable
/// codes: the client translates them.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HistoryErrorCode {
    /// The account needs to be reconnected.
    Reconnect,
    /// The provider could not be reached.
    Unavailable,
    /// The mailbox listing failed.
    ListingFailed,
    /// Too many fetches failed in a row: the pass was aborted.
    TooManyFailures,
    /// Some mails could not be fetched; the pass still completed.
    MailsFailed,
    /// The listing was cut at its limit; the pass still completed.
    ListingCut,
}

impl HistoryErrorCode {
    /// The stable code, as stored and sent to the client.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reconnect => "reconnect",
            Self::Unavailable => "unavailable",
            Self::ListingFailed => "listing_failed",
            Self::TooManyFailures => "too_many_failures",
            Self::MailsFailed => "mails_failed",
            Self::ListingCut => "listing_cut",
        }
    }

    /// The code back from its stable string, `None` when unknown.
    pub fn parse(raw: &str) -> Option<HistoryErrorCode> {
        match raw {
            "reconnect" => Some(Self::Reconnect),
            "unavailable" => Some(Self::Unavailable),
            "listing_failed" => Some(Self::ListingFailed),
            "too_many_failures" => Some(Self::TooManyFailures),
            "mails_failed" => Some(Self::MailsFailed),
            "listing_cut" => Some(Self::ListingCut),
            _ => None,
        }
    }
}

/// Where an account's history indexing stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryState {
    /// Start of the last pass, complete or not; for a pass that aborted,
    /// the time of the abort, so the retry counts from the failure.
    pub run_at: Option<DateTime<Utc>>,
    /// End of the last complete pass.
    pub done_at: Option<DateTime<Utc>>,
    /// The problem met by the last pass, if any.
    pub error: Option<HistoryErrorCode>,
    /// Mails stored by history passes, all passes summed.
    pub indexed: u64,
}

impl HistoryState {
    /// Whether the last pass ran to its end: `done_at` is set and not
    /// older than `run_at`.
    pub fn complete(&self) -> bool {
        self.done_at
            .is_some_and(|done| self.run_at.is_none_or(|run| done >= run))
    }

    /// When the next pass is due, `None` when the switch is off.
    ///
    /// In order: a complete pass runs again `HISTORY_RESCAN` after it
    /// ended, whatever its error; an aborted pass (started, with an
    /// error) retries `HISTORY_RETRY` after it failed (`run_at` is then the
    /// failure time, not the start); anything else
    /// (never run, or stopped without error) is due at once.
    pub fn next_run(&self, enabled: bool, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        if !enabled {
            return None;
        }
        if self.complete() {
            return self.done_at.map(|done| done + HISTORY_RESCAN);
        }
        match (self.run_at, self.error) {
            (Some(run), Some(_)) => Some(run + HISTORY_RETRY),
            _ => Some(now),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap()
    }

    fn state(
        run_at: Option<DateTime<Utc>>,
        done_at: Option<DateTime<Utc>>,
        error: Option<HistoryErrorCode>,
    ) -> HistoryState {
        HistoryState {
            run_at,
            done_at,
            error,
            indexed: 0,
        }
    }

    #[test]
    fn off_never_runs() {
        let s = state(None, None, None);
        assert_eq!(s.next_run(false, t0()), None);
        let s = state(
            Some(t0() - TimeDelta::hours(2)),
            Some(t0() - TimeDelta::hours(1)),
            None,
        );
        assert_eq!(s.next_run(false, t0()), None);
    }

    #[test]
    fn never_run_runs_now() {
        assert_eq!(HistoryState::default().next_run(true, t0()), Some(t0()));
    }

    #[test]
    fn complete_runs_a_day_later() {
        let done = t0() - TimeDelta::hours(1);
        let s = state(Some(t0() - TimeDelta::hours(2)), Some(done), None);
        assert_eq!(s.next_run(true, t0()), Some(done + TimeDelta::days(1)));
    }

    #[test]
    fn complete_with_failed_mails_runs_a_day_later() {
        let done = t0() - TimeDelta::hours(1);
        for code in [HistoryErrorCode::MailsFailed, HistoryErrorCode::ListingCut] {
            let s = state(Some(t0() - TimeDelta::hours(2)), Some(done), Some(code));
            assert_eq!(s.next_run(true, t0()), Some(done + TimeDelta::days(1)));
        }
    }

    #[test]
    fn aborted_retries_after_30_minutes() {
        let s = state(
            Some(t0() - TimeDelta::minutes(10)),
            None,
            Some(HistoryErrorCode::TooManyFailures),
        );
        assert_eq!(s.next_run(true, t0()), Some(t0() + TimeDelta::minutes(20)));
    }

    #[test]
    fn aborted_after_a_complete_pass_retries_after_30_minutes() {
        let s = state(
            Some(t0() - TimeDelta::minutes(10)),
            Some(t0() - TimeDelta::days(1)),
            Some(HistoryErrorCode::Reconnect),
        );
        assert_eq!(s.next_run(true, t0()), Some(t0() + TimeDelta::minutes(20)));
    }

    #[test]
    fn stopped_without_error_runs_now() {
        let s = state(
            Some(t0() - TimeDelta::minutes(10)),
            Some(t0() - TimeDelta::days(1)),
            None,
        );
        assert_eq!(s.next_run(true, t0()), Some(t0()));
    }

    #[test]
    fn error_code_round_trip() {
        let all = [
            (HistoryErrorCode::Reconnect, "reconnect"),
            (HistoryErrorCode::Unavailable, "unavailable"),
            (HistoryErrorCode::ListingFailed, "listing_failed"),
            (HistoryErrorCode::TooManyFailures, "too_many_failures"),
            (HistoryErrorCode::MailsFailed, "mails_failed"),
            (HistoryErrorCode::ListingCut, "listing_cut"),
        ];
        for (code, text) in all {
            assert_eq!(code.as_str(), text);
            assert_eq!(HistoryErrorCode::parse(text), Some(code));
        }
        assert_eq!(HistoryErrorCode::parse("other"), None);
    }
}
