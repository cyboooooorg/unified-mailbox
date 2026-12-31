//! `SyncRuntime`: what the sync and resync loops keep in memory (the
//! sync cycle, the resync rounds, the per-account locks), shared through
//! `Deps`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_lock::{MutexGuardArc, Semaphore};
use chrono::{DateTime, Utc};
use domain::{AccountId, JobId, MailId, MessageKey};

use crate::jobs::{JobHandle, RunningJob};

/// Mails processed at once across all accounts.
pub const MAX_MAILS_IN_FLIGHT: usize = 8;

/// Between two cycles while a client waits for a mail.
pub const WATCHED_INTERVAL: Duration = Duration::from_secs(15);

/// The in-memory state of the sync and resync loops (the sync cycle,
/// the resync rounds, the per-account locks), lost on restart.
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
    /// Until when a client waits for a mail ([`WatchMails`](super::WatchMails)).
    pub watched_until: Mutex<Option<DateTime<Utc>>>,
    /// The job of a requested sync that no cycle has taken yet.
    pub waiting: Mutex<Option<JobHandle>>,
    /// Held by `RequestSync` from the check of `waiting` to its store, so
    /// that concurrent requests create one job; `RequestResync` holds it
    /// the same way.
    pub request: async_lock::Mutex<()>,
    /// The requested resyncs still running, oldest first, followed by
    /// the resync rounds. Never held across an `.await`.
    pub resync_jobs: Mutex<Vec<ResyncJob>>,
    /// The running history job of each account, while its pass runs.
    pub history: Mutex<HashMap<AccountId, JobId>>,
    /// One lock per account, made on first use: held for the whole of an
    /// incremental pass, and for a full pass up to its pass record (its
    /// label check runs released), so that an incremental pass never runs
    /// beside the listing, reconciliation, indexing, inventory, lock
    /// mirror or pass record of another pass on one account. The map
    /// itself is never held across an `.await`.
    accounts: Mutex<HashMap<AccountId, Arc<async_lock::Mutex<()>>>>,
    /// One lock per mail being moved: a pass and the user never move the
    /// same mail at the same time.
    mails: Mutex<HashMap<MailId, Arc<async_lock::Mutex<()>>>>,
    /// The mails the user is moving. On a provider where a move changes the
    /// id, a pass can list the new one before it is stored.
    moving: Arc<Mutex<Vec<(AccountId, MessageKey)>>>,
}

/// The lock of one mail, held until dropped.
#[derive(Debug)]
pub struct MailGuard {
    _held: MutexGuardArc<()>,
}

/// Announces a mail as being moved, until dropped.
#[derive(Debug)]
pub struct Moving {
    mail: (AccountId, MessageKey),
    all: Arc<Mutex<Vec<(AccountId, MessageKey)>>>,
}

impl Drop for Moving {
    fn drop(&mut self) {
        let mut all = self.all.lock().unwrap();
        if let Some(at) = all.iter().position(|one| *one == self.mail) {
            all.swap_remove(at);
        }
    }
}

/// An account's pass lock, held until dropped. Owned: it can be held
/// across an `.await` and moved between futures, and handed to
/// `SyncAccount::execute_holding`, which drops it before the label check.
#[derive(Debug)]
pub struct AccountGuard {
    _held: MutexGuardArc<()>,
}

/// A requested full resync, followed across resync rounds until every
/// account it covers finished a run that started after the request.
pub struct ResyncJob {
    /// When the job was requested: a run started before does not count.
    pub created_at: DateTime<Utc>,
    /// A resync round started since the job was created: later requests
    /// get a new job.
    pub started: bool,
    /// The accounts whose run has not ended yet.
    pub pending: HashSet<AccountId>,
    /// The accounts the job covers, finished or not: the job's total.
    pub total: u64,
    /// The accounts whose cut tag listing the job already counted in
    /// `label_listing_cut`: a run takes several passes, each listing
    /// again, but the job counts an account once.
    pub listing_cut: HashSet<AccountId>,
    pub job: RunningJob,
}

impl std::fmt::Debug for ResyncJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResyncJob")
            .field("created_at", &self.created_at)
            .field("started", &self.started)
            .field("pending", &self.pending)
            .field("total", &self.total)
            .field("listing_cut", &self.listing_cut)
            .finish_non_exhaustive()
    }
}

impl SyncRuntime {
    /// Hands the waiting sync job to the cycle about to run.
    pub fn take_waiting(&self) -> Option<JobHandle> {
        self.waiting.lock().unwrap().take()
    }

    /// The job of the account's running history pass, if any.
    pub fn history_job(&self, id: AccountId) -> Option<JobId> {
        self.history.lock().unwrap().get(&id).copied()
    }

    pub fn set_next_sync(&self, at: Option<DateTime<Utc>>) {
        *self.next_sync_at.lock().unwrap() = at;
    }

    /// How long the loop waits between two cycles: `usual`, or less while a
    /// client waits for a mail.
    pub fn pace(&self, usual: Duration, now: DateTime<Utc>) -> Duration {
        let watched = self.watched_until.lock().unwrap();
        if watched.is_some_and(|until| now < until) {
            usual.min(WATCHED_INTERVAL)
        } else {
            usual
        }
    }

    /// The account's pass lock, when no pass holds it: the sync cycle
    /// skips a busy account.
    pub fn try_account(&self, id: AccountId) -> Option<AccountGuard> {
        self.lock_of(id)
            .try_lock_arc()
            .map(|held| AccountGuard { _held: held })
    }

    /// The account's pass lock, once the pass holding it ends: the resync
    /// round waits for an incremental pass.
    pub async fn account(&self, id: AccountId) -> AccountGuard {
        let lock = self.lock_of(id);
        AccountGuard {
            _held: lock.lock_arc().await,
        }
    }

    /// The lock of the mail, once whoever moves it is done. Held around the
    /// move and its record; what was read of the mail before is read again.
    pub async fn mail(&self, id: MailId) -> MailGuard {
        let lock = {
            let mut mails = self.mails.lock().unwrap();
            mails.retain(|_, lock| Arc::strong_count(lock) > 1);
            mails.entry(id).or_default().clone()
        };
        MailGuard {
            _held: lock.lock_arc().await,
        }
    }

    /// Announces that the user is moving the mail of that key.
    pub fn moving(&self, account: AccountId, key: MessageKey) -> Moving {
        let mail = (account, key);
        self.moving.lock().unwrap().push(mail.clone());
        Moving {
            mail,
            all: self.moving.clone(),
        }
    }

    /// Whether the user is moving the mail of that key: what a pass takes
    /// for a new mail is then the same one, under its next id.
    pub fn is_moving(&self, account: AccountId, key: Option<&MessageKey>) -> bool {
        let moving = self.moving.lock().unwrap();
        key.is_some_and(|key| moving.iter().any(|(of, one)| *of == account && one == key))
    }

    fn lock_of(&self, id: AccountId) -> Arc<async_lock::Mutex<()>> {
        self.accounts.lock().unwrap().entry(id).or_default().clone()
    }
}

impl Default for SyncRuntime {
    fn default() -> Self {
        SyncRuntime {
            slots: Semaphore::new(MAX_MAILS_IN_FLIGHT),
            retry_at: Mutex::new(HashMap::new()),
            running: AtomicBool::new(false),
            next_sync_at: Mutex::new(None),
            watched_until: Mutex::new(None),
            waiting: Mutex::new(None),
            request: async_lock::Mutex::new(()),
            resync_jobs: Mutex::new(Vec::new()),
            history: Mutex::new(HashMap::new()),
            accounts: Mutex::new(HashMap::new()),
            mails: Mutex::default(),
            moving: Arc::default(),
        }
    }
}
