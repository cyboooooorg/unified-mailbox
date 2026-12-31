//! `SyncAccount`: one sync pass on one account.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    Account, AccountId, Actor, AuditAction, AuditEntry, Details, Event, MailId, ProviderMailId,
    Resource, SyncError, SyncFolder, SystemTask,
};
use futures_util::{StreamExt, stream};
use ports::{
    CredentialsError, InboxPass, ListScope, Listing, MailProvider, MailProviderError, Refused,
    RepositoryError, StopSignal, SyncState,
};
use tracing::{info, warn};

use super::inventory::{InventoryOutcome, InventoryReconcile};
use super::label_check::{LabelCheck, LabelCounts, LabelOutcome, LabelStall};
use super::locks::{LockOutcome, MirrorLocks};
use super::reconcile::{Reconcile, ReconcileCounts, ReconcileOutcome};
use super::resume::{ResumeError, ResumePendingAction, Resumed};
use super::runtime::AccountGuard;
use crate::Deps;
use crate::accounts::{AccountCredentialsSink, MarkForReconnect};
use crate::codes::ReadCodes;
use crate::jobs::Progress;
use crate::mails::apply::ends_pass;
use crate::mails::{
    IndexSentMail, Indexed, MailToProcess, ProcessError, ProcessMail, Processed, SentMailToIndex,
};

/// Days listed again on every pass once a folder is fully indexed.
const INCREMENTAL_DAYS: i64 = 2;
/// Most mails listed by an incremental pass: more means mail was missed.
const INCREMENTAL_LIMIT: usize = 500;
/// Most mails listed by a full pass over the folder's window.
const FULL_LIMIT: usize = 20_000;
/// Mails of one account processed at once.
const MAILS_IN_FLIGHT_PER_ACCOUNT: usize = 4;

/// What one pass did on one account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassReport {
    /// Mails stored, a failed action included.
    pub processed: u64,
    /// Sent mails stored (read, unclassified): not part of `processed`,
    /// which counts the received mail the resync reports as new.
    pub sent: u64,
    /// Mails whose processing or action failed, and pending actions that
    /// could not be resumed.
    pub failed: u64,
    /// Mails left for a later pass because the classifier could not
    /// answer.
    pub deferred: u64,
    /// More unknown mails remain than one pass takes: run again soon.
    pub backlog: bool,
    /// The lock mirror could not list the mailbox's locks or push one.
    pub locks_failed: bool,
    /// What the reconciliation of the listings took from the mailbox
    /// (the inventory's counts are in [`ResyncCounts`]).
    pub reconciled: ReconcileCounts,
    /// What became of the full resync: `None` for an incremental pass.
    pub resync: Option<ResyncReport>,
}

/// Which pass [`SyncAccount`] runs on an account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassKind {
    /// The usual pass: the folders' recent mail, or their whole window
    /// until they are indexed.
    Incremental,
    /// The full resync. In [`FullPhase::Inventory`]: both folders over
    /// the larger window, then the mailbox's inventory, then the label
    /// check in the same pass; in [`FullPhase::LabelCheck`]: the
    /// incremental listings, then the label check. The run ends with the
    /// label check. `started_at`: `None` when the run is due and starts
    /// in this pass, `Some(t)` when the run started at `t` resumes.
    /// `classify`: the label check classifies the mails stored without a
    /// category (a requested run). `sync_labels`: the label check also
    /// walks the mails outside the window and replaces the labels that
    /// disagree with the stored category (a label sync). `label_after`: the last mail the run's
    /// label check handled, where it resumes.
    Full {
        started_at: Option<DateTime<Utc>>,
        phase: FullPhase,
        classify: bool,
        sync_labels: bool,
        label_after: Option<MailId>,
    },
}

/// Where a full resync run stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullPhase {
    /// The inventory is still to do.
    Inventory,
    /// The inventory is done: only the label check is left.
    LabelCheck,
}

/// What a full pass did about the resync run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResyncReport {
    /// When the run started; the clock's time when the pass ended before
    /// the run could start.
    pub started_at: DateTime<Utc>,
    pub status: ResyncStatus,
    pub counts: ResyncCounts,
}

/// Where a full pass left the resync run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResyncStatus {
    /// The run ended: recorded as the last one.
    Done,
    /// The stop cut the pass, or the provider was unavailable: the run
    /// resumes on a later cycle.
    Pending,
    /// The account cannot be read (no credentials, provider not
    /// configured, reconnection needed) or was removed.
    Abandoned,
}

/// What a full pass took from the mailbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResyncCounts {
    /// Mails stored by the pass (its `processed`).
    pub new: u64,
    /// The listings' reconciliation and the inventory's, summed.
    pub reconciled: ReconcileCounts,
    /// The inventory was cut, or empty over stored mails.
    pub inventory_cut: bool,
    /// The provider refused or failed the inventory.
    pub inventory_failed: bool,
    /// Gone mails the inventory removed from the index.
    pub pruned: u64,
    /// Mails absent from the inventory and not removed yet.
    pub prune_waiting: u64,
    /// The prune's breaker tripped: nothing was marked gone or removed.
    pub prune_suspended: bool,
    /// What the label check did.
    pub labels: LabelCounts,
    /// The run ended with its label check given up on the classifier
    /// (refusing for good, or unavailable past the bound).
    pub label_abandoned: bool,
}

/// Why a pass stopped before its end.
#[derive(Debug)]
enum End {
    /// The provider was unavailable: recorded as `provider_unavailable`.
    Unavailable,
    /// The credentials no longer work: the account is marked with this
    /// code, unless it holds others by then. `None` when the provider
    /// could not tell which ones failed: nothing is marked.
    Reconnect(String, Option<Refused>),
    /// The account was removed meanwhile: nothing is recorded.
    Gone,
}

impl End {
    /// Which end wins when mails in flight end the pass differently.
    /// Of two reconnections, the one that names the refused credentials:
    /// the account can be marked.
    fn rank(&self) -> u8 {
        match self {
            End::Unavailable => 0,
            End::Reconnect(_, None) => 1,
            End::Reconnect(_, Some(_)) => 2,
            End::Gone => 3,
        }
    }
}

/// The pass so far.
#[derive(Default)]
struct Pass {
    report: PassReport,
    /// When the first listing succeeded.
    listed_at: Option<DateTime<Utc>>,
    end: Option<End>,
    /// The stop left work undone: the pass is not recorded.
    cut: bool,
    /// The full resync this pass runs, if any.
    full: Option<FullRun>,
    /// The pass lists the folders as the full pass does, fixed before
    /// the first listing: the inventory moves the run to its next phase
    /// meanwhile, and the Sent folder is listed after it.
    lists_full: bool,
    /// The mails found stored, or gone from the mailbox, when their turn
    /// came.
    ignored: Vec<ProviderMailId>,
}

/// The full resync run of a pass.
struct FullRun {
    /// When the run started: `None` until this pass starts it.
    started_at: Option<DateTime<Utc>>,
    /// The run's phase: [`FullPhase::LabelCheck`] once the inventory is
    /// recorded, in this pass or an earlier one.
    phase: FullPhase,
    /// The label check classifies the mails without a category.
    classify: bool,
    /// The label check is a label sync.
    sync_labels: bool,
    /// Where the run's label check resumes.
    label_after: Option<MailId>,
    /// The inventory's counts (the listings' are in the report).
    inventory: super::inventory::InventoryCounts,
    /// The label check's counts.
    labels: LabelCounts,
    /// The run ended with its label check given up on the classifier.
    label_abandoned: bool,
    /// The run ended and was recorded.
    done: bool,
}

impl Pass {
    /// Whether the folders are listed as the full pass does: over the
    /// larger window, without locating the mails they miss. A run past
    /// its inventory lists as the incremental pass.
    fn full_listing(&self) -> bool {
        self.lists_full
    }

    /// The resync's report: `skipped` when the account could not be
    /// opened at all.
    fn resync(&self, skipped: bool, now: DateTime<Utc>) -> Option<ResyncReport> {
        let full = self.full.as_ref()?;
        let status = if full.done {
            ResyncStatus::Done
        } else if skipped {
            ResyncStatus::Abandoned
        } else {
            match self.end {
                Some(End::Gone | End::Reconnect(..)) => ResyncStatus::Abandoned,
                Some(End::Unavailable) | None => ResyncStatus::Pending,
            }
        };
        let mut reconciled = self.report.reconciled;
        reconciled.add(&full.inventory.reconciled);
        Some(ResyncReport {
            started_at: full.started_at.unwrap_or(now),
            status,
            counts: ResyncCounts {
                new: self.report.processed,
                reconciled,
                inventory_cut: full.inventory.cut,
                inventory_failed: full.inventory.failed,
                pruned: full.inventory.prune.pruned,
                prune_waiting: full.inventory.prune.waiting,
                prune_suspended: full.inventory.prune.suspended,
                labels: full.labels,
                label_abandoned: full.label_abandoned,
            },
        })
    }

    /// Whether the label check runs, after the pass record: a run past
    /// its inventory, a pass neither ended nor cut, no indexing backlog.
    fn label_check_due(&self) -> bool {
        self.end.is_none()
            && !self.cut
            && !self.report.backlog
            && self
                .full
                .as_ref()
                .is_some_and(|full| full.phase == FullPhase::LabelCheck)
    }

    fn end_with(&mut self, end: End) {
        if self
            .end
            .as_ref()
            .is_none_or(|current| end.rank() > current.rank())
        {
            self.end = Some(end);
        }
    }
}

/// What the locked part of a pass left for the rest of it.
enum Run {
    /// The account could not be opened (no credentials, or its provider
    /// is not configured): nothing to record.
    Unopened,
    /// The pass ran, with the provider when it opened.
    Ran(Option<Arc<dyn MailProvider>>),
}

/// What became of one mail of a batch.
enum Outcome {
    /// Not taken: the pass was stopping.
    Skipped,
    /// Nothing to count (stored meanwhile, or gone from the mailbox).
    Ignored,
    Stored,
    /// Stored, but its action failed, for now or for good.
    StoredFailed,
    /// Not stored: relisted on a later pass.
    Failed,
    Deferred,
    /// Ends the pass.
    Provider(MailProviderError),
    Gone,
}

impl Outcome {
    fn of(result: Result<Processed, ProcessError>, account: AccountId) -> Outcome {
        match result {
            Ok(Processed::AlreadyKnown) => Outcome::Ignored,
            Ok(Processed::AccountGone) => Outcome::Gone,
            Ok(Processed::Deferred(_)) => Outcome::Deferred,
            Ok(Processed::Stored {
                apply_error: Some(error),
                ..
            }) if ends_pass(&error) => Outcome::Provider(error),
            Ok(Processed::Stored {
                apply_error: Some(_),
                ..
            }) => Outcome::StoredFailed,
            Ok(Processed::Stored { .. }) => Outcome::Stored,
            Err(error) => Outcome::of_error(error, account),
        }
    }

    /// As [`of`](Self::of), for a sent mail: a mail the inbox or junk
    /// pass owns, or one stored meanwhile, is nothing to count.
    fn of_sent(result: Result<Indexed, ProcessError>, account: AccountId) -> Outcome {
        match result {
            Ok(Indexed::Stored(_)) => Outcome::Stored,
            Ok(Indexed::AlreadyKnown | Indexed::NotSent) => Outcome::Ignored,
            Ok(Indexed::AccountGone) => Outcome::Gone,
            Err(error) => Outcome::of_error(error, account),
        }
    }

    fn of_error(error: ProcessError, account: AccountId) -> Outcome {
        match error {
            ProcessError::Provider(MailProviderError::NotFound) => Outcome::Ignored,
            ProcessError::Provider(
                error @ (MailProviderError::Reconnect { .. }
                | MailProviderError::Unavailable { .. }),
            ) => Outcome::Provider(error),
            ProcessError::Provider(error) => {
                warn!(
                    account = account.get(),
                    code = error_code(&error),
                    "sync: mail not processed"
                );
                Outcome::Failed
            }
            ProcessError::Storage(_) => {
                warn!(
                    account = account.get(),
                    code = "storage",
                    "sync: mail not processed"
                );
                Outcome::Failed
            }
        }
    }

    /// Whether the pass must take no more mail after this one.
    fn ends_pass(&self) -> bool {
        matches!(self, Outcome::Provider(_) | Outcome::Gone)
    }

    /// The job step of this mail: `Some(ok)`, `None` when the mail was
    /// not handled.
    fn step(&self) -> Option<bool> {
        match self {
            Outcome::Ignored | Outcome::Stored | Outcome::Deferred => Some(true),
            Outcome::StoredFailed | Outcome::Failed => Some(false),
            Outcome::Skipped | Outcome::Provider(_) | Outcome::Gone => None,
        }
    }
}

/// One folder's listing and what indexing needs from it.
pub(crate) struct FolderListing {
    pub folder: SyncFolder,
    pub state: SyncState,
    /// When the listing was asked for.
    pub now: DateTime<Utc>,
    pub since: DateTime<Utc>,
    /// The folder was already fully indexed.
    pub complete: bool,
    pub window_days: u32,
    pub listing: Listing,
}

/// The counts of one folder.
#[derive(Default)]
struct Tally {
    processed: u64,
    failed: u64,
    deferred: u64,
    skipped: u64,
}

/// One sync pass on one account: finishes the actions a crash or a
/// transient failure left pending, then lists the inbox and the junk folder, reconciles the
/// stored mails with both listings ([`Reconcile`]), stores the mails it
/// does not know yet through [`ProcessMail`] (a listing error ends the
/// pass before any reconciliation or indexing), mirrors the locks
/// ([`MirrorLocks`]), reads the Sent folder last and stores its unknown
/// mails through [`IndexSentMail`] (read, unclassified, never reconciled;
/// a listing error other than `Reconnect` or `Unavailable` is logged and
/// skips the folder), and records the pass on the account. A full pass
/// then runs its label check ([`LabelCheck`]), after the pass record and,
/// through [`execute_holding`](Self::execute_holding), outside the
/// account's lock.
///
/// A folder not fully indexed yet is listed over its whole window
/// (`SyncPolicy::window`), a complete one over the last 2 days, from
/// further back when mails were deferred. At most `INDEX_PER_CYCLE` new
/// mails are taken per folder, newest first, 4 at a time, each holding a
/// `SyncRuntime::slots` permit while it is processed.
///
/// A `Reconnect` from the provider ends the pass and marks the account,
/// while it still holds the credentials the error names; an `Unavailable` ends it and keeps its `retry_at` in
/// `SyncRuntime::retry_at`. Logs carry codes, never a mail's content.
pub struct SyncAccount(Deps);

impl SyncAccount {
    pub fn new(deps: Deps) -> Self {
        SyncAccount(deps)
    }

    /// Runs one pass of `kind`. `progress` gets one step per mail
    /// handled; once `stop` is raised no new mail is taken, and a pass
    /// the stop cut short is not recorded on the account. Fails only when
    /// the sync state, the resync state, the stored mails or the account
    /// could not be read or written outside a single mail.
    ///
    /// A full pass ([`PassKind::Full`]) starts the run when it is due
    /// (`ResyncRepository::start`). In [`FullPhase::Inventory`] it lists
    /// both folders over the larger of their windows (from `retry_from`
    /// when earlier, at most 20,000 mails), reconciles them without
    /// locating the mails they miss, indexes as the incremental pass
    /// does, then reconciles every stored mail with the mailbox's
    /// inventory ([`InventoryReconcile`]) and records it
    /// (`ResyncRepository::inventoried`), also when the inventory was cut
    /// or failed. In [`FullPhase::LabelCheck`] it lists, reconciles and
    /// indexes as the incremental pass. Then it mirrors the locks and
    /// records the pass on the account, and only then, once inventoried
    /// and when indexing left no backlog (and the pass neither ended nor
    /// was cut), it checks the labels ([`LabelCheck`]) and ends the run
    /// (`ResyncRepository::done`); a cap reached leaves the check to the
    /// next cycle. A cut or an unavailable provider leaves the run to
    /// resume on a later cycle, at its phase; its outcome is in
    /// [`PassReport::resync`]. A provider error during the check writes
    /// no second pass record: a `Reconnect` marks the account as
    /// above, an `Unavailable` keeps its `retry_at`.
    pub async fn execute(
        &self,
        account: &Account,
        kind: PassKind,
        progress: Option<&Progress>,
        stop: &dyn StopSignal,
    ) -> Result<PassReport, RepositoryError> {
        self.pass(account, kind, progress, stop, None).await
    }

    /// As [`execute`](Self::execute), for a pass run under the account's
    /// lock (`SyncRuntime::account`): `held` is dropped once the pass is
    /// recorded, before the label check. The lock covers the listing,
    /// the reconciliation, the indexing, the inventory, the lock mirror
    /// and the pass record, which an incremental pass of the account must
    /// not run beside; the label check runs released, so that the
    /// account's incremental passes go on during it.
    pub async fn execute_holding(
        &self,
        account: &Account,
        kind: PassKind,
        progress: Option<&Progress>,
        stop: &dyn StopSignal,
        held: AccountGuard,
    ) -> Result<PassReport, RepositoryError> {
        self.pass(account, kind, progress, stop, Some(held)).await
    }

    /// The pass: its locked part (`run`, then the pass record), `held`
    /// dropped, then the label check when it is due. The resync's report
    /// is made once both ran.
    async fn pass(
        &self,
        account: &Account,
        kind: PassKind,
        progress: Option<&Progress>,
        stop: &dyn StopSignal,
        held: Option<AccountGuard>,
    ) -> Result<PassReport, RepositoryError> {
        let mut pass = Pass {
            full: match kind {
                PassKind::Incremental => None,
                PassKind::Full {
                    started_at,
                    phase,
                    classify,
                    sync_labels,
                    label_after,
                } => Some(FullRun {
                    started_at,
                    phase,
                    classify,
                    sync_labels,
                    label_after,
                    inventory: Default::default(),
                    labels: LabelCounts::default(),
                    label_abandoned: false,
                    done: false,
                }),
            },
            ..Pass::default()
        };
        let provider = match self.run(account, progress, stop, &mut pass).await? {
            Run::Unopened => {
                let mut report = pass.report;
                report.resync = pass.resync(true, self.0.clock.now());
                return Ok(report);
            }
            Run::Ran(provider) => provider,
        };
        let mut report = self.finish(account, &pass).await?;
        drop(held);
        if let Some(provider) = provider
            && pass.label_check_due()
        {
            self.label_check(account, provider.as_ref(), stop, &mut pass)
                .await?;
            // `finish` ran: the account is marked here, and nothing more
            // is recorded (`ended_by` kept an `Unavailable`'s `retry_at`).
            if let Some(End::Reconnect(code, refused)) = &pass.end {
                self.mark(account.id, code, refused.as_ref()).await?;
            }
        }
        report.resync = pass.resync(false, self.0.clock.now());
        Ok(report)
    }

    /// The locked part of the pass, up to the lock mirror; the label
    /// check is left to [`pass`](Self::pass).
    async fn run(
        &self,
        account: &Account,
        progress: Option<&Progress>,
        stop: &dyn StopSignal,
        pass: &mut Pass,
    ) -> Result<Run, RepositoryError> {
        let deps = &self.0;
        let id = account.id;
        let credentials = match deps.accounts.credentials(id).await {
            Ok(Some(credentials)) => credentials,
            // Needs a reconnection: nothing to read.
            Ok(None) => return Ok(Run::Unopened),
            Err(CredentialsError::Undecryptable) => {
                pass.end = Some(End::Reconnect(
                    "secret_undecryptable".to_owned(),
                    Some(Refused::Undecryptable),
                ));
                return Ok(Run::Ran(None));
            }
            Err(CredentialsError::Repository(error)) => return Err(error),
        };
        // `SyncAll` skips and reports the providers that are not wired,
        // once per cycle: nothing to say here.
        let Some(entry) = deps.mail.get(account.provider) else {
            return Ok(Run::Unopened);
        };

        let sink = Arc::new(AccountCredentialsSink(deps.accounts.clone()));
        let provider = match entry.connector.open(id, credentials, sink).await {
            Ok(provider) => provider,
            Err(error) => {
                pass.end_with(self.ended_by(id, error));
                return Ok(Run::Ran(None));
            }
        };

        self.resume_pending(id, provider.as_ref(), stop, pass)
            .await?;
        if pass.end.is_none()
            && !pass.cut
            && let Some(full) = &mut pass.full
            && full.started_at.is_none()
        {
            let now = deps.clock.now();
            // The run's flag is the stored one, read as the run starts: a
            // sync requested since `kind` still applies to this pass.
            full.sync_labels = deps.resync.start(id, now).await?;
            full.started_at = Some(now);
        }
        // The stale-listing guard: a row the server touches from now on
        // keeps the server's state.
        let reconcile_from = deps.clock.now();
        pass.lists_full = pass
            .full
            .as_ref()
            .is_some_and(|full| full.phase == FullPhase::Inventory);
        let mut listed = Vec::new();
        for folder in SyncFolder::all() {
            if pass.end.is_some() {
                break;
            }
            if stop.stopped() {
                pass.cut = true;
                break;
            }
            if let Some(folder_listing) = self.list_folder(id, &provider, folder, pass).await? {
                listed.push(folder_listing);
            }
        }
        if pass.end.is_none() && !pass.cut {
            // A full listing leaves the mails it misses to the inventory:
            // no `locate`.
            let locate = !pass.full_listing();
            let outcome = Reconcile::new(deps.clone())
                .execute(
                    account,
                    provider.as_ref(),
                    &listed,
                    reconcile_from,
                    stop,
                    locate,
                )
                .await?;
            match outcome {
                ReconcileOutcome::Done(counts) => pass.report.reconciled = counts,
                ReconcileOutcome::Ended(error, counts) => {
                    pass.report.reconciled = counts;
                    pass.end_with(self.ended_by(id, error));
                }
                ReconcileOutcome::Cut(counts) => {
                    pass.report.reconciled = counts;
                    pass.cut = true;
                }
            }
        }
        let inbox = listed
            .iter()
            .find(|listed| listed.folder == SyncFolder::Inbox)
            .map(|inbox| InboxPass {
                since: inbox.since,
                complete: inbox.listing.complete,
                // As `list_folder` lists it.
                whole: pass.full_listing() || !inbox.complete,
                settled: Vec::new(),
                left: inbox.listing.items.iter().map(|m| m.id.clone()).collect(),
            });
        if let Some(inbox) = inbox.as_ref().filter(|inbox| inbox.complete) {
            deps.codes.keep_listed(id, inbox.since, &inbox.left);
        }
        for folder_listing in listed {
            if pass.end.is_some() || pass.cut {
                break;
            }
            if stop.stopped() {
                pass.cut = true;
                break;
            }
            self.index_folder(id, &provider, folder_listing, progress, stop, pass)
                .await?;
        }
        // Whatever ended the pass: nobody else knows the mails it left.
        if let Some(inbox) = inbox {
            self.record_waiting(id, inbox, &pass.ignored).await?;
        }
        if pass.end.is_none() && !pass.cut && pass.full_listing() {
            self.inventory(account, provider.as_ref(), stop, pass)
                .await?;
        }
        if pass.end.is_none() && !pass.cut {
            match MirrorLocks::new(deps.clone())
                .execute(account, provider.as_ref(), stop)
                .await?
            {
                LockOutcome::Done { failed } => pass.report.locks_failed = failed,
                LockOutcome::Ended(error) => pass.end_with(self.ended_by(id, error)),
                LockOutcome::Cut => pass.cut = true,
            }
        }
        // The Sent folder comes last: what the user wrote never delays
        // the received mail, and its listing is not reconciled.
        if pass.end.is_none() && !pass.cut {
            if stop.stopped() {
                pass.cut = true;
            } else if let Some(listing) = self
                .list_folder(id, &provider, SyncFolder::Sent, pass)
                .await?
            {
                self.index_folder(id, &provider, listing, progress, stop, pass)
                    .await?;
            }
        }
        Ok(Run::Ran(Some(provider)))
    }

    /// Records the listed inbox mails that are still not stored.
    async fn record_waiting(
        &self,
        id: AccountId,
        mut inbox: InboxPass,
        ignored: &[ProviderMailId],
    ) -> Result<(), RepositoryError> {
        let deps = &self.0;
        let mut settled = deps.mails.known(id, &inbox.left).await?;
        settled.extend(ignored.iter().cloned());
        (inbox.settled, inbox.left) = inbox
            .left
            .into_iter()
            .partition(|mail| settled.contains(mail));
        if deps.sync_state.record_waiting(id, &inbox).await? {
            deps.events.publish(Event::SyncChanged);
        }
        Ok(())
    }

    /// The full pass's inventory: every stored mail follows the mailbox,
    /// then the run moves on to the label check
    /// (`ResyncRepository::inventoried`), also when the inventory was cut
    /// or failed (what it could not conclude waits for the next run).
    async fn inventory(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        stop: &dyn StopSignal,
        pass: &mut Pass,
    ) -> Result<(), RepositoryError> {
        let deps = &self.0;
        let id = account.id;
        let outcome = InventoryReconcile::new(deps.clone())
            .execute(account, provider, stop)
            .await?;
        let (counts, ended) = match outcome {
            InventoryOutcome::Done(counts) => (counts, None),
            InventoryOutcome::Ended(error, counts) => (counts, Some(self.ended_by(id, error))),
            InventoryOutcome::Cut(counts) => {
                pass.cut = true;
                (counts, None)
            }
        };
        let Some(full) = &mut pass.full else {
            return Ok(());
        };
        full.inventory = counts;
        if let Some(end) = ended {
            pass.end_with(end);
            return Ok(());
        }
        if pass.cut {
            return Ok(());
        }
        deps.resync.inventoried(id, deps.clock.now()).await?;
        full.phase = FullPhase::LabelCheck;
        Ok(())
    }

    /// The full pass's label check: the labels of the window follow the
    /// stored classifications, then the run ends. A cap reached, a
    /// classifier that cannot answer, a provider end or a stop leaves
    /// the run in this phase, and the next pass resumes after the last
    /// mail handled.
    ///
    /// The check is given the run's cursor and stall as stored, and
    /// stores its own progress as it goes (cursor, stall and abandon in
    /// one checkpoint, see [`LabelCheck`]), so a pass that fails or is
    /// cut after giving up resumes given up. This only ends the run: a
    /// run that ends given up writes its `classification_abandoned`
    /// audit entry with `done`, logs `label_check_abandoned` and counts
    /// `label_abandoned`.
    async fn label_check(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        stop: &dyn StopSignal,
        pass: &mut Pass,
    ) -> Result<(), RepositoryError> {
        let deps = &self.0;
        let id = account.id;
        let Some(full) = &pass.full else {
            return Ok(());
        };
        let state = deps.resync.get(id).await?;
        let stored = LabelStall {
            since: state.label_stalled_since,
            abandon: state.label_abandoned,
        };
        let (outcome, stall) = LabelCheck::new(deps.clone())
            .execute(
                account,
                provider,
                full.classify,
                full.sync_labels,
                full.label_after,
                state.label_walked,
                &state.label_failed,
                state.label_blocked,
                stored,
                stop,
            )
            .await?;
        let (counts, ended, done) = match outcome {
            LabelOutcome::Done(counts) => (counts, None, true),
            LabelOutcome::Continue(counts) => (counts, None, false),
            LabelOutcome::Ended(error, counts) => (counts, Some(self.ended_by(id, error)), false),
            LabelOutcome::Cut(counts) => {
                pass.cut = true;
                (counts, None, false)
            }
        };
        if let Some(end) = ended {
            pass.end_with(end);
        }
        let new = pass.report.processed;
        let Some(full) = &mut pass.full else {
            return Ok(());
        };
        full.labels = counts;
        if !done {
            return Ok(());
        }
        // Set when the pass started the run, or given when it resumes.
        let started_at = full.started_at.unwrap_or_else(|| deps.clock.now());
        let audit = stall.abandon.as_ref().map(|abandon| {
            let mut details = Details::new()
                .with("cause", abandon.cause.code())
                .with("unclassified", counts.unclassified);
            if let Some(detail) = &abandon.detail {
                details = details.with("classifier", detail.as_str());
            }
            AuditEntry::new(
                deps.clock.now(),
                &Actor::system(SystemTask::Sync),
                Resource::Account,
                AuditAction::ClassificationAbandoned,
            )
            .resource_id(id.get().to_string())
            .resource_label(account.email.as_str())
            .account_id(id)
            .details(details)
        });
        deps.resync.done(id, started_at, audit).await?;
        full.done = true;
        if let Some(abandon) = &stall.abandon {
            full.label_abandoned = true;
            warn!(
                account = id.get(),
                cause = abandon.cause.code(),
                code = "label_check_abandoned",
                "sync: label check abandoned"
            );
        }
        // The inventory and the label check log their own counters.
        info!(account = id.get(), new, "sync: resync done");
        Ok(())
    }

    /// Step 2: the pending actions that are due, left by a crash or by a
    /// failure for now, before any new mail.
    async fn resume_pending(
        &self,
        id: AccountId,
        provider: &dyn MailProvider,
        stop: &dyn StopSignal,
        pass: &mut Pass,
    ) -> Result<(), RepositoryError> {
        let deps = &self.0;
        let rows = deps.mails.pending(id, deps.clock.now()).await?;
        let resume = ResumePendingAction::new(deps.clone());
        for row in rows {
            if stop.stopped() {
                pass.cut = true;
                break;
            }
            let permit = deps.sync.slots.acquire().await;
            let result = resume.execute(provider, id, row).await;
            drop(permit);
            match result {
                Ok(Resumed::Postponed | Resumed::GaveUp) => pass.report.failed += 1,
                Ok(_) => {}
                Err(ResumeError::Provider(
                    error @ (MailProviderError::Reconnect { .. }
                    | MailProviderError::Unavailable { .. }),
                )) => {
                    pass.end_with(self.ended_by(id, error));
                    return Ok(());
                }
                Err(ResumeError::Provider(error)) => {
                    warn!(
                        account = id.get(),
                        code = error_code(&error),
                        "sync: pending action not resumed"
                    );
                    pass.report.failed += 1;
                }
                Err(ResumeError::Storage(_)) => {
                    warn!(
                        account = id.get(),
                        code = "storage",
                        "sync: pending action not resumed"
                    );
                    pass.report.failed += 1;
                }
            }
        }
        Ok(())
    }

    /// Step 3: lists one folder. `None`: the listing failed and ended the
    /// pass; for the Sent folder, an error other than a reconnection or an
    /// unavailable provider is logged and returns `None` without ending
    /// the pass. A full listing ([`Pass::full_listing`]) is over the larger of
    /// both folders' windows, at most `FULL_LIMIT` mails, whatever the
    /// folder's state.
    async fn list_folder(
        &self,
        id: AccountId,
        provider: &Arc<dyn MailProvider>,
        folder: SyncFolder,
        pass: &mut Pass,
    ) -> Result<Option<FolderListing>, RepositoryError> {
        let deps = &self.0;
        let policy = deps.sync_policy;
        let state = deps.sync_state.get(id, folder).await?;
        let now = deps.clock.now();
        let window_days = window_days(policy.window(folder));
        let complete = state.days >= window_days;
        let full = pass.full_listing();
        let (mut since, limit) = if full {
            let window = policy
                .window(SyncFolder::Inbox)
                .max(policy.window(SyncFolder::Junk));
            (now - window, FULL_LIMIT)
        } else if complete {
            (now - TimeDelta::days(INCREMENTAL_DAYS), INCREMENTAL_LIMIT)
        } else {
            (now - policy.window(folder), FULL_LIMIT)
        };
        if let Some(retry_from) = state.retry_from {
            since = since.min(retry_from);
        }

        let listing = match provider.list(scope(folder), since, limit).await {
            Ok(listing) => listing,
            Err(
                error @ (MailProviderError::Reconnect { .. }
                | MailProviderError::Unavailable { .. }),
            ) => {
                pass.end_with(self.ended_by(id, error));
                return Ok(None);
            }
            // The Sent folder is not essential: any other error skips it
            // for this pass and leaves the mailbox's sync state alone.
            Err(error) if folder == SyncFolder::Sent => {
                warn!(
                    account = id.get(),
                    code = "sync_sent_listing_failed",
                    error = error_code(&error),
                    "sync: sent folder not listed"
                );
                return Ok(None);
            }
            Err(error) => {
                pass.end_with(self.ended_by(id, error));
                return Ok(None);
            }
        };
        if pass.listed_at.is_none() {
            pass.listed_at = Some(deps.clock.now());
        }
        if !listing.complete {
            if complete && !full {
                // More new mail than an incremental listing holds: list
                // the whole window again from the next pass.
                deps.sync_state.set_days(id, folder, 0).await?;
            } else {
                warn!(
                    account = id.get(),
                    code = "sync_listing_cut",
                    "sync: listing cut at its limit"
                );
            }
        }
        Ok(Some(FolderListing {
            folder,
            state,
            now,
            since,
            complete,
            window_days,
            listing,
        }))
    }

    /// Step 5: stores the unknown mails of one listed folder and updates
    /// its sync state.
    async fn index_folder(
        &self,
        id: AccountId,
        provider: &Arc<dyn MailProvider>,
        listed: FolderListing,
        progress: Option<&Progress>,
        stop: &dyn StopSignal,
        pass: &mut Pass,
    ) -> Result<(), RepositoryError> {
        let deps = &self.0;
        let policy = deps.sync_policy;
        let FolderListing {
            folder,
            state,
            now,
            since,
            complete,
            window_days,
            listing,
        } = listed;
        let ids: Vec<_> = listing.items.into_iter().map(|listed| listed.id).collect();
        let known = deps.mails.known(id, &ids).await?;
        let mut unknown: Vec<_> = ids.into_iter().filter(|i| !known.contains(i)).collect();
        let backlog = unknown.len() > policy.index_per_cycle;
        unknown.truncate(policy.index_per_cycle);
        let batch = unknown;

        let tally = if batch.is_empty() {
            Tally::default()
        } else if deps.classifier.paused_until().is_some()
            && policy.ask_window(folder) > TimeDelta::zero()
        {
            // Nothing is processed while the classifier is paused: the
            // listing does not tell an old mail from a recent one. A
            // folder with no ask window asks about no mail: it goes on.
            // Only a one-time code cannot wait.
            if folder == SyncFolder::Inbox {
                ReadCodes::new(deps.clone())
                    .execute(id, provider, &batch, stop)
                    .await;
            }
            Tally {
                deferred: batch.len() as u64,
                ..Tally::default()
            }
        } else {
            let ask_since = now - policy.ask_window(folder);
            self.batch(id, provider, folder, batch, ask_since, progress, stop, pass)
                .await
        };

        if folder == SyncFolder::Sent {
            pass.report.sent += tally.processed;
        } else {
            pass.report.processed += tally.processed;
        }
        pass.report.failed += tally.failed;
        pass.report.deferred += tally.deferred;
        if tally.skipped > 0 && stop.stopped() {
            pass.cut = true;
        }
        match pass.end {
            Some(End::Gone | End::Reconnect(..)) => return Ok(()),
            Some(End::Unavailable) | None => {}
        }
        let ended = pass.end.is_some();
        if tally.deferred > 0 {
            // `since` is never later than a deferred mail: list from there
            // until the mail is stored.
            // A full pass lists further back than the folder's own pass
            // would: keep the retry point to what that pass would list,
            // so a complete folder is not listed over 90 days (and cut)
            // by the next incremental pass. Older unknown mails are found
            // again by the next resync.
            let retry = if pass.full_listing() {
                let own = if complete {
                    now - TimeDelta::days(INCREMENTAL_DAYS)
                } else {
                    now - policy.window(folder)
                };
                state.retry_from.map_or(own, |from| from.min(own))
            } else {
                since
            };
            if state.retry_from != Some(retry) {
                deps.sync_state
                    .set_retry_from(id, folder, Some(retry))
                    .await?;
            }
        } else if !ended && !backlog && tally.skipped == 0 && state.retry_from.is_some() {
            deps.sync_state.set_retry_from(id, folder, None).await?;
        }
        let clean =
            !ended && !backlog && tally.failed == 0 && tally.deferred == 0 && tally.skipped == 0;
        if !complete && clean {
            deps.sync_state.set_days(id, folder, window_days).await?;
        }
        // Deferred mails wait for the next normal pass, not the backlog
        // loop: a retry every 2 s would spend their tries.
        if backlog && !ended && tally.deferred == 0 {
            pass.report.backlog = true;
        }
        Ok(())
    }

    /// Processes the batch, `MAILS_IN_FLIGHT_PER_ACCOUNT` at a time.
    #[expect(clippy::too_many_arguments, reason = "one call site, all borrowed")]
    async fn batch(
        &self,
        id: AccountId,
        provider: &Arc<dyn MailProvider>,
        folder: SyncFolder,
        batch: Vec<ProviderMailId>,
        ask_since: DateTime<Utc>,
        progress: Option<&Progress>,
        stop: &dyn StopSignal,
        pass: &mut Pass,
    ) -> Tally {
        let deps = &self.0;
        let process = ProcessMail::new(deps.clone());
        let index_sent = IndexSentMail::new(deps.clone());
        let halt = AtomicBool::new(false);
        let taking = || !stop.stopped() && !halt.load(Ordering::SeqCst);
        let outcomes: Vec<(ProviderMailId, Outcome)> = stream::iter(batch)
            .map(|mail| {
                let (process, index_sent, halt, taking) = (&process, &index_sent, &halt, &taking);
                async move {
                    if !taking() {
                        return (mail, Outcome::Skipped);
                    }
                    let permit = deps.sync.slots.acquire().await;
                    // The wait for a slot may have outlasted the pass.
                    if !taking() {
                        return (mail, Outcome::Skipped);
                    }
                    let outcome = if folder == SyncFolder::Sent {
                        let result = index_sent
                            .execute(SentMailToIndex {
                                account: id,
                                provider: provider.clone(),
                                id: mail.clone(),
                            })
                            .await;
                        Outcome::of_sent(result, id)
                    } else {
                        let result = process
                            .execute(MailToProcess {
                                account: id,
                                provider: provider.clone(),
                                id: mail.clone(),
                                ask_since,
                            })
                            .await;
                        Outcome::of(result, id)
                    };
                    drop(permit);
                    if outcome.ends_pass() {
                        halt.store(true, Ordering::SeqCst);
                    }
                    if let (Some(progress), Some(ok)) = (progress, outcome.step()) {
                        progress.step(ok).await;
                    }
                    (mail, outcome)
                }
            })
            .buffer_unordered(MAILS_IN_FLIGHT_PER_ACCOUNT)
            .collect()
            .await;

        let mut tally = Tally::default();
        for (mail, outcome) in outcomes {
            match outcome {
                Outcome::Skipped => tally.skipped += 1,
                Outcome::Ignored => pass.ignored.push(mail),
                Outcome::Stored => tally.processed += 1,
                Outcome::StoredFailed => {
                    tally.processed += 1;
                    tally.failed += 1;
                }
                Outcome::Failed => tally.failed += 1,
                Outcome::Deferred => tally.deferred += 1,
                Outcome::Provider(error) => pass.end_with(self.ended_by(id, error)),
                Outcome::Gone => pass.end_with(End::Gone),
            }
        }
        tally
    }

    /// How a provider error at open, list or fetch ends the pass. An
    /// `Unavailable` keeps its `retry_at` for `SyncAll`; any other error
    /// than `Reconnect` ends it the same way, without a time.
    fn ended_by(&self, id: AccountId, error: MailProviderError) -> End {
        let (code, retry_at) = match error {
            MailProviderError::Reconnect { detail, refused } => {
                return End::Reconnect(detail, refused.map(Refused::Credentials));
            }
            MailProviderError::Unavailable { detail, retry_at } => (detail, retry_at),
            other => (error_code(&other).to_owned(), None),
        };
        warn!(account = id.get(), code, "sync: provider unavailable");
        let mut waits = self.0.sync.retry_at.lock().unwrap();
        match retry_at {
            Some(at) => {
                waits.insert(id, at);
            }
            None => {
                waits.remove(&id);
            }
        }
        End::Unavailable
    }

    /// Marks the account, whose `refused` credentials ended the pass with
    /// `code`. Without them nothing is marked: they may not be the stored
    /// ones, and the next pass opens on those and finds out.
    async fn mark(
        &self,
        id: AccountId,
        code: &str,
        refused: Option<&Refused>,
    ) -> Result<(), RepositoryError> {
        let Some(refused) = refused else {
            info!(
                account = id.get(),
                code, "sync: reconnection asked without naming the credentials"
            );
            return Ok(());
        };
        MarkForReconnect::new(self.0.clone())
            .execute(id, refused, code)
            .await?;
        Ok(())
    }

    /// Step 4: marks the account, or records the pass on it.
    async fn finish(&self, account: &Account, pass: &Pass) -> Result<PassReport, RepositoryError> {
        let deps = &self.0;
        let id = account.id;
        let code = match &pass.end {
            Some(End::Gone) => {
                info!(
                    account = id.get(),
                    code = "account_gone",
                    "sync: pass ended"
                );
                return Ok(pass.report);
            }
            Some(End::Reconnect(code, refused)) => {
                self.mark(id, code, refused.as_ref()).await?;
                return Ok(pass.report);
            }
            Some(End::Unavailable) => Some(SyncError::ProviderUnavailable),
            // Cut by the stop: says nothing of the account, the stored
            // code stays until a pass ends.
            None if pass.cut => {
                info!(
                    account = id.get(),
                    code = "sync_stopped",
                    "sync: pass ended"
                );
                return Ok(pass.report);
            }
            None if pass.report.failed > 0 => Some(SyncError::MailsFailed),
            None if pass.report.locks_failed => Some(SyncError::LocksFailed),
            None if pass.report.deferred > 0 => Some(SyncError::ClassifierPaused),
            None => None,
        };
        if deps
            .accounts
            .record_sync(id, pass.listed_at, code.as_ref().map(SyncError::code))
            .await?
        {
            deps.events.publish(Event::AccountsChanged);
        }
        Ok(pass.report)
    }
}

/// The days of a window built from a whole number of days.
fn window_days(window: TimeDelta) -> u32 {
    u32::try_from(window.num_days()).unwrap_or(u32::MAX)
}

fn scope(folder: SyncFolder) -> ListScope {
    match folder {
        SyncFolder::Inbox => ListScope::Inbox,
        SyncFolder::Junk => ListScope::Junk,
        SyncFolder::Sent => ListScope::Sent,
    }
}

/// A provider error's code for the logs: its `detail`, never content.
pub(super) fn error_code(error: &MailProviderError) -> &str {
    match error {
        MailProviderError::Unavailable { detail, .. }
        | MailProviderError::Reconnect { detail, .. }
        | MailProviderError::Rejected { detail }
        | MailProviderError::Failed { detail } => detail,
        MailProviderError::NotFound => "not_found",
        MailProviderError::TooLarge => "mail_too_large",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    use chrono::TimeZone;
    use domain::{
        AccountStatus, ActionStatus, Actor, AiOutcome, AuditAction, AuditEntry, Budget,
        Classification, EmailAddress, FolderPath, JobKind, Language, Location, MailId, MailMeta,
        Mode, Move, PlannedAction, Priority, ProviderKind, ProviderMailId, Resource,
        SpamConfidence, SyncPolicy, SystemTask, TagKey,
    };
    use ports::{
        AccountRepository, Billing, ClassifierError, ClassifierOutcome, ClassifyRequest,
        FetchedMail, JobRepository, Listing, MailHtml, MailRepository, MailToClassify, PendingMail,
        ProviderCredentials, Secret, SyncStateRepository, Usage,
    };

    use super::*;
    use crate::testing::{
        FakeMailConnector, FakeMailProvider, FakeSleeper, FixedClock, InMemoryAccounts,
        InMemoryAudit, InMemoryClassifierSpend, InMemoryDevices, InMemoryJobs,
        InMemoryKnownSenders, InMemoryMails, InMemorySettings, InMemorySyncState, InMemoryTags,
        InMemoryTrustedSenders, RecordingBus, ScriptedClassifier, SeqSecrets, SleepMode, StopFlag,
    };
    use crate::{ClassifierGate, MailConnectorEntry, MailConnectors, MailFailures, StartJob};

    pub(crate) fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
    }

    pub(crate) fn days(n: i64) -> TimeDelta {
        TimeDelta::days(n)
    }

    fn pid(raw: &str) -> ProviderMailId {
        ProviderMailId::new(raw).unwrap()
    }

    pub(crate) fn mail(id: &str, location: Location, received_at: DateTime<Utc>) -> FetchedMail {
        FetchedMail {
            meta: MailMeta {
                account: AccountId::new(1),
                provider_id: pid(id),
                thread: None,
                received_at,
                sender: Some(EmailAddress::parse("news@example.test").unwrap()),
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: None,
            has_unsubscribe: false,
        }
    }

    pub(crate) fn answer(tag: &str, spam: i64) -> Result<ClassifierOutcome, ClassifierError> {
        Ok(ClassifierOutcome::Classified {
            classification: Classification {
                category: TagKey::from_stored(tag).unwrap(),
                priority: Priority::Low,
                needs_reply: false,
                is_phishing: false,
                spam_confidence: SpamConfidence::clamped(spam),
                summary: "Invented summary.".to_owned(),
                reason: "Invented reason.".to_owned(),
            },
            usage: Usage {
                input_tokens: 10,
                output_tokens: 5,
                served_model: None,
                billing: Billing::Api,
                cost: None,
            },
        })
    }

    fn classifier_unavailable() -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Unavailable {
            detail: "overloaded".to_owned(),
            retry_at: None,
            permanent: false,
        })
    }

    /// The credentials every fixture account holds, refused.
    pub(crate) fn reconnect() -> MailProviderError {
        reconnect_over(Some("r-test"))
    }

    fn reconnect_over(refused: Option<&str>) -> MailProviderError {
        MailProviderError::Reconnect {
            detail: "token_expired".to_owned(),
            refused: refused.map(creds),
        }
    }

    fn creds(raw: &str) -> ProviderCredentials {
        ProviderCredentials::new(Secret::new(raw.into()))
    }

    pub(crate) fn refused(raw: &str) -> Refused {
        Refused::Credentials(creds(raw))
    }

    pub(crate) fn unavailable(retry_at: Option<DateTime<Utc>>) -> MailProviderError {
        MailProviderError::Unavailable {
            detail: "rate_limited".to_owned(),
            retry_at,
        }
    }

    fn failed() -> MailProviderError {
        MailProviderError::Failed {
            detail: "boom".to_owned(),
        }
    }

    /// A [`FakeMailProvider`] whose `fetch` runs a hook first and counts
    /// the calls in flight; once `slow` is set it yields a few times while
    /// it holds one, so that other mails start meanwhile.
    pub(crate) struct HookedProvider {
        pub(crate) inner: Arc<FakeMailProvider>,
        pub(crate) slow: AtomicBool,
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
        pub(crate) on_fetch: Mutex<Option<Box<dyn Fn() + Send>>>,
        /// Makes `list` wait, yielding, until it answers true (at most 200
        /// yields), and records whether it did.
        pub(crate) list_gate: Mutex<Option<Box<dyn Fn() -> bool + Send>>>,
        pub(crate) list_released: AtomicBool,
        /// Makes `inventory` wait the same way.
        pub(crate) inventory_gate: Mutex<Option<Box<dyn Fn() -> bool + Send>>>,
        pub(crate) inventory_released: AtomicBool,
        /// Run once, right after the next `tagged` listing is taken.
        pub(crate) after_tagged: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// Run once, right after the next `locked_ids` listing is taken.
        pub(crate) after_locked: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// Run once, right after the next `set_read`.
        pub(crate) after_set_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// Makes `fetch` of a mail wait, yielding, until it answers true
        /// for that mail (at most 1,000 yields).
        pub(crate) fetch_gate: Mutex<Option<FetchGate>>,
        /// Makes `move_to` wait, yielding, as long as it is set (at most
        /// 1,000 yields).
        pub(crate) hold_moves: AtomicBool,
        /// Makes `set_locked` wait the same way.
        pub(crate) hold_locks: AtomicBool,
        /// Run once, right after the next `locate` answered.
        pub(crate) after_locate: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// Run once, right before the next `set_tag_many`, then right after.
        pub(crate) before_tag_many: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        pub(crate) after_tag_many: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// Run once, right before the next `set_tag`.
        pub(crate) before_tag: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    pub(crate) type FetchGate = Box<dyn Fn(&ProviderMailId) -> bool + Send>;

    impl HookedProvider {
        pub(crate) fn new(inner: Arc<FakeMailProvider>) -> Arc<HookedProvider> {
            Arc::new(HookedProvider {
                inner,
                slow: AtomicBool::new(false),
                in_flight: AtomicUsize::new(0),
                max_in_flight: AtomicUsize::new(0),
                on_fetch: Mutex::new(None),
                list_gate: Mutex::new(None),
                list_released: AtomicBool::new(false),
                inventory_gate: Mutex::new(None),
                inventory_released: AtomicBool::new(false),
                after_tagged: Mutex::new(None),
                after_locked: Mutex::new(None),
                after_set_read: Mutex::new(None),
                fetch_gate: Mutex::new(None),
                hold_moves: AtomicBool::new(false),
                hold_locks: AtomicBool::new(false),
                after_locate: Mutex::new(None),
                before_tag_many: Mutex::new(None),
                after_tag_many: Mutex::new(None),
                before_tag: Mutex::new(None),
            })
        }

        pub(crate) fn max(&self) -> usize {
            self.max_in_flight.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl MailProvider for HookedProvider {
        async fn list(
            &self,
            scope: ListScope,
            since: DateTime<Utc>,
            limit: usize,
        ) -> Result<Listing, MailProviderError> {
            if self.list_gate.lock().unwrap().is_some() {
                for _ in 0..200 {
                    let open = (self.list_gate.lock().unwrap().as_ref().unwrap())();
                    if open {
                        self.list_released.store(true, Ordering::SeqCst);
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            }
            self.inner.list(scope, since, limit).await
        }

        async fn fetch(&self, id: &ProviderMailId) -> Result<FetchedMail, MailProviderError> {
            if let Some(hook) = self.on_fetch.lock().unwrap().as_ref() {
                hook();
            }
            if self.fetch_gate.lock().unwrap().is_some() {
                for _ in 0..1_000 {
                    if (self.fetch_gate.lock().unwrap().as_ref().unwrap())(id) {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            }
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(now, Ordering::SeqCst);
            if self.slow.load(Ordering::SeqCst) {
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.inner.fetch(id).await
        }

        async fn fetch_html(
            &self,
            id: &ProviderMailId,
        ) -> Result<Option<MailHtml>, MailProviderError> {
            self.inner.fetch_html(id).await
        }

        async fn move_to(
            &self,
            id: &ProviderMailId,
            from: &Location,
            to: &Move,
        ) -> Result<ProviderMailId, MailProviderError> {
            for _ in 0..1_000 {
                if !self.hold_moves.load(Ordering::SeqCst) {
                    break;
                }
                tokio::task::yield_now().await;
            }
            self.inner.move_to(id, from, to).await
        }

        async fn set_tag(
            &self,
            id: &ProviderMailId,
            tag: Option<&TagKey>,
        ) -> Result<(), MailProviderError> {
            let hook = self.before_tag.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            self.inner.set_tag(id, tag).await
        }

        async fn set_tag_many(
            &self,
            ids: &[ProviderMailId],
            tag: &TagKey,
        ) -> Result<(), MailProviderError> {
            let hook = self.before_tag_many.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            let written = self.inner.set_tag_many(ids, tag).await;
            let hook = self.after_tag_many.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            written
        }

        async fn set_locked(
            &self,
            id: &ProviderMailId,
            locked: bool,
        ) -> Result<ports::LockWritten, MailProviderError> {
            for _ in 0..1_000 {
                if !self.hold_locks.load(Ordering::SeqCst) {
                    break;
                }
                tokio::task::yield_now().await;
            }
            self.inner.set_locked(id, locked).await
        }

        async fn set_read(&self, id: &ProviderMailId, read: bool) -> Result<(), MailProviderError> {
            let set = self.inner.set_read(id, read).await;
            let hook = self.after_set_read.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            set
        }

        async fn tagged(&self, keys: &[TagKey]) -> Result<ports::Tagged, MailProviderError> {
            let tagged = self.inner.tagged(keys).await;
            let hook = self.after_tagged.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            tagged
        }

        async fn attachments(
            &self,
            id: &ProviderMailId,
        ) -> Result<Vec<ports::ListedAttachment>, MailProviderError> {
            self.inner.attachments(id).await
        }
        async fn attachment(
            &self,
            id: &ProviderMailId,
            attachment: &domain::AttachmentId,
            max: usize,
        ) -> Result<ports::AttachmentContent, MailProviderError> {
            self.inner.attachment(id, attachment, max).await
        }
        async fn locate(
            &self,
            id: &ProviderMailId,
            key: Option<&domain::MessageKey>,
        ) -> Result<domain::Located, MailProviderError> {
            let located = self.inner.locate(id, key).await;
            let hook = self.after_locate.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            located
        }

        async fn locked_ids(&self) -> Result<ports::LockedIds, MailProviderError> {
            let listed = self.inner.locked_ids().await;
            let hook = self.after_locked.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            listed
        }

        async fn inventory(&self, limit: usize) -> Result<ports::Inventory, MailProviderError> {
            if self.inventory_gate.lock().unwrap().is_some() {
                for _ in 0..200 {
                    let open = (self.inventory_gate.lock().unwrap().as_ref().unwrap())();
                    if open {
                        self.inventory_released.store(true, Ordering::SeqCst);
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            }
            self.inner.inventory(limit).await
        }

        async fn folders(&self) -> Result<Vec<FolderPath>, MailProviderError> {
            self.inner.folders().await
        }
    }

    pub(crate) struct Fixture {
        pub(crate) provider: Arc<FakeMailProvider>,
        pub(crate) hooked: Arc<HookedProvider>,
        pub(crate) connector: Arc<FakeMailConnector>,
        pub(crate) classifier: Arc<ScriptedClassifier>,
        pub(crate) clock: Arc<FixedClock>,
        pub(crate) mails: Arc<InMemoryMails>,
        pub(crate) accounts: Arc<InMemoryAccounts>,
        pub(crate) state: Arc<InMemorySyncState>,
        pub(crate) bus: Arc<RecordingBus>,
        pub(crate) jobs: Arc<InMemoryJobs>,
        pub(crate) settings: Arc<InMemorySettings>,
        pub(crate) resync: Arc<crate::testing::InMemoryResync>,
        pub(crate) deps: Deps,
        pub(crate) account: Account,
    }

    pub(crate) fn fixture() -> Fixture {
        fixture_with(crate::testing::sync_policy())
    }

    fn fixture_with(policy: SyncPolicy) -> Fixture {
        let provider = FakeMailProvider::new();
        let hooked = HookedProvider::new(provider.clone());
        let connector = Arc::new(FakeMailConnector::over(hooked.clone()));
        let classifier = Arc::new(ScriptedClassifier::new());
        let clock = Arc::new(FixedClock::new(t0()));
        let spend = Arc::new(InMemoryClassifierSpend::new());
        let bus = Arc::new(RecordingBus::new());
        let gate = Arc::new(ClassifierGate::new(
            classifier.clone(),
            clock.clone(),
            spend.clone(),
            bus.clone(),
            Budget::Unlimited,
        ));
        let resync = crate::testing::InMemoryResync::new();
        let mails = InMemoryMails::with_resync(&resync);
        let accounts = InMemoryAccounts::new();
        let state = InMemorySyncState::new();
        let jobs = Arc::new(InMemoryJobs::new());
        let archive: BTreeSet<TagKey> = BTreeSet::new();
        let settings = Arc::new(InMemorySettings::new());
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: clock.clone(),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: jobs.clone(),
            events: bus.clone(),
            settings: settings.clone(),
            tags: Arc::new(InMemoryTags::with_defaults()),
            archive_tags: archive,
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: gate,
            classifier_spend: spend,
            mail: [ProviderKind::Gmail, ProviderKind::Outlook]
                .into_iter()
                .fold(MailConnectors::default(), |mail, kind| {
                    mail.with(
                        kind,
                        MailConnectorEntry {
                            connector: connector.clone(),
                            oauth: None,
                            password: None,
                        },
                    )
                }),
            accounts: accounts.clone(),
            pending: Arc::new(crate::PendingAuthorizations::new()),
            sleeper: FakeSleeper::new(SleepMode::Never),
            mails: mails.clone(),
            moves: mails.clone(),
            corrections: mails.clone(),
            mail_queries: crate::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(crate::testing::PlainSanitizer),
            remote_images: crate::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: Mode::Active,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: crate::testing::spam_policy(),
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: Arc::new(MailFailures::new()),
            sync_state: state.clone(),
            resync: resync.clone(),
            sync_policy: policy,
            sync: Arc::default(),
            waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            resync_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            history_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
        };
        let account = futures_util::FutureExt::now_or_never(connect(&accounts, "me@example.test"))
            .expect("the in-memory repository answers at once");
        Fixture {
            provider,
            hooked,
            connector,
            classifier,
            clock,
            mails,
            accounts,
            state,
            bus,
            jobs,
            settings,
            resync,
            deps,
            account,
        }
    }

    pub(crate) async fn connect(accounts: &InMemoryAccounts, email: &str) -> Account {
        connect_to(accounts, ProviderKind::Gmail, email).await
    }

    pub(crate) async fn connect_to(
        accounts: &InMemoryAccounts,
        kind: ProviderKind,
        email: &str,
    ) -> Account {
        let upserted = accounts
            .upsert_connected(
                kind,
                &EmailAddress::parse(email).unwrap(),
                &creds("r-test"),
                t0(),
                AuditEntry::new(
                    t0(),
                    &Actor::system(SystemTask::Sync),
                    Resource::Account,
                    AuditAction::Added,
                ),
            )
            .await
            .unwrap();
        let ports::Upserted::Added(id) = upserted else {
            panic!("not added");
        };
        accounts.get(id).await.unwrap().unwrap()
    }

    impl Fixture {
        pub(crate) fn id(&self) -> AccountId {
            self.account.id
        }

        pub(crate) fn add(&self, id: &str, location: Location, received_at: DateTime<Utc>) {
            self.provider.insert(mail(id, location, received_at));
        }

        pub(crate) async fn pass(&self) -> PassReport {
            self.pass_with(&StopFlag::new()).await
        }

        async fn pass_with(&self, stop: &StopFlag) -> PassReport {
            SyncAccount::new(self.deps.clone())
                .execute(&self.account, PassKind::Incremental, None, stop)
                .await
                .unwrap()
        }

        pub(crate) fn calls(&self) -> Vec<String> {
            self.provider.calls()
        }

        /// Rotates the credentials through the sink of the last `open`,
        /// and checks that the account repository holds the new ones.
        pub(crate) async fn assert_sink_reaches_the_account(&self) {
            let sink = self.connector.sink().expect("the pass opened a provider");
            let stored = sink
                .store(self.id(), &creds("r-test"), &creds("r-rotated"))
                .await;
            assert!(stored.unwrap());
            let now = self.accounts.credentials(self.id()).await.unwrap().unwrap();
            assert_eq!(now.expose(), "r-rotated");
        }

        fn fetches(&self) -> usize {
            self.calls()
                .iter()
                .filter(|c| c.starts_with("fetch"))
                .count()
        }

        fn lists(&self, folder: &str) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|c| c.starts_with(&format!("list {folder}")))
                .collect()
        }

        fn stored(&self) -> Vec<String> {
            self.mails
                .rows()
                .iter()
                .map(|(_, mail, _)| mail.meta.provider_id.as_str().to_owned())
                .collect()
        }

        async fn complete(&self) {
            self.state
                .set_days(self.id(), SyncFolder::Inbox, 90)
                .await
                .unwrap();
            self.state
                .set_days(self.id(), SyncFolder::Junk, 30)
                .await
                .unwrap();
            self.state
                .set_days(self.id(), SyncFolder::Sent, 90)
                .await
                .unwrap();
        }

        /// Pauses the gate the way a failed call does.
        pub(crate) async fn pause_classifier(&self) {
            let request = ClassifyRequest {
                mail: MailToClassify {
                    sender: None,
                    sender_name: None,
                    recipients: vec![],
                    received_at: t0(),
                    subject: "Invented subject".to_owned(),
                    has_unsubscribe: false,
                    body: "Invented body.".to_owned(),
                },
                tags: vec![],
                language: Language::En,
            };
            // Nothing scripted: the classifier fails and the gate pauses.
            let _ = self.deps.classifier.classify(&request).await;
            assert!(self.deps.classifier.paused_until().is_some());
        }

        fn reconnect_entries(&self) -> Vec<AuditEntry> {
            self.accounts
                .audit()
                .into_iter()
                .filter(|e| e.action == AuditAction::Disconnected)
                .collect()
        }

        fn accounts_changed(&self) -> usize {
            self.bus
                .events()
                .iter()
                .filter(|e| matches!(e, Event::AccountsChanged))
                .count()
        }
    }

    #[tokio::test]
    async fn the_pass_opens_with_a_sink_over_the_account() {
        let f = fixture();
        f.pass().await;
        f.assert_sink_reaches_the_account().await;
    }

    // Listing windows and limits.

    #[tokio::test]
    async fn first_pass_lists_the_whole_window_with_20000() {
        let f = fixture();
        f.pass().await;
        let calls = f.calls();
        assert!(calls.contains(&format!("list Inbox {} 20000", t0() - days(90))));
        assert!(calls.contains(&format!("list Junk {} 20000", t0() - days(30))));
    }

    #[tokio::test]
    async fn complete_folder_lists_two_days_with_500() {
        let f = fixture();
        f.complete().await;
        f.pass().await;
        assert_eq!(
            f.lists("Inbox"),
            [format!("list Inbox {} 500", t0() - days(2))]
        );
        assert_eq!(
            f.lists("Junk"),
            [format!("list Junk {} 500", t0() - days(2))]
        );
    }

    #[tokio::test]
    async fn set_days_once_clean() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        let report = f.pass().await;
        assert_eq!(report.processed, 1);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
        assert_eq!(f.state.state(f.id(), SyncFolder::Junk).days, 30);
    }

    #[tokio::test]
    async fn set_days_not_after_a_backlog() {
        let f = fixture_with(SyncPolicy {
            index_per_cycle: 1,
            ..crate::testing::sync_policy()
        });
        f.add("m1", Location::Inbox, t0() - days(10));
        f.add("m2", Location::Inbox, t0() - days(11));
        assert!(f.pass().await.backlog);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
        assert_eq!(f.state.state(f.id(), SyncFolder::Junk).days, 30);
    }

    #[tokio::test]
    async fn set_days_not_after_a_failed_mail() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", failed());
        let report = f.pass().await;
        assert_eq!((report.processed, report.failed), (0, 1));
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
    }

    #[tokio::test]
    async fn set_days_not_after_a_failed_action() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(answer("spam", 99));
        f.provider.fail_on("move_to", failed());
        let report = f.pass().await;
        assert_eq!((report.processed, report.failed), (1, 1));
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
    }

    #[tokio::test]
    async fn set_days_not_after_a_deferred_mail() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(classifier_unavailable());
        let report = f.pass().await;
        assert_eq!(report.deferred, 1);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
        assert!(f.stored().is_empty());
    }

    #[tokio::test]
    async fn incomplete_incremental_listing_resets_days() {
        let f = fixture_with(SyncPolicy {
            backfill_days: 0,
            index_per_cycle: 1,
            ..crate::testing::sync_policy()
        });
        f.complete().await;
        for i in 0..501 {
            f.add(
                &format!("m{i}"),
                Location::Inbox,
                t0() - TimeDelta::minutes(i + 1),
            );
        }
        f.pass().await;
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
        assert_eq!(f.state.state(f.id(), SyncFolder::Junk).days, 30);
        f.pass().await;
        assert_eq!(
            f.lists("Inbox").last().unwrap(),
            &format!("list Inbox {} 20000", t0() - days(90))
        );
    }

    #[tokio::test]
    async fn incomplete_full_listing_is_accepted() {
        let f = fixture_with(SyncPolicy {
            index_days: 1,
            backfill_days: 0,
            index_per_cycle: 5000,
            ..crate::testing::sync_policy()
        });
        // One mail over the full limit, all in the window.
        for i in 0..=20_000 {
            f.add(
                &format!("m{i}"),
                Location::Inbox,
                t0() - TimeDelta::seconds(i + 1),
            );
        }
        let report = f.pass().await;
        assert_eq!(report.processed, 5000);
        assert!(report.backlog);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
    }

    // The cap per pass.

    #[tokio::test]
    async fn cap_takes_the_newest_and_reports_backlog() {
        let f = fixture_with(SyncPolicy {
            index_per_cycle: 2,
            ..crate::testing::sync_policy()
        });
        f.add("old", Location::Inbox, t0() - days(12));
        f.add("new", Location::Inbox, t0() - days(10));
        f.add("mid", Location::Inbox, t0() - days(11));
        let report = f.pass().await;
        assert_eq!(report.processed, 2);
        assert!(report.backlog);
        let mut stored = f.stored();
        stored.sort();
        assert_eq!(stored, ["mid", "new"]);

        let report = f.pass().await;
        assert_eq!(report.processed, 1);
        assert!(!report.backlog);
        assert!(f.stored().contains(&"old".to_owned()));
    }

    #[tokio::test]
    async fn asks_only_inside_the_ask_window_per_folder() {
        let f = fixture();
        // The inbox asks over 3 days, the junk over 30.
        f.add("edge", Location::Inbox, t0() - days(3));
        f.add(
            "past",
            Location::Inbox,
            t0() - days(3) - TimeDelta::seconds(1),
        );
        f.add("junk", Location::Junk, t0() - days(20));
        f.classifier.push(answer("work", 0));
        f.classifier.push(answer("work", 0));
        let report = f.pass().await;
        assert_eq!(report.processed, 3);
        assert_eq!(f.classifier.requests().len(), 2);
        let outcome = |id: &str| {
            f.mails
                .rows()
                .into_iter()
                .find(|(_, m, _)| m.meta.provider_id.as_str() == id)
                .unwrap()
                .1
                .ai_outcome
        };
        assert_eq!(outcome("edge"), AiOutcome::Classified);
        assert_eq!(outcome("past"), AiOutcome::NotAsked);
        assert_eq!(outcome("junk"), AiOutcome::Classified);
    }

    // The classifier's pause.

    #[tokio::test]
    async fn paused_classifier_processes_nothing_and_defers() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.add("m2", Location::Inbox, t0() - days(40));
        f.pause_classifier().await;
        let report = f.pass().await;
        // The newest, for a code: it is too old for one.
        assert_eq!(f.fetches(), 1);
        assert_eq!(report.deferred, 2);
        assert!(!report.backlog);
        assert_eq!(
            f.state.state(f.id(), SyncFolder::Inbox).retry_from,
            Some(t0() - days(90))
        );
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
        assert_eq!(f.state.state(f.id(), SyncFolder::Junk).retry_from, None);
    }

    fn codes(f: &Fixture) -> Vec<String> {
        let live = f.deps.codes.live(&[f.id()].into(), f.deps.clock.now());
        live.iter().map(|c| c.code.as_str().to_owned()).collect()
    }

    fn with_code(f: &Fixture, id: &str, code: u32, received_at: DateTime<Utc>) {
        let mut mail = mail(id, Location::Inbox, received_at);
        mail.body = format!("Your code is {code}.");
        f.provider.insert(mail);
    }

    #[tokio::test]
    async fn a_code_shows_while_the_classifier_is_paused() {
        let f = fixture();
        let minutes = TimeDelta::minutes;
        with_code(&f, "m1", 481_516, t0() - minutes(1));
        f.add("m2", Location::Inbox, t0() - minutes(2));
        with_code(&f, "m3", 1623, t0() - minutes(3));
        with_code(&f, "old", 4242, t0() - minutes(20));
        with_code(&f, "older", 4343, t0() - minutes(30));
        f.pause_classifier().await;
        assert_eq!(f.pass().await.deferred, 5);
        assert_eq!(codes(&f), ["481516", "1623"]);
        assert!(f.stored().is_empty());
        // Up to the first that is too old.
        assert_eq!(f.fetches(), 4);
        // Each is read once; a new one is read.
        f.pass().await;
        assert_eq!(f.fetches(), 4);
        with_code(&f, "m0", 9090, t0());
        f.pass().await;
        assert_eq!(f.fetches(), 5);
        assert_eq!(codes(&f), ["9090", "481516", "1623"]);
    }

    #[tokio::test]
    async fn a_mail_thrown_away_during_the_pause_takes_its_code_along() {
        let f = fixture();
        with_code(&f, "m1", 481_516, t0());
        f.pause_classifier().await;
        f.pass().await;
        assert_eq!(codes(&f), ["481516"]);
        f.provider.set_box_location("m1", Location::Trash);
        f.pass().await;
        assert!(codes(&f).is_empty());
    }

    #[tokio::test]
    async fn only_the_inbox_is_read_for_codes_and_ten_mails_at_most() {
        let f = fixture();
        f.add("junk", Location::Junk, t0());
        for n in 0..12 {
            with_code(
                &f,
                &format!("m{n}"),
                5000 + n,
                t0() - TimeDelta::seconds(n.into()),
            );
        }
        f.pause_classifier().await;
        f.pass().await;
        assert_eq!(codes(&f).len(), 10);
        assert_eq!(f.fetches(), 10);
    }

    #[tokio::test]
    async fn deferred_folder_reports_no_backlog() {
        let f = fixture_with(SyncPolicy {
            index_per_cycle: 1,
            ..crate::testing::sync_policy()
        });
        f.add("m1", Location::Inbox, t0() - days(1));
        f.add("m2", Location::Inbox, t0() - days(2));
        f.pause_classifier().await;
        let report = f.pass().await;
        assert_eq!(report.deferred, 1);
        assert!(!report.backlog);
    }

    #[tokio::test]
    async fn deferred_mail_is_listed_again_after_the_two_day_window() {
        let f = fixture();
        f.complete().await;
        let received = t0() - TimeDelta::hours(1);
        f.add("m1", Location::Inbox, received);
        f.pause_classifier().await;
        assert_eq!(f.pass().await.deferred, 1);
        assert_eq!(
            f.state.state(f.id(), SyncFolder::Inbox).retry_from,
            Some(t0() - days(2))
        );

        // Five days on the pause is over and the mail is out of the
        // incremental window.
        f.clock.advance(days(5));
        assert!(f.deps.classifier.paused_until().is_none());
        let report = f.pass().await;
        let listed = f.lists("Inbox").last().unwrap().clone();
        assert_eq!(listed, format!("list Inbox {} 500", t0() - days(2)));
        assert!(t0() - days(2) <= received);
        assert_eq!(report.processed, 1);
        assert_eq!(f.stored(), ["m1"]);
    }

    #[tokio::test]
    async fn a_mail_that_left_the_listings_still_waits_until_a_resync() {
        for error in [failed(), unavailable(None)] {
            let f = fixture();
            f.complete().await;
            f.add("m1", Location::Inbox, t0() - TimeDelta::hours(1));
            f.provider.fail_on("fetch", error);
            assert_eq!(waiting_after(&f).await, 1);
            // Three days on, the listing no longer reaches the mail: that
            // proves nothing.
            f.clock.advance(days(3));
            assert_eq!(waiting_after(&f).await, 1);
            assert_eq!(f.fetches(), 1);
            full_pass(&f, full_inventory()).await;
            assert_eq!(f.stored(), ["m1"]);
            assert_eq!(f.state.waiting().await.unwrap(), 0);
        }
    }

    /// The mails waiting once a pass is over.
    async fn waiting_after(f: &Fixture) -> u64 {
        f.pass().await;
        f.state.waiting().await.unwrap()
    }

    #[tokio::test]
    async fn waiting_counts_every_mail_left_out_of_the_index() {
        // Put off by the classifier, and by its pause.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(classifier_unavailable());
        assert_eq!(waiting_after(&f).await, 1);
        f.add("m2", Location::Inbox, t0() - days(1));
        f.pause_classifier().await;
        assert_eq!(waiting_after(&f).await, 2);

        // Over the batch.
        let f = fixture_with(SyncPolicy {
            index_per_cycle: 1,
            ..crate::testing::sync_policy()
        });
        for id in ["m1", "m2", "m3"] {
            f.add(id, Location::Inbox, t0() - days(10));
        }
        assert_eq!(waiting_after(&f).await, 2);
        assert_eq!(waiting_after(&f).await, 1);
        assert_eq!(waiting_after(&f).await, 0);

        // Not downloaded, then downloaded.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", failed());
        assert_eq!(waiting_after(&f).await, 1);
        assert_eq!(waiting_after(&f).await, 0);

        // The provider ends the pass.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", unavailable(None));
        assert_eq!(waiting_after(&f).await, 1);

        // The server stops.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.add("m2", Location::Inbox, t0() - days(11));
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || raised.stop()));
        f.pass_with(&stop).await;
        assert_eq!(f.state.waiting().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn waiting_leaves_out_what_nobody_waits_for() {
        // Gone from the mailbox since the listing.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.provider.fail_on("fetch", MailProviderError::NotFound);
        assert_eq!(waiting_after(&f).await, 0);

        // Stored, though its move failed.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(answer("spam", 99));
        f.provider.fail_on("move_to", failed());
        assert_eq!(waiting_after(&f).await, 0);

        // Stored, though the refusal of its move ended the pass.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(answer("spam", 99));
        f.provider
            .fail_on("move_to", unavailable(Some(t0() + days(1))));
        assert_eq!(waiting_after(&f).await, 0);

        // Archived by the user before the server could store it.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.pause_classifier().await;
        assert_eq!(waiting_after(&f).await, 1);
        f.provider.remove_from_box("m1");
        assert_eq!(waiting_after(&f).await, 0);

        // Junk.
        let f = fixture();
        f.add("j1", Location::Junk, t0() - days(1));
        f.pause_classifier().await;
        assert_eq!(waiting_after(&f).await, 0);
    }

    #[tokio::test]
    async fn a_change_of_the_mails_waiting_is_announced_once() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.pause_classifier().await;
        let announced = || {
            let events = f.bus.events();
            events
                .iter()
                .filter(|e| matches!(e, Event::SyncChanged))
                .count()
        };
        f.pass().await;
        assert_eq!(announced(), 1);
        f.pass().await;
        assert_eq!(announced(), 1);
    }

    #[tokio::test]
    async fn waiting_counts_the_listed_mails_when_the_pass_ends_before_them() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.provider.fail_on("list Junk", unavailable(None));
        assert_eq!(waiting_after(&f).await, 1);
        assert_eq!(f.fetches(), 0);
    }

    /// Each listing of the whole window starts later than the one before.
    #[tokio::test]
    async fn a_mail_archived_during_the_first_indexing_does_not_wait_for_ever() {
        let f = fixture_with(SyncPolicy {
            index_per_cycle: 1,
            ..crate::testing::sync_policy()
        });
        for (id, age) in [("m1", 10), ("m2", 11), ("m3", 12)] {
            f.add(id, Location::Inbox, t0() - days(age));
        }
        assert_eq!(waiting_after(&f).await, 2);
        f.provider.remove_from_box("m3");
        f.clock.advance(TimeDelta::minutes(1));
        assert_eq!(waiting_after(&f).await, 0);

        // The same when a full resync found the mail and could not store it.
        let f = fixture();
        f.complete().await;
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", failed());
        full_pass(&f, full_inventory()).await;
        assert_eq!(f.state.waiting().await.unwrap(), 1);
        f.provider.remove_from_box("m1");
        f.clock.advance(days(1));
        assert_eq!(waiting_after(&f).await, 1);
        full_pass(&f, full_inventory()).await;
        assert_eq!(f.state.waiting().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_mail_missing_from_a_cut_listing_still_waits() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.pause_classifier().await;
        assert_eq!(waiting_after(&f).await, 1);
        f.provider.remove_from_box("m1");
        f.provider.cut_listings();
        assert_eq!(waiting_after(&f).await, 1);
    }

    #[tokio::test]
    async fn waiting_is_kept_when_the_inbox_cannot_be_listed() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(classifier_unavailable());
        assert_eq!(waiting_after(&f).await, 1);
        f.provider.fail_on("list Inbox", unavailable(None));
        assert_eq!(waiting_after(&f).await, 1);
    }

    #[tokio::test]
    async fn retry_from_cleared_after_a_clean_pass() {
        let f = fixture();
        f.complete().await;
        let from = t0() - days(6);
        f.state
            .set_retry_from(f.id(), SyncFolder::Inbox, Some(from))
            .await
            .unwrap();
        f.pass().await;
        assert_eq!(f.lists("Inbox"), [format!("list Inbox {from} 500")]);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).retry_from, None);
    }

    #[tokio::test]
    async fn retry_from_kept_while_a_backlog_remains() {
        let f = fixture_with(SyncPolicy {
            index_per_cycle: 1,
            ..crate::testing::sync_policy()
        });
        f.complete().await;
        let from = t0() - days(6);
        f.state
            .set_retry_from(f.id(), SyncFolder::Inbox, Some(from))
            .await
            .unwrap();
        f.add("m1", Location::Inbox, t0() - days(4));
        f.add("m2", Location::Inbox, t0() - days(5));
        assert!(f.pass().await.backlog);
        assert_eq!(
            f.state.state(f.id(), SyncFolder::Inbox).retry_from,
            Some(from)
        );
        f.pass().await;
        assert_eq!(f.stored().len(), 2);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).retry_from, None);
    }

    #[tokio::test]
    async fn retry_from_kept_when_stopped() {
        let f = fixture();
        f.complete().await;
        let from = t0() - days(6);
        f.state
            .set_retry_from(f.id(), SyncFolder::Inbox, Some(from))
            .await
            .unwrap();
        f.add("m1", Location::Inbox, t0() - days(4));
        f.add("m2", Location::Inbox, t0() - days(5));
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || raised.stop()));
        f.pass_with(&stop).await;
        assert_eq!(f.fetches(), 1);
        assert_eq!(
            f.state.state(f.id(), SyncFolder::Inbox).retry_from,
            Some(from)
        );
    }

    #[tokio::test]
    async fn retry_from_kept_after_an_early_end() {
        let f = fixture();
        f.complete().await;
        let from = t0() - days(6);
        f.state
            .set_retry_from(f.id(), SyncFolder::Inbox, Some(from))
            .await
            .unwrap();
        // The only mail ends the pass: nothing skipped, nothing deferred.
        f.add("m1", Location::Inbox, t0() - days(4));
        f.provider.fail_on("fetch", unavailable(None));
        f.pass().await;
        assert_eq!(
            f.state.state(f.id(), SyncFolder::Inbox).retry_from,
            Some(from)
        );
    }

    #[tokio::test]
    async fn backfill_zero_inbox_is_indexed_while_paused() {
        let f = fixture_with(SyncPolicy {
            backfill_days: 0,
            ..crate::testing::sync_policy()
        });
        f.add("m1", Location::Inbox, t0() - days(1));
        f.add("j1", Location::Junk, t0() - days(1));
        f.pause_classifier().await;
        let report = f.pass().await;
        // The inbox asks about no mail: stored without the classifier.
        // The junk folder still asks, so it waits for the classifier.
        assert_eq!((report.processed, report.deferred), (1, 1));
        assert_eq!(f.stored(), ["m1"]);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).retry_from, None);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
    }

    // Opening the account.

    #[tokio::test]
    async fn no_credentials_skips_without_open() {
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
        let report = f.pass().await;
        assert_eq!(report, PassReport::default());
        assert!(f.connector.opened().is_empty());
        assert_eq!(f.accounts.record_sync_calls(), 0);
    }

    #[tokio::test]
    async fn unconfigured_provider_skips_without_open() {
        let mut f = fixture();
        f.deps.mail = MailConnectors::default();
        assert_eq!(f.pass().await, PassReport::default());
        assert!(f.connector.opened().is_empty());
        assert_eq!(f.accounts.record_sync_calls(), 0);
    }

    async fn assert_marked(f: &Fixture, code: &str) {
        let entries = f.reconnect_entries();
        assert_eq!(entries.len(), 1);
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.status, AccountStatus::NeedsReconnect);
        assert_eq!(account.last_error.as_deref(), Some(code));
        assert_eq!(f.accounts.record_sync_calls(), 0);
    }

    #[tokio::test]
    async fn undecryptable_marks_for_reconnect() {
        let f = fixture();
        f.accounts.set_undecryptable(f.id());
        f.pass().await;
        assert!(f.connector.opened().is_empty());
        assert_marked(&f, "secret_undecryptable").await;
    }

    #[tokio::test]
    async fn reconnect_at_open() {
        let f = fixture();
        f.connector.fail_next(reconnect());
        f.pass().await;
        assert!(f.calls().is_empty());
        assert_marked(&f, "token_expired").await;
    }

    #[tokio::test]
    async fn reconnect_at_list() {
        let f = fixture();
        f.provider.fail_on("list Inbox", reconnect());
        f.pass().await;
        assert!(f.lists("Junk").is_empty());
        assert_marked(&f, "token_expired").await;
    }

    #[tokio::test]
    async fn reconnect_at_fetch() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", reconnect());
        f.pass().await;
        // Both folders are listed before any mail is indexed.
        assert_eq!(f.lists("Junk").len(), 1);
        assert_marked(&f, "token_expired").await;
    }

    #[tokio::test]
    async fn reconnect_in_apply_error() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(answer("spam", 99));
        f.provider.fail_on("move_to", reconnect());
        f.pass().await;
        assert_eq!(f.stored(), ["m1"]);
        // Both folders are listed before any mail is indexed.
        assert_eq!(f.lists("Junk").len(), 1);
        assert_marked(&f, "token_expired").await;
    }

    /// Reconnects the fixture's account with `raw`, from a hook: the
    /// in-memory repository answers at once.
    pub(crate) fn reconnect_account(accounts: &InMemoryAccounts, raw: &str) {
        let audit = AuditEntry::new(
            t0(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            AuditAction::Added,
        );
        let email = EmailAddress::parse("me@example.test").unwrap();
        let credentials = creds(raw);
        let upserted =
            accounts.upsert_connected(ProviderKind::Gmail, &email, &credentials, t0(), audit);
        let upserted = futures_util::FutureExt::now_or_never(upserted).unwrap();
        assert!(matches!(upserted, Ok(ports::Upserted::Reconnected(_))));
    }

    /// The account still holds `raw`: no mark, no audit entry, no event.
    pub(crate) async fn assert_not_marked(f: &Fixture, raw: &str) {
        let held = f.accounts.credentials(f.id()).await.unwrap().unwrap();
        assert_eq!(held.expose(), raw);
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.status, AccountStatus::Connected);
        assert_eq!(account.last_error, None);
        assert!(f.reconnect_entries().is_empty());
        assert_eq!(f.accounts_changed(), 0);
    }

    #[tokio::test]
    async fn a_reconnection_during_a_failing_pass_is_kept() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        let accounts = f.accounts.clone();
        f.provider
            .on_fetch("m1", move || reconnect_account(&accounts, "r-new"));
        f.provider.fail_on("fetch", reconnect());
        f.pass().await;
        assert_eq!(f.fetches(), 1);
        assert_not_marked(&f, "r-new").await;
        assert_eq!(f.accounts.record_sync_calls(), 0);
    }

    #[tokio::test]
    async fn an_older_grant_refused_leaves_the_stored_one() {
        // Opened with the stored grant, failed on the one a late pass put
        // back in the adapter's cache.
        let f = fixture();
        f.provider
            .fail_on("list Inbox", reconnect_over(Some("r-old")));
        f.pass().await;
        assert_not_marked(&f, "r-test").await;
    }

    #[tokio::test]
    async fn credentials_rotated_during_the_pass_then_refused_are_marked() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        let connector = f.connector.clone();
        let id = f.id();
        f.provider.on_fetch("m1", move || {
            let sink = connector.sink().unwrap();
            let (old, new) = (creds("r-test"), creds("r-rotated"));
            let stored = futures_util::FutureExt::now_or_never(sink.store(id, &old, &new));
            assert!(stored.unwrap().unwrap());
        });
        f.provider
            .fail_on("fetch", reconnect_over(Some("r-rotated")));
        f.pass().await;
        assert_marked(&f, "token_expired").await;
        assert!(f.accounts.credentials(id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn an_account_removed_during_a_failing_pass_is_left() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        let (accounts, id) = (f.accounts.clone(), f.id());
        f.provider
            .on_fetch("m1", move || accounts.begin_removal_now(id));
        f.provider.fail_on("fetch", reconnect());
        f.pass().await;
        assert!(f.reconnect_entries().is_empty());
        assert_eq!(f.accounts_changed(), 0);
        // The removal job still has them to revoke.
        assert!(f.accounts.credentials(id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn an_unnamed_refusal_marks_nothing() {
        let f = fixture();
        f.provider.fail_on("list Inbox", reconnect_over(None));
        f.pass().await;
        assert!(f.lists("Junk").is_empty());
        assert_not_marked(&f, "r-test").await;
        assert_eq!(f.accounts.record_sync_calls(), 0);
    }

    // What ends a pass.

    #[tokio::test]
    async fn account_gone_ends_the_pass_without_record_sync() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.add("m2", Location::Inbox, t0() - days(11));
        f.mails.gone(f.id());
        f.pass().await;
        assert_eq!(f.fetches(), 1);
        // Both folders are listed before any mail is indexed.
        assert_eq!(f.lists("Junk").len(), 1);
        assert_eq!(f.accounts.record_sync_calls(), 0);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
    }

    #[tokio::test]
    async fn account_gone_wins_over_unavailable_in_flight() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.add("m2", Location::Inbox, t0() - days(11));
        f.mails.gone(f.id());
        // Both mails are in flight when the first ends the pass.
        f.hooked.slow.store(true, Ordering::SeqCst);
        f.provider.fail_on("fetch m1", unavailable(None));
        f.pass().await;
        assert_eq!(f.fetches(), 2);
        assert_eq!(f.accounts.record_sync_calls(), 0);
    }

    #[test]
    fn end_with_keeps_the_strongest_end() {
        let mut pass = Pass::default();
        pass.end_with(End::Unavailable);
        pass.end_with(End::Reconnect("token_expired".to_owned(), None));
        assert!(matches!(pass.end, Some(End::Reconnect(_, None))));
        // One that names the credentials wins over one that does not,
        // whichever comes first: the account can be marked.
        for refused in [Some(refused("r-test")), None] {
            pass.end_with(End::Reconnect("token_expired".to_owned(), refused));
            assert!(matches!(pass.end, Some(End::Reconnect(_, Some(_)))));
        }
        pass.end_with(End::Gone);
        pass.end_with(End::Unavailable);
        pass.end_with(End::Reconnect("token_expired".to_owned(), None));
        assert!(matches!(pass.end, Some(End::Gone)));
    }

    #[tokio::test]
    async fn not_found_at_fetch_is_ignored() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", MailProviderError::NotFound);
        let report = f.pass().await;
        assert_eq!(report, PassReport::default());
        assert_eq!(f.accounts.synced(f.id()), (Some(t0()), None));
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
    }

    #[tokio::test]
    async fn unavailable_ends_the_pass_and_stores_retry_at() {
        let f = fixture();
        let retry_at = t0() + TimeDelta::hours(1);
        f.provider
            .fail_on("list Inbox", unavailable(Some(retry_at)));
        f.pass().await;
        assert!(f.lists("Junk").is_empty());
        assert_eq!(
            f.deps.sync.retry_at.lock().unwrap().get(&f.id()),
            Some(&retry_at)
        );
        assert_eq!(
            f.accounts.synced(f.id()),
            (None, Some("provider_unavailable".to_owned()))
        );
    }

    #[tokio::test]
    async fn unavailable_without_a_time_clears_the_stored_one() {
        let f = fixture();
        f.deps
            .sync
            .retry_at
            .lock()
            .unwrap()
            .insert(f.id(), t0() - TimeDelta::hours(1));
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", unavailable(None));
        let report = f.pass().await;
        assert_eq!(report.failed, 0);
        assert!(f.deps.sync.retry_at.lock().unwrap().is_empty());
        // Both folders are listed before any mail is indexed.
        assert_eq!(f.lists("Junk").len(), 1);
        assert_eq!(
            f.accounts.synced(f.id()),
            (Some(t0()), Some("provider_unavailable".to_owned()))
        );
    }

    #[tokio::test]
    async fn failed_at_list_ends_the_pass() {
        let f = fixture();
        f.deps
            .sync
            .retry_at
            .lock()
            .unwrap()
            .insert(f.id(), t0() - TimeDelta::hours(1));
        f.provider.fail_on("list Inbox", failed());
        f.pass().await;
        assert!(f.lists("Junk").is_empty());
        assert!(f.deps.sync.retry_at.lock().unwrap().is_empty());
        assert!(f.reconnect_entries().is_empty());
        assert_eq!(
            f.accounts.synced(f.id()),
            (None, Some("provider_unavailable".to_owned()))
        );
    }

    #[tokio::test]
    async fn junk_listing_error_skips_inbox_indexing() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        // Stored mails changed in the box: no reconciliation either.
        let read = seed(&f, "s1", Location::Inbox, t0() - hours(1)).await;
        let archived = seed(&f, "s2", Location::Inbox, t0() - hours(2)).await;
        f.provider.set_box_read("s1", true);
        f.provider.set_box_location("s2", Location::Archive);
        f.provider.fail_on("list Junk", unavailable(None));
        let report = f.pass().await;
        assert!(!f.calls().iter().any(|call| call.starts_with("fetch")));
        assert!(locates(&f).is_empty());
        assert_eq!(row(&f, read).is_read, Some(false));
        assert_eq!(row(&f, archived).location, Location::Inbox);
        assert_eq!(report.reconciled, ReconcileCounts::default());
        assert_eq!(report.processed, 0);
        assert_eq!(
            f.accounts.synced(f.id()),
            (Some(t0()), Some("provider_unavailable".to_owned()))
        );
    }

    #[tokio::test]
    async fn rejected_at_open_ends_the_pass() {
        let f = fixture();
        f.connector.fail_next(MailProviderError::Rejected {
            detail: "bad_request".to_owned(),
        });
        f.pass().await;
        assert!(f.calls().is_empty());
        assert!(f.deps.sync.retry_at.lock().unwrap().is_empty());
        assert!(f.reconnect_entries().is_empty());
        assert_eq!(
            f.accounts.synced(f.id()),
            (None, Some("provider_unavailable".to_owned()))
        );
    }

    #[tokio::test]
    async fn already_known_counts_nothing() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        // A concurrent run stores the mail between the listing and the
        // insert.
        f.mails.already_known_on_insert();
        let report = f.pass().await;
        assert_eq!(f.fetches(), 1);
        assert_eq!(report, PassReport::default());
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 90);
    }

    #[tokio::test]
    async fn mail_storage_error_counts_failed() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        let mails = f.mails.clone();
        // The next repository call after the fetch is the insert.
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            mails.fail_next(RepositoryError("disk full".into()))
        }));
        let report = f.pass().await;
        assert_eq!((report.processed, report.failed), (0, 1));
        assert!(f.stored().is_empty());
        assert_eq!(f.accounts.synced(f.id()).1.as_deref(), Some("mails_failed"));
    }

    #[tokio::test]
    async fn other_provider_error_at_fetch_counts_failed_and_goes_on() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.add("m2", Location::Inbox, t0() - days(11));
        f.provider.fail_on("fetch", failed());
        let report = f.pass().await;
        assert_eq!((report.processed, report.failed), (1, 1));
        assert_eq!(f.lists("Junk").len(), 1);
    }

    // Recording the pass.

    #[tokio::test]
    async fn record_sync_code_priority() {
        // Unavailable over failed.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", failed());
        f.provider.fail_on("list Junk", unavailable(None));
        f.pass().await;
        assert_eq!(
            f.accounts.synced(f.id()).1.as_deref(),
            Some("provider_unavailable")
        );

        // Failed over paused.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.add("m2", Location::Inbox, t0() - days(1));
        f.provider.fail_on("fetch m1", failed());
        f.classifier.push(classifier_unavailable());
        let report = f.pass().await;
        assert_eq!((report.failed, report.deferred), (1, 1));
        assert_eq!(f.accounts.synced(f.id()).1.as_deref(), Some("mails_failed"));

        // Paused alone.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.pause_classifier().await;
        f.pass().await;
        assert_eq!(
            f.accounts.synced(f.id()).1.as_deref(),
            Some("classifier_paused")
        );

        // None.
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.pass().await;
        assert_eq!(f.accounts.synced(f.id()), (Some(t0()), None));
    }

    #[tokio::test]
    async fn stopped_pass_keeps_last_error() {
        let f = fixture();
        f.provider.fail_on("list Inbox", unavailable(None));
        f.pass().await;
        assert_eq!(f.accounts.record_sync_calls(), 1);

        for i in 0..3 {
            f.add(&format!("m{i}"), Location::Inbox, t0() - days(10 + i));
        }
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || raised.stop()));
        let report = f.pass_with(&stop).await;
        assert_eq!(report.processed, 1);
        assert_eq!(f.accounts.record_sync_calls(), 1);
        assert_eq!(
            f.accounts.synced(f.id()),
            (None, Some("provider_unavailable".to_owned()))
        );
    }

    #[tokio::test]
    async fn accounts_changed_only_when_last_error_changes() {
        let f = fixture();
        f.pass().await;
        assert_eq!(f.accounts_changed(), 0);
        f.provider.fail_on("list Inbox", unavailable(None));
        f.pass().await;
        assert_eq!(f.accounts_changed(), 1);
        f.provider.fail_on("list Inbox", unavailable(None));
        f.pass().await;
        assert_eq!(f.accounts_changed(), 1);
        f.pass().await;
        assert_eq!(f.accounts_changed(), 2);
        assert_eq!(f.accounts.synced(f.id()), (Some(t0()), None));
    }

    // Stop, pending rows, concurrency, progress.

    #[tokio::test]
    async fn stop_takes_no_new_mail() {
        let f = fixture();
        for i in 0..6 {
            f.add(&format!("m{i}"), Location::Inbox, t0() - days(10 + i));
        }
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || raised.stop()));
        let report = f.pass_with(&stop).await;
        // The first mail raised the stop; the others in flight had not
        // started, and no further mail was taken.
        assert_eq!(f.fetches(), 1);
        assert_eq!(report.processed, 1);
        // Both folders are listed before any mail is indexed.
        assert_eq!(f.lists("Junk").len(), 1);
        assert_eq!(f.state.state(f.id(), SyncFolder::Inbox).days, 0);
    }

    #[tokio::test]
    async fn pending_rows_resumed_before_new_mails() {
        let f = fixture();
        f.add("p1", Location::Inbox, t0() - days(10));
        f.add("n1", Location::Inbox, t0() - days(9));
        f.mails.set_pending(PendingMail {
            id: MailId::new(99),
            provider_id: pid("p1"),
            message_key: None,
            location: Location::Inbox,
            category: Some(TagKey::from_stored("work").unwrap()),
            action: PlannedAction::Archive,
            subject: "Invented subject".to_owned(),
            model: None,
            attempts: 0,
            locked: false,
            origin: domain::ActionOrigin::ClaudeDecision,
            muted: false,
        });
        f.pass().await;
        let calls = f.calls();
        let resumed = calls.iter().position(|c| c == "fetch p1").unwrap();
        let listed = calls
            .iter()
            .position(|c| c.starts_with("list Inbox"))
            .unwrap();
        assert!(resumed < listed);
        assert_eq!(f.mails.recorded()[0].0, MailId::new(99));
        assert_eq!(
            f.provider.mail("p1").unwrap().meta.location,
            Location::Archive
        );
    }

    /// A mail sorted as spam, whose move the box fails with `error`.
    fn failing_move(error: MailProviderError) -> Fixture {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(answer("spam", 99));
        f.provider.fail_on("move_to", error);
        f
    }

    fn moves_sent(f: &Fixture) -> usize {
        let calls = f.calls();
        calls.iter().filter(|c| c.starts_with("move_to")).count()
    }

    #[tokio::test]
    async fn a_move_failed_for_now_is_applied_on_a_later_pass() {
        let f = failing_move(unavailable(None));
        let report = f.pass().await;
        assert_eq!((report.processed, report.failed), (1, 1));
        assert_eq!(f.accounts.synced(f.id()).1, Some("mails_failed".to_owned()));
        // Not due yet: left alone.
        f.clock.advance(TimeDelta::minutes(4));
        f.pass().await;
        assert_eq!(moves_sent(&f), 1);

        f.clock.advance(TimeDelta::minutes(1));
        let report = f.pass().await;
        assert_eq!(report.failed, 0);
        assert_eq!(moves_sent(&f), 2);
        assert_eq!(f.provider.mail("m1").unwrap().meta.location, Location::Junk);
        let moved = f.mails.audit();
        let moved = moved.iter().filter(|e| e.action == AuditAction::Moved);
        assert_eq!(moved.count(), 1);
        // Settled: never tried again.
        f.clock.advance(days(2));
        f.pass().await;
        assert_eq!(moves_sent(&f), 2);
    }

    #[tokio::test]
    async fn a_lost_answer_found_out_later_moves_once() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(answer("spam", 99));
        f.provider.lose_move_answer(unavailable(None));
        f.provider.fail_on("locate", unavailable(None));
        f.pass().await;
        assert!(f.mails.recorded().is_empty());

        f.clock.advance(TimeDelta::minutes(5));
        f.pass().await;
        assert_eq!(moves_sent(&f), 1);
        assert_eq!(f.mails.recorded()[0].1.status, ActionStatus::Applied);
        let moved = f.mails.audit();
        let moved: Vec<_> = moved
            .iter()
            .filter(|e| e.action == AuditAction::Moved)
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].actor.kind, domain::ActorKind::Claude);
    }

    #[tokio::test]
    async fn a_mail_the_user_moved_before_the_retry_stays_there() {
        let f = failing_move(unavailable(None));
        f.pass().await;
        f.provider.set_box_location("m1", Location::Archive);
        f.clock.advance(TimeDelta::minutes(5));
        f.pass().await;
        assert_eq!(moves_sent(&f), 1);
        assert_eq!(
            f.provider.mail("m1").unwrap().meta.location,
            Location::Archive
        );
        assert_eq!(f.mails.recorded()[0].1.status, ActionStatus::Failed);
    }

    #[tokio::test]
    async fn a_move_that_keeps_failing_is_given_up_at_the_sixth_try() {
        let f = failing_move(unavailable(None));
        f.pass().await;
        for tries in 2..=6 {
            assert!(f.mails.recorded().is_empty(), "given up before {tries}");
            f.provider.fail_on("move_to", unavailable(None));
            f.clock.advance(TimeDelta::hours(24));
            let report = f.pass().await;
            // The pass that gives up shows the failure too.
            assert_eq!(report.failed, 1);
            assert_eq!(moves_sent(&f), tries);
        }
        assert_eq!(f.mails.recorded()[0].1.status, ActionStatus::Failed);
        f.clock.advance(days(2));
        f.pass().await;
        assert_eq!(moves_sent(&f), 6);
        assert_eq!(
            f.provider.mail("m1").unwrap().meta.location,
            Location::Inbox
        );
    }

    #[tokio::test]
    async fn a_new_mails_move_told_to_wait_ends_the_pass() {
        let retry_at = t0() + TimeDelta::hours(1);
        let f = failing_move(unavailable(Some(retry_at)));
        f.pass().await;
        assert_eq!(
            f.deps.sync.retry_at.lock().unwrap().get(&f.id()),
            Some(&retry_at)
        );
        assert_eq!(
            f.accounts.synced(f.id()).1,
            Some("provider_unavailable".to_owned())
        );
    }

    #[tokio::test]
    async fn a_retry_that_fails_without_a_time_lets_the_pass_go_on() {
        let f = failing_move(unavailable(None));
        f.pass().await;
        let listed = f.lists("Inbox").len();
        f.provider.fail_on("move_to", unavailable(None));
        f.clock.advance(TimeDelta::minutes(5));
        let report = f.pass().await;
        assert_eq!(report.failed, 1);
        assert_eq!(f.lists("Inbox").len(), listed + 1);
    }

    #[tokio::test]
    async fn a_move_refused_for_its_token_is_applied_after_the_reconnection() {
        let f = failing_move(reconnect());
        f.pass().await;
        assert_marked(&f, "token_expired").await;
        reconnect_account(&f.accounts, "r-new");
        f.pass().await;
        assert_eq!(f.provider.mail("m1").unwrap().meta.location, Location::Junk);
    }

    /// A new mail of a muted conversation, whose archiving failed once.
    async fn failing_mute() -> (Fixture, MailId) {
        let f = fixture();
        let mut new = mail("m1", Location::Inbox, t0() - days(1));
        new.meta.thread = Some(domain::ThreadId::new("t1").unwrap());
        f.provider.insert(new);
        f.mails.mute(f.id(), "t1", true);
        f.provider.fail_on("move_to", unavailable(None));
        let report = f.pass().await;
        assert_eq!((report.processed, report.failed), (1, 1));
        let id = f.mails.rows()[0].0;
        assert_eq!(row(&f, id).location, Location::Inbox);
        f.clock.advance(TimeDelta::minutes(5));
        (f, id)
    }

    #[tokio::test]
    async fn a_muted_mail_not_archived_at_first_is_at_a_later_pass() {
        for mode in [Mode::Active, Mode::DryRun] {
            let (f, id) = failing_mute().await;
            f.settings.store_mode(mode);
            f.pass().await;
            assert_eq!(moves_sent(&f), 2, "{mode:?}");
            assert_eq!(row(&f, id).location, Location::Archive);
            let moved = moves(&f);
            assert_eq!(moved.len(), 1);
            assert_eq!(moved[0].actor, Actor::system(SystemTask::Mute));
            assert!(f.classifier.requests().is_empty());
        }
    }

    #[tokio::test]
    async fn it_is_given_up_once_unmuted_locked_or_moved() {
        type Change = fn(&Fixture, MailId);
        let changes: [(&str, Change); 4] = [
            ("unmuted", |f, _| f.mails.mute(f.id(), "t1", false)),
            ("locked here", |f, id| f.mails.set_lock(id, true, false)),
            ("locked there", |f, _| f.provider.set_box_lock("m1", true)),
            ("moved there", |f, _| {
                f.provider.set_box_location("m1", Location::Trash)
            }),
        ];
        for (name, change) in changes {
            let (f, id) = failing_mute().await;
            change(&f, id);
            let before = f.provider.mail("m1").unwrap().meta.location;
            f.pass().await;
            f.clock.advance(days(1));
            f.pass().await;
            assert_eq!(moves_sent(&f), 1, "{name}");
            assert_eq!(f.provider.mail("m1").unwrap().meta.location, before);
            assert_eq!(f.mails.pending_mail(id).await.unwrap(), None, "{name}");
            assert!(f.classifier.requests().is_empty(), "{name}");
        }
    }

    #[tokio::test]
    async fn reconnect_while_resuming_ends_the_pass() {
        let f = fixture();
        f.add("p1", Location::Inbox, t0() - days(10));
        f.mails.set_pending(PendingMail {
            id: MailId::new(99),
            provider_id: pid("p1"),
            message_key: None,
            location: Location::Inbox,
            category: Some(TagKey::from_stored("work").unwrap()),
            action: PlannedAction::Archive,
            subject: "Invented subject".to_owned(),
            model: None,
            attempts: 0,
            locked: false,
            origin: domain::ActionOrigin::ClaudeDecision,
            muted: false,
        });
        f.provider.fail_on("fetch p1", reconnect());
        f.pass().await;
        assert!(f.lists("Inbox").is_empty());
        assert_marked(&f, "token_expired").await;
    }

    #[tokio::test]
    async fn resume_storage_error_counts_failed() {
        let f = fixture();
        f.add("p1", Location::Archive, t0() - days(10));
        f.mails.set_pending(PendingMail {
            id: MailId::new(99),
            provider_id: pid("p1"),
            message_key: None,
            location: Location::Archive,
            category: Some(TagKey::from_stored("work").unwrap()),
            action: PlannedAction::Archive,
            subject: "Invented subject".to_owned(),
            model: None,
            attempts: 0,
            locked: false,
            origin: domain::ActionOrigin::ClaudeDecision,
            muted: false,
        });
        let mails = f.mails.clone();
        // The next repository call after the fetch records the result.
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            mails.fail_next(RepositoryError("disk full".into()))
        }));
        let report = f.pass().await;
        assert_eq!(report.failed, 1);
        assert!(f.mails.recorded().is_empty());
        // The pass went on to the folders.
        assert_eq!(f.lists("Inbox").len(), 1);
    }

    #[tokio::test]
    async fn at_most_four_in_flight_per_account() {
        let f = fixture();
        for i in 0..10 {
            f.add(&format!("m{i}"), Location::Inbox, t0() - days(10 + i));
        }
        f.hooked.slow.store(true, Ordering::SeqCst);
        let report = f.pass().await;
        assert_eq!(report.processed, 10);
        assert_eq!(f.hooked.max(), 4);
    }

    #[tokio::test]
    async fn at_most_eight_in_flight_across_accounts() {
        let f = fixture();
        for i in 0..6 {
            f.add(&format!("m{i}"), Location::Inbox, t0() - days(10 + i));
        }
        let second = connect(&f.accounts, "second@example.test").await;
        let third = connect(&f.accounts, "third@example.test").await;
        f.hooked.slow.store(true, Ordering::SeqCst);
        let sync = SyncAccount::new(f.deps.clone());
        let stop = StopFlag::new();
        let (a, b, c) = futures_util::join!(
            sync.execute(&f.account, PassKind::Incremental, None, &stop),
            sync.execute(&second, PassKind::Incremental, None, &stop),
            sync.execute(&third, PassKind::Incremental, None, &stop),
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();
        assert_eq!(f.hooked.max(), 8);
    }

    #[tokio::test]
    async fn steps_the_job_once_per_mail() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.add("m2", Location::Inbox, t0() - days(11));
        f.provider.fail_on("fetch m2", failed());
        let handle = StartJob::new(f.deps.clone())
            .execute(JobKind::new("sync").unwrap(), None)
            .await
            .unwrap();
        let job = handle.id();
        let deps = f.deps.clone();
        let account = f.account.clone();
        handle
            .run(|progress| async move {
                SyncAccount::new(deps)
                    .execute(
                        &account,
                        PassKind::Incremental,
                        Some(&progress),
                        &StopFlag::new(),
                    )
                    .await
                    .unwrap();
                Ok(())
            })
            .await;
        let progress = f.jobs.get(job).await.unwrap().unwrap().progress;
        assert_eq!((progress.done, progress.failed), (2, 1));
    }

    // Lock mirror.

    /// Stores `ids` unlocked in the mailbox with a first pass.
    async fn with_stored(ids: &[&str]) -> Fixture {
        let f = fixture();
        for (i, id) in ids.iter().enumerate() {
            f.add(id, Location::Inbox, t0() - days(10 + i as i64));
        }
        assert_eq!(f.pass().await.processed, ids.len() as u64);
        f
    }

    fn mail_id(f: &Fixture, provider_id: &str) -> MailId {
        f.mails
            .rows()
            .iter()
            .find(|(_, m, _)| m.meta.provider_id.as_str() == provider_id)
            .map(|(id, _, _)| *id)
            .expect("stored")
    }

    fn lock_entries(f: &Fixture) -> Vec<AuditEntry> {
        f.mails
            .audit()
            .into_iter()
            .filter(|e| matches!(e.action, AuditAction::Locked | AuditAction::Unlocked))
            .collect()
    }

    fn pushes(f: &Fixture) -> Vec<String> {
        f.calls()
            .into_iter()
            .filter(|c| c.starts_with("set_locked"))
            .collect()
    }

    fn last_error(f: &Fixture) -> Option<String> {
        f.accounts.synced(f.id()).1
    }

    #[tokio::test]
    async fn box_lock_is_taken_with_a_mailbox_entry() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.provider.set_box_lock("m1", true);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        let entries = lock_entries(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Locked);
        assert_eq!(entries[0].actor.kind, domain::ActorKind::Mailbox);
        assert_eq!(entries[0].actor.label.as_deref(), Some("me@example.test"));
        assert_eq!(
            entries[0].resource_label.as_deref(),
            Some("Invented subject")
        );
        assert_eq!(entries[0].account_id, Some(f.id()));
        assert_eq!(
            entries[0].resource_id.as_deref(),
            Some(id.to_string().as_str())
        );
        assert_eq!(
            entries[0].changes,
            Some(domain::Changes::diff([(
                "locked",
                domain::AuditValue::Bool(false),
                domain::AuditValue::Bool(true)
            )]))
        );
        assert!(pushes(&f).is_empty());
    }

    #[tokio::test]
    async fn box_unlock_is_taken_with_an_unlocked_entry() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, true);
        f.provider.set_box_lock("m1", false);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (false, false));
        let entries = lock_entries(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Unlocked);
        assert_eq!(
            entries[0].changes,
            Some(domain::Changes::diff([(
                "locked",
                domain::AuditValue::Bool(true),
                domain::AuditValue::Bool(false)
            )]))
        );
        assert!(pushes(&f).is_empty());
    }

    #[tokio::test]
    async fn stale_locked_remote_is_refreshed_without_entry() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, false);
        f.provider.set_box_lock("m1", true);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert!(lock_entries(&f).is_empty());
        assert!(pushes(&f).is_empty());
    }

    #[tokio::test]
    async fn server_lock_is_pushed_to_the_box() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, false);
        f.pass().await;
        assert_eq!(pushes(&f), ["set_locked m1 true"]);
        assert_eq!(f.mails.lock(id), (true, true));
        assert!(lock_entries(&f).is_empty());
    }

    #[tokio::test]
    async fn server_unlock_is_pushed_to_the_box() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.provider.set_box_lock("m1", true);
        f.mails.set_lock(id, false, true);
        f.pass().await;
        assert_eq!(pushes(&f), ["set_locked m1 false"]);
        assert_eq!(f.mails.lock(id), (false, false));
        assert!(lock_entries(&f).is_empty());
    }

    #[tokio::test]
    async fn dry_run_does_not_hold_the_push_back() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, false);
        f.settings.store_mode(Mode::DryRun);
        f.pass().await;
        assert_eq!(pushes(&f), ["set_locked m1 true"]);
        assert_eq!(f.mails.lock(id), (true, true));
    }

    #[tokio::test]
    async fn dry_run_still_takes_the_box_change() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.settings.store_mode(Mode::DryRun);
        f.provider.set_box_lock("m1", true);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert_eq!(lock_entries(&f).len(), 1);
    }

    #[tokio::test]
    async fn cut_listing_never_unlocks() {
        let f = with_stored(&["m1", "m2"]).await;
        let (m1, m2) = (mail_id(&f, "m1"), mail_id(&f, "m2"));
        f.mails.set_lock(m1, true, true);
        f.provider.set_box_lock("m2", true);
        f.provider.cut_locked_ids();
        f.pass().await;
        // Absent from the cut listing: untouched, unlike what is to be sent.
        assert_eq!(f.mails.lock(m1), (true, true));
        // Listed: still handled.
        assert_eq!(f.mails.lock(m2), (true, true));
        assert_eq!(lock_entries(&f).len(), 1);
        assert!(pushes(&f).is_empty());
    }

    #[tokio::test]
    async fn a_cut_listing_does_not_hold_back_what_is_to_be_sent() {
        for ours in [true, false] {
            let f = with_stored(&["m1"]).await;
            let id = mail_id(&f, "m1");
            f.mails.set_lock(id, ours, !ours);
            f.provider.cut_locked_ids();
            f.pass().await;
            assert_eq!(pushes(&f), [format!("set_locked m1 {ours}")]);
            assert_eq!(f.mails.lock(id), (ours, ours));
        }
    }

    // Lock mirror: a locked mail absent from the lock listing is located
    // before its absence is read as an unlock.

    #[tokio::test]
    async fn absent_locked_row_located_not_found_marks_gone() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, true);
        f.provider.remove_from_box("m1");
        f.pass().await;
        assert_eq!(row(&f, id).gone_since, Some(t0()));
        assert_eq!(f.mails.lock(id), (true, true));
        assert!(lock_entries(&f).is_empty());
        assert_eq!(locates(&f), ["locate m1"]);
    }

    #[tokio::test]
    async fn absent_locked_row_found_unlocks_as_before() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, true);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (false, false));
        assert_eq!(row(&f, id).gone_since, None);
        let entries = lock_entries(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Unlocked);
        assert_eq!(locates(&f), ["locate m1"]);
    }

    #[tokio::test]
    async fn found_in_trash_still_unlocks() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, true);
        f.provider.set_box_location("m1", Location::Trash);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (false, false));
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(lock_entries(&f).len(), 1);
    }

    #[tokio::test]
    async fn locate_failed_skips_and_flags() {
        capture_warnings();
        let f = with_stored(&["m1", "m2"]).await;
        let (m1, m2) = (mail_id(&f, "m1"), mail_id(&f, "m2"));
        f.mails.set_lock(m1, true, true);
        f.mails.set_lock(m2, true, true);
        f.provider.fail_on("locate m1", failed());
        let report = f.pass().await;
        assert!(report.locks_failed);
        assert_eq!(f.mails.lock(m1), (true, true));
        assert_eq!(row(&f, m1).gone_since, None);
        assert_eq!(f.mails.lock(m2), (false, false));
        let logs = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
        assert!(logs.contains("lock_locate_failed"), "{logs}");
        assert!(!logs.contains("m1"), "no mail id in the log: {logs}");
    }

    #[tokio::test]
    async fn locate_unavailable_ends_mirror() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, true);
        f.provider.fail_on("locate", unavailable(None));
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(last_error(&f).as_deref(), Some("provider_unavailable"));
    }

    #[tokio::test]
    async fn locate_capped_at_fifty() {
        let ids: Vec<String> = (0..51).map(|i| format!("m{i:02}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let f = with_stored(&refs).await;
        for id in &refs {
            f.mails.set_lock(mail_id(&f, id), true, true);
        }
        f.pass().await;
        assert_eq!(locates(&f).len(), 50);
        let still_locked = refs
            .iter()
            .filter(|id| f.mails.lock(mail_id(&f, id)) == (true, true))
            .count();
        assert_eq!(still_locked, 1);
    }

    #[tokio::test]
    async fn cut_listing_never_locates() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, true);
        f.provider.remove_from_box("m1");
        f.provider.cut_locked_ids();
        f.pass().await;
        assert!(locates(&f).is_empty());
        assert_eq!(f.mails.lock(id), (true, true));
        assert_eq!(row(&f, id).gone_since, None);
    }

    #[tokio::test]
    async fn box_lock_still_taken_without_locate() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.provider.set_box_lock("m1", true);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert!(locates(&f).is_empty());
    }

    thread_local! {
        pub(crate) static LOGS: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Writes the log lines of the current thread into `LOGS`, so that a
    /// test reads only its own, whatever runs in parallel.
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

    /// Installs, once, a global subscriber that keeps warnings per thread:
    /// a scoped one would lose the callsites other tests cached while no
    /// subscriber was set.
    pub(crate) fn capture_warnings() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_writer(ThreadLogs)
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .finish();
            tracing::subscriber::set_global_default(subscriber).unwrap();
        });
        LOGS.with(|logs| logs.borrow_mut().clear());
    }

    #[tokio::test]
    async fn cut_listing_is_logged_by_code_only() {
        capture_warnings();
        let f = with_stored(&["lockmail7"]).await;
        f.provider.set_box_lock("lockmail7", true);
        f.provider.cut_locked_ids();
        f.pass().await;
        let logs = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
        assert!(logs.contains("lock_listing_cut"), "{logs}");
        assert!(!logs.contains("lockmail7"), "no mail id in the log: {logs}");
        assert!(
            !logs.contains("example.test"),
            "no address in the log: {logs}"
        );
    }

    #[tokio::test]
    async fn locked_ids_failure_records_locks_failed() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, false);
        f.provider.fail_on("locked_ids", failed());
        let report = f.pass().await;
        assert!(report.locks_failed);
        assert_eq!(f.mails.lock(id), (true, false));
        assert_eq!(last_error(&f).as_deref(), Some("locks_failed"));
    }

    #[tokio::test]
    async fn locked_ids_unavailable_ends_the_pass() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, false);
        f.provider.fail_on("locked_ids", unavailable(None));
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, false));
        assert_eq!(last_error(&f).as_deref(), Some("provider_unavailable"));
    }

    #[tokio::test]
    async fn locked_ids_reconnect_marks_the_account() {
        let f = with_stored(&["m1"]).await;
        f.provider.fail_on("locked_ids", reconnect());
        f.pass().await;
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.status, AccountStatus::NeedsReconnect);
        assert_eq!(f.reconnect_entries().len(), 1);
    }

    #[tokio::test]
    async fn push_reconnect_marks_the_account() {
        let f = with_stored(&["m1"]).await;
        f.mails.set_lock(mail_id(&f, "m1"), true, false);
        f.provider.fail_on("set_locked", reconnect());
        f.pass().await;
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.status, AccountStatus::NeedsReconnect);
        assert_eq!(f.reconnect_entries().len(), 1);
    }

    #[tokio::test]
    async fn push_failure_continues_with_the_next_mail() {
        let f = with_stored(&["m1", "m2"]).await;
        let (m1, m2) = (mail_id(&f, "m1"), mail_id(&f, "m2"));
        f.mails.set_lock(m1, true, false);
        f.mails.set_lock(m2, true, false);
        f.provider.fail_on("set_locked m1", failed());
        let report = f.pass().await;
        assert!(report.locks_failed);
        assert_eq!(f.mails.lock(m1), (true, false));
        assert_eq!(f.mails.lock(m2), (true, true));
        assert_eq!(last_error(&f).as_deref(), Some("locks_failed"));
    }

    #[tokio::test]
    async fn push_not_found_is_not_a_failure() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, false);
        f.provider
            .fail_on("set_locked", MailProviderError::NotFound);
        let report = f.pass().await;
        assert!(!report.locks_failed);
        assert_ne!(last_error(&f).as_deref(), Some("locks_failed"));
        assert_eq!(f.mails.lock(id), (true, false));
        assert!(lock_entries(&f).is_empty());
    }

    #[tokio::test]
    async fn stop_during_the_mirror_cuts_the_pass() {
        /// Raised once the first push went out.
        struct StopAfterPush(Arc<FakeMailProvider>);
        impl StopSignal for StopAfterPush {
            fn stopped(&self) -> bool {
                self.0.calls().iter().any(|c| c.starts_with("set_locked"))
            }
        }

        let f = with_stored(&["m1", "m2"]).await;
        f.mails.set_lock(mail_id(&f, "m1"), true, false);
        f.mails.set_lock(mail_id(&f, "m2"), true, false);
        let before = f.accounts.synced(f.id());
        f.clock.set(t0() + TimeDelta::hours(1));
        let stop = StopAfterPush(f.provider.clone());
        let report = SyncAccount::new(f.deps.clone())
            .execute(&f.account, PassKind::Incremental, None, &stop)
            .await
            .unwrap();
        assert!(!report.locks_failed);
        assert_eq!(pushes(&f).len(), 1);
        // A cut pass is not recorded.
        assert_eq!(f.accounts.synced(f.id()), before);
    }

    #[tokio::test]
    async fn push_unavailable_ends_the_pass() {
        let f = with_stored(&["m1", "m2"]).await;
        f.mails.set_lock(mail_id(&f, "m1"), true, false);
        f.mails.set_lock(mail_id(&f, "m2"), true, false);
        f.provider.fail_on("set_locked", unavailable(None));
        f.pass().await;
        assert_eq!(pushes(&f).len(), 1);
        assert_eq!(last_error(&f).as_deref(), Some("provider_unavailable"));
    }

    #[tokio::test]
    async fn a_row_changed_after_it_was_read_is_left_to_the_next_pass() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.provider.set_box_lock("m1", true);
        // The user locks the mail after the mirror read the row.
        f.mails.change_lock_after_read(id, true, false);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, false));
        assert!(lock_entries(&f).is_empty());
        // The next pass sees the user's lock agree with the box.
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert!(lock_entries(&f).is_empty());
    }

    #[tokio::test]
    async fn a_row_changed_before_its_push_is_left_to_the_next_pass() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails.set_lock(id, true, false);
        // The user unlocks the mail after the mirror read the row.
        f.mails.change_lock_after_read(id, false, false);
        f.pass().await;
        assert!(pushes(&f).is_empty());
        assert_eq!(f.mails.lock(id), (false, false));
        assert!(lock_entries(&f).is_empty());
    }

    #[tokio::test]
    async fn a_trash_row_whose_two_locks_agree_is_ignored() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.mails
            .record_action(
                id,
                ports::ActionResult {
                    status: ActionStatus::Applied,
                    location: Location::Trash,
                    provider_id: pid("m1"),
                    review: None,
                    at: t0(),
                },
                None,
            )
            .await
            .unwrap();
        f.provider.set_box_lock("m1", true);
        f.pass().await;
        assert_eq!(f.mails.lock(id), (false, false));
        assert!(lock_entries(&f).is_empty());
    }

    #[tokio::test]
    async fn unknown_box_id_is_ignored() {
        let f = with_stored(&["m1"]).await;
        // In the box's lock listing but not stored (not indexed yet).
        f.add("zz", Location::Archive, t0() - days(10));
        f.provider.set_box_lock("zz", true);
        let report = f.pass().await;
        assert!(!report.locks_failed);
        assert!(lock_entries(&f).is_empty());
        assert!(pushes(&f).is_empty());
        assert_eq!(f.mails.rows().len(), 1);
    }

    #[tokio::test]
    async fn mail_stored_this_pass_needs_no_write() {
        let f = fixture();
        let mut locked = mail("m1", Location::Inbox, t0() - days(10));
        locked.meta.locked = true;
        f.provider.insert(locked);
        f.pass().await;
        assert_eq!(f.mails.lock(mail_id(&f, "m1")), (true, true));
        assert!(lock_entries(&f).is_empty());
        assert!(pushes(&f).is_empty());
    }

    #[tokio::test]
    async fn duplicate_box_ids_handled_once() {
        let f = with_stored(&["m1"]).await;
        let id = mail_id(&f, "m1");
        f.provider.set_box_lock("m1", true);
        f.provider.duplicate_locked_ids();
        f.pass().await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert_eq!(lock_entries(&f).len(), 1);
    }

    #[tokio::test]
    async fn deleted_lock_label_unlocks_from_the_box() {
        let f = with_stored(&["m1", "m2"]).await;
        let (m1, m2) = (mail_id(&f, "m1"), mail_id(&f, "m2"));
        f.mails.set_lock(m1, true, true);
        f.mails.set_lock(m2, true, true);
        // The label is gone: the complete listing is empty.
        f.pass().await;
        assert_eq!(f.mails.lock(m1), (false, false));
        assert_eq!(f.mails.lock(m2), (false, false));
        let entries = lock_entries(&f);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.action == AuditAction::Unlocked));
    }

    #[tokio::test]
    async fn ended_or_cut_pass_skips_the_mirror() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("list Inbox", unavailable(None));
        f.pass().await;
        assert!(!f.calls().iter().any(|c| c == "locked_ids"));

        let stop = StopFlag::new();
        stop.stop();
        f.pass_with(&stop).await;
        assert!(!f.calls().iter().any(|c| c == "locked_ids"));
    }

    #[tokio::test]
    async fn mails_failed_wins_over_locks_failed() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(10));
        f.provider.fail_on("fetch", failed());
        f.provider.fail_on("locked_ids", failed());
        f.pass().await;
        assert!(f.calls().iter().any(|c| c == "locked_ids"));
        assert_eq!(last_error(&f).as_deref(), Some("mails_failed"));
    }

    #[tokio::test]
    async fn locks_failed_wins_over_classifier_paused() {
        let f = fixture();
        f.add("m1", Location::Inbox, t0() - days(1));
        f.classifier.push(classifier_unavailable());
        f.provider.fail_on("locked_ids", failed());
        let report = f.pass().await;
        assert_eq!(report.deferred, 1);
        assert_eq!(last_error(&f).as_deref(), Some("locks_failed"));
    }

    // Reconciliation.

    use crate::testing::MailNow;

    pub(crate) fn hours(n: i64) -> TimeDelta {
        TimeDelta::hours(n)
    }

    /// Both folders fully indexed: incremental listings over the last 2
    /// days, absence concluded from `t0 - 2 days + 1 h`.
    pub(crate) async fn reconciling() -> Fixture {
        let f = fixture();
        f.complete().await;
        f
    }

    /// Stores `id` as already indexed and unread, and puts it unread in
    /// the box at the same place.
    pub(crate) async fn seed(
        f: &Fixture,
        id: &str,
        location: Location,
        received_at: DateTime<Utc>,
    ) -> MailId {
        seed_with(f, id, location, received_at, Some(false), None).await
    }

    pub(crate) async fn seed_with(
        f: &Fixture,
        id: &str,
        location: Location,
        received_at: DateTime<Utc>,
        is_read: Option<bool>,
        status: Option<ActionStatus>,
    ) -> MailId {
        seed_keyed(f, id, location, received_at, is_read, status, None).await
    }

    /// [`seed_with`] with a message key, stored and in the box.
    pub(crate) async fn seed_keyed(
        f: &Fixture,
        id: &str,
        location: Location,
        received_at: DateTime<Utc>,
        is_read: Option<bool>,
        status: Option<ActionStatus>,
        key: Option<domain::MessageKey>,
    ) -> MailId {
        let mut fetched = mail(id, location.clone(), received_at);
        fetched.message_key = key;
        fetched.meta.is_read = Some(false);
        fetched.meta.account = f.id();
        f.provider.insert(fetched.clone());
        fetched.meta.is_read = is_read;
        let new = ports::NewMail {
            meta: fetched.meta,
            message_key: fetched.message_key,
            body: fetched.body,
            source: location.clone(),
            category: None,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::NotAsked,
            ai_tried_at: None,
            action: status.map(|_| PlannedAction::Archive),
            action_status: status,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        };
        let ports::Inserted::Stored(id) = f.mails.insert(new, None).await.unwrap() else {
            panic!("not stored");
        };
        id
    }

    pub(crate) fn row(f: &Fixture, id: MailId) -> MailNow {
        f.mails.now(id).expect("stored")
    }

    /// The `moved` and `rescued` entries.
    pub(crate) fn moves(f: &Fixture) -> Vec<AuditEntry> {
        f.mails
            .audit()
            .into_iter()
            .filter(|e| matches!(e.action, AuditAction::Moved | AuditAction::Rescued))
            .collect()
    }

    fn locates(f: &Fixture) -> Vec<String> {
        f.calls()
            .into_iter()
            .filter(|c| c.starts_with("locate"))
            .collect()
    }

    pub(crate) fn location_change(from: &str, to: &str) -> Option<domain::Changes> {
        Some(domain::Changes::diff([(
            "location",
            domain::AuditValue::from(from),
            domain::AuditValue::from(to),
        )]))
    }

    #[tokio::test]
    async fn box_move_to_junk_is_audited_as_mailbox() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.set_box_location("m1", Location::Junk);
        let report = f.pass().await;
        assert_eq!(row(&f, id).location, Location::Junk);
        assert_eq!(row(&f, id).review, None);
        assert_eq!(
            report.reconciled,
            ReconcileCounts {
                moved: 1,
                ..ReconcileCounts::default()
            }
        );
        let entries = moves(&f);
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.action, AuditAction::Moved);
        assert_eq!(entry.actor.kind, domain::ActorKind::Mailbox);
        assert_eq!(entry.actor.id, Some(f.id().get().to_string()));
        assert_eq!(entry.actor.label.as_deref(), Some("me@example.test"));
        assert_eq!(entry.resource, Resource::Mail);
        assert_eq!(entry.resource_id, Some(id.to_string()));
        assert_eq!(entry.resource_label.as_deref(), Some("Invented subject"));
        assert_eq!(entry.account_id, Some(f.id()));
        assert_eq!(entry.changes, location_change("inbox", "junk"));
        assert!(locates(&f).is_empty());
    }

    #[tokio::test]
    async fn box_rescue_sets_rescued() {
        let f = reconciling().await;
        let rescued = seed(&f, "m1", Location::Junk, t0() - hours(1)).await;
        let control = seed(&f, "m2", Location::Junk, t0() - hours(2)).await;
        f.provider.set_box_location("m1", Location::Inbox);
        f.pass().await;
        assert_eq!(row(&f, rescued).location, Location::Inbox);
        assert_eq!(row(&f, rescued).review, Some(domain::Review::Rescued));
        assert_eq!(row(&f, control).location, Location::Junk);
        assert_eq!(row(&f, control).review, None);
        let entries = moves(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Rescued);
        assert_eq!(entries[0].resource_id, Some(rescued.to_string()));
        assert_eq!(entries[0].changes, location_change("junk", "inbox"));
    }

    #[tokio::test]
    async fn box_read_updates_without_audit() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.set_box_read("m1", true);
        let report = f.pass().await;
        assert_eq!(row(&f, id).is_read, Some(true));
        assert!(f.mails.audit().is_empty());
        assert_eq!(
            report.reconciled,
            ReconcileCounts {
                read: 1,
                ..ReconcileCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn unknown_box_read_state_keeps_the_stored_one() {
        let f = reconciling().await;
        // Stored unread, read in the box, but the listing cannot tell.
        let known = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.set_box_read("m1", true);
        f.provider.set_box_read_unknown("m1");
        // Stored without a read state: not learned from an unknown one.
        let unknown = seed_with(&f, "m2", Location::Inbox, t0() - hours(1), None, None).await;
        f.provider.set_box_read_unknown("m2");
        let report = f.pass().await;
        assert_eq!(row(&f, known).is_read, Some(false));
        assert_eq!(row(&f, unknown).is_read, None);
        assert_eq!(report.reconciled, ReconcileCounts::default());
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn unknown_read_state_is_written_not_counted() {
        let f = reconciling().await;
        let id = seed_with(&f, "m1", Location::Inbox, t0() - hours(1), None, None).await;
        let report = f.pass().await;
        assert_eq!(row(&f, id).is_read, Some(false));
        assert_eq!(report.reconciled, ReconcileCounts::default());
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn archived_in_box_is_located() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.set_box_location("m1", Location::Archive);
        let report = f.pass().await;
        assert_eq!(locates(&f), ["locate m1"]);
        assert_eq!(row(&f, id).location, Location::Archive);
        assert_eq!(row(&f, id).gone_since, None);
        let entries = moves(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Moved);
        assert_eq!(entries[0].actor.kind, domain::ActorKind::Mailbox);
        assert_eq!(entries[0].changes, location_change("inbox", "archive"));
        assert_eq!(report.reconciled.moved, 1);
    }

    #[tokio::test]
    async fn filed_in_box_is_a_folder() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Junk, t0() - hours(1)).await;
        let folder = Location::Folder(FolderPath::parse("Work/2026").unwrap());
        f.provider.set_box_location("m1", folder.clone());
        f.pass().await;
        assert_eq!(locates(&f), ["locate m1"]);
        assert_eq!(row(&f, id).location, folder);
        let entries = moves(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Moved);
        assert_eq!(
            entries[0].changes,
            Some(domain::Changes::diff([
                (
                    "location",
                    domain::AuditValue::from("junk"),
                    domain::AuditValue::from("folder"),
                ),
                (
                    "folder_path",
                    domain::AuditValue::Null,
                    domain::AuditValue::from("Work/2026"),
                ),
            ]))
        );
    }

    #[tokio::test]
    async fn back_from_a_folder_is_audited_with_its_path() {
        let f = reconciling().await;
        let folder = Location::Folder(FolderPath::parse("Work").unwrap());
        // Stored in a folder, listed in the inbox again.
        let id = seed(&f, "m1", folder, t0() - days(20)).await;
        let mut moved = mail("m1", Location::Inbox, t0() - hours(1));
        moved.meta.is_read = Some(false);
        f.provider.remove_from_box("m1");
        f.provider.insert(moved);
        f.pass().await;
        assert_eq!(row(&f, id).location, Location::Inbox);
        let entries = moves(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].changes,
            Some(domain::Changes::diff([
                (
                    "location",
                    domain::AuditValue::from("folder"),
                    domain::AuditValue::from("inbox"),
                ),
                (
                    "folder_path",
                    domain::AuditValue::from("Work"),
                    domain::AuditValue::Null,
                ),
            ]))
        );
    }

    #[tokio::test]
    async fn deleted_in_box_marks_gone_once() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.remove_from_box("m1");
        let report = f.pass().await;
        assert_eq!(locates(&f), ["locate m1"]);
        assert_eq!(row(&f, id).gone_since, Some(t0()));
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert!(f.mails.audit().is_empty());
        assert_eq!(
            report.reconciled,
            ReconcileCounts {
                gone: 1,
                ..ReconcileCounts::default()
            }
        );

        let report = f.pass().await;
        assert_eq!(locates(&f).len(), 1);
        assert_eq!(row(&f, id).gone_since, Some(t0()));
        assert_eq!(report.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn gone_mail_listed_again_comes_back() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.remove_from_box("m1");
        f.pass().await;
        assert!(row(&f, id).gone_since.is_some());

        f.provider
            .insert(mail("m1", Location::Inbox, t0() - hours(1)));
        let report = f.pass().await;
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert!(f.mails.audit().is_empty());
        assert_eq!(
            report.reconciled,
            ReconcileCounts {
                back: 1,
                ..ReconcileCounts::default()
            }
        );
        // Listed, not located again.
        assert_eq!(locates(&f).len(), 1);
    }

    #[tokio::test]
    async fn stale_locate_answer_changes_nothing() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        // The listing misses the mail, `locate` finds it in the inbox:
        // the box's copy carries an older date than the listing reaches.
        f.provider.remove_from_box("m1");
        f.provider
            .insert(mail("m1", Location::Inbox, t0() - days(5)));
        let report = f.pass().await;
        assert_eq!(locates(&f), ["locate m1"]);
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert_eq!(row(&f, id).gone_since, None);
        assert!(f.mails.audit().is_empty());
        assert_eq!(report.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn claude_move_after_listing_wins() {
        // Mailbot `tests/test_stale_listings.py`: the touched row keeps
        // the server's state, an untouched one of the same listing takes
        // the box's.
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        let untouched = seed(&f, "m2", Location::Inbox, t0() - hours(2)).await;
        f.provider.set_box_location("m1", Location::Junk);
        f.provider.set_box_read("m1", true);
        f.provider.set_box_read("m2", true);
        // `reconcile_from` is `t0`: the server archives the mail after the
        // listings, before the reconciliation writes.
        f.mails
            .touch_after_read(id, Location::Archive, t0() + TimeDelta::seconds(1));
        let report = f.pass().await;
        assert_eq!(row(&f, id).location, Location::Archive);
        assert_eq!(row(&f, id).is_read, Some(false));
        assert!(moves(&f).is_empty());
        assert_eq!(row(&f, untouched).is_read, Some(true));
        assert_eq!(
            report.reconciled,
            ReconcileCounts {
                read: 1,
                ..ReconcileCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn locked_mail_deleted_in_box_is_not_unlocked() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.mails.set_lock(id, true, true);
        f.provider.remove_from_box("m1");
        f.pass().await;
        // Marked gone by the reconciliation, then skipped by the mirror.
        assert_eq!(row(&f, id).gone_since, Some(t0()));
        assert_eq!(f.mails.lock(id), (true, true));
        assert!(lock_entries(&f).is_empty());
        assert!(f.calls().iter().any(|c| c == "locked_ids"));
    }

    #[tokio::test]
    async fn pending_row_is_untouched() {
        let f = reconciling().await;
        let moved = seed_with(
            &f,
            "p1",
            Location::Inbox,
            t0() - hours(1),
            Some(false),
            Some(ActionStatus::Pending),
        )
        .await;
        let deleted = seed_with(
            &f,
            "p2",
            Location::Inbox,
            t0() - hours(2),
            Some(false),
            Some(ActionStatus::Pending),
        )
        .await;
        f.provider.set_box_location("p1", Location::Junk);
        f.provider.set_box_read("p1", true);
        f.provider.remove_from_box("p2");
        let report = f.pass().await;
        assert_eq!(row(&f, moved).location, Location::Inbox);
        assert_eq!(row(&f, moved).is_read, Some(false));
        assert_eq!(row(&f, deleted).gone_since, None);
        assert!(locates(&f).is_empty());
        assert!(f.mails.audit().is_empty());
        assert_eq!(report.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn cut_listing_locates_nothing_but_updates_listed() {
        let f = reconciling().await;
        let mut ids = Vec::new();
        // One more than an incremental listing holds once `c0` is gone.
        for i in 0..502 {
            let id = seed(
                &f,
                &format!("c{i}"),
                Location::Inbox,
                t0() - TimeDelta::minutes(i + 1),
            )
            .await;
            ids.push(id);
        }
        f.provider.remove_from_box("c0");
        f.provider.set_box_read("c1", true);
        let report = f.pass().await;
        assert!(locates(&f).is_empty());
        assert_eq!(row(&f, ids[0]).gone_since, None);
        assert_eq!(row(&f, ids[1]).is_read, Some(true));
        assert_eq!(report.reconciled.read, 1);
        assert_eq!(report.reconciled.gone, 0);
    }

    #[tokio::test]
    async fn old_absent_row_is_not_located() {
        let f = reconciling().await;
        // `covered_since` is `t0 - 2 days + 1 h`.
        let covered = t0() - days(2) + hours(1);
        let old = seed(&f, "old", Location::Inbox, covered - TimeDelta::minutes(1)).await;
        let edge = seed(&f, "edge", Location::Inbox, covered).await;
        f.provider.remove_from_box("old");
        f.provider.remove_from_box("edge");
        f.pass().await;
        assert_eq!(locates(&f), ["locate edge"]);
        assert_eq!(row(&f, old).gone_since, None);
        assert_eq!(row(&f, edge).gone_since, Some(t0()));
    }

    #[tokio::test]
    async fn locate_is_capped_per_pass() {
        let f = reconciling().await;
        let mut ids = Vec::new();
        for i in 0..105 {
            let name = format!("a{i}");
            ids.push(seed(&f, &name, Location::Inbox, t0() - TimeDelta::minutes(i + 1)).await);
            f.provider.set_box_location(&name, Location::Archive);
        }
        let report = f.pass().await;
        assert_eq!(locates(&f).len(), 100);
        assert_eq!(report.reconciled.moved, 100);
        assert_eq!(report.reconciled.locate_deferred, 5);
        // The newest first.
        assert!(
            ids[..100]
                .iter()
                .all(|id| row(&f, *id).location == Location::Archive)
        );
        assert!(
            ids[100..]
                .iter()
                .all(|id| row(&f, *id).location == Location::Inbox)
        );

        let report = f.pass().await;
        assert_eq!(locates(&f).len(), 105);
        assert_eq!(report.reconciled.moved, 5);
        assert_eq!(report.reconciled.locate_deferred, 0);
        assert!(
            ids.iter()
                .all(|id| row(&f, *id).location == Location::Archive)
        );
    }

    #[tokio::test]
    async fn locate_unavailable_ends_the_pass() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.set_box_location("m1", Location::Archive);
        f.add("new", Location::Inbox, t0() - hours(2));
        f.provider.fail_on("locate", unavailable(None));
        f.pass().await;
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert_eq!(last_error(&f).as_deref(), Some("provider_unavailable"));
        // Nothing indexed after the end.
        assert_eq!(f.fetches(), 0);
    }

    #[tokio::test]
    async fn locate_reconnect_marks_the_account() {
        let f = reconciling().await;
        seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.remove_from_box("m1");
        f.provider.fail_on("locate", reconnect());
        f.pass().await;
        let account = f.accounts.get(f.id()).await.unwrap().unwrap();
        assert_eq!(account.status, AccountStatus::NeedsReconnect);
        assert_eq!(f.reconnect_entries().len(), 1);
    }

    #[tokio::test]
    async fn locate_failure_goes_on_without_last_error() {
        capture_warnings();
        let f = reconciling().await;
        let failing = seed(&f, "lostmail3", Location::Inbox, t0() - hours(1)).await;
        let next = seed(&f, "m2", Location::Inbox, t0() - hours(2)).await;
        f.provider.set_box_location("lostmail3", Location::Archive);
        f.provider.set_box_location("m2", Location::Archive);
        f.provider.fail_on("locate lostmail3", failed());
        let report = f.pass().await;
        assert_eq!(row(&f, failing).location, Location::Inbox);
        assert_eq!(row(&f, next).location, Location::Archive);
        assert_eq!(report.reconciled.locate_failed, 1);
        assert_eq!(report.reconciled.moved, 1);
        assert_eq!(last_error(&f), None);
        let logs = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
        assert!(logs.contains("reconcile_locate_failed"), "{logs}");
        assert!(!logs.contains("lostmail3"), "no mail id in the log: {logs}");
        assert!(
            !logs.contains("example.test"),
            "no address in the log: {logs}"
        );

        // Still a candidate on the next pass.
        f.pass().await;
        assert_eq!(row(&f, failing).location, Location::Archive);
    }

    #[tokio::test]
    async fn reconciliation_runs_before_indexing() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.set_box_location("m1", Location::Junk);
        f.add("new", Location::Inbox, t0() - hours(2));
        f.classifier.push(answer("work", 0));
        // What the stored row says when indexing fetches the new mail.
        let at_fetch = Arc::new(Mutex::new(None));
        let (mails, seen) = (f.mails.clone(), at_fetch.clone());
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            *seen.lock().unwrap() = mails.now(id).map(|now| now.location);
        }));
        let report = f.pass().await;
        assert_eq!(row(&f, id).location, Location::Junk);
        assert_eq!(report.processed, 1);
        assert_eq!(f.fetches(), 1);
        assert_eq!(f.stored().iter().filter(|s| s.as_str() == "new").count(), 1);
        // The move was written before the new mail was taken.
        assert_eq!(*at_fetch.lock().unwrap(), Some(Location::Junk));
        assert_eq!(moves(&f).len(), 1);
    }

    #[tokio::test]
    async fn dry_run_reconciles_the_same() {
        let f = reconciling().await;
        f.settings.store_mode(Mode::DryRun);
        let junk = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        let archived = seed(&f, "m2", Location::Inbox, t0() - hours(2)).await;
        let read = seed(&f, "m3", Location::Inbox, t0() - hours(3)).await;
        let deleted = seed(&f, "m4", Location::Inbox, t0() - hours(4)).await;
        f.provider.set_box_location("m1", Location::Junk);
        f.provider.set_box_location("m2", Location::Archive);
        f.provider.set_box_read("m3", true);
        f.provider.remove_from_box("m4");
        let report = f.pass().await;
        assert_eq!(row(&f, junk).location, Location::Junk);
        assert_eq!(row(&f, archived).location, Location::Archive);
        assert_eq!(row(&f, read).is_read, Some(true));
        assert_eq!(row(&f, deleted).gone_since, Some(t0()));
        assert_eq!(moves(&f).len(), 2);
        assert_eq!(
            report.reconciled,
            ReconcileCounts {
                moved: 2,
                read: 1,
                gone: 1,
                ..ReconcileCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn stop_during_reconciliation_cuts_the_pass() {
        /// Raised once the first `locate` went out.
        struct StopAfterLocate(Arc<FakeMailProvider>);
        impl StopSignal for StopAfterLocate {
            fn stopped(&self) -> bool {
                self.0.calls().iter().any(|c| c.starts_with("locate"))
            }
        }

        let f = reconciling().await;
        let first = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        let second = seed(&f, "m2", Location::Inbox, t0() - hours(2)).await;
        f.provider.set_box_location("m1", Location::Archive);
        f.provider.set_box_location("m2", Location::Archive);
        f.add("new", Location::Inbox, t0() - hours(3));
        f.classifier.push(answer("work", 0));
        let before = f.accounts.synced(f.id());
        f.clock.set(t0() + TimeDelta::hours(1));
        let stop = StopAfterLocate(f.provider.clone());
        let report = SyncAccount::new(f.deps.clone())
            .execute(&f.account, PassKind::Incremental, None, &stop)
            .await
            .unwrap();
        assert_eq!(locates(&f), ["locate m1"]);
        assert_eq!(row(&f, first).location, Location::Archive);
        assert_eq!(row(&f, second).location, Location::Inbox);
        assert_eq!(report.reconciled.moved, 1);
        // Nothing indexed, no lock mirror, not recorded.
        assert_eq!(f.fetches(), 0);
        assert!(!f.calls().iter().any(|c| c == "locked_ids"));
        assert_eq!(f.accounts.synced(f.id()), before);
    }

    // The Sent folder.

    fn full_inventory() -> PassKind {
        PassKind::Full {
            started_at: None,
            phase: FullPhase::Inventory,
            classify: false,
            sync_labels: false,
            label_after: None,
        }
    }

    fn full_label_check(classify: bool) -> PassKind {
        let started = t0() - hours(1);
        PassKind::Full {
            started_at: Some(started),
            phase: FullPhase::LabelCheck,
            classify,
            sync_labels: false,
            label_after: None,
        }
    }

    async fn full_pass(f: &Fixture, kind: PassKind) -> PassReport {
        SyncAccount::new(f.deps.clone())
            .execute(&f.account, kind, None, &StopFlag::new())
            .await
            .unwrap()
    }

    fn position(f: &Fixture, prefix: &str) -> usize {
        f.calls()
            .iter()
            .position(|c| c.starts_with(prefix))
            .unwrap_or_else(|| panic!("no call {prefix}: {:?}", f.calls()))
    }

    #[tokio::test]
    async fn pass_indexes_sent_mail_last() {
        let f = fixture();
        f.add("i", Location::Inbox, t0() - days(3));
        f.add("s", Location::Sent, t0() - days(4));
        f.classifier.push(answer("work", 0));
        let report = f.pass().await;
        assert_eq!(report.processed, 1);
        assert_eq!(report.sent, 1);
        assert_eq!(f.stored(), ["i", "s"]);
        assert!(position(&f, "fetch i") < position(&f, "list Sent"));
        let rows = f.mails.rows();
        let sent = rows
            .iter()
            .find(|(_, m, _)| m.meta.provider_id.as_str() == "s")
            .unwrap();
        assert_eq!(sent.1.source, Location::Sent);
        assert_eq!(f.state.state(f.id(), SyncFolder::Sent).days, 90);
    }

    #[tokio::test]
    async fn sent_listing_is_incremental_once_covered() {
        let f = fixture();
        f.complete().await;
        f.pass().await;
        assert_eq!(
            f.lists("Sent"),
            [format!("list Sent {} 500", t0() - days(2))]
        );
    }

    #[tokio::test]
    async fn sent_backlog_keeps_the_window_open() {
        let f = fixture_with(SyncPolicy {
            index_per_cycle: 2,
            ..crate::testing::sync_policy()
        });
        for i in 0..3 {
            f.add(&format!("s{i}"), Location::Sent, t0() - days(3 + i));
        }
        let report = f.pass().await;
        assert_eq!(report.sent, 2);
        assert!(report.backlog);
        assert_eq!(f.stored().len(), 2);
        assert_eq!(f.state.state(f.id(), SyncFolder::Sent).days, 0);
    }

    #[tokio::test]
    async fn sent_listing_reconnect_ends_the_pass_after_the_inbox() {
        let f = fixture();
        f.add("i", Location::Inbox, t0() - days(3));
        f.classifier.push(answer("work", 0));
        f.provider.fail_on("list Sent", reconnect());
        f.pass().await;
        assert_eq!(f.stored(), ["i"]);
        assert_marked(&f, "token_expired").await;
    }

    #[tokio::test]
    async fn sent_listing_unavailable_ends_the_pass_after_the_inbox() {
        let f = fixture();
        f.add("i", Location::Inbox, t0() - days(3));
        f.classifier.push(answer("work", 0));
        f.provider.fail_on("list Sent", unavailable(None));
        f.pass().await;
        assert_eq!(f.stored(), ["i"]);
        assert_eq!(last_error(&f).as_deref(), Some("provider_unavailable"));
    }

    #[tokio::test]
    async fn sent_listing_failure_is_logged_and_the_pass_goes_on() {
        capture_warnings();
        for error in [
            MailProviderError::NotFound,
            MailProviderError::Failed {
                detail: "invented failure".into(),
            },
        ] {
            let f = fixture();
            f.add("i", Location::Inbox, t0() - days(3));
            f.classifier.push(answer("work", 0));
            f.provider.fail_on("list Sent", error);
            f.pass().await;
            assert_eq!(f.stored(), ["i"]);
            assert_eq!(last_error(&f), None);
            assert_eq!(f.state.state(f.id(), SyncFolder::Sent).days, 0);
            let logs = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
            assert!(logs.contains("sync_sent_listing_failed"), "{logs}");
        }

        // A full run in its label check still checks the labels.
        let f = fixture();
        f.provider.fail_on("list Sent", MailProviderError::NotFound);
        f.add("i", Location::Inbox, t0() - days(3));
        f.classifier.push(answer("work", 0));
        let report = full_pass(&f, full_label_check(false)).await;
        let resync = report.resync.unwrap();
        assert_eq!(resync.status, ResyncStatus::Done);
        assert!(f.calls().iter().any(|c| c.starts_with("tagged")));
    }

    #[tokio::test]
    async fn stop_after_the_lock_mirror_does_not_list_sent() {
        let f = fixture();
        f.add("i", Location::Inbox, t0() - days(3));
        f.classifier.push(answer("work", 0));
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        *f.hooked.after_locked.lock().unwrap() = Some(Box::new(move || raised.stop()));
        f.pass_with(&stop).await;
        assert_eq!(f.stored(), ["i"]);
        assert!(f.lists("Sent").is_empty());
        // The pass was cut, so it is not recorded.
        assert_eq!(f.accounts.synced(f.id()).0, None);
    }

    #[tokio::test]
    async fn ended_or_cut_pass_does_not_list_sent() {
        let f = fixture();
        f.provider.fail_on("list Inbox", unavailable(None));
        f.pass().await;
        assert!(f.lists("Sent").is_empty());

        let f = fixture();
        f.add("i", Location::Inbox, t0() - days(3));
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || raised.stop()));
        f.pass_with(&stop).await;
        assert_eq!(f.fetches(), 1);
        assert!(f.lists("Sent").is_empty());
    }

    #[tokio::test]
    async fn sent_mail_is_stored_while_the_classifier_is_paused() {
        let f = fixture();
        f.pause_classifier().await;
        f.add("i", Location::Inbox, t0() - days(1));
        f.add("s", Location::Sent, t0() - days(1));
        let report = f.pass().await;
        assert_eq!(report.deferred, 1);
        assert_eq!(report.sent, 1);
        assert_eq!(f.stored(), ["s"]);
    }

    #[tokio::test]
    async fn sent_listing_is_not_reconciled() {
        let f = reconciling().await;
        let id = seed_with(&f, "s", Location::Sent, t0() - days(3), Some(true), None).await;
        let report = f.pass().await;
        assert_eq!(report.reconciled, ReconcileCounts::default());
        assert_eq!(report.sent, 0);
        let now = row(&f, id);
        assert_eq!(now.is_read, Some(true));
        assert_eq!(now.location, Location::Sent);
        assert_eq!(now.gone_since, None);
    }

    #[tokio::test]
    async fn full_pass_lists_sent_over_the_full_window() {
        let f = fixture();
        f.complete().await;
        full_pass(&f, full_inventory()).await;
        assert_eq!(
            f.lists("Sent"),
            [format!("list Sent {} 20000", t0() - days(90))]
        );
    }

    #[tokio::test]
    async fn self_sent_mail_is_left_to_the_inbox_pass() {
        let f = fixture();
        f.add("s", Location::Sent, t0() - days(3));
        let provider = f.provider.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            provider.set_box_location("s", Location::Inbox)
        }));
        let report = f.pass().await;
        assert_eq!(report.sent, 0);
        assert!(f.stored().is_empty());
    }

    #[tokio::test]
    async fn requested_resync_does_not_classify_sent_mails() {
        let f = reconciling().await;
        seed_with(&f, "s", Location::Sent, t0() - days(1), Some(true), None).await;
        let report = full_pass(&f, full_label_check(true)).await;
        assert!(f.classifier.requests().is_empty());
        let resync = report.resync.unwrap();
        assert_eq!(resync.status, ResyncStatus::Done);
        assert_eq!(resync.counts.labels.unclassified, 0);
        assert_eq!(resync.counts.labels.classified, 0);
    }
}
