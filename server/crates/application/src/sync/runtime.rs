//! `SyncRuntime`: what the sync loop keeps in memory, shared through
//! `Deps`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use async_lock::Semaphore;
use chrono::{DateTime, Utc};
use domain::AccountId;

use crate::jobs::{JobHandle, RunningJob};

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
    /// A cycle is running: set by `SyncAll` for its whole duration.
    pub running: AtomicBool,
    /// When the loop's next cycle starts, as far as it knows; `None`
    /// while a cycle runs or the loop is paused.
    pub next_sync_at: Mutex<Option<DateTime<Utc>>>,
    /// The job of a requested sync that no cycle has taken yet.
    pub waiting: Mutex<Option<JobHandle>>,
    /// Held by `RequestSync` from the check of `waiting` to its store, so
    /// that concurrent requests create one job; `RequestResync` holds it
    /// the same way.
    pub request: async_lock::Mutex<()>,
    /// The requested resyncs still running, oldest first. Never held
    /// across an `.await`.
    pub resync_jobs: Mutex<Vec<ResyncJob>>,
}

/// A requested full resync, followed across sync cycles until every
/// account it covers finished a run that started after the request.
pub struct ResyncJob {
    /// When the job was requested: a run started before does not count.
    pub created_at: DateTime<Utc>,
    /// A cycle started since the job was created: later requests get a
    /// new job.
    pub started: bool,
    /// The accounts whose run has not ended yet.
    pub pending: HashSet<AccountId>,
    /// The accounts the job covers, finished or not: the job's total.
    pub total: u64,
    pub job: RunningJob,
}

impl std::fmt::Debug for ResyncJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResyncJob")
            .field("created_at", &self.created_at)
            .field("started", &self.started)
            .field("pending", &self.pending)
            .field("total", &self.total)
            .finish_non_exhaustive()
    }
}

impl SyncRuntime {
    /// Hands the waiting sync job to the cycle about to run.
    pub fn take_waiting(&self) -> Option<JobHandle> {
        self.waiting.lock().unwrap().take()
    }

    pub fn set_next_sync(&self, at: Option<DateTime<Utc>>) {
        *self.next_sync_at.lock().unwrap() = at;
    }
}

impl Default for SyncRuntime {
    fn default() -> Self {
        SyncRuntime {
            slots: Semaphore::new(MAX_MAILS_IN_FLIGHT),
            retry_at: Mutex::new(HashMap::new()),
            running: AtomicBool::new(false),
            next_sync_at: Mutex::new(None),
            waiting: Mutex::new(None),
            request: async_lock::Mutex::new(()),
            resync_jobs: Mutex::new(Vec::new()),
        }
    }
}
