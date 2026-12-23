//! `SyncAll`: one sync cycle over every account.

use std::sync::atomic::Ordering;

use chrono::{DateTime, Utc};
use domain::{Account, AccountId, Event, ProviderKind};
use futures_util::future::join_all;
use ports::{RepositoryError, StopSignal};
use tracing::{debug, info, warn};

use super::account::{PassKind, PassReport, SyncAccount};
use super::runtime::SyncRuntime;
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

/// One cycle: an incremental pass on every account, all at once.
///
/// The full passes run apart, in [`ResyncAll`](super::ResyncAll)'s
/// rounds: an account whose lock (`SyncRuntime::try_account`) is held,
/// by its full pass, is skipped for this cycle, and the cycle never waits
/// for it. An account due or running a resync keeps its incremental
/// passes whenever its lock is free.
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
        let waiting = waiting(&deps.sync, now);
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
        // Each pass holds its account's lock to its end.
        let mut runs = Vec::new();
        for account in &due {
            match deps.sync.try_account(account.id) {
                Some(held) => runs.push((account, held)),
                None => debug!(
                    account = account.id.get(),
                    "sync: account busy with its resync"
                ),
            }
        }
        let busy = due.len() - runs.len();

        let sync = SyncAccount::new(deps.clone());
        let passes = join_all(runs.into_iter().map(|(account, held)| {
            let sync = &sync;
            async move {
                let result = sync
                    .execute(account, PassKind::Incremental, progress, stop)
                    .await;
                drop(held);
                (account.id, result)
            }
        }))
        .await;

        let mut total = PassReport::default();
        for (id, result) in passes {
            match result {
                Ok(report) => {
                    total.processed += report.processed;
                    total.sent += report.sent;
                    total.failed += report.failed;
                    total.deferred += report.deferred;
                    total.backlog |= report.backlog;
                }
                Err(_) => warn!(account = id.get(), code = "storage", "sync: pass failed"),
            }
        }
        info!(
            accounts = due.len() - busy,
            busy,
            processed = total.processed,
            sent = total.sent,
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
}

/// The accounts to leave this cycle or round, those whose provider asked
/// to wait; forgets the waits that ended.
pub(super) fn waiting(sync: &SyncRuntime, now: DateTime<Utc>) -> Vec<AccountId> {
    let mut waits = sync.retry_at.lock().unwrap();
    waits.retain(|_, at| *at > now);
    waits.keys().copied().collect()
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
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use chrono::TimeDelta;
    use domain::{AccountId, Actor, AuditAction, AuditEntry, Location, Resource, SystemTask};
    use ports::{
        AccountRepository, CredentialsSink, MailConnector, MailProvider, MailProviderError,
        ProviderCredentials, RepositoryError,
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
            _sink: Arc<dyn CredentialsSink>,
        ) -> Result<Arc<dyn MailProvider>, MailProviderError> {
            let providers = self.providers.lock().unwrap();
            Ok(providers.get(&account).unwrap_or(&self.default).clone())
        }
    }

    /// Opens each listed account's own provider, the fixture's for the
    /// others.
    pub(crate) fn wire(f: &mut Fixture, providers: Vec<(AccountId, Arc<HookedProvider>)>) {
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
                password: None,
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

    fn inventories(f: &Fixture) -> usize {
        f.calls()
            .iter()
            .filter(|c| c.starts_with("inventory"))
            .count()
    }

    #[tokio::test]
    async fn due_account_gets_the_incremental_pass() {
        let f = fixture();
        // Never resynced: due for a full pass, left to the resync round.
        cycle(&f).await.unwrap();
        assert!(!f.calls().is_empty());
        assert_eq!(inventories(&f), 0);
        assert_eq!(f.resync.state(f.id()).started_at, None);
    }

    #[tokio::test]
    async fn idle_account_gets_the_incremental_pass() {
        let f = fixture();
        let done = domain::ResyncState {
            last_done_at: Some(t0() - chrono::TimeDelta::hours(1)),
            ..domain::ResyncState::default()
        };
        f.resync.set(f.id(), done.clone());
        cycle(&f).await.unwrap();
        assert!(!f.calls().is_empty());
        assert_eq!(inventories(&f), 0);
        assert_eq!(f.resync.state(f.id()), done);
    }

    #[tokio::test]
    async fn locked_account_is_skipped() {
        let mut f = fixture();
        let second = connect(&f.accounts, "second@example.test").await;
        wire(
            &mut f,
            vec![(second.id, HookedProvider::new(FakeMailProvider::new()))],
        );
        // The first account's full pass holds its lock.
        let _held = f.deps.sync.try_account(f.id()).unwrap();
        cycle(&f).await.unwrap();
        assert!(f.calls().is_empty(), "{:?}", f.calls());
        assert!(f.accounts.synced(f.id()).0.is_none());
        assert!(f.accounts.synced(second.id).0.is_some());
    }

    #[tokio::test]
    async fn pass_holds_its_account_lock_to_its_end() {
        let f = fixture();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sync = f.deps.sync.clone();
        let id = f.id();
        let record = seen.clone();
        *f.hooked.list_gate.lock().unwrap() = Some(Box::new(move || {
            record.lock().unwrap().push(sync.try_account(id).is_none());
            true
        }));
        cycle(&f).await.unwrap();
        let seen = seen.lock().unwrap().clone();
        assert!(!seen.is_empty());
        assert!(seen.iter().all(|&busy| busy), "{seen:?}");
        // Released once the pass ended.
        assert!(f.deps.sync.try_account(id).is_some());
    }

    #[tokio::test]
    async fn unconfigured_providers_are_reported_once_each() {
        let f = fixture();
        let configured = MailConnectors::default().with(
            ProviderKind::Gmail,
            MailConnectorEntry {
                connector: Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
                oauth: None,
                password: None,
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
