//! `MailFailures`: counts classification failures per mail.
//!
//! The counts live in memory and are lost on restart, as in Mailbot
//! (persisting them is tracked by #22). Only `Failed` reaches it:
//! `Unavailable` and `Paused` defer the mail without counting, and
//! `Rejected` clears the key.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;

/// Failures after which a mail is given up on.
pub const MAX_MAIL_TRIES: u32 = 3;

/// What to do with a mail after a failure.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Retry,
    GiveUp,
}

/// Failure count per mail key.
pub struct MailFailures<K: Hash + Eq> {
    counts: Mutex<HashMap<K, u32>>,
}

impl<K: Hash + Eq> Default for MailFailures<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Hash + Eq> MailFailures<K> {
    pub fn new() -> Self {
        MailFailures {
            counts: Mutex::new(HashMap::new()),
        }
    }

    /// Counts one `Failed`; `GiveUp` at the third, which clears the key.
    pub fn record(&self, key: K) -> Verdict {
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        let count = counts.get(&key).copied().unwrap_or(0) + 1;
        if count >= MAX_MAIL_TRIES {
            counts.remove(&key);
            Verdict::GiveUp
        } else {
            counts.insert(key, count);
            Verdict::Retry
        }
    }

    /// On success or rejection.
    pub fn clear(&self, key: &K) {
        self.counts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_up_at_the_third_failure() {
        let f = MailFailures::new();
        assert_eq!(f.record("a"), Verdict::Retry);
        assert_eq!(f.record("a"), Verdict::Retry);
        assert_eq!(f.record("a"), Verdict::GiveUp);
    }

    #[test]
    fn give_up_clears_the_key() {
        let f = MailFailures::new();
        for _ in 0..3 {
            f.record("a");
        }
        assert_eq!(f.record("a"), Verdict::Retry);
    }

    #[test]
    fn clear_resets_the_count() {
        let f = MailFailures::new();
        f.record("a");
        f.record("a");
        f.clear(&"a");
        assert_eq!(f.record("a"), Verdict::Retry);
    }

    #[test]
    fn keys_are_independent() {
        let f = MailFailures::new();
        f.record("a");
        f.record("a");
        assert_eq!(f.record("b"), Verdict::Retry);
        assert_eq!(f.record("a"), Verdict::GiveUp);
    }
}
