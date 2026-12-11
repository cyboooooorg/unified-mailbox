//! `SyncAll`: one sync cycle over every account.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use chrono::{DateTime, Utc};
use domain::{Account, AccountId, Event, ProviderKind, ResyncPhase};
use futures_util::future::join_all;
use ports::{RepositoryError, StopSignal};
use tracing::{info, warn};

use super::account::{
    FullPhase, PassKind, PassReport, ResyncCounts, ResyncReport, ResyncStatus, SyncAccount,
};
use crate::Deps;
use crate::jobs::{Progress, RunningJob};
use crate::mail::MailConnectors;

/// What one cycle did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CycleReport {
    /// Some account has more unknown mails than one pass takes: run
    /// again soon.
    pub backlog: bool,
}

/// One cycle: a pass on every account, all at once.
///
/// Each account's stored resync state decides its pass
/// ([`domain::ResyncState::phase`] with `SyncPolicy::resync_interval`):
/// a due run or one in progress gets the full pass, the others the
/// incremental one; a state that cannot be read gets the incremental
/// pass.
///
/// The accounts being removed are not listed, and those whose provider
/// asked to wait (`SyncRuntime::retry_at` in the future) are left for a
/// later cycle. An account whose pass fails is logged and does not fail
/// the cycle; only listing the accounts does. `SyncRuntime::running` is
/// set, and `SyncChanged` published, at the start and at the end, also
/// when the cycle is dropped before its end.
pub struct SyncAll(Deps);

/// Holds `running` up for the length of a cycle.
struct Running<'a>(&'a Deps);

impl<'a> Running<'a> {
    fn start(deps: &'a Deps) -> Self {
        deps.sync.running.store(true, Ordering::SeqCst);
        deps.events.publish(Event::SyncChanged);
        Running(deps)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.sync.running.store(false, Ordering::SeqCst);
        self.0.events.publish(Event::SyncChanged);
    }
}

impl SyncAll {
    pub fn new(deps: Deps) -> Self {
        SyncAll(deps)
    }

    /// Runs one cycle. `progress` gets one step per mail handled, across
    /// accounts; once `stop` is raised no account takes new mail.
    pub async fn execute(
        &self,
        progress: Option<&Progress>,
        stop: &dyn StopSignal,
    ) -> Result<CycleReport, RepositoryError> {
        let deps = &self.0;
        let started = deps.clock.now();
        let _running = Running::start(deps);
        // Requests from now on get a new job.
        for job in deps.sync.resync_jobs.lock().unwrap().iter_mut() {
            job.started = true;
        }

        let listed = deps.accounts.list().await.inspect_err(|_| {
            warn!(code = "storage", "sync: accounts not listed");
        })?;
        let now = deps.clock.now();
        let waiting = self.waiting(now);
        let due: Vec<Account> = listed
            .into_iter()
            .filter(|account| !waiting.contains(&account.id))
            .collect();
        for kind in unconfigured(&due, &deps.mail) {
            warn!(
                provider = kind.as_code(),
                code = "provider_not_configured",
                "sync: accounts skipped"
            );
        }

        let sync = SyncAccount::new(deps.clone());
        let passes = join_all(due.iter().map(|account| async {
            let kind = self.kind(account, now).await;
            let result = sync.execute(account, kind, progress, stop).await;
            (account.id, result)
        }))
        .await;

        let mut total = PassReport::default();
        let mut resyncs = HashMap::new();
        for (id, result) in passes {
            match result {
                Ok(report) => {
                    if let Some(resync) = report.resync {
                        resyncs.insert(id, resync);
                    }
                    total.processed += report.processed;
                    total.failed += report.failed;
                    total.deferred += report.deferred;
                    total.backlog |= report.backlog;
                }
                Err(_) => warn!(account = id.get(), code = "storage", "sync: pass failed"),
            }
        }
        let listed: HashSet<AccountId> = due.iter().map(|a| a.id).chain(waiting).collect();
        self.follow_resync_jobs(&listed, &resyncs).await;
        info!(
            accounts = due.len(),
            processed = total.processed,
            deferred = total.deferred,
            failed = total.failed,
            backlog = total.backlog,
            duration_ms = (deps.clock.now() - started).num_milliseconds(),
            "sync: cycle ended"
        );
        Ok(CycleReport {
            backlog: total.backlog,
        })
    }

    /// Reports the cycle's full passes to the resync jobs, and ends the
    /// jobs whose accounts are all done. `present`: the accounts listed
    /// this cycle, those waiting on `retry_at` included.
    ///
    /// A job started before this cycle takes each account once: a step
    /// when its run ends (`Done`) having started at or after the job, a
    /// failed step when the pass was abandoned or the account is gone.
    /// Every report of a run started at or after the job adds to its
    /// counters. A job made during this cycle only takes the runs that
    /// ended: the others wait for its first cycle.
    ///
    /// The decisions are made under the lock, the progress reported
    /// after it.
    async fn follow_resync_jobs(
        &self,
        present: &HashSet<AccountId>,
        reports: &HashMap<AccountId, ResyncReport>,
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
                        notes.push(JobNote::Count(report.counts));
                    }
                    let end = match (reports.get(account).map(|r| r.status), fresh) {
                        (Some(ResyncStatus::Done), Some(_)) => Some(true),
                        _ if !job.started => None,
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

    /// The pass the account's resync state calls for at `now`.
    async fn kind(&self, account: &Account, now: DateTime<Utc>) -> PassKind {
        let deps = &self.0;
        let state = match deps.resync.get(account.id).await {
            Ok(state) => state,
            Err(_) => {
                warn!(
                    account = account.id.get(),
                    code = "storage",
                    "sync: resync state not read"
                );
                return PassKind::Incremental;
            }
        };
        // A request made during a run classifies for the rest of it: the
        // state's flag, not the phase's.
        let classify = state.classify;
        let (started_at, phase) = match state.phase(now, deps.sync_policy.resync_interval) {
            ResyncPhase::Idle => return PassKind::Incremental,
            ResyncPhase::Due { .. } => (None, FullPhase::Inventory),
            ResyncPhase::Inventory { started_at } => (Some(started_at), FullPhase::Inventory),
            ResyncPhase::LabelCheck { started_at } => (Some(started_at), FullPhase::LabelCheck),
        };
        PassKind::Full {
            started_at,
            phase,
            classify,
            // A run that starts now starts its check from the first mail.
            label_after: started_at.and(state.label_after),
        }
    }

    /// The accounts to leave this cycle; forgets the waits that ended.
    fn waiting(&self, now: DateTime<Utc>) -> Vec<domain::AccountId> {
        let mut waits = self.0.sync.retry_at.lock().unwrap();
        waits.retain(|_, at| *at > now);
        waits.keys().copied().collect()
    }
}

/// What a cycle reports to a resync job.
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
        ("adopted", labels.adopted),
        ("classified", labels.classified),
        ("unclassified", labels.unclassified),
        ("simulated", labels.simulated),
        ("label_failed", labels.label_failed),
    ] {
        progress.count(name, n).await;
    }
}

/// The provider kinds of `accounts` that have no connector, once each.
/// Their accounts get no pass (`SyncAccount` skips them silently).
fn unconfigured(accounts: &[Account], mail: &MailConnectors) -> Vec<ProviderKind> {
    let mut kinds = Vec::new();
    for account in accounts {
        if mail.get(account.provider).is_none() && !kinds.contains(&account.provider) {
            kinds.push(account.provider);
        }
    }
    kinds
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use chrono::TimeDelta;
    use domain::{AccountId, Actor, AuditAction, AuditEntry, Location, Resource, SystemTask};
    use ports::{
        AccountRepository, MailConnector, MailProvider, MailProviderError, ProviderCredentials,
        RepositoryError,
    };

    use super::*;
    use crate::sync::account::tests::{
        Fixture, HookedProvider, connect, days, fixture, mail, t0, unavailable,
    };
    use crate::testing::{FakeMailConnector, FakeMailProvider, StopFlag};
    use crate::{MailConnectorEntry, MailConnectors};

    /// Opens a given provider per account, the first one otherwise.
    struct PerAccount {
        providers: Mutex<HashMap<AccountId, Arc<dyn MailProvider>>>,
        default: Arc<dyn MailProvider>,
    }

    #[async_trait]
    impl MailConnector for PerAccount {
        async fn open(
            &self,
            account: AccountId,
            _credentials: ProviderCredentials,
        ) -> Result<Arc<dyn MailProvider>, MailProviderError> {
            let providers = self.providers.lock().unwrap();
            Ok(providers.get(&account).unwrap_or(&self.default).clone())
        }
    }

    fn wire(f: &mut Fixture, providers: Vec<(AccountId, Arc<HookedProvider>)>) {
        let connector = PerAccount {
            providers: Mutex::new(
                providers
                    .into_iter()
                    .map(|(id, p)| (id, p as Arc<dyn MailProvider>))
                    .collect(),
            ),
            default: f.hooked.clone(),
        };
        f.deps.mail = MailConnectors::default().with(
            ProviderKind::Gmail,
            MailConnectorEntry {
                connector: Arc::new(connector),
                oauth: None,
            },
        );
    }

    async fn cycle(f: &Fixture) -> Result<CycleReport, RepositoryError> {
        SyncAll::new(f.deps.clone())
            .execute(None, &StopFlag::new())
            .await
    }

    fn sync_changed(f: &Fixture) -> usize {
        f.bus
            .events()
            .iter()
            .filter(|e| matches!(e, Event::SyncChanged))
            .count()
    }

    #[tokio::test]
    async fn accounts_run_concurrently() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let first_provider = HookedProvider::new(FakeMailProvider::new());
        let second_provider = HookedProvider::new(FakeMailProvider::new());
        // The first account's listing waits for the second one's pass to
        // end: run one after the other, it would never be released.
        let first_id = f.id();
        let accounts = f.accounts.clone();
        let second_id = second.id;
        *first_provider.list_gate.lock().unwrap() =
            Some(Box::new(move || accounts.synced(second_id).0.is_some()));
        wire(
            &mut f,
            vec![
                (first_id, first_provider.clone()),
                (second.id, second_provider),
            ],
        );
        cycle(&f).await.unwrap();
        assert!(first_provider.list_released.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn eight_in_flight_across_accounts() {
        let f = fixture();
        for i in 0..6 {
            f.add(&format!("m{i}"), Location::Inbox, t0() - days(10 + i));
        }
        connect(&f.accounts, "second@example.test").await;
        connect(&f.accounts, "third@example.test").await;
        f.hooked.slow.store(true, Ordering::SeqCst);
        cycle(&f).await.unwrap();
        assert_eq!(f.hooked.max(), 8);
    }

    #[tokio::test]
    async fn account_in_retry_at_is_skipped_then_synced() {
        let f = fixture();
        let later = t0() + TimeDelta::minutes(10);
        f.deps.sync.retry_at.lock().unwrap().insert(f.id(), later);
        cycle(&f).await.unwrap();
        assert!(f.calls().is_empty());
        assert_eq!(f.deps.sync.retry_at.lock().unwrap().len(), 1);

        f.clock.set(later);
        cycle(&f).await.unwrap();
        assert!(!f.calls().is_empty());
        assert!(f.deps.sync.retry_at.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn retry_at_from_a_pass_skips_the_next_cycle() {
        let f = fixture();
        f.provider
            .fail_on("list Inbox", unavailable(Some(t0() + TimeDelta::hours(1))));
        cycle(&f).await.unwrap();
        let calls = f.calls().len();
        cycle(&f).await.unwrap();
        assert_eq!(f.calls().len(), calls);
    }

    #[tokio::test]
    async fn account_being_removed_is_not_synced() {
        let f = fixture();
        let entry = AuditEntry::new(
            t0(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            AuditAction::Removed,
        );
        assert!(f.accounts.begin_removal(f.id(), t0(), entry).await.unwrap());
        cycle(&f).await.unwrap();
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn backlog_is_any_account_backlog() {
        let mut f = fixture();
        let first_id = f.id();
        connect(&f.accounts, "second@example.test").await;
        let busy = FakeMailProvider::new();
        for i in 0..3 {
            busy.insert(mail(&format!("b{i}"), Location::Inbox, t0() - days(10 + i)));
        }
        wire(&mut f, vec![(first_id, HookedProvider::new(busy))]);
        f.deps.sync_policy.index_per_cycle = 1;
        assert!(cycle(&f).await.unwrap().backlog);
        // Nothing left to take for the first account alone: no backlog.
        let f2 = fixture();
        assert!(!cycle(&f2).await.unwrap().backlog);
    }

    #[tokio::test]
    async fn sync_changed_at_start_and_end() {
        let f = fixture();
        let seen = Arc::new(Mutex::new(Vec::new()));
        f.add("m1", Location::Inbox, t0() - days(10));
        {
            let seen = seen.clone();
            let sync = f.deps.sync.clone();
            *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
                seen.lock()
                    .unwrap()
                    .push(sync.running.load(Ordering::SeqCst))
            }));
        }
        assert!(!f.deps.sync.running.load(Ordering::SeqCst));
        cycle(&f).await.unwrap();
        assert_eq!(*seen.lock().unwrap(), [true]);
        assert!(!f.deps.sync.running.load(Ordering::SeqCst));
        assert_eq!(sync_changed(&f), 2);
    }

    #[tokio::test]
    async fn list_failure_fails_the_cycle() {
        let f = fixture();
        f.accounts.fail_next(RepositoryError("disk".into()));
        assert!(cycle(&f).await.is_err());
        assert!(f.calls().is_empty());
        // The cycle ended: `running` is down and `SyncChanged` went out twice.
        assert!(!f.deps.sync.running.load(Ordering::SeqCst));
        assert_eq!(sync_changed(&f), 2);
    }

    #[tokio::test]
    async fn dropped_cycle_still_ends() {
        let f = fixture();
        // The listing never answers in one poll: the cycle is cut short.
        *f.hooked.list_gate.lock().unwrap() = Some(Box::new(|| false));
        let sync = SyncAll::new(f.deps.clone());
        let stop = StopFlag::new();
        let mut run = Box::pin(sync.execute(None, &stop));
        // Polled once, then dropped.
        assert!(futures_util::poll!(run.as_mut()).is_pending());
        assert!(f.deps.sync.running.load(Ordering::SeqCst));
        drop(run);
        assert!(!f.deps.sync.running.load(Ordering::SeqCst));
        assert_eq!(sync_changed(&f), 2);
    }

    #[tokio::test]
    async fn failed_pass_does_not_fail_the_cycle() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        let healthy = HookedProvider::new(FakeMailProvider::new());
        wire(&mut f, vec![(second.id, healthy.clone())]);
        // One pass hits a storage error: the cycle goes on and the other
        // account is synced.
        f.mails.fail_next(RepositoryError("disk".into()));
        assert_eq!(cycle(&f).await.unwrap(), CycleReport::default());
        let synced = [f.id(), second.id]
            .iter()
            .filter(|id| f.accounts.synced(**id).0.is_some())
            .count();
        assert_eq!(synced, 1);
    }

    // The full resync pass.

    use domain::{ResyncState, SyncFolder};
    use ports::{ResyncRepository, StopSignal, SyncStateRepository};

    use crate::sync::account::tests::{LOGS, capture_warnings, hours, reconciling, row, seed};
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
        cycle(&f).await.unwrap();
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
    async fn idle_account_gets_the_incremental_pass() {
        let f = fixture();
        let done = ResyncState {
            last_done_at: Some(t0() - hours(1)),
            ..ResyncState::default()
        };
        f.resync.set(f.id(), done.clone());
        cycle(&f).await.unwrap();
        assert!(!f.calls().is_empty());
        assert_eq!(inventories(&f), 0);
        assert_eq!(f.resync.state(f.id()), done);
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
        SyncAll::new(f.deps.clone())
            .execute(None, &stop)
            .await
            .unwrap();
        assert_eq!(inventories(&f), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.started_at, Some(t0()));
        assert_eq!(state.last_done_at, None);

        f.clock.set(t0() + hours(1));
        cycle(&f).await.unwrap();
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
        f.provider.fail_on(
            "inventory",
            MailProviderError::Reconnect {
                detail: "token_expired".to_owned(),
            },
        );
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
        f.resync.request(f.id(), t2, false).await.unwrap();
        cycle(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t1));
        assert_eq!(state.requested_at, Some(t2));

        f.clock.set(t0() + hours(1));
        cycle(&f).await.unwrap();
        assert_eq!(inventories(&f), 2);
        let state = f.resync.state(f.id());
        assert_eq!(state.last_done_at, Some(t0() + hours(1)));
        assert_eq!(state.requested_at, None);
    }

    #[tokio::test]
    async fn interval_zero_runs_only_on_request() {
        let mut f = fixture();
        f.deps.sync_policy.resync_interval = None;
        cycle(&f).await.unwrap();
        assert_eq!(inventories(&f), 0);
        f.resync.request(f.id(), t0(), false).await.unwrap();
        cycle(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
    }

    #[tokio::test]
    async fn resync_state_unread_falls_back_to_the_incremental_pass() {
        let f = fixture();
        f.resync.fail_next(RepositoryError("disk".into()));
        cycle(&f).await.unwrap();
        assert!(!f.calls().is_empty());
        assert_eq!(inventories(&f), 0);
    }

    #[tokio::test]
    async fn account_without_credentials_reports_abandoned() {
        let f = fixture();
        f.accounts
            .mark_for_reconnect(
                f.id(),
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

    #[tokio::test]
    async fn unconfigured_providers_are_reported_once_each() {
        let f = fixture();
        let configured = MailConnectors::default().with(
            ProviderKind::Gmail,
            MailConnectorEntry {
                connector: Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
                oauth: None,
            },
        );
        let mut outlook = f.account.clone();
        outlook.provider = ProviderKind::Outlook;
        let mut imap = f.account.clone();
        imap.provider = ProviderKind::Imap;
        let accounts = [
            outlook.clone(),
            f.account.clone(),
            imap,
            outlook.clone(),
            outlook,
        ];
        assert_eq!(
            unconfigured(&accounts, &configured),
            [ProviderKind::Outlook, ProviderKind::Imap]
        );
    }

    // The label check, last phase of the run.

    use crate::sync::label_check::RELABEL_PER_PASS;
    use crate::sync::label_check::tests::{answer, category, checking, set_tags, stored, tagged};

    fn tagged_calls(f: &Fixture) -> usize {
        f.calls().iter().filter(|c| c.starts_with("tagged")).count()
    }

    /// The pass of a run that resumes in the label check.
    fn checking_labels(started_at: chrono::DateTime<chrono::Utc>, classify: bool) -> PassKind {
        PassKind::Full {
            started_at: Some(started_at),
            phase: FullPhase::LabelCheck,
            classify,
            label_after: None,
        }
    }

    async fn kind(f: &Fixture) -> PassKind {
        use ports::Clock as _;
        SyncAll::new(f.deps.clone())
            .kind(&f.account, f.clock.now())
            .await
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
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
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
                label_after: Some(last),
            }
        );

        // The next cycle takes the rest and ends the run.
        f.clock.set(t0() + hours(1));
        cycle(&f).await.unwrap();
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
        f.resync.request(f.id(), t0(), true).await.unwrap();
        assert_eq!(kind(&f).await, checking_labels(started, true));
        f.classifier.push(answer("work"));
        cycle(&f).await.unwrap();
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
    async fn requested_run_classifies_from_its_first_pass() {
        let f = checking().await;
        f.resync.request(f.id(), t0(), true).await.unwrap();
        assert_eq!(
            kind(&f).await,
            PassKind::Full {
                started_at: None,
                phase: FullPhase::Inventory,
                classify: true,
                label_after: None,
            }
        );
    }

    // Requested resyncs, followed as jobs.

    use domain::{Job, JobId, JobStatus};
    use ports::{JobRepository, MailRepository};

    use crate::sync::control::RequestResync;

    async fn request(f: &Fixture) -> JobId {
        RequestResync::new(f.deps.clone())
            .execute(&Actor::system(domain::SystemTask::Sync), false)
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
            action: None,
            action_status: None,
        };
        f.mails.insert(new, None).await.unwrap();
    }

    #[tokio::test]
    async fn request_creates_one_job_shared_until_a_cycle_starts() {
        let f = fixture();
        let first = request(&f).await;
        assert_eq!(request(&f).await, first);
        assert_eq!(f.jobs.list_running().await.unwrap().len(), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.requested_at, Some(t0()));
        assert!(state.classify);

        // A cut cycle starts the job and leaves it running.
        let stop = StopFlag::new();
        stop.stop();
        SyncAll::new(f.deps.clone())
            .execute(None, &stop)
            .await
            .unwrap();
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
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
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
            "unclassified",
            "simulated",
            "label_failed",
        ] {
            assert_eq!(counters[name], 0, "{name}");
        }
        assert!(f.deps.sync.resync_jobs.lock().unwrap().is_empty());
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
        cycle(&f).await.unwrap();
        assert_eq!(inventories(&f), 1);
        assert_eq!(job(&f, id).await.status, JobStatus::Running);

        f.clock.set(t0() + hours(1));
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
        assert_eq!(job(&f, id).await.status, JobStatus::Running);
        f.clock.set(later);
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
        assert_eq!(job(&f, id).await.status, JobStatus::Running);

        f.clock.set(t0() + hours(1));
        cycle(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (1, 0));
        assert_eq!(job.progress.counters["moved"], 1);
        assert_eq!(job.progress.counters["read"], 1);
    }

    #[tokio::test]
    async fn job_made_during_a_cycle_takes_only_the_runs_that_ended() {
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
            job: handle.start(),
        })));
        // The job appears once the cycle has started.
        let sync = f.deps.sync.clone();
        *f.hooked.list_gate.lock().unwrap() = Some(Box::new(move || {
            if let Some(job) = made.lock().unwrap().take() {
                sync.resync_jobs.lock().unwrap().push(job);
            }
            true
        }));
        cycle(&f).await.unwrap();
        // The run that ended counts; the unlisted account is left to the
        // job's first cycle.
        {
            let jobs = f.deps.sync.resync_jobs.lock().unwrap();
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].pending, [unknown].into_iter().collect());
        }
        cycle(&f).await.unwrap();
        let job = job(&f, id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!((job.progress.done, job.progress.failed), (2, 1));
    }

    #[tokio::test]
    async fn unrecorded_request_fails_the_account_in_the_job() {
        let f = fixture();
        f.resync.fail_next_request(RepositoryError("disk".into()));
        let id = RequestResync::new(f.deps.clone())
            .execute(&Actor::system(domain::SystemTask::Sync), false)
            .await
            .unwrap();
        assert_eq!(f.jobs.list_running().await.unwrap()[0].id, id);
        assert!(
            f.deps.sync.resync_jobs.lock().unwrap()[0]
                .pending
                .is_empty()
        );
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
        assert_eq!(f.classifier.requests().len(), 2);
        assert_eq!(f.resync.state(f.id()).last_done_at, None);

        f.clock.set(t0() + hours(1));
        cycle(&f).await.unwrap();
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
            cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
        assert_eq!(f.resync.state(f.id()).label_after, Some(failing));
        assert_eq!(category(&f, after), None);
        f.clock.set(t0() + days(3));
        f.classifier.push(answer("news"));
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
        f.clock.set(t0() + hours(1));
        cycle(&f).await.unwrap();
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
                label_after: Some(done),
            }
        );
        cycle(&f).await.unwrap();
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
        cycle(&f).await.unwrap();
        assert_eq!(tagged_calls(&f), 0);
        assert_eq!(f.classifier.requests().len(), before);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(done));
        assert_eq!(state.last_done_at, None);
        assert!(state.started_at.is_some() && state.inventoried_at.is_some());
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
        let first = stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on(
            "set_tag m2",
            MailProviderError::Reconnect {
                detail: "token_expired".to_owned(),
            },
        );
        let report = pass(&f, due()).await;
        assert_ne!(report.resync.unwrap().status, ResyncStatus::Done);
        assert_run_kept(&f);
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
    }

    /// Raises the stop once a mail was adopted: after the check's first
    /// page.
    struct StopOnAdopted(Arc<crate::testing::InMemoryMails>);

    impl StopSignal for StopOnAdopted {
        fn stopped(&self) -> bool {
            self.0
                .rows()
                .iter()
                .any(|(_, mail, _)| mail.category.is_some())
        }
    }

    #[tokio::test]
    async fn stop_after_a_page_keeps_the_cursor_at_the_last_mail_handled() {
        let f = checking().await;
        // One page of 1,000 mails, then one more.
        let mut ids = Vec::new();
        for i in 0..1_001 {
            ids.push(stored(&f, &format!("m{i}"), None, Some("news")).await);
        }
        let stop = StopOnAdopted(f.mails.clone());
        let report = pass_with(&f, due(), &stop).await;
        assert_ne!(report.resync.unwrap().status, ResyncStatus::Done);
        assert_run_kept(&f);
        assert_eq!(f.resync.state(f.id()).label_after, Some(ids[999]));
        assert_eq!(category(&f, ids[999]), tagged("news"));
        assert_eq!(category(&f, ids[1_000]), None);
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
        f.provider.fail_on(
            "set_tag",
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
}
