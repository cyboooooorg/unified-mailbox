//! `SyncAll`: one sync cycle over every account.

use std::sync::atomic::Ordering;

use chrono::{DateTime, Utc};
use domain::{Account, Event, ProviderKind, ResyncPhase};
use futures_util::future::join_all;
use ports::{RepositoryError, StopSignal};
use tracing::{info, warn};

use super::account::{PassKind, PassReport, SyncAccount};
use crate::Deps;
use crate::jobs::Progress;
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
        for (id, result) in passes {
            match result {
                Ok(report) => {
                    total.processed += report.processed;
                    total.failed += report.failed;
                    total.deferred += report.deferred;
                    total.backlog |= report.backlog;
                }
                Err(_) => warn!(account = id.get(), code = "storage", "sync: pass failed"),
            }
        }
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
        match state.phase(now, deps.sync_policy.resync_interval) {
            ResyncPhase::Idle => PassKind::Incremental,
            ResyncPhase::Due { .. } => PassKind::Full { started_at: None },
            ResyncPhase::Inventory { started_at } => PassKind::Full {
                started_at: Some(started_at),
            },
        }
    }

    /// The accounts to leave this cycle; forgets the waits that ended.
    fn waiting(&self, now: DateTime<Utc>) -> Vec<domain::AccountId> {
        let mut waits = self.0.sync.retry_at.lock().unwrap();
        waits.retain(|_, at| *at > now);
        waits.keys().copied().collect()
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

    use crate::sync::account::tests::{LOGS, capture_warnings, hours, row, seed};
    use crate::sync::account::{PassKind, ResyncCounts, ResyncReport, ResyncStatus};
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
        let report = pass(&f, PassKind::Full { started_at: None }).await;
        assert!(report.backlog);
        assert_eq!(report.processed, 200);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
        assert_eq!(
            report.resync.map(|r| (r.status, r.counts.new)),
            Some((ResyncStatus::Done, 200))
        );
    }

    #[tokio::test]
    async fn full_pass_marks_a_complete_folder_like_the_incremental_one() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        pass(&f, PassKind::Full { started_at: None }).await;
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
        pass(&f, PassKind::Full { started_at: None }).await;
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
        pass(&f, PassKind::Full { started_at: None }).await;
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
        let logs = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
        assert!(logs.contains("sync_listing_cut"), "{logs}");
    }

    #[tokio::test]
    async fn full_pass_calls_no_locate() {
        let f = fixture();
        let id = seed(&f, "m1", Location::Inbox, t0() - days(10)).await;
        // An inventory with no mail at all concludes nothing.
        seed(&f, "m2", Location::Inbox, t0() - days(11)).await;
        f.provider.remove_from_box("m1");
        pass(&f, PassKind::Full { started_at: None }).await;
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
        let report = pass(&f, PassKind::Full { started_at: None }).await;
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
        let report = pass(&f, PassKind::Full { started_at: None }).await;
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
        let report = pass_with(&f, PassKind::Full { started_at: None }, &stop).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Pending);
    }

    #[tokio::test]
    async fn unavailable_during_inventory_keeps_the_run() {
        let f = fixture();
        f.provider.fail_on("inventory", unavailable(None));
        let report = pass(&f, PassKind::Full { started_at: None }).await;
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
        let report = pass(&f, PassKind::Full { started_at: None }).await;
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
        let report = pass(&f, PassKind::Full { started_at: None }).await;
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
        let report = pass(&f, PassKind::Full { started_at: None }).await;
        assert_eq!(report.resync.unwrap().status, ResyncStatus::Abandoned);
        assert_eq!(f.resync.state(f.id()), ResyncState::default());
    }

    #[tokio::test]
    async fn unavailable_at_open_reports_pending_without_start() {
        let f = fixture();
        f.connector.fail_next(unavailable(None));
        let report = pass(&f, PassKind::Full { started_at: None }).await;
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
}
