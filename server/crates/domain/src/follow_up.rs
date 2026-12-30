//! What is still expected of a conversation: an answer from the user, or
//! one to a mail the user sent.

use chrono::{DateTime, TimeDelta, Utc};

/// A mail sent longer ago no longer waits for a reply.
const WAITING_MAX_DAYS: i64 = 60;

/// Nobody answers from an address that contains one of these, in lower case.
pub const NO_REPLY: [&str; 11] = [
    "unsubscribe",
    "desabonnement",
    "désabonnement",
    "noreply",
    "no-reply",
    "no_reply",
    "donotreply",
    "do-not-reply",
    "ne-pas-repondre",
    "nepasrepondre",
    "ne_pas_repondre",
];

/// `REPLY_DAYS` and `FOLLOWUP_DAYS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FollowUpPolicy {
    /// A mail received earlier is no longer to reply.
    pub reply_days: u16,
    /// A mail sent waits for a reply after that.
    pub followup_days: u16,
}

impl Default for FollowUpPolicy {
    fn default() -> Self {
        FollowUpPolicy {
            reply_days: 30,
            followup_days: 3,
        }
    }
}

/// The policy at one moment. Every bound is included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FollowUpWindow {
    /// A mail to reply was received since.
    pub reply_since: DateTime<Utc>,
    /// A mail that waits was sent since...
    pub sent_since: DateTime<Utc>,
    /// ...and until.
    pub sent_until: DateTime<Utc>,
}

impl FollowUpPolicy {
    pub fn window(&self, now: DateTime<Utc>) -> FollowUpWindow {
        FollowUpWindow {
            reply_since: now - TimeDelta::days(i64::from(self.reply_days)),
            sent_since: now - TimeDelta::days(WAITING_MAX_DAYS),
            sent_until: now - TimeDelta::days(i64::from(self.followup_days)),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn the_window_goes_back_from_now() {
        let day = |month, day| Utc.with_ymd_and_hms(2026, month, day, 9, 30, 0).unwrap();
        let window = FollowUpPolicy::default().window(day(12, 30));
        assert_eq!(window.reply_since, day(11, 30));
        assert_eq!(window.sent_since, day(10, 31));
        assert_eq!(window.sent_until, day(12, 27));
        let policy = FollowUpPolicy {
            reply_days: 1,
            followup_days: 30,
        };
        let window = policy.window(day(12, 30));
        assert_eq!(window.reply_since, day(12, 29));
        assert_eq!(window.sent_until, day(11, 30));
    }
}
