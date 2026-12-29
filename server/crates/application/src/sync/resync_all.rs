//! `ResyncAll`: one resync round, the full passes of the accounts that
//! need one, apart from the sync cycle.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use domain::{Account, AccountId, ResyncPhase};
use futures_util::future::join_all;
use ports::{RepositoryError, StopSignal};
use tracing::{info, warn};

use super::account::{
    FullPhase, PassKind, PassReport, ResyncCounts, ResyncReport, ResyncStatus, SyncAccount,
};
use super::all::waiting;
use crate::Deps;
use crate::jobs::{Progress, RunningJob};

/// What one round did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoundReport {
    /// A full pass left more unknown mails than one pass takes: run
    /// again soon.
    pub backlog: bool,
}

/// One round: the full pass of every account whose stored resync state
/// calls for one ([`domain::ResyncState::phase`] with
/// `SyncPolicy::resync_interval`), all at once.
///
/// Each pass first waits for the account's lock
/// (`SyncRuntime::account`), held by the account's incremental pass when
/// one runs, and holds it up to its pass record
/// ([`SyncAccount::execute_holding`]): the sync cycle skips the account
/// meanwhile, the other accounts keep their incremental passes. The label
/// check that follows runs without the lock, beside the account's
/// incremental passes; the round awaits every pass, its check included,
/// so one account never has two checks at once. The resync state is
/// read once the lock is held, so that a request made while the pass
/// waited is taken (its classifier included); a stop raised meanwhile
/// leaves the account without a pass.
///
/// The accounts being removed are not listed, and those whose provider
/// asked to wait (`SyncRuntime::retry_at` in the future) are left for a
/// later round. An account whose state cannot be read or whose pass fails
/// on storage is logged and does not fail the round; only listing the
/// accounts does. At its end the round reports its passes to the
/// requested resyncs (`SyncRuntime::resync_jobs`).
pub struct ResyncAll(Deps);

impl ResyncAll {
    pub fn new(deps: Deps) -> Self {
        ResyncAll(deps)
    }

    /// Runs one round; once `stop` is raised no pass takes new work.
    pub async fn execute(&self, stop: &dyn StopSignal) -> Result<RoundReport, RepositoryError> {
        let deps = &self.0;
        let started = deps.clock.now();
        // Requests from now on get a new job.
        for job in deps.sync.resync_jobs.lock().unwrap().iter_mut() {
            job.started = true;
        }

        let listed = deps.accounts.list().await.inspect_err(|_| {
            warn!(code = "storage", "resync: accounts not listed");
        })?;
        let waiting = waiting(&deps.sync, deps.clock.now());
        let sync = SyncAccount::new(deps.clone());
        let outcomes = join_all(listed.iter().filter(|a| !waiting.contains(&a.id)).map(
            |account| {
                let sync = &sync;
                async move {
                    let held = deps.sync.account(account.id).await;
                    // Read once the lock is held: the incremental pass
                    // waited for may have outlived a stop or a request.
                    if stop.stopped() {
                        return (account.id, Outcome::Skipped);
                    }
                    let kind = match self.kind(account, deps.clock.now()).await {
                        Ok(Some(kind)) => kind,
                        Ok(None) => return (account.id, Outcome::Skipped),
                        Err(_) => {
                            warn!(
                                account = account.id.get(),
                                code = "storage",
                                "resync: resync state not read"
                            );
                            return (account.id, Outcome::Failed);
                        }
                    };
                    // Released once the pass is recorded, before the
                    // label check.
                    match sync.execute_holding(account, kind, None, stop, held).await {
                        Ok(report) => (account.id, Outcome::Ran(Box::new(report))),
                        Err(_) => {
                            warn!(
                                account = account.id.get(),
                                code = "storage",
                                "resync: pass failed"
                            );
                            (account.id, Outcome::Failed)
                        }
                    }
                }
            },
        ))
        .await;

        let mut passes = 0;
        let mut backlog = false;
        let mut failed = HashSet::new();
        let mut resyncs = HashMap::new();
        for (id, outcome) in outcomes {
            match outcome {
                Outcome::Ran(report) => {
                    passes += 1;
                    if let Some(resync) = report.resync {
                        resyncs.insert(id, resync);
                    }
                    backlog |= report.backlog;
                }
                Outcome::Failed => {
                    failed.insert(id);
                }
                Outcome::Skipped => {}
            }
        }
        let present: HashSet<AccountId> = listed.iter().map(|a| a.id).chain(waiting).collect();
        self.follow_resync_jobs(&present, &resyncs, &failed).await;
        if passes > 0 {
            info!(
                accounts = passes,
                backlog,
                duration_ms = (deps.clock.now() - started).num_milliseconds(),
                "resync: round ended"
            );
        }
        Ok(RoundReport { backlog })
    }

    /// Reports the round's full passes to the resync jobs, and ends the
    /// jobs whose accounts are all done. `present`: the accounts listed
    /// this round, those waiting on `retry_at` included. `failed`: the
    /// accounts whose state read or pass failed on storage.
    ///
    /// A job started before this round takes each account once: a step
    /// when its run ends (`Done`) having started at or after the job, a
    /// failed step when the pass was abandoned or failed on storage, or
    /// the account is gone. Every report of a run started at or after the
    /// job adds to its counters. A job made during this round only takes
    /// the runs that ended: the others wait for its first round.
    ///
    /// The decisions are made under the lock, the progress reported
    /// after it.
    async fn follow_resync_jobs(
        &self,
        present: &HashSet<AccountId>,
        reports: &HashMap<AccountId, ResyncReport>,
        failed: &HashSet<AccountId>,
    ) {
        let mut updates: Vec<(Arc<Progress>, Vec<JobNote>)> = Vec::new();
        let finished: Vec<RunningJob> = {
            let mut jobs = self.0.sync.resync_jobs.lock().unwrap();
            for job in jobs.iter_mut() {
                let mut notes = Vec::new();
                job.pending.retain(|account| {
                    let fresh = reports
                        .get(account)
                        .filter(|r| r.started_at >= job.created_at);
                    if let Some(report) = fresh {
                        let mut counts = report.counts;
                        // A run lists again at each pass: the job counts
                        // an account's cut listing once.
                        if counts.labels.label_listing_cut && !job.listing_cut.insert(*account) {
                            counts.labels.label_listing_cut = false;
                        }
                        notes.push(JobNote::Count(counts));
                    }
                    let end = match (reports.get(account).map(|r| r.status), fresh) {
                        (Some(ResyncStatus::Done), Some(_)) => Some(true),
                        _ if !job.started => None,
                        _ if failed.contains(account) => Some(false),
                        (Some(ResyncStatus::Abandoned), _) => Some(false),
                        (None, _) if !present.contains(account) => Some(false),
                        _ => None,
                    };
                    if let Some(ok) = end {
                        notes.push(JobNote::Step(ok));
                    }
                    end.is_none()
                });
                if !notes.is_empty() {
                    updates.push((job.job.progress(), notes));
                }
            }
            let (done, running): (Vec<_>, Vec<_>) = std::mem::take(&mut *jobs)
                .into_iter()
                .partition(|j| j.pending.is_empty());
            *jobs = running;
            done.into_iter().map(|j| j.job).collect()
        };
        for (progress, notes) in updates {
            for note in notes {
                match note {
                    JobNote::Count(counts) => count(&progress, &counts).await,
                    JobNote::Step(ok) => progress.step(ok).await,
                }
            }
            progress.flush().await;
        }
        for job in finished {
            job.finish(Ok(())).await;
        }
    }

    /// The full pass the account's resync state calls for at `now`;
    /// `None` when its run is `Idle`.
    pub(crate) async fn kind(
        &self,
        account: &Account,
        now: DateTime<Utc>,
    ) -> Result<Option<PassKind>, RepositoryError> {
        let deps = &self.0;
        let state = deps.resync.get(account.id).await?;
        // A request made during a run classifies for the rest of it: the
        // state's flag, not the phase's.
        let classify = state.classify;
        let (started_at, phase) = match state.phase(now, deps.sync_policy.resync_interval) {
            ResyncPhase::Idle => return Ok(None),
            ResyncPhase::Due { .. } => (None, FullPhase::Inventory),
            ResyncPhase::Inventory { started_at } => (Some(started_at), FullPhase::Inventory),
            ResyncPhase::LabelCheck { started_at } => (Some(started_at), FullPhase::LabelCheck),
        };
        // A run under way keeps the flag it started with: a sync
        // requested since waits for the next run.
        let sync_labels = if started_at.is_some() {
            state.run_sync_labels
        } else {
            state.sync_labels
        };
        Ok(Some(PassKind::Full {
            started_at,
            phase,
            classify,
            sync_labels,
            // A run that starts now starts its check from the first mail.
            label_after: started_at.and(state.label_after),
        }))
    }
}

/// What a round did with one account.
enum Outcome {
    /// Its full pass ran.
    Ran(Box<PassReport>),
    /// No pass: its run is idle, or the round was stopped while it
    /// waited for the account's lock.
    Skipped,
    /// Its resync state could not be read, or its pass failed on storage.
    Failed,
}

/// What a round reports to a resync job.
enum JobNote {
    Count(ResyncCounts),
    /// One account done: `false` when it failed.
    Step(bool),
}

/// Adds a full pass's counts to a resync job's counters.
async fn count(progress: &Progress, counts: &ResyncCounts) {
    let reconciled = &counts.reconciled;
    let labels = &counts.labels;
    for (name, n) in [
        ("new", counts.new),
        ("moved", reconciled.moved),
        ("read", reconciled.read),
        ("gone", reconciled.gone),
        ("back", reconciled.back),
        ("inventory_cut", u64::from(counts.inventory_cut)),
        ("inventory_failed", u64::from(counts.inventory_failed)),
        ("pruned", counts.pruned),
        ("prune_waiting", counts.prune_waiting),
        ("prune_suspended", u64::from(counts.prune_suspended)),
        ("labeled", labels.labeled),
        ("relabeled", labels.relabeled),
        ("adopted", labels.adopted),
        ("classified", labels.classified),
        ("unclassified", labels.unclassified),
        ("simulated", labels.simulated),
        ("label_failed", labels.label_failed),
        ("label_listing_cut", u64::from(labels.label_listing_cut)),
        ("label_abandoned", u64::from(counts.label_abandoned)),
    ] {
        progress.count(name, n).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use chrono::TimeDelta;
    use domain::{AccountId, Actor, AuditAction, AuditEntry, Location, Resource, SystemTask};
    use ports::{AccountRepository, MailProviderError, RepositoryError};

    use super::*;
    use crate::MailConnectors;
    use crate::sync::SyncAll;
    use crate::sync::account::PassReport;
    use crate::sync::account::tests::{
        Fixture, HookedProvider, connect, days, fixture, mail, t0, unavailable,
    };
    use crate::sync::all::tests::wire;
    use crate::testing::{FakeMailProvider, StopFlag};

    async fn round(f: &Fixture) -> Result<RoundReport, RepositoryError> {
        ResyncAll::new(f.deps.clone())
            .execute(&StopFlag::new())
            .await
    }

    // The full resync pass.

    use domain::{ResyncState, SyncFolder};
    use ports::{ResyncRepository, StopSignal, SyncStateRepository};

    use crate::sync::account::tests::{
        LOGS, assert_not_marked, capture_warnings, hours, reconciling, reconnect,
        reconnect_account, refused, row, seed,
    };
    use crate::sync::account::{FullPhase, PassKind, ResyncCounts, ResyncReport, ResyncStatus};
    use crate::sync::label_check::LabelCounts;
    use crate::sync::reconcile::ReconcileCounts;

    /// How far back a full pass lists both folders.
    fn full_since(f: &Fixture) -> chrono::DateTime<chrono::Utc> {
        let policy = f.deps.sync_policy;
        t0() - policy
            .window(SyncFolder::Inbox)
            .max(policy.window(SyncFolder::Junk))
    }

    fn inventories(f: &Fixture) -> usize {
        f.calls()
            .iter()
            .filter(|c| c.starts_with("inventory"))
            .count()
    }

    /// The pass of a run due now, started by the interval.
    fn due() -> PassKind {
        PassKind::Full {
            started_at: None,
            phase: FullPhase::Inventory,
            classify: false,
            sync_labels: false,
            label_after: None,
        }
    }

    async fn pass(f: &Fixture, kind: PassKind) -> PassReport {
        pass_with(f, kind, &StopFlag::new()).await
    }

    async fn pass_with(f: &Fixture, kind: PassKind, stop: &dyn StopSignal) -> PassReport {
        SyncAccount::new(f.deps.clone())
            .execute(&f.account, kind, None, stop)
            .await
            .unwrap()
    }

    /// Raised once the provider was asked for its inventory: the stop
    /// lands among the inventory rows.
    struct StopOnInventory(Arc<FakeMailProvider>);

    impl StopSignal for StopOnInventory {
        fn stopped(&self) -> bool {
            self.0.calls().iter().any(|c| c.starts_with("inventory"))
        }
    }

    #[tokio::test]
    async fn never_resynced_account_gets_a_full_pass() {
        let f = fixture();
        round(&f).await.unwrap();
        let since = full_since(&f);
        let calls = f.calls();
        assert!(
            calls.contains(&format!("list Inbox {since} 20000")),
            "{calls:?}"
        );
        assert!(
            calls.contains(&format!("list Junk {since} 20000")),
            "{calls:?}"
        );
        assert!(calls.contains(&"inventory 500000".to_owned()), "{calls:?}");
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t0()));
        assert_eq!(state.started_at, None);
    }

    #[tokio::test]
    async fn full_pass_keeps_initial_indexing_rules() {
        let f = fixture();
        // Older than the ask window: indexed without the classifier.
        for i in 0..250 {
            f.add(
                &format!("m{i}"),
                Location::Inbox,
                t0() - days(10) - hours(i),
            );
        }
        let report = pass(&f, due()).await;
        assert!(report.backlog);
        assert_eq!(report.processed, 200);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
        // The backlog leaves the label check to a later pass.
        assert_eq!(
            report.resync.map(|r| (r.status, r.counts.new)),
            Some((ResyncStatus::Pending, 200))
        );
    }

    #[tokio::test]
    async fn full_pass_marks_a_complete_folder_like_the_incremental_one() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        pass(&f, due()).await;
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
        assert_eq!(f.state.state(f.id(), SyncFolder::Junk).days, 30);
    }

    #[tokio::test]
    async fn full_pass_lists_from_retry_from_when_earlier() {
        let f = fixture();
        let from = full_since(&f) - days(5);
        f.state
            .set_retry_from(f.id(), SyncFolder::Junk, Some(from))
            .await
            .unwrap();
        pass(&f, due()).await;
        assert!(f.calls().contains(&format!("list Junk {from} 20000")));
    }

    #[tokio::test]
    async fn cut_full_listing_keeps_days() {
        let f = fixture();
        f.state
            .set_days(f.id(), SyncFolder::Inbox, 90)
            .await
            .unwrap();
        for i in 0..3 {
            f.add(&format!("m{i}"), Location::Inbox, t0() - hours(1 + i));
        }
        capture_warnings();
        f.provider.cut_listings();
        pass(&f, due()).await;
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
        let logs = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
        assert!(logs.contains("sync_listing_cut"), "{logs}");
    }

    #[tokio::test]
    async fn deferred_mail_in_a_full_pass_keeps_the_folders_own_retry_point() {
        let f = fixture();
        f.state
            .set_days(f.id(), SyncFolder::Inbox, 90)
            .await
            .unwrap();
        f.state
            .set_days(f.id(), SyncFolder::Junk, 30)
            .await
            .unwrap();
        f.add("m1", Location::Inbox, t0() - days(40));
        f.pause_classifier().await;
        let report = pass(&f, due()).await;
        assert_eq!(report.deferred, 1);
        // A complete folder: no further back than its incremental pass.
        assert_eq!(
            f.state.state(f.id(), SyncFolder::Inbox).retry_from,
            Some(t0() - days(2))
        );
        // The next incremental pass keeps `days`.
        pass(&f, PassKind::Incremental).await;
        let since = t0() - days(2);
        assert!(
            f.calls().contains(&format!("list Inbox {since} 500")),
            "{:?}",
            f.calls()
        );
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
    }

    #[tokio::test]
    async fn deferred_mail_in_a_full_pass_of_an_incomplete_folder_uses_its_window() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(40));
        f.pause_classifier().await;
        pass(&f, due()).await;
        assert_eq!(
            f.state.state(f.id(), SyncFolder::Inbox).retry_from,
            Some(t0() - days(90))
        );
    }

    #[tokio::test]
    async fn full_pass_calls_no_locate() {
        let f = fixture();
        let id = seed(&f, "m1", Location::Inbox, t0() - days(10)).await;
        // An inventory with no mail at all concludes nothing.
        seed(&f, "m2", Location::Inbox, t0() - days(11)).await;
        f.provider.remove_from_box("m1");
        pass(&f, due()).await;
        assert!(
            !f.calls().iter().any(|c| c.starts_with("locate")),
            "{:?}",
            f.calls()
        );
        // The inventory concludes instead.
        assert!(row(&f, id).gone_since.is_some());
    }

    #[tokio::test]
    async fn full_pass_report_sums_window_and_inventory() {
        let f = fixture();
        // Read in the box: the window's reconciliation takes it.
        seed(&f, "m1", Location::Inbox, t0() - days(1)).await;
        f.provider.set_box_read("m1", true);
        // Archived: out of the listings, the inventory moves it.
        seed(&f, "m2", Location::Inbox, t0() - days(1)).await;
        f.provider.set_box_location("m2", Location::Archive);
        f.add("m3", Location::Inbox, t0() - days(10));
        let report = pass(&f, due()).await;
        assert_eq!(
            report.reconciled,
            ReconcileCounts {
                read: 1,
                ..ReconcileCounts::default()
            }
        );
        assert_eq!(
            report.resync,
            Some(ResyncReport {
                started_at: t0(),
                status: ResyncStatus::Done,
                counts: ResyncCounts {
                    new: 1,
                    reconciled: ReconcileCounts {
                        read: 1,
                        moved: 1,
                        ..ReconcileCounts::default()
                    },
                    inventory_cut: false,
                    inventory_failed: false,
                    pruned: 0,
                    prune_waiting: 0,
                    prune_suspended: false,
                    // Stored without a category, none asked for.
                    labels: LabelCounts {
                        unclassified: 3,
                        ..LabelCounts::default()
                    },
                    label_abandoned: false,
                },
            })
        );
    }

    #[tokio::test]
    async fn incremental_pass_reports_no_resync() {
        let f = fixture();
        let report = pass(&f, PassKind::Incremental).await;
        assert_eq!(report.resync, None);
        assert_eq!(inventories(&f), 0);
        assert_eq!(f.resync.state(f.id()), ResyncState::default());
    }

    #[tokio::test]
    async fn failed_inventory_still_ends_the_run() {
        let f = fixture();
        f.provider.fail_on(
            "inventory",
            MailProviderError::Rejected {
                detail: "bad".to_owned(),
            },
        );
        let report = pass(&f, due()).await;
        let resync = report.resync.unwrap();
        assert_eq!(resync.status, ResyncStatus::Done);
        assert!(resync.counts.inventory_failed);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn cut_full_pass_stays_inventory_and_reruns() {
        let f = fixture();
        seed(&f, "m1", Location::Inbox, t0() - days(10)).await;
        let stop = StopOnInventory(f.provider.clone());
        ResyncAll::new(f.deps.clone()).execute(&stop).await.unwrap();
        assert_eq!(inventories(&f), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.started_at, Some(t0()));
        assert_eq!(state.last_done_at, None);

        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 2);
        let state = f.resync.state(f.id());
        assert_eq!(state.started_at, None);
        assert_eq!(state.last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn cut_full_pass_reports_pending() {
        let f = fixture();
        seed(&f, "m1", Location::Inbox, t0() - days(10)).await;
        let stop = StopOnInventory(f.provider.clone());
        let report = pass_with(&f, due(), &stop).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Pending);
    }

    #[tokio::test]
    async fn unavailable_during_inventory_keeps_the_run() {
        let f = fixture();
        f.provider.fail_on("inventory", unavailable(None));
        let report = pass(&f, due()).await;
        let resync = report.resync.unwrap();
        assert_eq!(resync.status, ResyncStatus::Pending);
        assert_eq!(resync.started_at, t0());
        let state = f.resync.state(f.id());
        assert_eq!(state.started_at, Some(t0()));
        assert_eq!(state.last_done_at, None);
    }

    #[tokio::test]
    async fn reconnect_during_inventory_abandons_the_pass() {
        let f = fixture();
        f.provider.fail_on("inventory", reconnect());
        let report = pass(&f, due()).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Abandoned);
        assert_eq!(f.resync.state(f.id()).started_at, Some(t0()));
    }

    #[tokio::test]
    async fn resumed_run_keeps_its_start() {
        let f = fixture();
        let started = t0() - hours(3);
        f.resync.set(
            f.id(),
            ResyncState {
                started_at: Some(started),
                ..ResyncState::default()
            },
        );
        let report = pass(
            &f,
            PassKind::Full {
                started_at: Some(started),
                phase: FullPhase::Inventory,
                classify: false,
                sync_labels: false,
                label_after: None,
            },
        )
        .await;
        assert_eq!(report.resync.unwrap().started_at, started);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(started));
    }

    #[tokio::test]
    async fn request_during_run_runs_again() {
        let f = fixture();
        let t1 = t0() - hours(2);
        let t2 = t0() - hours(1);
        f.resync.start(f.id(), t1).await.unwrap();
        f.resync.request(f.id(), t2, false, false).await.unwrap();
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t1));
        assert_eq!(state.requested_at, Some(t2));

        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 2);
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t0() + hours(1)));
        assert_eq!(state.requested_at, None);
    }

    #[tokio::test]
    async fn interval_zero_runs_only_on_request() {
        let mut f = fixture();
        f.deps.sync_policy.resync_interval = None;
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 0);
        f.resync.request(f.id(), t0(), false, false).await.unwrap();
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
    }

    #[tokio::test]
    async fn account_without_credentials_reports_abandoned() {
        let f = fixture();
        f.accounts
            .mark_for_reconnect(
                f.id(),
                &refused("r-test"),
                "token_expired",
                AuditEntry::new(
                    t0(),
                    &Actor::system(SystemTask::Sync),
                    Resource::Account,
                    AuditAction::Disconnected,
                ),
            )
            .await
            .unwrap();
        let report = pass(&f, due()).await;
        assert_eq!(
            report.resync,
            Some(ResyncReport {
                started_at: t0(),
                status: ResyncStatus::Abandoned,
                counts: ResyncCounts::default(),
            })
        );
        assert_eq!(f.resync.state(f.id()), ResyncState::default());
    }

    #[tokio::test]
    async fn unconfigured_provider_reports_abandoned() {
        let mut f = fixture();
        f.deps.mail = MailConnectors::default();
        let report = pass(&f, due()).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Abandoned);
        assert_eq!(f.resync.state(f.id()), ResyncState::default());
    }

    #[tokio::test]
    async fn unavailable_at_open_reports_pending_without_start() {
        let f = fixture();
        f.connector.fail_next(unavailable(None));
        let report = pass(&f, due()).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Pending);
        assert_eq!(f.resync.state(f.id()), ResyncState::default());
    }

    // The label check, last phase of the run.

    use crate::sync::label_check::tests::{answer, category, checking, set_tags, stored, tagged};
    use crate::sync::label_check::{PAGE, RELABEL_PER_PASS};

    fn tagged_calls(f: &Fixture) -> usize {
        f.calls().iter().filter(|c| c.starts_with("tagged")).count()
    }

    /// The pass of a run that resumes in the label check.
    fn checking_labels(started_at: chrono::DateTime<chrono::Utc>, classify: bool) -> PassKind {
        PassKind::Full {
            started_at: Some(started_at),
            phase: FullPhase::LabelCheck,
            classify,
            sync_labels: false,
            label_after: None,
        }
    }

    /// The full pass the account's resync state calls for now.
    async fn kind(f: &Fixture) -> PassKind {
        use ports::Clock as _;
        ResyncAll::new(f.deps.clone())
            .kind(&f.account, f.clock.now())
            .await
            .unwrap()
            .expect("a full pass")
    }

    #[tokio::test]
    async fn full_pass_checks_labels_then_ends_the_run() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        let report = pass(&f, due()).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        let calls = f.calls();
        let inventory = calls.iter().position(|c| c.starts_with("inventory"));
        let tagged_at = calls.iter().position(|c| c.starts_with("tagged"));
        assert!(inventory < tagged_at, "{calls:?}");
        let resync = report.resync.unwrap();
        assert_eq!(resync.status, ResyncStatus::Done);
        assert_eq!(
            resync.counts.labels,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t0()));
        assert_eq!((state.started_at, state.inventoried_at), (None, None));
    }

    #[tokio::test]
    async fn backlog_defers_the_label_check() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        // More unknown mails than one pass takes, older than the ask
        // window: indexed without the classifier.
        for i in 0..250 {
            f.add(
                &format!("n{i}"),
                Location::Inbox,
                t0() - days(10) - hours(i),
            );
        }
        let report = pass(&f, due()).await;
        assert!(report.backlog);
        assert_eq!(tagged_calls(&f), 0);
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Pending);
        let state = f.resync.state(f.id());
        assert_eq!(state.inventoried_at, Some(t0()));
        assert_eq!(state.last_done_at, None);
        assert_eq!(kind(&f).await, checking_labels(t0(), false));

        // The next pass indexes the rest, then checks.
        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
        assert_eq!(tagged_calls(&f), 1);
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t0()));
        assert_eq!(state.started_at, None);
    }

    #[tokio::test]
    async fn label_check_pass_lists_incrementally() {
        let f = reconciling().await;
        let started = t0() - hours(3);
        f.resync.set(
            f.id(),
            ResyncState {
                started_at: Some(started),
                inventoried_at: Some(t0() - hours(2)),
                ..ResyncState::default()
            },
        );
        // Deleted in the box, recent: an incremental pass locates it.
        seed(&f, "m1", Location::Inbox, t0() - hours(5)).await;
        f.provider.remove_from_box("m1");
        let report = pass(&f, checking_labels(started, false)).await;
        let since = t0() - days(2);
        let calls = f.calls();
        assert!(
            calls.contains(&format!("list Inbox {since} 500")),
            "{calls:?}"
        );
        assert!(
            calls.contains(&format!("list Junk {since} 500")),
            "{calls:?}"
        );
        assert!(calls.iter().any(|c| c.starts_with("locate")), "{calls:?}");
        assert_eq!(inventories(&f), 0);
        assert_eq!(tagged_calls(&f), 1);
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Done);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(started));
    }

    #[tokio::test]
    async fn cut_inventory_still_checks_labels() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        f.provider.cut_inventory(domain::InventoryComplete {
            present: false,
            locations: false,
            read: false,
        });
        let resync = pass(&f, due()).await.resync.unwrap();
        assert!(resync.counts.inventory_cut);
        assert_eq!(resync.status, ResyncStatus::Done);
        assert_eq!(resync.counts.labels.labeled, 1);
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn failed_inventory_still_checks_labels() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        f.provider.fail_on(
            "inventory",
            MailProviderError::Rejected {
                detail: "bad".to_owned(),
            },
        );
        let resync = pass(&f, due()).await.resync.unwrap();
        assert!(resync.counts.inventory_failed);
        assert_eq!(resync.status, ResyncStatus::Done);
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn stopped_inventory_does_not_reach_the_label_check() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        let stop = StopOnInventory(f.provider.clone());
        pass_with(&f, due(), &stop).await;
        assert_eq!(tagged_calls(&f), 0);
        assert_eq!(f.resync.state(f.id()).inventoried_at, None);
    }

    #[tokio::test]
    async fn continue_keeps_the_run() {
        let f = checking().await;
        for i in 0..=RELABEL_PER_PASS {
            stored(&f, &format!("m{i}"), tagged("work"), None).await;
        }
        round(&f).await.unwrap();
        assert_eq!(set_tags(&f).len(), RELABEL_PER_PASS);
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, None);
        assert_eq!(state.started_at, Some(t0()));
        // The check resumes after the last mail it labelled.
        let last = domain::MailId::new(RELABEL_PER_PASS as i64);
        assert_eq!(state.label_after, Some(last));
        assert_eq!(
            kind(&f).await,
            PassKind::Full {
                started_at: Some(t0()),
                phase: FullPhase::LabelCheck,
                classify: false,
                sync_labels: false,
                label_after: Some(last),
            }
        );

        // The next round takes the rest and ends the run.
        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
        assert_eq!(set_tags(&f).len(), RELABEL_PER_PASS + 1);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn manual_request_during_a_run_classifies() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        let started = t0() - hours(3);
        f.resync.set(
            f.id(),
            ResyncState {
                started_at: Some(started),
                inventoried_at: Some(t0() - hours(2)),
                ..ResyncState::default()
            },
        );
        assert_eq!(kind(&f).await, checking_labels(started, false));
        f.resync.request(f.id(), t0(), true, false).await.unwrap();
        assert_eq!(kind(&f).await, checking_labels(started, true));
        f.classifier.push(answer("work"));
        round(&f).await.unwrap();
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, id), tagged("work"));
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(started));
    }

    #[tokio::test]
    async fn automatic_run_never_classifies() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        let kind = kind(&f).await;
        assert_eq!(
            kind,
            PassKind::Full {
                started_at: None,
                phase: FullPhase::Inventory,
                classify: false,
                sync_labels: false,
                label_after: None,
            }
        );
        let resync = pass(&f, kind).await.resync.unwrap();
        assert!(f.classifier.requests().is_empty());
        assert_eq!(category(&f, id), None);
        assert_eq!(resync.status, ResyncStatus::Done);
        assert_eq!(
            resync.counts.labels,
            LabelCounts {
                unclassified: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn kind_takes_the_run_flag_once_started() {
        let f = checking().await;
        let state = |started_at| ResyncState {
            started_at,
            requested_at: Some(t0() - hours(1)),
            run_sync_labels: false,
            sync_labels: true,
            ..ResyncState::default()
        };
        // A run under way keeps the flag it started with.
        f.resync.set(f.id(), state(Some(t0() - hours(3))));
        let PassKind::Full { sync_labels, .. } = kind(&f).await else {
            panic!("not a full pass");
        };
        assert!(!sync_labels);
        // A run due from the request takes the requested one.
        f.resync.set(f.id(), state(None));
        let PassKind::Full { sync_labels, .. } = kind(&f).await else {
            panic!("not a full pass");
        };
        assert!(sync_labels);
    }

    #[tokio::test]
    async fn sync_requested_after_kind_runs_in_the_same_pass() {
        let f = checking().await;
        stored(&f, "m1", tagged("news"), Some("work")).await;
        // The kind was built before the request: no sync.
        f.resync.set(f.id(), ResyncState::default());
        let kind = kind(&f).await;
        assert!(matches!(
            kind,
            PassKind::Full {
                sync_labels: false,
                ..
            }
        ));
        // The request lands between the kind and the start of the run.
        f.resync.request(f.id(), t0(), false, true).await.unwrap();
        let report = pass(&f, kind).await;
        assert_eq!(report.resync.unwrap().counts.labels.relabeled, 1);
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"news\")"]);
        assert!(!f.resync.state(f.id()).sync_labels);
    }

    #[tokio::test]
    async fn job_counts_the_labels_a_sync_replaced() {
        let f = checking().await;
        stored(&f, "m1", tagged("news"), Some("work")).await;
        f.resync.set(
            f.id(),
            ResyncState {
                last_done_at: Some(t0() - hours(1)),
                ..ResyncState::default()
            },
        );
        let id = request(&f).await;
        let mut state = f.resync.state(f.id());
        state.sync_labels = true;
        f.resync.set(f.id(), state);
        round(&f).await.unwrap();
        let counters = &job(&f, id).await.progress.counters;
        assert_eq!(counters["relabeled"], 1);
        assert_eq!(counters["labeled"], 0);
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"news\")"]);
    }

    #[tokio::test]
    async fn requested_run_classifies_from_its_first_pass() {
        let f = checking().await;
        f.resync.request(f.id(), t0(), true, false).await.unwrap();
        assert_eq!(
            kind(&f).await,
            PassKind::Full {
                started_at: None,
                phase: FullPhase::Inventory,
                classify: true,
                sync_labels: false,
                label_after: None,
            }
        );
    }

    // Requested resyncs, followed as jobs.

    use domain::{Job, JobId, JobStatus};
    use ports::{JobRepository, MailRepository};

    use crate::sync::control::{RequestResync, ResyncOptions};

    async fn request(f: &Fixture) -> JobId {
        RequestResync::new(f.deps.clone())
            .execute(
                &Actor::system(domain::SystemTask::Sync),
                ResyncOptions::default(),
            )
            .await
            .unwrap()
    }

    async fn job(f: &Fixture, id: JobId) -> Job {
        f.jobs.get(id).await.unwrap().unwrap()
    }

    fn removal() -> AuditEntry {
        AuditEntry::new(
            t0(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            AuditAction::Removed,
        )
    }

    /// Stores a mail of `account` in its inbox, received a day ago, and
    /// puts it in `provider`'s archive: the inventory moves it.
    async fn archived_elsewhere(
        f: &Fixture,
        provider: &FakeMailProvider,
        account: AccountId,
        id: &str,
    ) {
        let mut fetched = mail(id, Location::Inbox, t0() - days(1));
        fetched.meta.account = account;
        fetched.meta.is_read = Some(false);
        provider.insert(fetched.clone());
        provider.set_box_location(id, Location::Archive);
        let new = ports::NewMail {
            meta: fetched.meta,
            message_key: fetched.message_key,
            body: fetched.body,
            source: Location::Inbox,
            category: None,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: domain::AiOutcome::NotAsked,
            ai_tried_at: None,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        };
        f.mails.insert(new, None).await.unwrap();
    }

    #[tokio::test]
    async fn request_creates_one_job_shared_until_a_round_starts() {
        let f = fixture();
        let first = request(&f).await;
        assert_eq!(request(&f).await, first);
        assert_eq!(f.jobs.list_running().await.unwrap().len(), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.requested_at, Some(t0()));
        assert!(state.classify);

        // A cut round starts the job and leaves it running.
        let stop = StopFlag::new();
        stop.stop();
        ResyncAll::new(f.deps.clone()).execute(&stop).await.unwrap();
        assert_eq!(job(&f, first).await.status, JobStatus::Running);
        let second = request(&f).await;
        assert_ne!(second, first);
        assert_eq!(job(&f, second).await.kind.as_str(), "resync");
        assert_eq!(job(&f, second).await.progress.total, Some(1));
    }

    #[tokio::test]
    async fn job_sums_the_prune_across_accounts() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let other = FakeMailProvider::new();
        wire(
            &mut f,
            vec![(second.id, HookedProvider::new(other.clone()))],
        );
        let first_provider = f.provider.clone();
        for (provider, account, kept, gone) in [
            (&first_provider, f.id(), "m1", "m2"),
            (&other, second.id, "n1", "n2"),
        ] {
            archived_elsewhere(&f, provider, account, kept).await;
            archived_elsewhere(&f, provider, account, gone).await;
            provider.remove_from_box(gone);
            // Marked gone 13 h ago by an earlier pass.
            let (id, _, _) = f
                .mails
                .rows()
                .into_iter()
                .find(|(_, mail, _)| mail.meta.provider_id.as_str() == gone)
                .unwrap();
            assert!(
                f.mails
                    .mark_gone(id, t0() - hours(13), (false, false))
                    .await
                    .unwrap()
            );
            f.resync.set(
                account,
                ResyncState {
                    last_done_at: Some(t0() - hours(1)),
                    ..ResyncState::default()
                },
            );
        }
        for _ in 0..2 {
            f.classifier.push(answer("work"));
        }
        let id = request(&f).await;
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        let counters = &job.progress.counters;
        assert_eq!(counters["pruned"], 2);
        assert_eq!(counters["prune_waiting"], 0);
        assert_eq!(counters["prune_suspended"], 0);
        assert_eq!(f.mails.rows().len(), 2);
    }

    #[tokio::test]
    async fn job_ends_when_every_account_finished_a_run() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let other = FakeMailProvider::new();
        wire(
            &mut f,
            vec![(second.id, HookedProvider::new(other.clone()))],
        );
        let first_provider = f.provider.clone();
        archived_elsewhere(&f, &first_provider, f.id(), "m1").await;
        archived_elsewhere(&f, &other, second.id, "n1").await;
        f.add("m2", Location::Inbox, t0() - days(10));
        // Both accounts resynced an hour ago: only the request runs them.
        for id in [f.id(), second.id] {
            f.resync.set(
                id,
                ResyncState {
                    last_done_at: Some(t0() - hours(1)),
                    ..ResyncState::default()
                },
            );
        }
        for _ in 0..3 {
            f.classifier.push(answer("work"));
        }
        let id = request(&f).await;
        assert_eq!(job(&f, id).await.progress.total, Some(2));
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (2, 0));
        let counters = &job.progress.counters;
        assert_eq!(counters["moved"], 2);
        assert_eq!(counters["new"], 1);
        // The request classifies the three mails without a category,
        // then labels them.
        assert_eq!(counters["classified"], 3);
        assert_eq!(counters["labeled"], 3);
        for name in [
            "read",
            "gone",
            "back",
            "inventory_cut",
            "inventory_failed",
            "pruned",
            "prune_waiting",
            "prune_suspended",
            "adopted",
            "relabeled",
            "unclassified",
            "simulated",
            "label_failed",
            "label_listing_cut",
        ] {
            assert_eq!(counters[name], 0, "{name}");
        }
        assert!(f.deps.sync.resync_jobs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cut_tag_listing_counts_one_per_account() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let other = FakeMailProvider::new();
        wire(
            &mut f,
            vec![(second.id, HookedProvider::new(other.clone()))],
        );
        for id in [f.id(), second.id] {
            f.resync.set(
                id,
                ResyncState {
                    last_done_at: Some(t0() - hours(1)),
                    ..ResyncState::default()
                },
            );
        }
        // One-shot: only the first account's listing is cut.
        f.provider.cut_tagged();
        let id = request(&f).await;
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.counters["label_listing_cut"], 1);
    }

    #[tokio::test]
    async fn cut_listing_over_two_passes_counts_one_account() {
        let f = checking().await;
        // A label sync replaces the wrong label, even in a cut listing;
        // the write finds the provider unavailable, so the first pass leaves
        // the run open.
        stored(&f, "m1", tagged("news"), Some("work")).await;
        f.resync.set(
            f.id(),
            ResyncState {
                last_done_at: Some(t0() - hours(1)),
                ..ResyncState::default()
            },
        );
        f.provider.cut_tagged();
        f.provider.fail_on("set_tag_many", unavailable(None));
        let id = request(&f).await;
        let mut state = f.resync.state(f.id());
        state.sync_labels = true;
        f.resync.set(f.id(), state);
        round(&f).await.unwrap();
        let first = job(&f, id).await;
        assert_eq!(first.status, JobStatus::Running);
        assert_eq!(first.progress.counters["label_listing_cut"], 1);

        // The next round resumes the run and lists again: cut again.
        f.provider.cut_tagged();
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.counters["label_listing_cut"], 1);
    }

    #[tokio::test]
    async fn cut_listings_of_two_accounts_count_two() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let other = FakeMailProvider::new();
        wire(
            &mut f,
            vec![(second.id, HookedProvider::new(other.clone()))],
        );
        for id in [f.id(), second.id] {
            f.resync.set(
                id,
                ResyncState {
                    last_done_at: Some(t0() - hours(1)),
                    ..ResyncState::default()
                },
            );
        }
        f.provider.cut_tagged();
        other.cut_tagged();
        let id = request(&f).await;
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.counters["label_listing_cut"], 2);
    }

    #[tokio::test]
    async fn new_job_counts_a_cut_account_again() {
        let f = fixture();
        f.resync.set(
            f.id(),
            ResyncState {
                last_done_at: Some(t0() - hours(1)),
                ..ResyncState::default()
            },
        );
        let mut cut = Vec::new();
        for hour in [0, 1] {
            f.clock.set(t0() + hours(hour));
            f.provider.cut_tagged();
            let id = request(&f).await;
            round(&f).await.unwrap();
            let job = job(&f, id).await;
            assert_eq!(job.status, JobStatus::Succeeded);
            cut.push(job.progress.counters["label_listing_cut"]);
        }
        assert_eq!(cut, [1, 1]);
    }

    #[tokio::test]
    async fn run_started_before_the_request_does_not_end_the_job() {
        let f = fixture();
        archived_elsewhere(&f, &f.provider.clone(), f.id(), "m1").await;
        f.resync.start(f.id(), t0() - hours(2)).await.unwrap();
        // The request classifies the mail in the running run's label
        // check.
        f.classifier.push(answer("work"));
        let id = request(&f).await;
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
        assert_eq!(job(&f, id).await.status, JobStatus::Running);

        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        assert_eq!(inventories(&f), 2);
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (1, 0));
        // The old run's report is not counted: it moved the mail.
        assert_eq!(job.progress.counters["moved"], 0);
    }

    #[tokio::test]
    async fn removed_account_leaves_the_job_failed() {
        let f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let id = request(&f).await;
        assert!(
            f.accounts
                .begin_removal(second.id, t0(), removal())
                .await
                .unwrap()
        );
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (2, 1));
    }

    #[tokio::test]
    async fn removed_account_waiting_on_retry_at_stays_in_the_job() {
        let f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let id = request(&f).await;
        f.accounts
            .begin_removal(second.id, t0(), removal())
            .await
            .unwrap();
        let later = t0() + TimeDelta::minutes(10);
        f.deps
            .sync
            .retry_at
            .lock()
            .unwrap()
            .insert(second.id, later);
        round(&f).await.unwrap();
        assert_eq!(job(&f, id).await.status, JobStatus::Running);
        f.clock.set(later);
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (2, 1));
    }

    #[tokio::test]
    async fn account_without_credentials_leaves_the_job_failed() {
        let f = fixture();
        let id = request(&f).await;
        f.accounts
            .mark_for_reconnect(
                f.id(),
                &refused("r-test"),
                "token_expired",
                AuditEntry::new(
                    t0(),
                    &Actor::system(SystemTask::Sync),
                    Resource::Account,
                    AuditAction::Disconnected,
                ),
            )
            .await
            .unwrap();
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (1, 1));
    }

    #[tokio::test]
    async fn pending_run_counts_and_keeps_the_job() {
        let f = fixture();
        archived_elsewhere(&f, &f.provider.clone(), f.id(), "m1").await;
        // Read in the box: the first pass's listings take it, before the
        // inventory fails.
        seed(&f, "m2", Location::Inbox, t0() - days(1)).await;
        f.provider.set_box_read("m2", true);
        f.provider.fail_on("inventory", unavailable(None));
        // The label check of the second pass classifies both mails.
        for _ in 0..2 {
            f.classifier.push(answer("work"));
        }
        let id = request(&f).await;
        round(&f).await.unwrap();
        assert_eq!(job(&f, id).await.status, JobStatus::Running);

        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (1, 0));
        assert_eq!(job.progress.counters["moved"], 1);
        assert_eq!(job.progress.counters["read"], 1);
    }

    #[tokio::test]
    async fn job_made_during_a_round_takes_only_the_runs_that_ended() {
        let f = fixture();
        let unknown = AccountId::new(999);
        let handle = crate::jobs::StartJob::new(f.deps.clone())
            .execute(
                domain::JobKind::new(domain::JobKind::RESYNC).unwrap(),
                Some(2),
            )
            .await
            .unwrap();
        let id = handle.id();
        let made = Arc::new(Mutex::new(Some(crate::sync::ResyncJob {
            created_at: t0(),
            started: false,
            pending: [f.id(), unknown].into_iter().collect(),
            total: 2,
            listing_cut: HashSet::new(),
            job: handle.start(),
        })));
        // The job appears once the round has started.
        let sync = f.deps.sync.clone();
        *f.hooked.list_gate.lock().unwrap() = Some(Box::new(move || {
            if let Some(job) = made.lock().unwrap().take() {
                sync.resync_jobs.lock().unwrap().push(job);
            }
            true
        }));
        round(&f).await.unwrap();
        // The run that ended counts; the unlisted account is left to the
        // job's first round.
        {
            let jobs = f.deps.sync.resync_jobs.lock().unwrap();
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].pending, [unknown].into_iter().collect());
        }
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (2, 1));
    }

    #[tokio::test]
    async fn unrecorded_request_fails_the_account_in_the_job() {
        let f = fixture();
        f.resync.fail_next_request(RepositoryError("disk".into()));
        let id = RequestResync::new(f.deps.clone())
            .execute(
                &Actor::system(domain::SystemTask::Sync),
                ResyncOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(f.jobs.list_running().await.unwrap()[0].id, id);
        assert!(
            f.deps.sync.resync_jobs.lock().unwrap()[0]
                .pending
                .is_empty()
        );
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (1, 1));
    }

    // The label check's cursor: one walk of the window per run.

    fn rejected() -> Result<ports::ClassifierOutcome, ports::ClassifierError> {
        Err(ports::ClassifierError::Rejected {
            detail: "bad".to_owned(),
            usage: None,
        })
    }

    fn classifier_failed() -> Result<ports::ClassifierOutcome, ports::ClassifierError> {
        Err(ports::ClassifierError::Failed {
            detail: "boom".to_owned(),
        })
    }

    /// A run started and inventoried an hour ago, its check after
    /// `after`.
    fn in_label_check(f: &Fixture, classify: bool, after: Option<domain::MailId>) {
        f.resync.set(
            f.id(),
            ResyncState {
                classify,
                started_at: Some(t0() - hours(2)),
                inventoried_at: Some(t0() - hours(1)),
                label_after: after,
                ..ResyncState::default()
            },
        );
    }

    #[tokio::test]
    async fn rejected_mails_are_asked_once_per_run() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 2;
        for i in 1..=3 {
            stored(&f, &format!("m{i}"), None, None).await;
            f.classifier.push(rejected());
        }
        let id = request(&f).await;
        round(&f).await.unwrap();
        assert_eq!(f.classifier.requests().len(), 2);
        assert_eq!(f.resync.state(f.id()).last_done_at, None);

        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        // Each mail asked once: nothing left scripted for a fourth call.
        assert_eq!(f.classifier.requests().len(), 3);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.counters["label_failed"], 3);
        assert_eq!(job.progress.counters["classified"], 0);
    }

    #[tokio::test]
    async fn mail_failing_with_tries_left_is_retried_next_pass() {
        let f = checking().await;
        let first = stored(&f, "m0", None, None).await;
        let failing = stored(&f, "m1", None, None).await;
        let after = stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        let id = request(&f).await;
        // First and second tries: the pass stops before the mail.
        for (pass, at) in [(1, t0()), (2, t0() + days(1))] {
            f.clock.set(at);
            f.classifier.push(classifier_failed());
            round(&f).await.unwrap();
            assert_eq!(
                f.resync.state(f.id()).label_after,
                Some(first),
                "pass {pass}"
            );
            assert_eq!(category(&f, after), None, "pass {pass}");
        }
        // Third try: given up and counted; the walk moves past it. The
        // failure paused the classifier, so the next mail waits for the
        // next pass, after it.
        f.clock.set(t0() + days(2));
        f.classifier.push(classifier_failed());
        round(&f).await.unwrap();
        assert_eq!(f.resync.state(f.id()).label_after, Some(failing));
        assert_eq!(category(&f, after), None);
        f.clock.set(t0() + days(3));
        f.classifier.push(answer("news"));
        round(&f).await.unwrap();
        assert_eq!(category(&f, first), tagged("work"));
        assert_eq!(category(&f, failing), None);
        assert_eq!(category(&f, after), tagged("news"));
        // m0 once, m1 three times, m2 once.
        assert_eq!(f.classifier.requests().len(), 5);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
        let job = job(&f, id).await;
        assert_eq!(job.progress.counters["classified"], 2);
        assert_eq!(job.progress.counters["label_failed"], 1);
    }

    #[tokio::test]
    async fn dry_run_counts_each_mail_once_over_two_passes() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        f.settings.store_mode(domain::Mode::DryRun);
        stored(&f, "r1", tagged("work"), None).await;
        stored(&f, "m2", None, None).await;
        stored(&f, "m3", None, None).await;
        stored(&f, "r4", tagged("work"), None).await;
        f.classifier.push(answer("work"));
        f.classifier.push(answer("news"));
        let id = request(&f).await;
        round(&f).await.unwrap();
        f.clock.set(t0() + hours(1));
        round(&f).await.unwrap();
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
        let job = job(&f, id).await;
        assert_eq!(job.progress.counters["simulated"], 2);
        assert_eq!(job.progress.counters["classified"], 2);
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn resuming_pass_starts_after_the_cursor() {
        let f = checking().await;
        let done = stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        in_label_check(&f, false, Some(done));
        assert_eq!(
            kind(&f).await,
            PassKind::Full {
                started_at: Some(t0() - hours(2)),
                phase: FullPhase::LabelCheck,
                classify: false,
                sync_labels: false,
                label_after: Some(done),
            }
        );
        round(&f).await.unwrap();
        assert_eq!(set_tags(&f), ["set_tag m2 Some(\"work\")"]);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0() - hours(2)));
    }

    #[tokio::test]
    async fn due_run_starts_its_check_from_the_first_mail() {
        let f = checking().await;
        // A cursor left by an unfinished run is not the new run's.
        f.resync.set(
            f.id(),
            ResyncState {
                requested_at: Some(t0()),
                label_after: Some(domain::MailId::new(9)),
                ..ResyncState::default()
            },
        );
        assert!(matches!(
            kind(&f).await,
            PassKind::Full {
                started_at: None,
                label_after: None,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn paused_classifier_skips_the_check_and_keeps_the_cursor() {
        let f = checking().await;
        let done = stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", None, None).await;
        in_label_check(&f, true, Some(done));
        f.pause_classifier().await;
        let before = f.classifier.requests().len();
        round(&f).await.unwrap();
        assert_eq!(tagged_calls(&f), 0);
        assert_eq!(f.classifier.requests().len(), before);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(done));
        assert_eq!(state.last_done_at, None);
        assert!(state.started_at.is_some() && state.inventoried_at.is_some());
    }

    /// Raised once the provider was asked for a listing: the stop cuts
    /// the pass's incremental listing.
    struct StopOnListed(Arc<FakeMailProvider>);

    impl StopSignal for StopOnListed {
        fn stopped(&self) -> bool {
            self.0.calls().iter().any(|c| c.starts_with("list "))
        }
    }

    /// A run in its label check with an unclassified mail: the pass's
    /// listing `fails`, or is cut by `stop`, and the check does not run.
    async fn check_skipped_when(fail: bool, stop: &dyn Fn(&Fixture) -> Box<dyn StopSignal>) {
        let f = checking().await;
        let done = stored(&f, "m1", tagged("work"), Some("work")).await;
        stored(&f, "m2", None, None).await;
        in_label_check(&f, true, Some(done));
        if fail {
            f.provider.fail_on("list Inbox", unavailable(None));
        }
        f.classifier.push(answer("work"));
        let stop = stop(&f);
        ResyncAll::new(f.deps.clone())
            .execute(stop.as_ref())
            .await
            .unwrap();
        assert!(
            f.calls().iter().any(|c| c.starts_with("list Inbox")),
            "{:?}",
            f.calls()
        );
        assert_eq!(tagged_calls(&f), 0);
        assert!(f.classifier.requests().is_empty());
        assert_eq!(f.resync.state(f.id()).label_after, Some(done));
    }

    #[tokio::test]
    async fn ended_pass_skips_the_label_check() {
        check_skipped_when(true, &|_| Box::new(StopFlag::new())).await;
    }

    #[tokio::test]
    async fn cut_pass_skips_the_label_check() {
        check_skipped_when(false, &|f| Box::new(StopOnListed(f.provider.clone()))).await;
    }

    // A classifier that stays blocked (#128): the bound,
    // `SyncPolicy::label_stall`, is 6 hours in the fixture.

    fn transient() -> Result<ports::ClassifierOutcome, ports::ClassifierError> {
        Err(ports::ClassifierError::Unavailable {
            detail: "claude_api_unreachable".to_owned(),
            retry_at: None,
            permanent: false,
        })
    }

    fn refused_for_good() -> Result<ports::ClassifierOutcome, ports::ClassifierError> {
        Err(ports::ClassifierError::Unavailable {
            detail: "anthropic_api_key_missing".to_owned(),
            retry_at: None,
            permanent: true,
        })
    }

    fn counter(job: &Job, name: &str) -> u64 {
        job.progress.counters.get(name).copied().unwrap_or(0)
    }

    /// The `classification_abandoned` entries `done` wrote.
    fn abandons(f: &Fixture) -> Vec<AuditEntry> {
        f.resync
            .audit()
            .into_iter()
            .filter(|e| e.action == AuditAction::ClassificationAbandoned)
            .collect()
    }

    fn detail(entry: &AuditEntry, name: &str) -> Option<domain::AuditValue> {
        entry
            .details
            .as_ref()?
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.clone())
    }

    #[tokio::test]
    async fn stalled_requested_run_ends_after_the_bound() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        for _ in 0..10 {
            f.classifier.push(transient());
        }
        let id = request(&f).await;
        round(&f).await.unwrap();
        assert_eq!(job(&f, id).await.status, JobStatus::Running);
        assert_eq!(f.resync.state(f.id()).label_stalled_since, Some(t0()));

        f.clock.set(t0() + hours(5));
        round(&f).await.unwrap();
        assert_eq!(job(&f, id).await.status, JobStatus::Running);
        assert_eq!(f.resync.state(f.id()).label_stalled_since, Some(t0()));
        assert!(abandons(&f).is_empty());

        f.clock.set(t0() + hours(6));
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(counter(&job, "unclassified"), 2);
        assert_eq!(counter(&job, "label_abandoned"), 1);
        assert_eq!(counter(&job, "classified"), 0);
        let entries = abandons(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].resource, Resource::Account);
        assert_eq!(entries[0].resource_id, Some(f.id().get().to_string()));
        assert_eq!(entries[0].account_id, Some(f.id()));
        assert_eq!(detail(&entries[0], "cause"), Some("stalled".into()));
        assert_eq!(detail(&entries[0], "unclassified"), Some(2u64.into()));
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t0()));
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
    }

    #[tokio::test]
    async fn refused_key_ends_the_run_in_its_first_round() {
        capture_warnings();
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(refused_for_good());
        let id = request(&f).await;
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(counter(&job, "unclassified"), 2);
        assert_eq!(counter(&job, "label_abandoned"), 1);
        assert_eq!(f.classifier.requests().len(), 1);
        let entries = abandons(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(detail(&entries[0], "cause"), Some("permanent".into()));
        assert_eq!(
            detail(&entries[0], "classifier"),
            Some("anthropic_api_key_missing".into())
        );
        let logs = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
        assert!(logs.contains("label_check_abandoned"), "{logs}");
    }

    /// Raised once the classifier was asked.
    struct StopOnAsked(Arc<crate::testing::ScriptedClassifier>);

    impl StopSignal for StopOnAsked {
        fn stopped(&self) -> bool {
            !self.0.requests().is_empty()
        }
    }

    #[tokio::test]
    async fn given_up_run_counts_the_abandon_once() {
        let f = checking().await;
        // One mail refused for good, then a full page: the stop cuts the
        // check before the last mail.
        stored(&f, "m0", None, None).await;
        for i in 1..1_000 {
            stored(&f, &format!("m{i}"), None, Some("news")).await;
        }
        let last = stored(&f, "last", None, None).await;
        f.classifier.push(refused_for_good());
        let id = request(&f).await;
        ResyncAll::new(f.deps.clone())
            .execute(&StopOnAsked(f.classifier.clone()))
            .await
            .unwrap();
        assert_eq!(job(&f, id).await.status, JobStatus::Running);
        assert_eq!(counter(&job(&f, id).await, "label_abandoned"), 0);
        let state = f.resync.state(f.id());
        assert_eq!(
            state.label_abandoned.map(|a| a.cause),
            Some(domain::AbandonCause::Permanent)
        );
        assert!(state.last_done_at.is_none());
        assert!(abandons(&f).is_empty());

        // The classifier is back: the run does not ask it again.
        f.clock.set(t0() + hours(1));
        f.classifier.push(answer("work"));
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(counter(&job, "label_abandoned"), 1);
        assert_eq!(counter(&job, "unclassified"), 2);
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, last), None);
        let entries = abandons(&f);
        assert_eq!(entries.len(), 1);
        // This pass's count.
        assert_eq!(detail(&entries[0], "unclassified"), Some(1u64.into()));
    }

    #[tokio::test]
    async fn abandon_stored_by_a_failed_pass_ends_the_run_on_a_later_one() {
        let f = checking().await;
        // A full page given up on at its first mail, then one mail to
        // adopt: reading its page fails the pass after the checkpoint
        // that stored the abandon.
        for i in 0..1_000 {
            stored(&f, &format!("m{i}"), None, None).await;
        }
        let adopted = stored(&f, "last", None, Some("news")).await;
        f.classifier.push(refused_for_good());
        request(&f).await;
        f.mails.after_label_rows(|mails| {
            mails.after_label_rows(|mails| mails.fail_next(RepositoryError("disk".into())));
        });
        // The pass fails: the round reports it, the run goes on.
        round(&f).await.unwrap();
        let state = f.resync.state(f.id());
        assert_eq!(
            state.label_abandoned.map(|a| a.cause),
            Some(domain::AbandonCause::Permanent)
        );
        assert!(state.last_done_at.is_none());
        assert!(abandons(&f).is_empty());

        // The classifier is back: the run does not ask it again, and
        // ends given up.
        f.clock.set(t0() + hours(1));
        f.classifier.push(answer("work"));
        round(&f).await.unwrap();
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, adopted), tagged("news"));
        let entries = abandons(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(detail(&entries[0], "cause"), Some("permanent".into()));
        let state = f.resync.state(f.id());
        assert!(state.last_done_at.is_some());
        assert_eq!(state.label_abandoned, None);
    }

    // Run ends of the label check.

    /// Raises the stop once the labels were listed.
    struct StopOnTagged(Arc<FakeMailProvider>);

    impl StopSignal for StopOnTagged {
        fn stopped(&self) -> bool {
            self.0.calls().iter().any(|c| c.starts_with("tagged"))
        }
    }

    fn assert_run_kept(f: &Fixture) {
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, None);
        assert_eq!(state.started_at, Some(t0()));
        assert_eq!(state.inventoried_at, Some(t0()));
    }

    #[tokio::test]
    async fn label_listing_unavailable_keeps_the_run() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        f.provider.fail_on("tagged", unavailable(None));
        let report = pass(&f, due()).await;
        assert_ne!(report.resync.unwrap().status, ResyncStatus::Done);
        assert_run_kept(&f);
    }

    #[tokio::test]
    async fn label_write_reconnect_keeps_the_run_and_its_cursor() {
        let f = checking().await;
        // m1 needs nothing; m2's group fails: the cursor stays before it.
        let first = stored(&f, "m1", tagged("work"), Some("work")).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", reconnect());
        let report = pass(&f, due()).await;
        assert_ne!(report.resync.unwrap().status, ResyncStatus::Done);
        assert_run_kept(&f);
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
    }

    /// Raises the stop once the check's first page (1,000 mails) was
    /// adopted: the check reads it before each row.
    struct StopOnAdopted(Arc<crate::testing::InMemoryMails>);

    impl StopSignal for StopOnAdopted {
        fn stopped(&self) -> bool {
            self.0
                .rows()
                .iter()
                .filter(|(_, mail, _)| mail.category.is_some())
                .count()
                >= PAGE
        }
    }

    #[tokio::test]
    async fn stop_after_a_page_keeps_the_cursor_at_the_last_mail_handled() {
        let f = checking().await;
        // One page of mails, then one more.
        let mut ids = Vec::new();
        for i in 0..=PAGE {
            ids.push(stored(&f, &format!("m{i}"), None, Some("news")).await);
        }
        let stop = StopOnAdopted(f.mails.clone());
        let report = pass_with(&f, due(), &stop).await;
        assert_ne!(report.resync.unwrap().status, ResyncStatus::Done);
        assert_run_kept(&f);
        assert_eq!(f.resync.state(f.id()).label_after, Some(ids[PAGE - 1]));
        assert_eq!(category(&f, ids[PAGE - 1]), tagged("news"));
        assert_eq!(category(&f, ids[PAGE]), None);
    }

    #[tokio::test]
    async fn stop_during_the_check_keeps_the_run() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        let stop = StopOnTagged(f.provider.clone());
        let report = pass_with(&f, due(), &stop).await;
        assert_ne!(report.resync.unwrap().status, ResyncStatus::Done);
        assert_run_kept(&f);
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn failed_label_write_still_ends_the_run() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("news"), None).await;
        // The `news` group fails, then m2 alone in the per-mail retry.
        f.provider.fail_on(
            "set_tag_many news",
            MailProviderError::Failed {
                detail: "boom".to_owned(),
            },
        );
        f.provider.fail_on(
            "set_tag m2",
            MailProviderError::Failed {
                detail: "boom".to_owned(),
            },
        );
        let report = pass(&f, due()).await;
        let resync = report.resync.unwrap();
        assert_eq!(resync.status, ResyncStatus::Done);
        assert_eq!(
            (
                resync.counts.labels.labeled,
                resync.counts.labels.label_failed
            ),
            (1, 1)
        );
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn a_label_refused_at_every_pass_does_not_keep_the_run() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        let id = request(&f).await;
        for pass in 1..=domain::BLOCKED_PASSES {
            assert_eq!(f.resync.state(f.id()).last_done_at, None, "pass {pass}");
            f.clock.set(t0() + hours(pass.into()));
            f.provider.fail_on(
                "set_tag_many",
                MailProviderError::Unavailable {
                    detail: "imap_no".to_owned(),
                    retry_at: None,
                },
            );
            round(&f).await.unwrap();
        }
        assert!(f.resync.state(f.id()).last_done_at.is_some());
        let job = job(&f, id).await;
        assert_eq!(job.progress.counters["label_failed"], 1);
    }

    // The round apart from the sync cycle.

    #[tokio::test]
    async fn idle_account_gets_no_full_pass() {
        let f = fixture();
        let done = ResyncState {
            last_done_at: Some(t0()),
            ..ResyncState::default()
        };
        f.resync.set(f.id(), done.clone());
        assert_eq!(round(&f).await.unwrap(), RoundReport::default());
        assert!(f.calls().is_empty(), "{:?}", f.calls());
        assert_eq!(f.resync.state(f.id()), done);
    }

    #[tokio::test]
    async fn full_pass_waits_for_the_incremental_pass() {
        let f = fixture();
        // An incremental pass of the account holds its lock.
        let held = f.deps.sync.try_account(f.id()).unwrap();
        let resync = ResyncAll::new(f.deps.clone());
        let stop = StopFlag::new();
        let mut run = Box::pin(resync.execute(&stop));
        for _ in 0..10 {
            assert!(futures_util::poll!(run.as_mut()).is_pending());
            tokio::task::yield_now().await;
        }
        assert!(f.calls().is_empty(), "{:?}", f.calls());
        drop(held);
        run.await.unwrap();
        assert_eq!(inventories(&f), 1);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn storage_failure_fails_the_account_in_a_started_job() {
        let f = fixture();
        let id = request(&f).await;
        f.resync.fail_next_start(RepositoryError("disk".into()));
        round(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        // One account, its step failed.
        assert_eq!((job.progress.done, job.progress.failed), (1, 1));
        assert!(f.deps.sync.resync_jobs.lock().unwrap().is_empty());
        // The request stays: the next round runs it.
        assert_eq!(f.resync.state(f.id()).requested_at, Some(t0()));
        round(&f).await.unwrap();
        let state = f.resync.state(f.id());
        assert_eq!((state.requested_at, state.last_done_at), (None, Some(t0())));
    }

    #[tokio::test]
    async fn storage_failure_in_an_unstarted_job_takes_no_step() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        // The second account's run is under way: its pass calls no
        // `start`, so the failure lands on the first account's.
        f.resync.set(
            second.id,
            ResyncState {
                started_at: Some(t0() - hours(1)),
                ..ResyncState::default()
            },
        );
        let handle = crate::jobs::StartJob::new(f.deps.clone())
            .execute(
                domain::JobKind::new(domain::JobKind::RESYNC).unwrap(),
                Some(1),
            )
            .await
            .unwrap();
        let id = handle.id();
        let made = Arc::new(Mutex::new(Some(crate::sync::ResyncJob {
            created_at: t0(),
            started: false,
            pending: [f.id()].into_iter().collect(),
            total: 1,
            listing_cut: HashSet::new(),
            job: handle.start(),
        })));
        // The job appears once the round has started.
        let other = HookedProvider::new(FakeMailProvider::new());
        let sync = f.deps.sync.clone();
        *other.list_gate.lock().unwrap() = Some(Box::new(move || {
            if let Some(job) = made.lock().unwrap().take() {
                sync.resync_jobs.lock().unwrap().push(job);
            }
            true
        }));
        wire(&mut f, vec![(second.id, other)]);
        f.resync.fail_next_start(RepositoryError("disk".into()));
        round(&f).await.unwrap();
        {
            let jobs = f.deps.sync.resync_jobs.lock().unwrap();
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].pending, [f.id()].into_iter().collect());
        }
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Running);
        assert_eq!(job.progress.done, 0);
    }

    #[tokio::test]
    async fn unreadable_resync_state_fails_the_account() {
        let f = fixture();
        let id = request(&f).await;
        f.resync.fail_next(RepositoryError("disk".into()));
        round(&f).await.unwrap();
        assert!(f.calls().is_empty(), "{:?}", f.calls());
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (1, 1));
        assert_eq!(f.resync.state(f.id()).requested_at, Some(t0()));
    }

    #[tokio::test]
    async fn full_pass_does_not_hold_up_the_sync_cycle() {
        let mut f = fixture();
        let first = f.id();
        let second = connect(&f.accounts, "second@example.test").await;
        // Only the first account is due for a full pass.
        f.resync.set(
            second.id,
            ResyncState {
                last_done_at: Some(t0()),
                ..ResyncState::default()
            },
        );
        // The first account's inventory waits for the second one's
        // incremental pass to end: were the cycle waiting for the full
        // pass, it would never be released.
        let first_provider = HookedProvider::new(FakeMailProvider::new());
        let accounts = f.accounts.clone();
        let second_id = second.id;
        *first_provider.inventory_gate.lock().unwrap() =
            Some(Box::new(move || accounts.synced(second_id).0.is_some()));
        wire(
            &mut f,
            vec![
                (first, first_provider.clone()),
                (second.id, HookedProvider::new(FakeMailProvider::new())),
            ],
        );
        let resync = ResyncAll::new(f.deps.clone());
        let sync = SyncAll::new(f.deps.clone());
        let stop = StopFlag::new();
        let (round, cycle) =
            futures_util::future::join(resync.execute(&stop), sync.execute(None, &stop)).await;
        round.unwrap();
        cycle.unwrap();
        assert!(first_provider.inventory_released.load(Ordering::SeqCst));
        // The cycle skipped the first account: its three listings are the
        // full pass's, one per folder.
        let since = full_since(&f);
        let lists: Vec<String> = first_provider
            .inner
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("list"))
            .collect();
        assert_eq!(
            lists,
            [
                format!("list Inbox {since} 20000"),
                format!("list Junk {since} 20000"),
                format!("list Sent {since} 20000")
            ]
        );
        assert_eq!(f.resync.state(first).last_done_at, Some(t0()));
    }

    #[tokio::test]
    async fn request_made_while_the_pass_waits_classifies() {
        let f = checking().await;
        let mail = stored(&f, "m1", None, None).await;
        // An incremental pass holds the lock of the account, due by the
        // interval (no request: no classifier).
        let held = f.deps.sync.try_account(f.id()).unwrap();
        let resync = ResyncAll::new(f.deps.clone());
        let stop = StopFlag::new();
        let mut run = Box::pin(resync.execute(&stop));
        for _ in 0..10 {
            assert!(futures_util::poll!(run.as_mut()).is_pending());
            tokio::task::yield_now().await;
        }
        // The user asks for a resync while the pass waits.
        let id = request(&f).await;
        f.classifier.push(answer("work"));
        drop(held);
        run.await.unwrap();
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, mail), tagged("work"));
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.progress.counters["classified"], 1);
    }

    #[tokio::test]
    async fn stop_raised_while_the_pass_waits_starts_no_pass() {
        let f = fixture();
        let held = f.deps.sync.try_account(f.id()).unwrap();
        let resync = ResyncAll::new(f.deps.clone());
        let stop = StopFlag::new();
        let mut run = Box::pin(resync.execute(&stop));
        for _ in 0..10 {
            assert!(futures_util::poll!(run.as_mut()).is_pending());
            tokio::task::yield_now().await;
        }
        stop.stop();
        drop(held);
        assert_eq!(run.await.unwrap(), RoundReport::default());
        assert!(f.calls().is_empty(), "{:?}", f.calls());
        assert_eq!(f.resync.state(f.id()), ResyncState::default());
    }

    // The label check runs outside the account's lock (#140).

    #[tokio::test]
    async fn full_pass_holds_the_lock_through_its_inventory() {
        let f = fixture();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (sync, id, record) = (f.deps.sync.clone(), f.id(), seen.clone());
        *f.hooked.inventory_gate.lock().unwrap() = Some(Box::new(move || {
            record.lock().unwrap().push(sync.try_account(id).is_none());
            true
        }));
        round(&f).await.unwrap();
        assert_eq!(*seen.lock().unwrap(), [true]);
        assert!(f.deps.sync.try_account(id).is_some());
    }

    /// The account's incremental pass, with a new mail in the inbox.
    async fn incremental(f: &Fixture) {
        f.add("new", Location::Inbox, t0() - hours(1));
        SyncAll::new(f.deps.clone())
            .execute(None, &StopFlag::new())
            .await
            .unwrap();
    }

    fn holds(f: &Fixture, provider_id: &str) -> bool {
        f.mails
            .rows()
            .iter()
            .any(|(_, mail, _)| mail.meta.provider_id.as_str() == provider_id)
    }

    /// Runs a round whose label check waits in the fetch of `held` until
    /// `meanwhile` ran; `true` when the account's lock was free then.
    async fn round_holding_the_check(
        f: &Fixture,
        held: &'static str,
        meanwhile: impl std::future::Future<Output = ()>,
    ) -> bool {
        let reached = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let open = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (at_gate, opened) = (reached.clone(), open.clone());
        *f.hooked.fetch_gate.lock().unwrap() = Some(Box::new(move |id| {
            if id.as_str() != held {
                return true;
            }
            at_gate.store(true, Ordering::SeqCst);
            opened.load(Ordering::SeqCst)
        }));
        let stop = StopFlag::new();
        let (round, free) =
            futures_util::future::join(ResyncAll::new(f.deps.clone()).execute(&stop), async {
                for _ in 0..1_000 {
                    if reached.load(Ordering::SeqCst) {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                assert!(reached.load(Ordering::SeqCst), "{held} never fetched");
                let free = f.deps.sync.try_account(f.id()).is_some();
                meanwhile.await;
                open.store(true, Ordering::SeqCst);
                free
            })
            .await;
        round.unwrap();
        free
    }

    #[tokio::test]
    async fn incremental_pass_runs_during_the_label_check() {
        let f = checking().await;
        let held = stored(&f, "m1", None, None).await;
        in_label_check(&f, true, None);
        // The incremental pass classifies its new mail while the check
        // waits on `m1`.
        f.classifier.push(answer("news"));
        f.classifier.push(answer("work"));
        let free = round_holding_the_check(&f, "m1", incremental(&f)).await;
        assert!(free, "the check held the account's lock");
        assert!(holds(&f, "new"), "the incremental pass stored nothing");
        // Released: the round ended the run.
        assert_eq!(category(&f, held), tagged("work"));
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0() - hours(2)));
        assert!(f.deps.sync.try_account(f.id()).is_some());
    }

    #[tokio::test]
    async fn pass_is_recorded_before_the_label_check() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        in_label_check(&f, true, None);
        f.classifier.push(answer("work"));
        let seen = Arc::new(Mutex::new(None));
        let (accounts, provider, id, record) =
            (f.accounts.clone(), f.provider.clone(), f.id(), seen.clone());
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            let mirrored = provider.calls().iter().any(|c| c == "locked_ids");
            *record.lock().unwrap() = Some((
                accounts.synced(id).0,
                accounts.record_sync_calls(),
                mirrored,
            ));
        }));
        round(&f).await.unwrap();
        // Recorded, the locks mirrored, before the check's fetch.
        assert_eq!(*seen.lock().unwrap(), Some((Some(t0()), 1, true)));
        assert_eq!(f.accounts.record_sync_calls(), 1);
        assert_eq!(f.resync.state(f.id()).last_done_at, Some(t0() - hours(2)));
    }

    /// The resync state a check stalled on `m2` leaves, with or without
    /// an incremental pass of the account while it waits on `m1`.
    async fn stalled_check(with_incremental: bool) -> ResyncState {
        let f = checking().await;
        let first = stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        in_label_check(&f, true, None);
        if with_incremental {
            f.classifier.push(answer("news"));
        }
        f.classifier.push(answer("work"));
        f.classifier.push(transient());
        let meanwhile = async {
            if with_incremental {
                incremental(&f).await;
            }
        };
        round_holding_the_check(&f, "m1", meanwhile).await;
        assert_eq!(holds(&f, "new"), with_incremental);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(first));
        assert_eq!(state.label_stalled_since, Some(t0()));
        state
    }

    #[tokio::test]
    async fn incremental_pass_leaves_the_label_check_state_alone() {
        let alone = stalled_check(false).await;
        let beside = stalled_check(true).await;
        assert_eq!(beside, alone);
    }

    #[tokio::test]
    async fn a_reconnection_during_the_label_check_is_kept() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        let accounts = f.accounts.clone();
        f.mails
            .after_label_rows(move |_| reconnect_account(&accounts, "r-new"));
        f.provider.fail_on("set_tag_many", reconnect());
        let report = pass(&f, due()).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Abandoned);
        assert_not_marked(&f, "r-new").await;
    }

    #[tokio::test]
    async fn reconnect_during_the_label_check_marks_the_account() {
        let f = checking().await;
        // m1 needs nothing; m2's group fails: the cursor stays before it.
        let first = stored(&f, "m1", tagged("work"), Some("work")).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", reconnect());
        let report = pass(&f, due()).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Abandoned);
        assert_run_kept(&f);
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.status, domain::AccountStatus::NeedsReconnect);
        // The pass record, written before the check, is the only one.
        assert_eq!(f.accounts.record_sync_calls(), 1);
        assert_eq!(f.accounts.synced(f.id()).0, Some(t0()));
    }

    #[tokio::test]
    async fn unavailable_during_the_label_check_sets_retry_at() {
        let f = checking().await;
        // m1 needs nothing; m2's group fails: the cursor stays before it.
        let first = stored(&f, "m1", tagged("work"), Some("work")).await;
        stored(&f, "m2", tagged("work"), None).await;
        let retry_at = t0() + hours(1);
        f.provider
            .fail_on("set_tag_many", unavailable(Some(retry_at)));
        let report = pass(&f, due()).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Pending);
        assert_run_kept(&f);
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
        assert_eq!(
            f.deps.sync.retry_at.lock().unwrap().get(&f.id()),
            Some(&retry_at)
        );
        // Recorded once, before the check: the failure is not.
        assert_eq!(f.accounts.record_sync_calls(), 1);
        assert_eq!(f.accounts.synced(f.id()), (Some(t0()), None));
    }
}
