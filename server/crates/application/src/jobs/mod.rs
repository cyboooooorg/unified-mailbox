//! Job use cases. A job is a long operation tracked from start to end.
//!
//! To run one: [`StartJob::execute`] stores it and returns a [`JobHandle`]
//! (its [`id`](JobHandle::id) goes back to the client at once), then
//! [`JobHandle::run`] drives the work, typically from a spawned task. The
//! work receives a [`Progress`] and calls [`Progress::step`] once per item;
//! counters are saved and published to the event bus at most every
//! [`PROGRESS_INTERVAL`], and the end is always saved and published. An
//! end the store refuses is kept in [`UnsavedJobEnds`] until
//! [`FlushJobEnds`] writes it.

use chrono::TimeDelta;

mod handle;
mod queries;
mod recover;
mod start_job;
mod subscribe;
mod unsaved;

pub use handle::*;
pub use queries::*;
pub use recover::*;
pub use start_job::*;
pub use subscribe::*;
pub use unsaved::*;

/// The least time between two saved and published progress updates of a job.
pub const PROGRESS_INTERVAL: TimeDelta = TimeDelta::milliseconds(300);

/// How long a finished job is kept before [`RecoverJobs`] purges it.
pub const JOB_RETENTION: TimeDelta = TimeDelta::days(30);

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, TimeDelta, TimeZone, Utc};
    use domain::{Event, Job, JobId, JobKind, JobProgress, JobStatus};
    use futures_util::future::join_all;

    use super::*;
    use crate::Deps;
    use crate::testing::{
        FixedClock, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders, InMemorySettings,
        InMemoryTags, InMemoryTrustedSenders, RecordingBus, SeqSecrets,
    };

    struct Fixture {
        deps: Deps,
        jobs: Arc<InMemoryJobs>,
        bus: Arc<RecordingBus>,
        clock: Arc<FixedClock>,
    }

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    fn fixture() -> Fixture {
        let jobs = Arc::new(InMemoryJobs::new());
        let bus = Arc::new(RecordingBus::new());
        let clock = Arc::new(FixedClock::new(t0()));
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: clock.clone(),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: jobs.clone(),
            events: bus.clone(),
            settings: Arc::new(InMemorySettings::new()),
            tags: Arc::new(InMemoryTags::new()),
            archive_tags: Default::default(),
            job_ends: Arc::new(UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(crate::testing::InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: crate::testing::idle_gate(),
            classifier_spend: Arc::new(crate::testing::InMemoryClassifierSpend::new()),
            mail: crate::mail::MailConnectors::default(),
            accounts: crate::testing::InMemoryAccounts::new(),
            pending: std::sync::Arc::new(crate::PendingAuthorizations::new()),
            sleeper: crate::testing::FakeSleeper::new(crate::testing::SleepMode::Never),
            mails: crate::testing::InMemoryMails::new(),
            moves: crate::testing::InMemoryMails::new(),
            corrections: crate::testing::InMemoryMails::new(),
            mail_queries: crate::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(crate::testing::PlainSanitizer),
            remote_images: crate::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: domain::Mode::DryRun,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: crate::testing::spam_policy(),
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: Default::default(),
            sync_state: crate::testing::InMemorySyncState::new(),
            resync: crate::testing::InMemoryResync::new(),
            sync_policy: crate::testing::sync_policy(),
            sync: Default::default(),
            waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            resync_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            history_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
        };
        Fixture {
            deps,
            jobs,
            bus,
            clock,
        }
    }

    impl Fixture {
        async fn start(&self, total: Option<u64>) -> JobHandle {
            StartJob::new(self.deps.clone())
                .execute(JobKind::new("labels_sync").unwrap(), total)
                .await
                .unwrap()
        }

        async fn stored(&self, id: JobId) -> Job {
            GetJob::new(self.deps.clone())
                .execute(id)
                .await
                .unwrap()
                .unwrap()
        }

        fn job_events(&self) -> Vec<Job> {
            self.bus
                .events()
                .into_iter()
                .map(|e| match e {
                    Event::Job(job) => job,
                    other => panic!("unexpected event {other:?}"),
                })
                .collect()
        }
    }

    #[tokio::test]
    async fn start_creates_running_job_and_publishes() {
        let f = fixture();
        let handle = f.start(Some(5)).await;
        let job = f.stored(handle.id()).await;
        assert_eq!(job.status, JobStatus::Running);
        assert_eq!(job.kind.as_str(), "labels_sync");
        assert_eq!(job.progress.total, Some(5));
        assert_eq!(job.created_at, t0());
        assert_eq!(f.job_events(), vec![job]);
    }

    #[tokio::test]
    async fn count_adds_and_is_saved_at_finish() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let status = handle
            .run(|progress| async move {
                progress.count("moved", 2).await;
                progress.count("moved", 1).await;
                Ok(())
            })
            .await;
        assert_eq!(status, JobStatus::Succeeded);
        let counters = f.stored(id).await.progress.counters;
        assert_eq!(counters, [("moved".to_owned(), 3)].into());
    }

    #[tokio::test]
    async fn started_job_finishes_succeeded() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let running = handle.start();
        running.progress().step(true).await;
        let status = running.finish(Ok(())).await;
        assert_eq!(status, JobStatus::Succeeded);
        let job = f.stored(id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.done, 1);
    }

    #[tokio::test]
    async fn running_job_can_be_interrupted() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let running = handle.start();
        running.progress().step(true).await;
        let status = running.interrupt().await;
        assert_eq!(status, JobStatus::Interrupted);
        let job = f.stored(id).await;
        assert_eq!(job.status, JobStatus::Interrupted);
        assert_eq!(job.progress.done, 1);
        assert_eq!(job.finished_at, Some(t0()));
        assert_eq!(f.job_events().last(), Some(&job));
    }

    #[tokio::test]
    async fn first_step_publishes_second_within_interval_does_not() {
        let f = fixture();
        let handle = f.start(None).await;
        let status = handle
            .run(|progress| async move {
                progress.step(true).await;
                progress.step(true).await;
                Ok(())
            })
            .await;
        assert_eq!(status, JobStatus::Succeeded);
        // creation, first step, end: the second step was not published.
        let events = f.job_events();
        assert_eq!(events.len(), 3);
        assert_eq!(events[1].progress.done, 1);
        assert_eq!(f.jobs.save_count(), 1);
    }

    #[tokio::test]
    async fn step_after_interval_publishes() {
        let f = fixture();
        let handle = f.start(None).await;
        let clock = f.clock.clone();
        handle
            .run(|progress| async move {
                progress.step(true).await;
                clock.advance(PROGRESS_INTERVAL);
                progress.step(true).await;
                Ok(())
            })
            .await;
        let events = f.job_events();
        assert_eq!(events[2].progress.done, 2);
        assert_eq!(events[2].status, JobStatus::Running);
        assert_eq!(f.jobs.save_count(), 2);
    }

    #[tokio::test]
    async fn ok_end_saves_and_publishes_final_counters_within_interval() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let status = handle
            .run(|progress| async move {
                for _ in 0..3 {
                    progress.step(true).await;
                }
                Ok(())
            })
            .await;
        assert_eq!(status, JobStatus::Succeeded);
        let job = f.stored(id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.done, 3);
        assert_eq!(job.finished_at, Some(t0()));
        assert_eq!(f.job_events().last(), Some(&job));
    }

    #[tokio::test]
    async fn err_end_carries_message() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let status = handle.run(|_| async { Err(JobError("boom".into())) }).await;
        assert_eq!(status, JobStatus::Failed);
        let job = f.stored(id).await;
        assert_eq!(job.status, JobStatus::Failed);
        assert_eq!(job.error.as_deref(), Some("boom"));
        assert_eq!(f.job_events().last(), Some(&job));
    }

    #[tokio::test]
    async fn panicking_work_ends_failed() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let status = handle
            .run(|_| async {
                if true {
                    panic!("invented panic of the work");
                }
                Ok(())
            })
            .await;
        assert_eq!(status, JobStatus::Failed);
        let job = f.stored(id).await;
        assert_eq!(job.error.as_deref(), Some("job panicked"));
    }

    #[tokio::test]
    async fn failed_step_counts_failure() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        handle
            .run(|progress| async move {
                progress.step(false).await;
                Ok(())
            })
            .await;
        let job = f.stored(id).await;
        assert_eq!((job.progress.done, job.progress.failed), (1, 1));
    }

    #[tokio::test]
    async fn set_total_updates_total() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        handle
            .run(|progress| async move {
                progress.set_total(7).await;
                Ok(())
            })
            .await;
        assert_eq!(f.stored(id).await.progress.total, Some(7));
    }

    #[tokio::test]
    async fn set_total_within_interval_is_not_published_but_ends_in_the_job() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let clock = f.clock.clone();
        handle
            .run(|progress| async move {
                progress.step(true).await;
                clock.advance(TimeDelta::milliseconds(100));
                progress.set_total(7).await;
                Ok(())
            })
            .await;
        // creation, first step, end: `set_total` was throttled.
        let events = f.job_events();
        assert_eq!(events.len(), 3);
        assert_eq!(events[1].progress.total, None);
        assert_eq!(f.jobs.save_count(), 1);
        assert_eq!(events[2].progress.total, Some(7));
        assert_eq!(f.stored(id).await.progress.total, Some(7));
    }

    #[tokio::test]
    async fn throttle_counts_from_the_last_publish() {
        let f = fixture();
        let handle = f.start(None).await;
        let clock = f.clock.clone();
        handle
            .run(|progress| async move {
                // t: published; t+200 ms: throttled; t+400 ms: 400 ms after
                // the last publish, so published.
                progress.step(true).await;
                clock.advance(TimeDelta::milliseconds(200));
                progress.step(true).await;
                clock.advance(TimeDelta::milliseconds(200));
                progress.step(true).await;
                Ok(())
            })
            .await;
        let events = f.job_events();
        // creation, first step, third step, end.
        assert_eq!(events.len(), 4);
        assert_eq!(events[1].progress.done, 1);
        assert_eq!(events[2].progress.done, 3);
        assert_eq!(events[2].status, JobStatus::Running);
        assert_eq!(f.jobs.save_count(), 2);
    }

    #[tokio::test]
    async fn flush_saves_and_publishes_inside_the_throttle_window() {
        let f = fixture();
        let handle = f.start(None).await;
        let clock = f.clock.clone();
        handle
            .run(|progress| async move {
                progress.step(true).await;
                clock.advance(TimeDelta::milliseconds(200));
                progress.step(true).await;
                progress.flush().await;
                Ok(())
            })
            .await;
        let events = f.job_events();
        // creation, first step, flush (two steps), end.
        assert_eq!(events.len(), 4);
        assert_eq!(events[2].progress.done, 2);
        assert_eq!(events[2].status, JobStatus::Running);
        assert_eq!(f.jobs.save_count(), 2);
    }

    #[tokio::test]
    async fn save_failure_does_not_stop_the_job() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        let jobs = f.jobs.clone();
        let status = handle
            .run(|progress| async move {
                jobs.fail_writes(true);
                progress.step(true).await;
                progress.step(true).await;
                jobs.fail_writes(false);
                Ok(())
            })
            .await;
        assert_eq!(status, JobStatus::Succeeded);
        let job = f.stored(id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.done, 2);
    }

    #[tokio::test]
    async fn concurrent_steps_lose_no_count() {
        let f = fixture();
        let handle = f.start(None).await;
        let id = handle.id();
        handle
            .run(|progress| async move {
                join_all((0..100).map(|_| progress.step(true))).await;
                Ok(())
            })
            .await;
        assert_eq!(f.stored(id).await.progress.done, 100);
    }

    #[tokio::test]
    async fn queries_list_running_only() {
        let f = fixture();
        let running = f.start(None).await;
        let done = f.start(None).await;
        done.run(|_| async { Ok(()) }).await;
        let active = ListActiveJobs::new(f.deps.clone()).execute().await.unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, running.id());
        assert!(
            GetJob::new(f.deps.clone())
                .execute(JobId::new(999))
                .await
                .unwrap()
                .is_none()
        );
    }

    /// The job as the store holds it, without the kept ends.
    async fn in_store(f: &Fixture, id: JobId) -> Job {
        ports::JobRepository::get(f.jobs.as_ref(), id)
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn refused_end_is_published_and_served_from_memory() {
        let f = fixture();
        let other = f.start(None).await;
        let handle = f.start(None).await;
        let id = handle.id();
        let jobs = f.jobs.clone();
        let status = handle
            .run(|progress| async move {
                progress.step(true).await;
                jobs.fail_writes(true);
                Ok(())
            })
            .await;
        assert_eq!(status, JobStatus::Succeeded);
        assert_eq!(in_store(&f, id).await.status, JobStatus::Running);
        assert_eq!(f.deps.job_ends.len(), 1);

        let ended = f.job_events().last().cloned().unwrap();
        assert_eq!(ended.status, JobStatus::Succeeded);
        assert_eq!(f.stored(id).await, ended);
        let active = ListActiveJobs::new(f.deps.clone()).execute().await.unwrap();
        assert_eq!(
            active.iter().map(|j| j.id).collect::<Vec<_>>(),
            vec![other.id()]
        );
    }

    #[tokio::test]
    async fn flush_keeps_a_refused_end_until_the_store_takes_it() {
        let f = fixture();
        let handle = f.start(Some(4)).await;
        let id = handle.id();
        let jobs = f.jobs.clone();
        handle
            .run(|progress| async move {
                progress.step(false).await;
                jobs.fail_writes(true);
                Err(JobError("boom".into()))
            })
            .await;
        let kept = f.stored(id).await;
        assert_eq!(kept.status, JobStatus::Failed);
        assert_eq!(kept.error.as_deref(), Some("boom"));
        let flush = FlushJobEnds::new(f.deps.clone());

        assert_eq!(flush.execute().await, 1);
        assert_eq!(in_store(&f, id).await.status, JobStatus::Running);

        f.jobs.fail_writes(false);
        // Saved with the time it ended, not the time of the retry.
        f.clock.advance(TimeDelta::seconds(30));
        assert_eq!(flush.execute().await, 0);
        assert!(f.deps.job_ends.is_empty());
        let job = in_store(&f, id).await;
        assert_eq!(job.status, JobStatus::Failed);
        assert_eq!(job.error.as_deref(), Some("boom"));
        assert_eq!(
            (job.progress.done, job.progress.failed, job.progress.total),
            (1, 1, Some(4))
        );
        assert_eq!(job.finished_at, Some(t0()));
        assert_eq!(f.stored(id).await, job);
    }

    #[tokio::test]
    async fn flush_saves_every_kept_end() {
        let f = fixture();
        let first = f.start(None).await;
        let second = f.start(None).await;
        let (a, b) = (first.id(), second.id());
        f.jobs.fail_writes(true);
        first.run(|_| async { Ok(()) }).await;
        second.run(|_| async { Err(JobError("boom".into())) }).await;
        f.jobs.fail_writes(false);
        assert_eq!(f.deps.job_ends.len(), 2);

        assert_eq!(FlushJobEnds::new(f.deps.clone()).execute().await, 0);
        assert_eq!(in_store(&f, a).await.status, JobStatus::Succeeded);
        assert_eq!(in_store(&f, b).await.status, JobStatus::Failed);
    }

    fn finished(id: i64, ago: TimeDelta) -> Job {
        Job {
            id: JobId::new(id),
            kind: JobKind::new("labels_sync").unwrap(),
            status: JobStatus::Succeeded,
            progress: JobProgress::default(),
            error: None,
            created_at: t0() - ago,
            finished_at: Some(t0() - ago),
        }
    }

    #[tokio::test]
    async fn recover_interrupts_running_and_purges_at_30_days() {
        let f = fixture();
        let running = f.start(None).await;
        f.jobs
            .insert(finished(10, TimeDelta::days(30) + TimeDelta::seconds(1)));
        f.jobs.insert(finished(11, TimeDelta::days(29)));
        // "older than 30 days": exactly 30 days is kept, and so is just under.
        f.jobs.insert(finished(12, TimeDelta::days(30)));
        f.jobs
            .insert(finished(13, TimeDelta::days(30) - TimeDelta::seconds(1)));

        let recovered = RecoverJobs::new(f.deps.clone()).execute().await.unwrap();
        assert_eq!(
            recovered,
            RecoveredJobs {
                interrupted: 1,
                deleted: 1
            }
        );
        let job = f.stored(running.id()).await;
        assert_eq!(job.status, JobStatus::Interrupted);
        assert_eq!(job.finished_at, Some(t0()));
        let get = GetJob::new(f.deps.clone());
        assert!(get.execute(JobId::new(10)).await.unwrap().is_none());
        assert!(get.execute(JobId::new(11)).await.unwrap().is_some());
        assert!(get.execute(JobId::new(12)).await.unwrap().is_some());
        assert!(get.execute(JobId::new(13)).await.unwrap().is_some());
    }
}
