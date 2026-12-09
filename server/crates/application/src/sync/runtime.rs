//! `SyncRuntime`: what the sync loop keeps in memory, shared through
//! `Deps`.

use std::collections::HashMap;
use std::sync::Mutex;

use async_lock::Semaphore;
use chrono::{DateTime, Utc};
use domain::AccountId;

/// Mails processed at once across all accounts.
pub const MAX_MAILS_IN_FLIGHT: usize = 8;

/// The sync loop's in-memory state, lost on restart.
#[derive(Debug)]
pub struct SyncRuntime {
    /// One permit per mail being processed, across all accounts: a pass
    /// holds one only while it processes a mail or resumes a pending
    /// action.
    pub slots: Semaphore,
    /// Accounts whose provider asked to wait: no pass before that time.
    pub retry_at: Mutex<HashMap<AccountId, DateTime<Utc>>>,
}

impl Default for SyncRuntime {
    fn default() -> Self {
        SyncRuntime {
            slots: Semaphore::new(MAX_MAILS_IN_FLIGHT),
            retry_at: Mutex::new(HashMap::new()),
        }
    }
}
