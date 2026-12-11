//! Removing from the index the mails the provider no longer has.
//!
//! A mail marked gone stays in the index for [`PRUNE_DELAY`]; if a
//! complete inventory still lacks it after that, it is pruned. The
//! [`breaker`] stops a run that would remove a suspicious share of the
//! mails the inventory kept.

use chrono::{DateTime, TimeDelta, Utc};

use crate::mail::Location;

/// How long a mail stays gone before it can be pruned.
pub const PRUNE_DELAY: TimeDelta = TimeDelta::hours(12);

/// The breaker trips when the missing mails exceed this share (percent)
/// of the kept ones.
pub const PRUNE_MAX_SHARE_PERCENT: u64 = 10;

/// Below this many missing mails the breaker never trips.
pub const PRUNE_MIN_MISSING: u64 = 20;

/// Whether a mail in this location counts in the breaker's figures:
/// `Trash` and `Junk` churn on their own, so they are left out.
pub fn counts_for_breaker(location: &Location) -> bool {
    !matches!(location, Location::Trash | Location::Junk)
}

/// Whether the breaker trips (true) and the prune is suspended.
///
/// `kept` counts every stored mail in scope (outside trash and junk),
/// missing ones included, `kept_missing` those the inventory did not list. It trips when `kept_missing` reaches
/// [`PRUNE_MIN_MISSING`] and is more than [`PRUNE_MAX_SHARE_PERCENT`]
/// percent of `kept`, unless the user `accepted` that many missing mails.
pub fn breaker(kept: u64, kept_missing: u64, accepted: Option<u64>) -> bool {
    if kept_missing < PRUNE_MIN_MISSING {
        return false;
    }
    if accepted.is_some_and(|n| kept_missing <= n) {
        return false;
    }
    kept_missing * 100 > kept * PRUNE_MAX_SHARE_PERCENT
}

/// How the last prune ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PruneStatus {
    /// The prune ran.
    Done,
    /// The breaker tripped: nothing was removed.
    Suspended,
    /// The inventory was not complete: nothing was decided.
    Skipped,
}

impl PruneStatus {
    /// The stable code stored and exposed.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Suspended => "suspended",
            Self::Skipped => "skipped",
        }
    }

    /// The status of a code; `None` for an unknown one.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "done" => Some(Self::Done),
            "suspended" => Some(Self::Suspended),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }
}

/// What the last prune did, kept for the client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PruneState {
    pub status: PruneStatus,
    /// When the run ended.
    pub at: DateTime<Utc>,
    /// Every stored mail within the breaker's scope, missing ones
    /// included.
    pub kept: u64,
    /// Those of them the inventory did not list.
    pub missing: u64,
    /// Rows removed by this run.
    pub removed: u64,
    /// Gone rows still within [`PRUNE_DELAY`].
    pub waiting: u64,
    /// The number of missing mails the user accepted, if any.
    pub accepted: Option<u64>,
    /// The rows pruned over the account's life (`pruned_total`), kept
    /// across runs; counted by each removal, not by the run's state.
    pub total: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaker_holds_at_exactly_ten_percent() {
        assert!(!breaker(200, 20, None));
    }

    #[test]
    fn breaker_trips_just_above_ten_percent() {
        assert!(breaker(200, 21, None));
    }

    #[test]
    fn breaker_needs_twenty_missing() {
        assert!(!breaker(40, 19, None));
        assert!(breaker(100, 20, None));
    }

    #[test]
    fn breaker_never_trips_on_empty_kept() {
        assert!(!breaker(0, 0, None));
    }

    #[test]
    fn mailbot_case_ten_of_forty_no_longer_trips() {
        // Deliberate deviation (spec, floor of 20): Mailbot tripped here.
        assert!(!breaker(40, 10, None));
    }

    #[test]
    fn accepted_lifts_the_breaker_up_to_its_number() {
        assert!(!breaker(100, 25, Some(25)));
        assert!(breaker(100, 26, Some(25)));
    }

    #[test]
    fn trash_and_junk_are_not_counted() {
        assert!(!counts_for_breaker(&Location::Trash));
        assert!(!counts_for_breaker(&Location::Junk));
        assert!(counts_for_breaker(&Location::Archive));
        assert!(counts_for_breaker(&Location::Inbox));
    }

    #[test]
    fn status_codes_round_trip() {
        for s in [
            PruneStatus::Done,
            PruneStatus::Suspended,
            PruneStatus::Skipped,
        ] {
            assert_eq!(PruneStatus::from_code(s.code()), Some(s));
        }
        assert_eq!(PruneStatus::from_code("other"), None);
    }
}
