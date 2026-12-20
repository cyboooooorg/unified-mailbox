//! Indexing an account's mail history (#31): one pass for one account,
//! with no Claude call and no write to the mailbox.

mod pass;

use chrono::{DateTime, Utc};
use domain::{Account, HistoryState, JobId};

use crate::Deps;

pub use pass::*;

/// What the client shows of an account's history indexing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryView {
    /// Where the indexing stands.
    pub state: HistoryState,
    /// The running history job, to follow on SSE.
    pub job: Option<JobId>,
    /// When the next pass is due: `None` while a pass runs or when the
    /// switch is off.
    pub next_run_at: Option<DateTime<Utc>>,
}

/// The history view of `account`, from its stored state and the
/// runtime's running job.
pub fn history_view(deps: &Deps, account: &Account) -> HistoryView {
    let job = deps.sync.history_job(account.id);
    let next_run_at = if job.is_some() {
        None
    } else {
        account
            .history
            .next_run(account.history_enabled, deps.clock.now())
    };
    HistoryView {
        state: account.history.clone(),
        job,
        next_run_at,
    }
}
