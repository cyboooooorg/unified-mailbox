use std::fmt;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use domain::{Event, Job, JobId, JobProgress, JobStatus};
use futures_util::FutureExt;

use super::PROGRESS_INTERVAL;
use crate::Deps;

/// Why a job's work failed. The message is stored and shown to the
/// clients: no secret in it.
#[derive(Clone, Debug)]
pub struct JobError(pub String);

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JobError {}

/// A started job, waiting for its work. Made by [`super::StartJob`].
pub struct JobHandle {
    deps: Deps,
    job: Job,
}

impl std::fmt::Debug for JobHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobHandle")
            .field("id", &self.job.id)
            .finish()
    }
}

impl JobHandle {
    pub(super) fn new(deps: Deps, job: Job) -> JobHandle {
        JobHandle { deps, job }
    }

    pub fn id(&self) -> JobId {
        self.job.id
    }

    /// Runs the work to its end and records the outcome: `Succeeded`,
    /// `Failed` with the error message, or `Failed` with "job panicked"
    /// when the work panics. The final counters are always saved and
    /// published. Storage failures are logged and never stop the job; an
    /// end that cannot be saved is kept in [`super::UnsavedJobEnds`].
    ///
    /// The work reports its advance on the [`Progress`] it receives.
    pub async fn run<F, Fut>(self, work: F) -> JobStatus
    where
        F: FnOnce(Arc<Progress>) -> Fut,
        Fut: Future<Output = Result<(), JobError>> + Send,
    {
        let running = self.start();
        let outcome = AssertUnwindSafe(work(running.progress()))
            .catch_unwind()
            .await;
        let outcome = match outcome {
            Ok(result) => result,
            Err(_) => Err(JobError("job panicked".to_owned())),
        };
        running.finish(outcome).await
    }

    /// Starts the job without a closure, for a job that outlives one call
    /// (for example one followed across several sync cycles). The caller
    /// reports on [`RunningJob::progress`] and must call
    /// [`RunningJob::finish`].
    pub fn start(self) -> RunningJob {
        RunningJob {
            progress: Arc::new(Progress::new(self.deps, self.job)),
        }
    }
}

/// A job started with [`JobHandle::start`], to be ended with
/// [`finish`](RunningJob::finish).
pub struct RunningJob {
    progress: Arc<Progress>,
}

impl RunningJob {
    /// The job's id, to hand back to the client.
    pub fn id(&self) -> JobId {
        self.progress.state.lock().unwrap().job.id
    }

    /// Where the work reports its advance.
    pub fn progress(&self) -> Arc<Progress> {
        self.progress.clone()
    }

    /// Records the end: `Succeeded`, or `Failed` with the error message.
    /// The final counters are saved and published, as in
    /// [`JobHandle::run`].
    pub async fn finish(self, outcome: Result<(), JobError>) -> JobStatus {
        let (status, error) = match outcome {
            Ok(()) => (JobStatus::Succeeded, None),
            Err(err) => (JobStatus::Failed, Some(err.0)),
        };
        self.progress.finish(status, error).await;
        status
    }

    /// Ends the job as [`Interrupted`](JobStatus::Interrupted): for work
    /// stopped before its natural end, such as the sync switch turned off
    /// or the server shutting down. The counters reached so far are saved
    /// and published, as in [`finish`](RunningJob::finish).
    pub async fn interrupt(self) -> JobStatus {
        self.progress.finish(JobStatus::Interrupted, None).await;
        JobStatus::Interrupted
    }
}

struct State {
    job: Job,
    last_published: Option<DateTime<Utc>>,
}

/// The advance of a running job, reported by its work.
///
/// Counters are kept in memory; they are saved and published at most every
/// [`PROGRESS_INTERVAL`], the first update at once.
pub struct Progress {
    deps: Deps,
    state: Mutex<State>,
}

impl Progress {
    fn new(deps: Deps, job: Job) -> Progress {
        Progress {
            deps,
            state: Mutex::new(State {
                job,
                last_published: None,
            }),
        }
    }

    /// One more item processed: `ok` false counts it as failed too.
    pub async fn step(&self, ok: bool) {
        self.update(|progress| {
            progress.done += 1;
            if !ok {
                progress.failed += 1;
            }
        })
        .await;
    }

    /// `count` more items processed at once, none failed. Throttled like
    /// [`step`](Progress::step).
    pub async fn advance(&self, count: u64) {
        self.update(|progress| progress.done += count).await;
    }

    /// The number of items turned out to be `total`. Throttled like
    /// [`step`](Progress::step); the end of the job always carries it.
    pub async fn set_total(&self, total: u64) {
        self.update(|progress| progress.total = Some(total)).await;
    }

    /// Adds `n` to the counter `name`. Throttled like
    /// [`step`](Progress::step); the end of the job always carries it.
    pub async fn count(&self, name: &str, n: u64) {
        self.update(|progress| *progress.counters.entry(name.to_owned()).or_default() += n)
            .await;
    }

    /// Saves and publishes the current counters now, inside the throttle
    /// window too. For work that reports in bursts and then waits (a job
    /// spanning several cycles): the last updates of a burst would
    /// otherwise stay unsaved until the next one.
    pub async fn flush(&self) {
        let now = self.deps.clock.now();
        let snapshot = {
            let mut state = self.state.lock().unwrap();
            state.last_published = Some(now);
            state.job.clone()
        };
        self.save_and_publish(snapshot).await;
    }

    async fn update(&self, change: impl FnOnce(&mut JobProgress)) {
        let now = self.deps.clock.now();
        // The lock is released before any await.
        let snapshot = {
            let mut state = self.state.lock().unwrap();
            change(&mut state.job.progress);
            let due = state
                .last_published
                .is_none_or(|last| now - last >= PROGRESS_INTERVAL);
            if !due {
                return;
            }
            state.last_published = Some(now);
            state.job.clone()
        };
        self.save_and_publish(snapshot).await;
    }

    async fn save_and_publish(&self, snapshot: Job) {
        if let Err(err) = self
            .deps
            .jobs
            .save_progress(snapshot.id, snapshot.progress.clone())
            .await
        {
            tracing::warn!(job = snapshot.id.get(), error = %err, "cannot save the job progress");
        }
        self.deps.events.publish(Event::Job(snapshot));
    }

    async fn finish(&self, status: JobStatus, error: Option<String>) {
        let now = self.deps.clock.now();
        let snapshot = {
            let mut state = self.state.lock().unwrap();
            state.job.status = status;
            state.job.error = error;
            state.job.finished_at = Some(now);
            state.job.clone()
        };
        if let Err(err) = self
            .deps
            .jobs
            .finish(
                snapshot.id,
                status,
                snapshot.progress.clone(),
                snapshot.error.clone(),
                now,
            )
            .await
        {
            tracing::warn!(job = snapshot.id.get(), error = %err, "cannot save the job end, kept to retry");
            self.deps.job_ends.keep(snapshot.clone(), now);
        }
        self.deps.events.publish(Event::Job(snapshot));
    }
}
