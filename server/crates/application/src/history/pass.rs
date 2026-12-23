//! `IndexHistory`: one history pass for one account.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use domain::{AccountId, Event, HistoryErrorCode, JobKind, Location, ProviderMailId};
use ports::{CredentialsError, MailProviderError, RepositoryError, StopSignal};

use crate::accounts::AccountCredentialsSink;
use crate::jobs::{JobError, Progress};
use crate::mails::{HistoryIndexed, HistoryMailToIndex, IndexHistoryMail, ProcessError};
use crate::sync::inventory::INVENTORY_LIMIT;
use crate::{Deps, StartJob};

/// Mails indexed between two checkpoints: the stop signal and the switch
/// are checked, and the progress is recorded, once per chunk.
pub const HISTORY_CHUNK: usize = 25;

/// Fetch failures in a row after which the pass aborts.
pub const HISTORY_MAX_FAILURES: u32 = 10;

/// The first wait after the provider could not serve a mail and gave no
/// `retry_at`; each wait in a row doubles it, up to [`HISTORY_MAX_WAIT`].
pub const HISTORY_BACKOFF: Duration = Duration::from_secs(30);

/// The longest wait before a mail is fetched again: a provider that asks
/// for longer ends the pass, `unavailable`.
pub const HISTORY_MAX_WAIT: Duration = Duration::from_secs(5 * 60);

/// Waits in a row, for one mail, after which the pass ends,
/// `unavailable`.
pub const HISTORY_MAX_WAITS: u32 = 5;

/// A wait is cut in steps of this length, to see the stop signal.
const WAIT_STEP: Duration = Duration::from_secs(1);

/// Ids sent to `mails.known` at once, under SQLite's variable limit.
const KNOWN_PAGE: usize = 1_000;

/// How a history pass ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryEnd {
    /// Every listed mail was handled. The pass may still report
    /// `mails_failed` or `listing_cut`.
    Complete,
    /// The pass gave up, with the code recorded on the account.
    Aborted(HistoryErrorCode),
    /// The switch went off, the account went away or the server is
    /// stopping: not complete, and no error is recorded.
    Stopped,
}

/// Indexes the history of one account (#31), with no Claude call and no
/// write to the mailbox: an inventory, the mails it lists that are not
/// stored yet, then chunks of [`HISTORY_CHUNK`] with a checkpoint after
/// each. It does not take the account's pass lock: the sync passes run
/// beside it. A mail the provider cannot serve (rate limit, outage) is
/// fetched again after a wait (see [`history_wait`]); the pass ends
/// `unavailable` only when the waits run out.
///
/// Ends with the state recorded on the account (see
/// [`record_history`](ports::AccountRepository::record_history)) and the
/// job finished: succeeded for `Complete`, failed with the code for
/// `Aborted`, interrupted for `Stopped`. A storage error is returned
/// after the job is failed; no code is recorded, so the loop tries again.
pub struct IndexHistory(Deps);

impl IndexHistory {
    pub fn new(deps: Deps) -> Self {
        IndexHistory(deps)
    }

    pub async fn execute(
        &self,
        account: AccountId,
        stop: &dyn StopSignal,
    ) -> Result<HistoryEnd, RepositoryError> {
        let deps = &self.0;
        if !deps
            .accounts
            .start_history(account, deps.clock.now())
            .await?
        {
            return Ok(HistoryEnd::Stopped);
        }
        let kind = JobKind::new(JobKind::HISTORY_INDEX)
            .map_err(|error| RepositoryError(Box::new(error)))?;
        let job = StartJob::new(deps.clone())
            .execute(kind, None)
            .await?
            .start();
        deps.sync.history.lock().unwrap().insert(account, job.id());
        deps.events.publish(Event::AccountsChanged);

        let result = self.run(account, &job.progress(), stop).await;

        deps.sync.history.lock().unwrap().remove(&account);
        match &result {
            Ok(HistoryEnd::Complete) => job.finish(Ok(())).await,
            Ok(HistoryEnd::Aborted(code)) => {
                job.finish(Err(JobError(code.as_str().to_owned()))).await
            }
            Ok(HistoryEnd::Stopped) => job.interrupt().await,
            Err(_) => job.finish(Err(JobError("storage".to_owned()))).await,
        };
        deps.events.publish(Event::AccountsChanged);
        result
    }

    async fn run(
        &self,
        id: AccountId,
        progress: &Progress,
        stop: &dyn StopSignal,
    ) -> Result<HistoryEnd, RepositoryError> {
        let deps = &self.0;
        let Some(account) = deps.accounts.get(id).await? else {
            return Ok(HistoryEnd::Stopped);
        };
        let credentials = match deps.accounts.credentials(id).await {
            Ok(Some(credentials)) => credentials,
            Ok(None) | Err(CredentialsError::Undecryptable) => {
                return self.abort(id, 0, HistoryErrorCode::Reconnect).await;
            }
            Err(CredentialsError::Repository(error)) => return Err(error),
        };
        let Some(entry) = deps.mail.get(account.provider) else {
            return self.abort(id, 0, HistoryErrorCode::Unavailable).await;
        };
        let sink = Arc::new(AccountCredentialsSink(deps.accounts.clone()));
        let provider = match entry.connector.open(id, credentials, sink).await {
            Ok(provider) => provider,
            Err(error) => return self.abort(id, 0, listing_code(&error)).await,
        };
        let inventory = match provider.inventory(INVENTORY_LIMIT).await {
            Ok(inventory) => inventory,
            Err(error) => return self.abort(id, 0, listing_code(&error)).await,
        };

        // Inbox, archive and folders; sent has its own pass, junk and trash
        // are not history, and a mail with no location is not placed yet.
        let listed: Vec<ProviderMailId> = inventory
            .mails
            .into_iter()
            .filter(|m| {
                matches!(
                    m.location,
                    Some(Location::Inbox | Location::Archive | Location::Folder(_))
                )
            })
            .map(|m| m.provider_id)
            .collect();
        let mut known: HashSet<ProviderMailId> = HashSet::new();
        for page in listed.chunks(KNOWN_PAGE) {
            known.extend(deps.mails.known(id, page).await?);
        }
        let todo: Vec<ProviderMailId> = listed
            .into_iter()
            .filter(|mail| !known.contains(mail))
            .collect();
        progress.count("known", known.len() as u64).await;
        progress.set_total(todo.len() as u64).await;

        let index = IndexHistoryMail::new(deps.clone());
        let mut failed_any = false;
        let mut streak = 0;
        for chunk in todo.chunks(HISTORY_CHUNK) {
            if stop.stopped() || !self.still_on(id).await? {
                return Ok(HistoryEnd::Stopped);
            }
            let mut stored = 0;
            for mail in chunk {
                // A rate limit or an outage: wait and fetch the same mail
                // again, rather than end a pass that may be hours long.
                let mut waits = 0;
                let outcome = loop {
                    let outcome = index
                        .execute(HistoryMailToIndex {
                            account: id,
                            provider: provider.clone(),
                            id: mail.clone(),
                        })
                        .await;
                    let Err(ProcessError::Provider(MailProviderError::Unavailable {
                        retry_at,
                        ..
                    })) = &outcome
                    else {
                        break outcome;
                    };
                    let Some(wait) = history_wait(waits, *retry_at, deps.clock.now()) else {
                        break outcome;
                    };
                    waits += 1;
                    tracing::info!(
                        account = id.get(),
                        wait_secs = wait.as_secs(),
                        "history pass waits for the provider"
                    );
                    if !self.wait(wait, stop).await || !self.still_on(id).await? {
                        deps.accounts.record_history(id, stored, None, None).await?;
                        return Ok(HistoryEnd::Stopped);
                    }
                };
                let (name, ok) = match outcome {
                    Ok(HistoryIndexed::Stored(_)) => {
                        stored += 1;
                        ("indexed", true)
                    }
                    Ok(HistoryIndexed::AlreadyKnown) => ("known", true),
                    Ok(HistoryIndexed::Skipped)
                    | Err(ProcessError::Provider(MailProviderError::NotFound)) => ("skipped", true),
                    Ok(HistoryIndexed::AccountGone) => return Ok(HistoryEnd::Stopped),
                    Err(ProcessError::Provider(MailProviderError::Reconnect { .. })) => {
                        return self.abort(id, stored, HistoryErrorCode::Reconnect).await;
                    }
                    Err(ProcessError::Provider(MailProviderError::Unavailable { .. })) => {
                        return self.abort(id, stored, HistoryErrorCode::Unavailable).await;
                    }
                    Err(ProcessError::Provider(_)) => {
                        failed_any = true;
                        streak += 1;
                        progress.step(false).await;
                        if streak >= HISTORY_MAX_FAILURES {
                            return self
                                .abort(id, stored, HistoryErrorCode::TooManyFailures)
                                .await;
                        }
                        continue;
                    }
                    Err(ProcessError::Storage(error)) => {
                        // Best effort: keep the count of the chunk's stored
                        // mails; the storage error is the one returned.
                        if stored > 0
                            && let Err(error) =
                                deps.accounts.record_history(id, stored, None, None).await
                        {
                            tracing::warn!(
                                account = id.get(),
                                error = %error,
                                "could not record the history count after a storage error"
                            );
                        }
                        return Err(error);
                    }
                };
                streak = 0;
                progress.count(name, 1).await;
                progress.step(ok).await;
            }
            if !deps.accounts.record_history(id, stored, None, None).await? {
                return Ok(HistoryEnd::Stopped);
            }
        }

        let code = if !inventory.complete.present || !inventory.complete.locations {
            Some(HistoryErrorCode::ListingCut)
        } else if failed_any {
            Some(HistoryErrorCode::MailsFailed)
        } else {
            None
        };
        let now = deps.clock.now();
        if !deps.accounts.record_history(id, 0, Some(now), code).await? {
            return Ok(HistoryEnd::Stopped);
        }
        Ok(HistoryEnd::Complete)
    }

    /// Whether the account is still there with its history switched on.
    async fn still_on(&self, id: AccountId) -> Result<bool, RepositoryError> {
        Ok(self
            .0
            .accounts
            .get(id)
            .await?
            .is_some_and(|a| a.history_enabled))
    }

    /// Waits `total` in steps of [`WAIT_STEP`]; false when the stop signal
    /// is raised before the end.
    async fn wait(&self, total: Duration, stop: &dyn StopSignal) -> bool {
        let mut left = total;
        while !left.is_zero() {
            if stop.stopped() {
                return false;
            }
            let step = left.min(WAIT_STEP);
            self.0.sleeper.sleep(step).await;
            left -= step;
        }
        !stop.stopped()
    }

    /// Records the abort, with the mails stored since the last checkpoint.
    /// The retry counts from now, not from the start of the pass.
    async fn abort(
        &self,
        id: AccountId,
        stored: u64,
        code: HistoryErrorCode,
    ) -> Result<HistoryEnd, RepositoryError> {
        self.0
            .accounts
            .fail_history(id, stored, code, self.0.clock.now())
            .await?;
        Ok(HistoryEnd::Aborted(code))
    }
}

/// How long to wait before fetching again a mail the provider could not
/// serve, after `waits` waits for it: until `retry_at` when the provider
/// gives one, else [`HISTORY_BACKOFF`] doubled at each wait. `None` ends
/// the pass: [`HISTORY_MAX_WAITS`] reached, or a wait longer than
/// [`HISTORY_MAX_WAIT`] asked for.
fn history_wait(
    waits: u32,
    retry_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<Duration> {
    if waits >= HISTORY_MAX_WAITS {
        return None;
    }
    let wait = match retry_at {
        Some(at) => (at - now).to_std().unwrap_or(Duration::ZERO),
        None => HISTORY_BACKOFF
            .saturating_mul(2u32.saturating_pow(waits))
            .min(HISTORY_MAX_WAIT),
    };
    (wait <= HISTORY_MAX_WAIT).then_some(wait)
}

/// The code of an error that ends the pass before any mail is fetched.
fn listing_code(error: &MailProviderError) -> HistoryErrorCode {
    match error {
        MailProviderError::Reconnect { .. } => HistoryErrorCode::Reconnect,
        MailProviderError::Unavailable { .. } => HistoryErrorCode::Unavailable,
        _ => HistoryErrorCode::ListingFailed,
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use domain::{Event, FolderPath, HistoryErrorCode, JobId, JobStatus, Location};
    use ports::{AccountRepository, JobRepository, MailProviderError};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::HistoryMailToIndex;
    use crate::IndexHistoryMail;
    use crate::sync::account::tests::{Fixture, days, fixture, refused, t0};
    use crate::testing::{RecordingSleeper, StopFlag};

    fn pid(raw: &str) -> domain::ProviderMailId {
        domain::ProviderMailId::new(raw).unwrap()
    }

    fn unavailable() -> MailProviderError {
        MailProviderError::Unavailable {
            detail: "down".to_owned(),
            retry_at: None,
        }
    }

    /// A fixture with the history on and `n` archived mails `m01`...
    fn with_archive(n: usize) -> Fixture {
        let f = fixture();
        f.accounts.set_history_now(f.id(), true);
        for i in 1..=n {
            f.add(&format!("m{i:02}"), Location::Archive, t0() - days(300));
        }
        f
    }

    async fn run(f: &Fixture) -> HistoryEnd {
        run_with(f, &StopFlag::new()).await
    }

    async fn run_with(f: &Fixture, stop: &StopFlag) -> HistoryEnd {
        run_sleeping(f, stop, &RecordingSleeper::new()).await
    }

    async fn run_sleeping(
        f: &Fixture,
        stop: &StopFlag,
        sleeper: &Arc<RecordingSleeper>,
    ) -> HistoryEnd {
        let mut deps = f.deps.clone();
        deps.sleeper = sleeper.clone();
        IndexHistory::new(deps).execute(f.id(), stop).await.unwrap()
    }

    /// Fails the next `times` fetches of `mail` with `error`.
    fn fail_fetch(f: &Fixture, mail: &str, times: usize, error: impl Fn() -> MailProviderError) {
        for _ in 0..times {
            f.provider.fail_on(&format!("fetch {mail}"), error());
        }
    }

    fn fetches(f: &Fixture, mail: &str) -> usize {
        let call = format!("fetch {mail}");
        f.provider.calls().iter().filter(|c| **c == call).count()
    }

    fn rate_limited_until(at: chrono::DateTime<chrono::Utc>) -> MailProviderError {
        MailProviderError::Unavailable {
            detail: "rate_limited".to_owned(),
            retry_at: Some(at),
        }
    }

    async fn job(f: &Fixture) -> domain::Job {
        f.jobs.get(JobId::new(1)).await.unwrap().unwrap()
    }

    fn counter(job: &domain::Job, name: &str) -> u64 {
        job.progress.counters.get(name).copied().unwrap_or(0)
    }

    fn fail_fetches(f: &Fixture, from: usize, to: usize, error: impl Fn() -> MailProviderError) {
        for i in from..=to {
            f.provider.fail_on(&format!("fetch m{i:02}"), error());
        }
    }

    fn failed() -> MailProviderError {
        MailProviderError::Failed {
            detail: "boom".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_pass_opens_with_a_sink_over_the_account() {
        let f = with_archive(1);
        run(&f).await;
        f.assert_sink_reaches_the_account().await;
    }

    #[tokio::test]
    async fn indexes_inbox_archive_and_folders_only() {
        let f = fixture();
        f.accounts.set_history_now(f.id(), true);
        f.add("m1", Location::Inbox, t0() - days(300));
        f.add("m2", Location::Archive, t0() - days(300));
        f.add(
            "m3",
            Location::Folder(FolderPath::parse("Travel").unwrap()),
            t0() - days(300),
        );
        f.add("m4", Location::Sent, t0() - days(300));
        f.add("m5", Location::Junk, t0() - days(300));
        f.add("m6", Location::Trash, t0() - days(300));
        f.add("m7", Location::Archive, t0() - days(300));
        IndexHistoryMail::new(f.deps.clone())
            .execute(HistoryMailToIndex {
                account: f.id(),
                provider: f.provider.clone(),
                id: pid("m7"),
            })
            .await
            .unwrap();
        let before = f.calls().len();

        assert_eq!(run(&f).await, HistoryEnd::Complete);

        assert_eq!(f.mails.rows().len(), 4);
        let fetched: Vec<String> = f.calls()[before..]
            .iter()
            .filter(|c| c.starts_with("fetch"))
            .cloned()
            .collect();
        assert_eq!(fetched, ["fetch m1", "fetch m2", "fetch m3"]);
        let job = job(&f).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.total, Some(3));
        assert_eq!(job.progress.done, 3);
        assert_eq!(counter(&job, "indexed"), 3);
        assert_eq!(counter(&job, "known"), 1);
        let history = f.accounts.history(f.id());
        assert_eq!(history.done_at, Some(t0()));
        assert_eq!(history.indexed, 3);
        assert_eq!(history.error, None);
    }

    #[tokio::test]
    async fn failed_mail_still_completes() {
        let f = with_archive(3);
        f.provider.fail_on("fetch m02", failed());
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        let history = f.accounts.history(f.id());
        assert_eq!(history.error, Some(HistoryErrorCode::MailsFailed));
        assert_eq!(history.done_at, Some(t0()));
        assert_eq!(history.indexed, 2);
        let job = job(&f).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.failed, 1);
    }

    #[tokio::test]
    async fn ten_failures_in_a_row_abort() {
        let f = with_archive(13);
        fail_fetches(&f, 3, 12, failed);
        assert_eq!(
            run(&f).await,
            HistoryEnd::Aborted(HistoryErrorCode::TooManyFailures)
        );
        let history = f.accounts.history(f.id());
        assert_eq!(history.done_at, None);
        assert_eq!(history.indexed, 2);
        assert_eq!(history.error, Some(HistoryErrorCode::TooManyFailures));
        assert_eq!(job(&f).await.status, JobStatus::Failed);
        assert!(!f.calls().iter().any(|c| c == "fetch m13"));
    }

    #[tokio::test]
    async fn failures_with_a_success_between_do_not_abort() {
        let f = with_archive(19);
        fail_fetches(&f, 1, 9, failed);
        fail_fetches(&f, 11, 19, failed);
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        assert_eq!(f.mails.rows().len(), 1);
        assert_eq!(
            f.accounts.history(f.id()).error,
            Some(HistoryErrorCode::MailsFailed)
        );
    }

    #[tokio::test]
    async fn reconnect_aborts_without_marking_the_account() {
        let f = with_archive(3);
        let before = f.accounts.synced(f.id());
        f.provider.fail_on(
            "fetch m02",
            MailProviderError::Reconnect {
                detail: "revoked".to_owned(),
                refused: None,
            },
        );
        assert_eq!(
            run(&f).await,
            HistoryEnd::Aborted(HistoryErrorCode::Reconnect)
        );
        assert_eq!(f.accounts.synced(f.id()), before);
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.status, domain::AccountStatus::Connected);
        let history = f.accounts.history(f.id());
        assert_eq!(history.error, Some(HistoryErrorCode::Reconnect));
        assert_eq!(history.indexed, 1);
    }

    #[tokio::test]
    async fn unavailable_fetch_waits_and_fetches_the_same_mail_again() {
        let f = with_archive(3);
        f.provider.fail_on("fetch m02", unavailable());
        let sleeper = RecordingSleeper::new();
        assert_eq!(
            run_sleeping(&f, &StopFlag::new(), &sleeper).await,
            HistoryEnd::Complete
        );
        assert_eq!(sleeper.total(), HISTORY_BACKOFF);
        assert_eq!(fetches(&f, "m02"), 2);
        let history = f.accounts.history(f.id());
        assert_eq!(history.indexed, 3);
        assert_eq!(history.error, None);
        let job = job(&f).await;
        assert_eq!(counter(&job, "indexed"), 3);
        assert_eq!(job.progress.failed, 0);
    }

    #[tokio::test]
    async fn waits_double_and_the_pass_aborts_after_the_last_one() {
        let f = with_archive(3);
        fail_fetch(&f, "m02", HISTORY_MAX_WAITS as usize + 1, unavailable);
        let sleeper = RecordingSleeper::new();
        assert_eq!(
            run_sleeping(&f, &StopFlag::new(), &sleeper).await,
            HistoryEnd::Aborted(HistoryErrorCode::Unavailable)
        );
        // 30 s, 1 min, 2 min, 4 min, then 5 min (the cap).
        assert_eq!(
            sleeper.total(),
            Duration::from_secs(30 + 60 + 120 + 240 + 300)
        );
        assert_eq!(fetches(&f, "m02"), HISTORY_MAX_WAITS as usize + 1);
        // The mail stored before the cut is recorded.
        let history = f.accounts.history(f.id());
        assert_eq!(history.indexed, 1);
        assert_eq!(history.error, Some(HistoryErrorCode::Unavailable));
        assert_eq!(job(&f).await.status, JobStatus::Failed);
    }

    #[tokio::test]
    async fn the_waits_start_again_at_each_mail() {
        let f = with_archive(3);
        fail_fetch(&f, "m02", HISTORY_MAX_WAITS as usize, unavailable);
        fail_fetch(&f, "m03", HISTORY_MAX_WAITS as usize, unavailable);
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        assert_eq!(f.accounts.history(f.id()).indexed, 3);
    }

    #[tokio::test]
    async fn the_wait_follows_the_providers_retry_at() {
        let f = with_archive(3);
        f.provider.fail_on(
            "fetch m02",
            rate_limited_until(t0() + TimeDelta::seconds(90)),
        );
        let sleeper = RecordingSleeper::new();
        assert_eq!(
            run_sleeping(&f, &StopFlag::new(), &sleeper).await,
            HistoryEnd::Complete
        );
        assert_eq!(sleeper.total(), Duration::from_secs(90));
        // Cut in steps, so a shutdown is seen within one.
        assert!(sleeper.slept().iter().all(|d| *d <= Duration::from_secs(1)));
    }

    #[tokio::test]
    async fn a_retry_at_past_the_longest_wait_aborts_at_once() {
        let f = with_archive(3);
        f.provider.fail_on(
            "fetch m02",
            rate_limited_until(t0() + TimeDelta::seconds(5 * 60 + 1)),
        );
        let sleeper = RecordingSleeper::new();
        assert_eq!(
            run_sleeping(&f, &StopFlag::new(), &sleeper).await,
            HistoryEnd::Aborted(HistoryErrorCode::Unavailable)
        );
        assert!(sleeper.slept().is_empty());
        assert_eq!(f.accounts.history(f.id()).indexed, 1);
    }

    #[tokio::test]
    async fn a_shutdown_during_a_wait_stops_the_pass() {
        let f = with_archive(3);
        f.provider.fail_on("fetch m02", unavailable());
        let stop = Arc::new(StopFlag::new());
        let sleeper = RecordingSleeper::new();
        let raised = stop.clone();
        sleeper.on_sleep(move || raised.stop());
        assert_eq!(run_sleeping(&f, &stop, &sleeper).await, HistoryEnd::Stopped);
        // Seen after the first step, not at the end of the 30 s.
        assert_eq!(sleeper.slept().len(), 1);
        assert_eq!(fetches(&f, "m02"), 1);
        let history = f.accounts.history(f.id());
        // The mail stored before the wait is recorded; not complete.
        assert_eq!(history.indexed, 1);
        assert_eq!(history.done_at, None);
        assert_eq!(history.error, None);
        assert_eq!(job(&f).await.status, JobStatus::Interrupted);
    }

    #[tokio::test]
    async fn switching_off_during_a_wait_stops_the_pass() {
        let f = with_archive(3);
        f.provider.fail_on("fetch m02", unavailable());
        let sleeper = RecordingSleeper::new();
        let accounts = f.accounts.clone();
        let id = f.id();
        sleeper.on_sleep(move || accounts.set_history_now(id, false));
        assert_eq!(
            run_sleeping(&f, &StopFlag::new(), &sleeper).await,
            HistoryEnd::Stopped
        );
        assert_eq!(fetches(&f, "m02"), 1);
        assert_eq!(f.accounts.history(f.id()).done_at, None);
    }

    #[test]
    fn history_wait_rules() {
        let now = t0();
        assert_eq!(history_wait(0, None, now), Some(HISTORY_BACKOFF));
        assert_eq!(history_wait(3, None, now), Some(Duration::from_secs(240)));
        assert_eq!(history_wait(4, None, now), Some(HISTORY_MAX_WAIT));
        assert_eq!(history_wait(HISTORY_MAX_WAITS, None, now), None);
        // A retry_at already past: fetch again at once.
        assert_eq!(
            history_wait(0, Some(now - TimeDelta::seconds(5)), now),
            Some(Duration::ZERO)
        );
        // Exactly the longest wait is accepted.
        assert_eq!(
            history_wait(0, Some(now + TimeDelta::seconds(300)), now),
            Some(HISTORY_MAX_WAIT)
        );
    }

    #[tokio::test]
    async fn abort_after_a_long_pass_retries_30_minutes_after_the_abort() {
        let f = with_archive(3);
        let clock = f.clock.clone();
        f.provider
            .on_fetch("m02", move || clock.advance(TimeDelta::hours(5)));
        fail_fetch(&f, "m02", HISTORY_MAX_WAITS as usize + 1, unavailable);
        run(&f).await;
        let failed_at = t0() + TimeDelta::hours(5);
        let history = f.accounts.history(f.id());
        assert_eq!(history.run_at, Some(failed_at));
        assert_eq!(history.error, Some(HistoryErrorCode::Unavailable));
        assert_eq!(
            history.next_run(true, failed_at),
            Some(failed_at + TimeDelta::minutes(30))
        );
    }

    #[tokio::test]
    async fn unavailable_inventory_aborts() {
        let f = with_archive(3);
        f.provider.fail_on("inventory", unavailable());
        assert_eq!(
            run(&f).await,
            HistoryEnd::Aborted(HistoryErrorCode::Unavailable)
        );
        assert_eq!(
            f.accounts.history(f.id()).error,
            Some(HistoryErrorCode::Unavailable)
        );
        assert_eq!(job(&f).await.status, JobStatus::Failed);
    }

    #[tokio::test]
    async fn failed_inventory_is_listing_failed() {
        let f = with_archive(3);
        f.provider.fail_on("inventory", failed());
        assert_eq!(
            run(&f).await,
            HistoryEnd::Aborted(HistoryErrorCode::ListingFailed)
        );
        assert!(f.mails.rows().is_empty());
    }

    #[tokio::test]
    async fn cut_inventory_completes_as_listing_cut() {
        for (present, locations) in [(false, true), (true, false)] {
            let f = with_archive(3);
            f.provider.cut_inventory(domain::InventoryComplete {
                present,
                locations,
                read: true,
            });
            assert_eq!(run(&f).await, HistoryEnd::Complete);
            let history = f.accounts.history(f.id());
            assert_eq!(history.error, Some(HistoryErrorCode::ListingCut));
            assert_eq!(history.done_at, Some(t0()));
            assert_eq!(history.indexed, 3);
        }
    }

    #[tokio::test]
    async fn fetch_not_found_is_skipped() {
        let f = with_archive(3);
        f.provider.fail_on("fetch m02", MailProviderError::NotFound);
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        let job = job(&f).await;
        assert_eq!(counter(&job, "skipped"), 1);
        assert_eq!(counter(&job, "indexed"), 2);
        assert_eq!(job.progress.failed, 0);
        assert_eq!(f.accounts.history(f.id()).error, None);
    }

    #[tokio::test]
    async fn switch_off_stops_at_the_checkpoint() {
        let f = with_archive(30);
        let (accounts, id) = (f.accounts.clone(), f.id());
        f.provider
            .on_fetch("m10", move || accounts.set_history_now(id, false));
        assert_eq!(run(&f).await, HistoryEnd::Stopped);
        assert_eq!(f.mails.rows().len(), 25);
        assert_eq!(job(&f).await.status, JobStatus::Interrupted);
        let history = f.accounts.history(id);
        assert_eq!(history.done_at, None);
        assert_eq!(history.indexed, 25);
        assert_eq!(history.error, None);
    }

    #[tokio::test]
    async fn switch_off_then_on_before_the_checkpoint_goes_on() {
        let f = with_archive(30);
        let (accounts, id) = (f.accounts.clone(), f.id());
        f.provider
            .on_fetch("m10", move || accounts.set_history_now(id, false));
        let accounts = f.accounts.clone();
        f.provider
            .on_fetch("m20", move || accounts.set_history_now(id, true));
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        assert_eq!(f.mails.rows().len(), 30);
    }

    #[tokio::test]
    async fn removed_account_stops() {
        let f = with_archive(30);
        let (accounts, id) = (f.accounts.clone(), f.id());
        f.provider
            .on_fetch("m10", move || accounts.begin_removal_now(id));
        assert_eq!(run(&f).await, HistoryEnd::Stopped);
        assert!(!f.calls().iter().any(|c| c == "fetch m26"));
        assert_eq!(job(&f).await.status, JobStatus::Interrupted);
        assert_eq!(f.accounts.history(id).done_at, None);
    }

    #[tokio::test]
    async fn stop_signal_stops() {
        let f = with_archive(30);
        let stop = Arc::new(StopFlag::new());
        let hooked = stop.clone();
        f.provider.on_fetch("m10", move || hooked.stop());
        assert_eq!(run_with(&f, &stop).await, HistoryEnd::Stopped);
        assert_eq!(f.mails.rows().len(), 25);
        assert_eq!(job(&f).await.status, JobStatus::Interrupted);
        let history = f.accounts.history(f.id());
        assert_eq!(history.done_at, None);
        assert_eq!(history.next_run(true, t0()), Some(t0()));
    }

    #[tokio::test]
    async fn never_writes_to_the_mailbox() {
        let f = with_archive(5);
        f.add("m06", Location::Inbox, t0() - days(300));
        run(&f).await;
        let writes: Vec<String> = f
            .calls()
            .into_iter()
            .filter(|c| {
                ["move_to", "set_tag", "set_read", "set_locked"]
                    .iter()
                    .any(|w| c.starts_with(w))
            })
            .collect();
        assert!(writes.is_empty(), "{writes:?}");
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn running_job_is_visible_then_cleared() {
        let f = with_archive(3);
        let seen = Arc::new(Mutex::new(None));
        let (sync, id, slot) = (f.deps.sync.clone(), f.id(), seen.clone());
        f.provider.on_fetch("m02", move || {
            *slot.lock().unwrap() = Some(sync.history_job(id));
        });
        run(&f).await;
        assert_eq!(*seen.lock().unwrap(), Some(Some(JobId::new(1))));
        assert_eq!(f.deps.sync.history_job(f.id()), None);
        let changed = f
            .bus
            .events()
            .iter()
            .filter(|e| matches!(e, Event::AccountsChanged))
            .count();
        assert_eq!(changed, 2);
    }

    #[tokio::test]
    async fn storage_error_fails_the_job_and_records_no_code() {
        let f = with_archive(3);
        f.mails.fail_next(ports::RepositoryError("disk".into()));
        let result = IndexHistory::new(f.deps.clone())
            .execute(f.id(), &StopFlag::new())
            .await;
        assert!(result.is_err());
        assert_eq!(job(&f).await.status, JobStatus::Failed);
        assert_eq!(f.deps.sync.history_job(f.id()), None);
        assert_eq!(f.accounts.history(f.id()).error, None);
    }

    #[tokio::test]
    async fn storage_error_keeps_the_count_of_the_chunk() {
        let f = with_archive(5);
        let mails = f.mails.clone();
        f.provider.on_fetch("m03", move || {
            mails.fail_next(ports::RepositoryError("disk".into()));
        });
        let result = IndexHistory::new(f.deps.clone())
            .execute(f.id(), &StopFlag::new())
            .await;
        assert!(result.is_err());
        let history = f.accounts.history(f.id());
        assert_eq!(history.indexed, 2);
        assert_eq!(history.error, None);
    }

    #[tokio::test]
    async fn known_ids_are_looked_up_page_by_page() {
        let f = with_archive(1_003);
        for i in 1_001..=1_003 {
            IndexHistoryMail::new(f.deps.clone())
                .execute(HistoryMailToIndex {
                    account: f.id(),
                    provider: f.provider.clone(),
                    id: pid(&format!("m{i:02}")),
                })
                .await
                .unwrap();
        }
        let before = f.calls().len();
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        let fetched = f.calls()[before..]
            .iter()
            .filter(|c| c.starts_with("fetch"))
            .count();
        assert_eq!(fetched, 1_000);
        assert!(!f.calls()[before..].iter().any(|c| c == "fetch m1001"));
        let job = job(&f).await;
        // Known before the pass, so not in the work list.
        assert_eq!(job.progress.total, Some(1_000));
        assert_eq!(counter(&job, "known"), 3);
        assert_eq!(counter(&job, "indexed"), 1_000);
    }

    #[tokio::test]
    async fn missing_credentials_abort_with_reconnect() {
        let f = with_archive(3);
        let audit = domain::AuditEntry::new(
            t0(),
            &domain::Actor::system(domain::SystemTask::Sync),
            domain::Resource::Account,
            domain::AuditAction::Updated,
        );
        assert!(
            f.accounts
                .mark_for_reconnect(f.id(), &refused("r-test"), "revoked", audit)
                .await
                .unwrap()
        );
        f.accounts.set_history_now(f.id(), true);
        assert_eq!(
            run(&f).await,
            HistoryEnd::Aborted(HistoryErrorCode::Reconnect)
        );
        assert!(f.connector.opened().is_empty());
        assert_eq!(
            f.accounts.history(f.id()).error,
            Some(HistoryErrorCode::Reconnect)
        );
    }

    #[tokio::test]
    async fn undecryptable_credentials_abort_with_reconnect() {
        let f = with_archive(3);
        f.accounts.set_undecryptable(f.id());
        assert_eq!(
            run(&f).await,
            HistoryEnd::Aborted(HistoryErrorCode::Reconnect)
        );
        assert!(f.connector.opened().is_empty());
    }

    #[tokio::test]
    async fn no_connector_for_the_provider_aborts_as_unavailable() {
        let f = with_archive(3);
        let mut deps = f.deps.clone();
        deps.mail = crate::mail::MailConnectors::default();
        let end = IndexHistory::new(deps)
            .execute(f.id(), &StopFlag::new())
            .await
            .unwrap();
        assert_eq!(end, HistoryEnd::Aborted(HistoryErrorCode::Unavailable));
        assert!(f.mails.rows().is_empty());
    }

    #[tokio::test]
    async fn open_errors_map_to_their_code() {
        for (error, code) in [
            (failed(), HistoryErrorCode::ListingFailed),
            (unavailable(), HistoryErrorCode::Unavailable),
            (
                MailProviderError::Reconnect {
                    detail: "revoked".to_owned(),
                    refused: None,
                },
                HistoryErrorCode::Reconnect,
            ),
        ] {
            let f = with_archive(3);
            f.connector.fail_next(error);
            assert_eq!(run(&f).await, HistoryEnd::Aborted(code));
            assert_eq!(f.accounts.history(f.id()).error, Some(code));
            assert!(f.mails.rows().is_empty());
        }
    }

    #[tokio::test]
    async fn a_mail_with_no_location_is_not_fetched() {
        let f = with_archive(3);
        f.provider.clear_location("m02");
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        assert_eq!(f.mails.rows().len(), 2);
        assert!(!f.calls().iter().any(|c| c == "fetch m02"));
        assert_eq!(job(&f).await.progress.total, Some(2));
    }

    #[tokio::test]
    async fn a_mail_stored_by_the_sync_meanwhile_counts_as_known() {
        let f = with_archive(3);
        f.mails.already_known_on_insert();
        assert_eq!(run(&f).await, HistoryEnd::Complete);
        let job = job(&f).await;
        assert_eq!(counter(&job, "known"), 3);
        assert_eq!(counter(&job, "indexed"), 0);
        assert_eq!(counter(&job, "skipped"), 0);
        assert_eq!(job.progress.failed, 0);
        assert_eq!(f.accounts.history(f.id()).error, None);
    }

    #[tokio::test]
    async fn an_account_gone_on_insert_stops_the_pass() {
        let f = with_archive(3);
        f.mails.gone(f.id());
        assert_eq!(run(&f).await, HistoryEnd::Stopped);
        assert_eq!(job(&f).await.status, JobStatus::Interrupted);
        assert_eq!(f.accounts.history(f.id()).done_at, None);
    }

    #[tokio::test]
    async fn does_not_take_the_account_lock() {
        let f = with_archive(3);
        let _held = f.deps.sync.account(f.id()).await;
        assert_eq!(run(&f).await, HistoryEnd::Complete);
    }

    #[tokio::test]
    async fn an_account_with_the_switch_off_is_left_alone() {
        let f = with_archive(3);
        f.accounts.set_history_now(f.id(), false);
        assert_eq!(run(&f).await, HistoryEnd::Stopped);
        assert!(f.mails.rows().is_empty());
    }
}
