//! The history loop: when the history passes run. `IndexHistory` (in
//! `application`) does the work of one pass, the indexing of one
//! account's whole mailbox (#31); this module owns the timing: which
//! account is due ([`domain::HistoryState::next_run`]), one pass at a
//! time, the wakes and the graceful stop. Unlike the sync and resync
//! loops it ignores the sync pause: the history is its own switch, per
//! account.

use std::sync::Arc;
use std::time::Duration;

use application::Deps;
use application::history::{HistoryEnd, IndexHistory};
use chrono::{DateTime, Utc};
use domain::AccountId;
use ports::StopSignal;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::sync::{Cut, shutdown_signaled, sleep_or_forever, within_grace};
use crate::system::WatchStop;

/// The longest wait between two looks at the accounts: a switch turned
/// on, or a retry delay that ended, is seen within it even with no wake.
pub const HISTORY_TICK: Duration = Duration::from_secs(60);

/// Starts the history loop.
///
/// Each round lists the accounts and runs, one at a time in id order, the
/// pass of every account whose next run is due. Then the loop waits until
/// the earliest next run still to come, `HISTORY_TICK` at most (the full
/// tick when an account is still due, after a storage error), and a wake
/// on `notify` (a switch turned on) cuts the wait short.
///
/// Once `true` is sent on `shutdown` (or its sender is gone) the loop ends
/// its wait at once and starts no new pass; a pass under way stops at its
/// next checkpoint and gets `STOP_GRACE` before it is dropped (it is not
/// complete, so it runs again at the next start). The returned task ends
/// then: await it, do not abort it.
pub fn spawn_history(
    deps: Deps,
    notify: Arc<Notify>,
    shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(run(deps, notify, shutdown))
}

async fn run(deps: Deps, notify: Arc<Notify>, mut shutdown: watch::Receiver<bool>) {
    let stop = WatchStop(shutdown.clone());
    loop {
        if stop.stopped() {
            break;
        }
        let mut cut = false;
        for id in due(&deps).await {
            if stop.stopped() {
                break;
            }
            let work = pass(&deps, id, &stop);
            let cut_log = Cut {
                code: "history_cut",
                message: "history: pass dropped at shutdown",
            };
            if within_grace(work, &mut shutdown, cut_log).await.is_none() {
                cut = true;
                break;
            }
        }
        if cut || stop.stopped() {
            break;
        }
        let wait = wait(&deps).await;
        // The shutdown wins over a wake or the timer ready at once.
        tokio::select! {
            biased;
            () = shutdown_signaled(&mut shutdown) => break,
            () = sleep_or_forever(Some(wait)) => {}
            () = notify.notified() => {}
        }
    }
    tracing::info!("history loop stopped");
}

/// The enabled accounts whose pass is due, in id order. A storage error is
/// logged and leaves none: the next tick tries again.
async fn due(deps: &Deps) -> Vec<AccountId> {
    let now = deps.clock.now();
    match deps.accounts.list().await {
        Ok(mut accounts) => {
            accounts.sort_by_key(|account| account.id);
            accounts
                .into_iter()
                .filter(|account| {
                    account
                        .history
                        .next_run(account.history_enabled, now)
                        .is_some_and(|at| at <= now)
                })
                .map(|account| account.id)
                .collect()
        }
        Err(_) => {
            tracing::warn!(
                code = "history_accounts_unlisted",
                "history: accounts not listed"
            );
            Vec::new()
        }
    }
}

/// How long to wait: until the earliest next run still to come, at most
/// `HISTORY_TICK`; the full tick when an account is still due.
async fn wait(deps: &Deps) -> Duration {
    let now = deps.clock.now();
    let Ok(accounts) = deps.accounts.list().await else {
        return HISTORY_TICK;
    };
    accounts
        .iter()
        .filter_map(|account| account.history.next_run(account.history_enabled, now))
        .filter(|at| *at > now)
        .map(|at| until(now, at))
        .min()
        .map_or(HISTORY_TICK, |wait| wait.min(HISTORY_TICK))
}

fn until(now: DateTime<Utc>, at: DateTime<Utc>) -> Duration {
    (at - now).to_std().unwrap_or(Duration::ZERO)
}

/// One pass; its end is logged with the account id only (the counts are
/// in the job). Always `false`: there is no backlog to chase.
async fn pass(deps: &Deps, id: AccountId, stop: &WatchStop) -> bool {
    match IndexHistory::new(deps.clone()).execute(id, stop).await {
        Ok(end) => log_end(id, end),
        Err(_) => tracing::warn!(
            code = "history_pass_failed",
            account = id.get(),
            "history: pass failed"
        ),
    }
    false
}

fn log_end(id: AccountId, end: HistoryEnd) {
    tracing::info!(account = id.get(), end = ?end, "history: pass ended");
}

#[cfg(test)]
mod tests {
    use application::testing::InMemoryAccounts;
    use domain::{Actor, AuditAction, AuditEntry, JobId, Resource, SystemTask};
    use ports::AccountRepository;

    use super::*;
    use crate::sync::tests::{Setup, advance, settle, setup, t0};

    fn spawn(s: &Setup, notify: &Arc<Notify>) -> JoinHandle<()> {
        spawn_history(s.deps.clone(), notify.clone(), s.shutdown.subscribe())
    }

    /// The `history_index` jobs created so far.
    async fn history_jobs(s: &Setup) -> usize {
        let mut count = 0;
        for n in 1..20 {
            match s.deps.jobs.get(JobId::new(n)).await.unwrap() {
                Some(job) if job.kind.as_str() == "history_index" => count += 1,
                _ => {}
            }
        }
        count
    }

    fn audit() -> AuditEntry {
        AuditEntry::new(
            t0(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            AuditAction::Updated,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn runs_a_due_account_and_skips_a_disabled_one() {
        let s = setup();
        let on = s.connect("on@example.test").await;
        let off = s.connect("off@example.test").await;
        s.accounts.set_history_now(on, true);
        let task = spawn(&s, &Arc::new(Notify::new()));
        settle().await;
        assert_eq!(history_jobs(&s).await, 1);
        assert!(s.accounts.history(on).run_at.is_some());
        assert!(s.accounts.history(off).run_at.is_none());
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn wakes_on_notify() {
        let s = setup();
        let id = s.connect("on@example.test").await;
        s.accounts.set_history_now(id, true);
        let notify = Arc::new(Notify::new());
        let task = spawn(&s, &notify);
        settle().await;
        assert_eq!(history_jobs(&s).await, 1);
        // Complete: the next pass is a day away. Turning the switch on
        // again resets it and wakes the loop.
        advance(Duration::from_secs(30)).await;
        assert_eq!(history_jobs(&s).await, 1);
        let accounts: &InMemoryAccounts = &s.accounts;
        accounts.set_history(id, true, audit()).await.unwrap();
        notify.notify_one();
        settle().await;
        assert_eq!(history_jobs(&s).await, 2);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn stops_on_shutdown() {
        let s = setup();
        let task = spawn(&s, &Arc::new(Notify::new()));
        settle().await;
        assert!(!task.is_finished());
        s.shutdown.send(true).unwrap();
        settle().await;
        assert!(task.is_finished());
    }
}
