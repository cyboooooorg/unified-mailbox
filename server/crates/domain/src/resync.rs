//! When an account's full resync runs: the rule from its stored state.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use crate::MailId;
use crate::prune::PruneState;

/// What is stored about an account's full resync.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResyncState {
    /// A resync was asked for (by the user or the server).
    pub requested_at: Option<DateTime<Utc>>,
    /// The request also classifies the mails it finds.
    pub classify: bool,
    /// A run began and has not finished: it resumes.
    pub started_at: Option<DateTime<Utc>>,
    /// The inventory of the run in progress ended.
    pub inventoried_at: Option<DateTime<Utc>>,
    /// The last run that finished.
    pub last_done_at: Option<DateTime<Utc>>,
    /// The last mail the label check of the run in progress handled:
    /// the next pass resumes after it.
    pub label_after: Option<MailId>,
    /// The last mail the label check of the run in progress walked, when
    /// `label_after` is behind it (a pass ended with labels left
    /// unwritten): the next pass walks the mails up to it again only for
    /// their labels, counting nothing else. `None` otherwise.
    pub label_walked: Option<MailId>,
    /// The mails of the run in progress whose labels could not be
    /// written, ascending, without duplicates: the next pass counts them
    /// once. Empty when no run is in progress or nothing is marked.
    pub label_failed: Vec<MailId>,
    /// The mail the last blocked pass of the label check stopped at;
    /// `None` when no pass of the run in progress was blocked.
    pub label_blocked: Option<BlockedMail>,
    /// How the last prune ended; `None` until a run writes one.
    pub prune: Option<PruneState>,
    /// Since when the label check of the run in progress waits for an
    /// unavailable classifier; `None` while it does not.
    pub label_stalled_since: Option<DateTime<Utc>>,
    /// Why the label check of the run in progress stopped asking the
    /// classifier; `None` while it still does.
    pub label_abandoned: Option<LabelAbandon>,
    /// The waiting request asks for a label sync.
    pub sync_labels: bool,
    /// The run in progress is a label sync.
    pub run_sync_labels: bool,
}

/// The passes in a row blocked on one mail before the walk goes on
/// without it: a provider that always refuses it would block for ever.
pub const BLOCKED_PASSES: u32 = 5;

/// A mail the provider would not take, or give, for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockedMail {
    pub mail: MailId,
    /// The passes in a row that stopped at it.
    pub passes: u32,
}

/// Why a label check stopped asking the classifier. Not to be confused
/// with `ResyncStatus::Abandoned` (an account that cannot be read).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbandonCause {
    /// The classifier refused for good (bad key, no access).
    Permanent,
    /// It stayed unavailable for the whole `SyncPolicy::label_stall`.
    Stalled,
}

impl AbandonCause {
    /// The stable code stored.
    pub fn code(self) -> &'static str {
        match self {
            Self::Permanent => "permanent",
            Self::Stalled => "stalled",
        }
    }

    /// The cause of a code; `None` for an unknown one.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "permanent" => Some(Self::Permanent),
            "stalled" => Some(Self::Stalled),
            _ => None,
        }
    }
}

/// The end of a label check's questions to the classifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelAbandon {
    pub cause: AbandonCause,
    /// What the classifier last said, for the audit entry.
    pub detail: Option<String>,
}

/// What a label check stores in one write: its cursor, its stall and
/// its abandon. A field left `None` keeps what is stored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LabelCheckpoint {
    /// `None`: keep the stored cursor.
    pub after: Option<MailId>,
    /// `None`: keep the stored stall; `Some(None)` clears it.
    pub stalled_since: Option<Option<DateTime<Utc>>>,
    /// `None`, or an abandon already stored: keep the stored one.
    pub abandon: Option<LabelAbandon>,
    /// How far the walk went, when the cursor is behind it (see
    /// [`ResyncState::label_walked`]). `None`: keep the stored mark;
    /// `Some(None)` clears it.
    pub walked: Option<Option<MailId>>,
    /// The failure mark (see [`ResyncState::label_failed`]). `None`:
    /// keep the stored set; `Some(ids)` replaces it; `Some(vec![])`
    /// clears it.
    pub failed: Option<Vec<MailId>>,
    /// `None`: keep the stored one.
    pub blocked: Option<BlockedMail>,
}

impl LabelCheckpoint {
    /// Whether it changes nothing (every field is `None`).
    pub fn is_empty(&self) -> bool {
        self.after.is_none()
            && self.stalled_since.is_none()
            && self.abandon.is_none()
            && self.walked.is_none()
            && self.failed.is_none()
            && self.blocked.is_none()
    }
}

/// What the sync loop does about the resync now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResyncPhase {
    Idle,
    /// A run should start.
    Due {
        classify: bool,
    },
    /// A run is in progress.
    Inventory {
        started_at: DateTime<Utc>,
    },
    /// The inventory ended; the label check of the run is in progress.
    LabelCheck {
        started_at: DateTime<Utc>,
    },
}

impl ResyncState {
    /// The phase at `now`: a started run goes on, then a request, then
    /// the interval since the last run (`None`: only on request).
    pub fn phase(&self, now: DateTime<Utc>, interval: Option<Duration>) -> ResyncPhase {
        if let Some(started_at) = self.started_at {
            return if self.inventoried_at.is_some() {
                ResyncPhase::LabelCheck { started_at }
            } else {
                ResyncPhase::Inventory { started_at }
            };
        }
        if self.requested_at.is_some() {
            return ResyncPhase::Due {
                classify: self.classify,
            };
        }
        let Some(interval) = interval else {
            return ResyncPhase::Idle;
        };
        let due = match self.last_done_at {
            None => true,
            Some(done) => TimeDelta::from_std(interval).is_ok_and(|i| now - done >= i),
        };
        if due {
            ResyncPhase::Due { classify: false }
        } else {
            ResyncPhase::Idle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const DAY: Duration = Duration::from_secs(24 * 3600);

    #[test]
    fn abandon_cause_codes_round_trip() {
        for cause in [AbandonCause::Permanent, AbandonCause::Stalled] {
            assert_eq!(AbandonCause::from_code(cause.code()), Some(cause));
        }
        assert_eq!(AbandonCause::Permanent.code(), "permanent");
        assert_eq!(AbandonCause::Stalled.code(), "stalled");
        assert_eq!(AbandonCause::from_code("other"), None);
    }

    fn at(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, day, hour, 0, 0).unwrap()
    }

    fn done(t: DateTime<Utc>) -> ResyncState {
        ResyncState {
            last_done_at: Some(t),
            ..ResyncState::default()
        }
    }

    #[test]
    fn never_done_is_due() {
        assert_eq!(
            ResyncState::default().phase(at(2, 0), Some(DAY)),
            ResyncPhase::Due { classify: false }
        );
    }

    #[test]
    fn done_within_interval_is_idle() {
        assert_eq!(
            done(at(1, 12)).phase(at(2, 6), Some(DAY)),
            ResyncPhase::Idle
        );
    }

    #[test]
    fn done_past_interval_is_due() {
        assert_eq!(
            done(at(1, 12)).phase(at(2, 12), Some(DAY)),
            ResyncPhase::Due { classify: false }
        );
    }

    #[test]
    fn manual_only_is_idle_until_requested() {
        assert_eq!(
            ResyncState::default().phase(at(2, 0), None),
            ResyncPhase::Idle
        );
        let asked = ResyncState {
            requested_at: Some(at(2, 0)),
            ..ResyncState::default()
        };
        assert_eq!(
            asked.phase(at(2, 0), None),
            ResyncPhase::Due { classify: false }
        );
    }

    #[test]
    fn request_is_due_with_its_classify_flag() {
        let s = ResyncState {
            requested_at: Some(at(2, 0)),
            classify: true,
            last_done_at: Some(at(2, 0)),
            ..ResyncState::default()
        };
        assert_eq!(
            s.phase(at(2, 1), Some(DAY)),
            ResyncPhase::Due { classify: true }
        );
    }

    #[test]
    fn started_run_is_inventory() {
        let s = ResyncState {
            started_at: Some(at(2, 0)),
            requested_at: Some(at(2, 0)),
            ..ResyncState::default()
        };
        assert_eq!(
            s.phase(at(2, 1), Some(DAY)),
            ResyncPhase::Inventory {
                started_at: at(2, 0)
            }
        );
    }

    #[test]
    fn phase_label_check_when_inventoried() {
        let s = ResyncState {
            started_at: Some(at(2, 0)),
            inventoried_at: Some(at(2, 1)),
            ..ResyncState::default()
        };
        assert_eq!(
            s.phase(at(2, 2), Some(DAY)),
            ResyncPhase::LabelCheck {
                started_at: at(2, 0)
            }
        );
    }

    #[test]
    fn inventoried_without_start_is_not_label_check() {
        let s = ResyncState {
            inventoried_at: Some(at(2, 1)),
            requested_at: Some(at(2, 0)),
            ..ResyncState::default()
        };
        assert_eq!(
            s.phase(at(2, 2), Some(DAY)),
            ResyncPhase::Due { classify: false }
        );
    }
}
