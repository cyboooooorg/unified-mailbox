//! The resync loop: when the full passes run. `ResyncAll` (in
//! `application`) does the work of one round, the full pass of every
//! account whose resync is due or under way; this module owns its timing,
//! built like the sync loop's ([`crate::sync`]): the poll interval, the
//! backlog delay, the pause, the wakes and the graceful stop.
//!
//! The loop runs apart from the sync loop so that a full pass, which may
//! take minutes, never delays the incremental pass of another account nor
//! a manual sync. The account itself gets no incremental pass while its
//! full pass holds its lock.

use std::sync::Arc;

use application::Deps;
use application::sync::ResyncAll;
use ports::StopSignal;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::sync::{
    BACKLOG_DELAY, Cut, read_paused, shutdown_signaled, sleep_or_forever, within_grace,
};
use crate::system::WatchStop;

/// Starts the resync loop.
///
/// The first round runs at once unless the sync is paused. Then the loop
/// waits `BACKLOG_DELAY` when the round left a backlog, the poll interval
/// otherwise, and forever while paused; a wake on `notify` (a requested
/// resync, the pause lifted, a new account) cuts the wait short. The
/// pause is the sync loop's (`settings.sync_paused`) and always wins:
/// only a wake with a requested resync no round started yet runs a round
/// while paused; a resync a round started waits for the resume.
///
/// The loop leaves `next_sync_at` and `SyncChanged` to the sync loop.
///
/// Once `true` is sent on `shutdown` (or its sender is gone) the loop ends
/// its wait at once and starts no new round; a round under way takes no
/// new mail and gets `STOP_GRACE` to finish the ones in flight before it
/// is dropped (a cut pass keeps its phase for the next start). The
/// returned task ends then: await it, do not abort it.
pub fn spawn_resync(
    deps: Deps,
    notify: Arc<Notify>,
    shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(run(deps, notify, shutdown))
}

/// Why the loop's wait ended.
enum Woken {
    Timer,
    Notified,
}

async fn run(deps: Deps, notify: Arc<Notify>, mut shutdown: watch::Receiver<bool>) {
    let stop = WatchStop(shutdown.clone());
    let mut paused = read_paused(&deps, false).await;
    let mut backlog = false;
    // The first round runs right after startup, unless paused.
    let mut wait_first = paused;
    loop {
        if stop.stopped() {
            break;
        }
        if wait_first {
            // The pause may have been set during the round.
            paused = read_paused(&deps, paused).await;
            let wait = if paused {
                None
            } else if backlog {
                Some(BACKLOG_DELAY)
            } else {
                Some(deps.sync_policy.poll_interval)
            };
            // The shutdown wins over a wake or the timer ready at once.
            let woken = tokio::select! {
                biased;
                () = shutdown_signaled(&mut shutdown) => break,
                () = sleep_or_forever(wait) => Woken::Timer,
                () = notify.notified() => Woken::Notified,
            };
            if stop.stopped() {
                break;
            }
            // The pause may have been set during the wait; only a
            // requested resync no round started yet runs while paused.
            paused = read_paused(&deps, paused).await;
            let requested = deps
                .sync
                .resync_jobs
                .lock()
                .unwrap()
                .iter()
                .any(|job| !job.started);
            if paused && !(matches!(woken, Woken::Notified) && requested) {
                continue;
            }
        }
        wait_first = true;
        let cut = Cut {
            code: "resync_cut",
            message: "resync: round dropped at shutdown",
        };
        match within_grace(round(&deps, &stop), &mut shutdown, cut).await {
            Some(left) => backlog = left,
            None => break,
        }
    }
    tracing::info!("resync loop stopped");
}

/// One round. Returns whether a backlog remains; a round that failed
/// (accounts unreadable, already logged by `ResyncAll`) leaves none.
async fn round(deps: &Deps, stop: &WatchStop) -> bool {
    ResyncAll::new(deps.clone())
        .execute(stop)
        .await
        .is_ok_and(|report| report.backlog)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Once;
    use std::time::Duration;

    use application::sync::{RequestResync, ResyncJob};
    use domain::{AccountId, Actor, JobStatus, SystemTask};

    use super::*;
    use crate::sync::STOP_GRACE;
    use crate::sync::tests::{Setup, advance, settle, setup, t0};

    // Logs: one global subscriber, writing into a buffer per thread (the
    // tests run the loop on their own thread).
    thread_local! {
        static LOGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    #[derive(Clone, Copy)]
    struct ThreadLogs;

    impl std::io::Write for ThreadLogs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            LOGS.with(|logs| logs.borrow_mut().extend_from_slice(bytes));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ThreadLogs {
        type Writer = ThreadLogs;

        fn make_writer(&'a self) -> ThreadLogs {
            *self
        }
    }

    fn capture_logs() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_writer(ThreadLogs)
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .finish();
            tracing::subscriber::set_global_default(subscriber).unwrap();
        });
        LOGS.with(|logs| logs.borrow_mut().clear());
    }

    fn logs() -> String {
        LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap())
    }

    impl Setup {
        fn spawn_resync(&self) -> JoinHandle<()> {
            spawn_resync(
                self.deps.clone(),
                self.resync_notify.clone(),
                self.shutdown.subscribe(),
            )
        }

        /// Full passes run so far: one per round with one due account
        /// (the sync loop does not run in these tests).
        fn passes(&self) -> usize {
            self.cycles()
        }

        /// Makes the account due again, as a resync request does: the
        /// clock stands still, so a finished account stays idle.
        fn due(&self, account: AccountId) {
            self.resync.set(
                account,
                domain::ResyncState {
                    requested_at: Some(t0()),
                    ..Default::default()
                },
            );
        }

        async fn request(&self) -> domain::JobId {
            RequestResync::new(self.deps.clone())
                .execute(&Actor::system(SystemTask::Sync), false)
                .await
                .unwrap()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn first_round_runs_at_start() {
        let s = setup();
        s.connect("first@example.test").await;
        let task = s.spawn_resync();
        settle().await;
        assert_eq!(s.passes(), 1);
        // The full pass ended: the account is idle until its next resync.
        assert!(
            s.resync
                .state(s.connector.opened()[0])
                .last_done_at
                .is_some()
        );
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn next_round_after_poll_interval() {
        let s = setup();
        let account = s.connect("first@example.test").await;
        let task = s.spawn_resync();
        settle().await;
        assert_eq!(s.passes(), 1);
        s.due(account);
        advance(Duration::from_secs(59)).await;
        assert_eq!(s.passes(), 1);
        advance(Duration::from_secs(1)).await;
        assert_eq!(s.passes(), 2);
        // The sync loop's state is left alone.
        assert_eq!(*s.deps.sync.next_sync_at.lock().unwrap(), None);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn backlog_rounds_every_two_seconds() {
        let mut s = setup();
        s.backlog();
        let account = s.connect("first@example.test").await;
        let task = s.spawn_resync();
        settle().await;
        assert_eq!(s.passes(), 1);
        s.due(account);
        advance(BACKLOG_DELAY - Duration::from_millis(1)).await;
        assert_eq!(s.passes(), 1);
        advance(Duration::from_millis(1)).await;
        assert_eq!(s.passes(), 2);
        s.due(account);
        advance(BACKLOG_DELAY).await;
        assert_eq!(s.passes(), 3);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn paused_runs_no_round() {
        let s = setup();
        s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn_resync();
        settle().await;
        assert_eq!(s.passes(), 0);
        advance(Duration::from_secs(600)).await;
        assert_eq!(s.passes(), 0);
        // A wake without a request runs nothing either.
        s.resync_notify.notify_one();
        settle().await;
        assert_eq!(s.passes(), 0);
        // Resuming wakes the loop at once.
        s.pause(false).await;
        settle().await;
        assert_eq!(s.passes(), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn request_while_paused_runs_one_round() {
        let s = setup();
        s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn_resync();
        settle().await;
        assert_eq!(s.passes(), 0);

        let id = s.request().await;
        settle().await;
        assert_eq!(s.passes(), 1);
        assert_eq!(s.job_status(id).await, JobStatus::Succeeded);
        // Still paused: nothing more.
        advance(Duration::from_secs(600)).await;
        assert_eq!(s.passes(), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn started_job_waits_for_the_resume() {
        let s = setup();
        let account = s.connect("first@example.test").await;
        s.pause(true).await;
        let task = s.spawn_resync();
        settle().await;
        // A job a round took and did not finish.
        let kind = domain::JobKind::new(domain::JobKind::RESYNC).unwrap();
        let job = application::StartJob::new(s.deps.clone())
            .execute(kind, Some(1))
            .await
            .unwrap()
            .start();
        s.deps.sync.resync_jobs.lock().unwrap().push(ResyncJob {
            created_at: t0(),
            started: true,
            pending: [account].into_iter().collect(),
            total: 1,
            job,
        });
        s.resync_notify.notify_one();
        settle().await;
        assert_eq!(s.passes(), 0);
        s.pause(false).await;
        settle().await;
        assert_eq!(s.passes(), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_while_waiting_ends_at_once() {
        let s = setup();
        let task = s.spawn_resync();
        settle().await;
        s.shutdown.send(true).unwrap();
        settle().await;
        assert!(task.is_finished());
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_with_a_pending_wake_starts_no_round() {
        // Were the shutdown not checked first, a round would start in
        // some of these tries.
        for _ in 0..20 {
            let s = setup();
            s.connect("first@example.test").await;
            let task = s.spawn_resync();
            settle().await;
            assert_eq!(s.passes(), 1);

            // A request and the shutdown land in the same wait.
            let id = s.request().await;
            s.shutdown.send(true).unwrap();
            settle().await;
            assert!(task.is_finished());
            assert_eq!(s.passes(), 1);
            // No round took the job: it is left running, for
            // `RecoverJobs` at the next start.
            assert_eq!(s.job_status(id).await, JobStatus::Running);
            let jobs = s.deps.sync.resync_jobs.lock().unwrap();
            assert_eq!(jobs.len(), 1);
            assert!(!jobs[0].started);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_drops_the_round_after_ten_seconds() {
        capture_logs();
        let s = setup();
        *s.provider.inventory_delay.lock().unwrap() = Duration::from_secs(3600);
        let account = s.connect("first@example.test").await;
        let task = s.spawn_resync();
        settle().await;
        assert_eq!(s.passes(), 1);

        s.shutdown.send(true).unwrap();
        settle().await;
        advance(STOP_GRACE - Duration::from_millis(1)).await;
        assert!(!task.is_finished());
        assert!(!logs().contains("resync_cut"));
        advance(Duration::from_millis(1)).await;
        assert!(task.is_finished());
        assert!(logs().contains("resync_cut"), "{}", logs());
        // The cut pass keeps its phase: the run is still under way.
        let state = s.resync.state(account);
        assert!(state.started_at.is_some());
        assert_eq!(state.last_done_at, None);
        // The lock was released with the dropped round.
        assert!(s.deps.sync.try_account(account).is_some());
    }
}
