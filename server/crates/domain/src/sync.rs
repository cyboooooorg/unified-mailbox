//! The sync loop's settings: how often it polls and how far back it reads.

use std::time::Duration;

use chrono::TimeDelta;

use crate::audit::coded_enum;
use crate::mail::Location;

/// A folder the sync loop reads. `Inbox` and `Junk` are reconciled
/// against the store; `Sent` is read apart (indexed, never reconciled).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyncFolder {
    Inbox,
    Junk,
    Sent,
}

impl SyncFolder {
    /// The reconciled folders in sync order: inbox, then junk. `Sent` is
    /// not in it: its listing is read apart and never reconciled.
    pub fn all() -> [SyncFolder; 2] {
        [SyncFolder::Inbox, SyncFolder::Junk]
    }

    pub fn location(self) -> Location {
        match self {
            Self::Inbox => Location::Inbox,
            Self::Junk => Location::Junk,
            Self::Sent => Location::Sent,
        }
    }
}

coded_enum! {
    /// Why an account's last sync did not fully succeed.
    SyncError {
        ProviderUnavailable => "provider_unavailable",
        MailsFailed => "mails_failed",
        LocksFailed => "locks_failed",
        ClassifierPaused => "classifier_paused",
    }
}

/// What the sync loop reads, read once from the configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncPolicy {
    /// Time between two sync cycles.
    pub poll_interval: Duration,
    /// Days of inbox mail the classifier is asked about.
    pub backfill_days: u32,
    /// Days of junk mail read.
    pub junk_days: u32,
    /// Days of inbox mail indexed without classification.
    pub index_days: u32,
    /// Mails indexed per cycle at most.
    pub index_per_cycle: usize,
    /// Time between two full resyncs of an account; `None` runs one only
    /// when asked.
    pub resync_interval: Option<Duration>,
    /// How long a requested resync waits for an unavailable classifier
    /// before its label check goes on without it.
    pub label_stall: Duration,
    /// How long a requested resync leaves a mail whose classification the
    /// classifier rejected or failed before asking again.
    pub label_retry: Duration,
}

impl SyncPolicy {
    /// How far back the folder is listed: the inbox reads whichever of
    /// the index and backfill windows is larger.
    pub fn window(&self, folder: SyncFolder) -> TimeDelta {
        let days = match folder {
            SyncFolder::Inbox | SyncFolder::Sent => self.index_days.max(self.backfill_days),
            SyncFolder::Junk => self.junk_days,
        };
        TimeDelta::days(i64::from(days))
    }

    /// How far back the classifier is asked about a mail; `Sent` mail is
    /// never classified.
    pub fn ask_window(&self, folder: SyncFolder) -> TimeDelta {
        let days = match folder {
            SyncFolder::Inbox => self.backfill_days,
            SyncFolder::Junk => self.junk_days,
            SyncFolder::Sent => return TimeDelta::zero(),
        };
        TimeDelta::days(i64::from(days))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(index_days: u32, backfill_days: u32) -> SyncPolicy {
        SyncPolicy {
            poll_interval: Duration::from_secs(60),
            backfill_days,
            junk_days: 30,
            index_days,
            index_per_cycle: 200,
            resync_interval: Some(Duration::from_secs(24 * 3600)),
            label_stall: Duration::from_secs(6 * 3600),
            label_retry: Duration::from_secs(30 * 86_400),
        }
    }

    #[test]
    fn window_inbox_is_the_larger_of_index_and_backfill() {
        assert_eq!(policy(90, 3).window(SyncFolder::Inbox), TimeDelta::days(90));
        assert_eq!(policy(2, 3).window(SyncFolder::Inbox), TimeDelta::days(3));
    }

    #[test]
    fn window_junk_is_junk_days() {
        assert_eq!(policy(90, 3).window(SyncFolder::Junk), TimeDelta::days(30));
    }

    #[test]
    fn ask_window_per_folder() {
        let p = policy(90, 3);
        assert_eq!(p.ask_window(SyncFolder::Inbox), TimeDelta::days(3));
        assert_eq!(p.ask_window(SyncFolder::Junk), TimeDelta::days(30));
    }

    #[test]
    fn sent_reads_the_inbox_window_and_asks_about_nothing() {
        let p = policy(90, 3);
        assert_eq!(p.window(SyncFolder::Sent), p.window(SyncFolder::Inbox));
        assert_eq!(policy(2, 7).window(SyncFolder::Sent), TimeDelta::days(7));
        assert_eq!(p.ask_window(SyncFolder::Sent), TimeDelta::zero());
        assert_eq!(SyncFolder::Sent.location(), Location::Sent);
        assert_eq!(SyncFolder::all(), [SyncFolder::Inbox, SyncFolder::Junk]);
    }

    #[test]
    fn sync_error_codes_round_trip() {
        for code in [
            "provider_unavailable",
            "mails_failed",
            "locks_failed",
            "classifier_paused",
        ] {
            assert_eq!(SyncError::from_code(code).unwrap().code(), code);
        }
        assert!(SyncError::from_code("nope").is_none());
    }

    #[test]
    fn folders_map_to_locations_in_order() {
        assert_eq!(
            SyncFolder::all().map(SyncFolder::location),
            [Location::Inbox, Location::Junk]
        );
    }
}
