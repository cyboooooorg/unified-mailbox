//! `InventoryReconcile`: the database follows the mailbox for every
//! stored mail, from the provider's full inventory.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, SecondsFormat, Utc};
use domain::{
    Account, Actor, AuditAction, AuditEntry, Details, Inventoried, InventoryComplete, Location,
    MessageKey, ProviderMailId, PruneState, PruneStatus, ReconcileStep, Resource, SystemTask,
    breaker, counts_for_breaker, inventory_step, is_plausible_received, received_ceiling,
    received_floor,
};
use ports::{MailProvider, MailProviderError, ReconcileRow, RepositoryError, StopSignal};
use tracing::{info, warn};

use super::account::error_code;
use super::reconcile::{ReconcileCounts, write};
use crate::Deps;

/// Most mails asked of the provider's inventory.
pub(crate) const INVENTORY_LIMIT: usize = 500_000;

/// Stored rows read and reconciled at a time.
const PAGE: usize = 1_000;

/// What one inventory reconciliation wrote, and what it could not
/// conclude.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InventoryCounts {
    pub(crate) reconciled: ReconcileCounts,
    /// The inventory was cut, or empty over stored mails: part of what a
    /// complete one concludes was skipped.
    pub(crate) cut: bool,
    /// The provider refused or failed the inventory: nothing was done.
    pub(crate) failed: bool,
    /// What the prune did.
    pub(crate) prune: PruneCounts,
    /// Stored reception dates below the plausible floor that were
    /// replaced by the provider's.
    pub(crate) dates_repaired: usize,
}

/// What the prune of one inventory reconciliation did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PruneCounts {
    /// Rows removed from the index.
    pub(crate) pruned: u64,
    /// Rows absent from the inventory and not removed: marked gone by
    /// this run, gone for less than [`domain::PRUNE_DELAY`], or kept by a
    /// guard (touched since the inventory was asked for).
    pub(crate) waiting: u64,
    /// The breaker tripped: nothing was marked gone or removed.
    pub(crate) suspended: bool,
}

/// How the inventory reconciliation ended.
pub(crate) enum InventoryOutcome {
    Done(InventoryCounts),
    /// The provider ended the pass (`Reconnect` or `Unavailable`).
    Ended(MailProviderError, InventoryCounts),
    /// The stop was raised before the reconciliation was done.
    Cut(InventoryCounts),
}

/// The inventory's entries, indexed by provider id (the first entry wins)
/// and by message key, which several mails may share: both copies of a
/// mail sent to oneself carry the same one.
struct InventoryIndex<'a> {
    mails: &'a [Inventoried],
    by_id: HashMap<&'a ProviderMailId, usize>,
    /// The entries of each key, in the inventory's order.
    by_key: HashMap<&'a MessageKey, Vec<usize>>,
}

impl<'a> InventoryIndex<'a> {
    /// `present`: every mail was reached. Without it no key is indexed: a
    /// row whose id is not listed may still have it, past the cut, and
    /// must not take the id of another copy.
    fn new(mails: &'a [Inventoried], present: bool) -> Self {
        let mut by_id = HashMap::new();
        let mut by_key: HashMap<_, Vec<usize>> = HashMap::new();
        for (i, entry) in mails.iter().enumerate() {
            // An id listed twice is one mail.
            if *by_id.entry(&entry.provider_id).or_insert(i) != i {
                continue;
            }
            if present && let Some(key) = &entry.key {
                by_key.entry(key).or_default().push(i);
            }
        }
        InventoryIndex {
            mails,
            by_id,
            by_key,
        }
    }

    /// The entries carrying the row's message key.
    fn sharing_key(&self, row: &ReconcileRow) -> &[usize] {
        let key = row.stored.message_key.as_ref();
        key.and_then(|key| self.by_key.get(key))
            .map_or(&[], Vec::as_slice)
    }

    fn is_sent(&self, i: usize) -> bool {
        self.mails[i].location == Some(Location::Sent)
    }
}

/// The inventory entry of each row of a page, if any: by provider id,
/// else the first one with its message key whose id no stored row has,
/// preferring one on the row's side of Sent: the other copy of a mail sent
/// to oneself is another mail. An entry serves one stored row per pass: `used` keeps those taken, so
/// a pass starts with an empty one and reads its pages in id order. The
/// breaker's count and the walk both match through here, so they agree
/// on which rows are absent.
async fn match_page(
    deps: &Deps,
    account: &Account,
    rows: &[ReconcileRow],
    index: &InventoryIndex<'_>,
    used: &mut HashSet<usize>,
) -> Result<Vec<Option<usize>>, RepositoryError> {
    // A key match whose id another stored row holds belongs to that row.
    let candidates: HashSet<usize> = rows
        .iter()
        .filter(|row| !index.by_id.contains_key(&row.stored.provider_id))
        .flat_map(|row| index.sharing_key(row))
        .copied()
        .collect();
    let known: HashSet<ProviderMailId> = if candidates.is_empty() {
        HashSet::new()
    } else {
        let ids: Vec<ProviderMailId> = candidates
            .into_iter()
            .map(|i| index.mails[i].provider_id.clone())
            .collect();
        deps.mails.known(account.id, &ids).await?
    };
    Ok(rows
        .iter()
        .map(|row| {
            let found = index.by_id.get(&row.stored.provider_id).copied();
            let found = found.or_else(|| {
                let sent = row.stored.location == Location::Sent;
                let free =
                    |i: &usize| !used.contains(i) && !known.contains(&index.mails[*i].provider_id);
                let mut entries = index.sharing_key(row).iter().copied().filter(free);
                let first = entries.clone().next();
                entries.find(|&i| index.is_sent(i) == sent).or(first)
            });
            found.filter(|&i| used.insert(i))
        })
        .collect())
}

/// The breaker's two numbers: the rows it counts, and those of them the
/// inventory lacks. `None` when the stop was raised.
async fn count(
    deps: &Deps,
    account: &Account,
    index: &InventoryIndex<'_>,
    stop: &dyn StopSignal,
) -> Result<Option<(u64, u64)>, RepositoryError> {
    let (mut kept, mut missing) = (0, 0);
    let mut used = HashSet::new();
    let mut after = None;
    loop {
        let rows = deps.mails.inventory_rows(account.id, after, PAGE).await?;
        let Some(last) = rows.last() else {
            break;
        };
        after = Some(last.id);
        let matches = match_page(deps, account, &rows, index, &mut used).await?;
        for (row, matched) in rows.iter().zip(&matches) {
            if stop.stopped() {
                return Ok(None);
            }
            if counts_for_breaker(&row.stored.location) {
                kept += 1;
                if matched.is_none() {
                    missing += 1;
                }
            }
        }
        if rows.len() < PAGE {
            break;
        }
    }
    Ok(Some((kept, missing)))
}

/// The audit entry of a pruned row: the system's `prune` task, the
/// mail's id and subject, and since when it was gone.
fn pruned_entry(
    account: &Account,
    row: &ReconcileRow,
    gone_since: DateTime<Utc>,
    at: DateTime<Utc>,
) -> AuditEntry {
    let since = gone_since.to_rfc3339_opts(SecondsFormat::Millis, true);
    AuditEntry::new(
        at,
        &Actor::system(SystemTask::Prune),
        Resource::Mail,
        AuditAction::Pruned,
    )
    .resource_id(row.id.to_string())
    .resource_label(row.subject.clone())
    .account_id(account.id)
    .details(Details::new().with("gone_since", since.as_str()))
}

/// The state of a run that concluded nothing about absence.
fn skipped(at: DateTime<Utc>) -> PruneState {
    PruneState {
        status: PruneStatus::Skipped,
        at,
        kept: 0,
        missing: 0,
        removed: 0,
        waiting: 0,
        accepted: None,
        total: 0,
    }
}

/// Reconciles every stored mail of an account, gone ones included, with
/// the provider's full inventory ([`MailProvider::inventory`]), and
/// removes from the index the mails gone long enough.
///
/// Each stored row is matched by provider id, else by message key with an
/// entry no other stored row has or took (never from a cut inventory), and
/// takes the entry's location, read state, id and key ([`inventory_step`]). A row absent from a
/// complete inventory is marked gone; a gone row found again is cleared;
/// a row still absent [`domain::PRUNE_DELAY`] after it was marked is
/// removed, with a `pruned` entry by the system's `prune` task. A cut
/// inventory concludes nothing about what it did not reach, and an
/// empty one over stored mails concludes nothing at all: the prune is
/// then `skipped`. Before the walk, a read-only count feeds the
/// [`breaker`]: when it trips, nothing is marked gone or removed (the
/// prune is `suspended`), moves and read states are still written. The
/// prune's state is written once the walk is done; a stop or an end
/// writes none. Writes are compare-and-set and skip a row the server
/// touched since the inventory was asked for. A location change is
/// audited with the `mailbox` actor, as [`super::reconcile::Reconcile`]
/// does. Nothing is written to the mailbox, so dry-run reconciles and
/// prunes the same way. Logs carry codes and counters, never a mail id,
/// a subject or an address.
pub(crate) struct InventoryReconcile(Deps);

impl InventoryReconcile {
    pub(crate) fn new(deps: Deps) -> Self {
        InventoryReconcile(deps)
    }

    pub(crate) async fn execute(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        stop: &dyn StopSignal,
    ) -> Result<InventoryOutcome, RepositoryError> {
        let outcome = self.run(account, provider, stop).await?;
        let (InventoryOutcome::Done(counts)
        | InventoryOutcome::Ended(_, counts)
        | InventoryOutcome::Cut(counts)) = &outcome;
        if !counts.reconciled.is_zero() {
            info!(
                account = account.id.get(),
                moved = counts.reconciled.moved,
                read = counts.reconciled.read,
                gone = counts.reconciled.gone,
                back = counts.reconciled.back,
                "sync: inventory reconciled"
            );
        }
        if counts.prune.pruned + counts.prune.waiting > 0 {
            info!(
                account = account.id.get(),
                pruned = counts.prune.pruned,
                waiting = counts.prune.waiting,
                code = "prune",
                "sync: gone mails pruned"
            );
        }
        if counts.dates_repaired > 0 {
            info!(
                account = account.id.get(),
                repaired = counts.dates_repaired,
                code = "received_at_repaired",
                "sync: reception dates repaired"
            );
        }
        Ok(outcome)
    }

    async fn run(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        stop: &dyn StopSignal,
    ) -> Result<InventoryOutcome, RepositoryError> {
        let deps = &self.0;
        let mut counts = InventoryCounts::default();
        // The stale-listing guard: a row the server touches from now on
        // keeps the server's state.
        let reconcile_from = deps.clock.now();
        let inventory = match provider.inventory(INVENTORY_LIMIT).await {
            Ok(inventory) => inventory,
            Err(
                error @ (MailProviderError::Reconnect { .. }
                | MailProviderError::Unavailable { .. }),
            ) => return Ok(InventoryOutcome::Ended(error, counts)),
            Err(_) => {
                warn!(
                    account = account.id.get(),
                    code = "inventory_failed",
                    "sync: inventory failed"
                );
                counts.failed = true;
                deps.resync
                    .pruned(account.id, &skipped(deps.clock.now()), false)
                    .await?;
                return Ok(InventoryOutcome::Done(counts));
            }
        };

        let mut complete = inventory.complete;
        if !(complete.present && complete.locations && complete.read) {
            warn!(
                account = account.id.get(),
                present = complete.present,
                locations = complete.locations,
                read = complete.read,
                code = "inventory_cut",
                "sync: inventory cut"
            );
            counts.cut = true;
        }
        if inventory.mails.is_empty()
            && !deps
                .mails
                .inventory_rows(account.id, None, 1)
                .await?
                .is_empty()
        {
            // A mailbox that lists nothing over stored mails is a failed
            // read, not an emptied mailbox.
            warn!(
                account = account.id.get(),
                code = "inventory_empty",
                "sync: inventory empty over stored mails"
            );
            complete = InventoryComplete {
                present: false,
                locations: false,
                ..complete
            };
            counts.cut = true;
        }

        let index = InventoryIndex::new(&inventory.mails, inventory.complete.present);
        // The breaker's count: only a complete presence concludes absence.
        let mut state = skipped(reconcile_from);
        let mut clear_accepted = false;
        let mut counted = (0, 0);
        if complete.present {
            let Some((kept, missing)) = count(deps, account, &index, stop).await? else {
                return Ok(InventoryOutcome::Cut(counts));
            };
            let accepted = deps
                .resync
                .get(account.id)
                .await?
                .prune
                .and_then(|p| p.accepted);
            state = PruneState {
                kept,
                missing,
                ..state
            };
            counted = (kept, missing);
            clear_accepted = !breaker(kept, missing, None);
            if breaker(kept, missing, accepted) {
                warn!(
                    account = account.id.get(),
                    kept,
                    missing,
                    code = "prune_suspended",
                    "sync: prune suspended"
                );
                counts.prune.suspended = true;
                state.status = PruneStatus::Suspended;
                complete.present = false;
            } else {
                state.status = PruneStatus::Done;
            }
        }

        let mut used = HashSet::new();
        let mut after = None;
        let mut repair_stopped = false;
        let ceiling = received_ceiling(reconcile_from);
        // Rows removed that the breaker counts: the confirmation is spent
        // once the numbers left no longer need it.
        let mut removed_counted = 0;
        loop {
            let rows = deps.mails.inventory_rows(account.id, after, PAGE).await?;
            let Some(last) = rows.last() else {
                break;
            };
            after = Some(last.id);
            let matches = match_page(deps, account, &rows, &index, &mut used).await?;
            for (row, matched) in rows.iter().zip(matches) {
                if stop.stopped() {
                    return Ok(InventoryOutcome::Cut(counts));
                }
                let found = matched.map(|i| &inventory.mails[i]);
                let step = inventory_step(&row.stored, found, complete, reconcile_from);
                let mut pruned = false;
                match step {
                    ReconcileStep::Update(update) => {
                        write(
                            deps,
                            account,
                            row,
                            &update,
                            reconcile_from,
                            &mut counts.reconciled,
                        )
                        .await?;
                    }
                    ReconcileStep::Prune => {
                        if let Some(since) = row.stored.gone_since {
                            let entry = pruned_entry(account, row, since, deps.clock.now());
                            pruned = deps
                                .mails
                                .prune(row.id, since, reconcile_from, entry)
                                .await?;
                        }
                    }
                    ReconcileStep::Nothing | ReconcileStep::Locate => {}
                }
                if !repair_stopped
                    && let Some(entry) = found
                    && !row.stored.is_gone()
                    && !is_plausible_received(row.stored.received_at, reconcile_from)
                {
                    // One sync slot per mail, as indexing takes.
                    let _slot = deps.sync.slots.acquire().await;
                    // The provider id of the matched entry: the stored
                    // one may be stale.
                    match provider.fetch(&entry.provider_id).await {
                        Ok(fetched) if fetched.meta.received_at != row.stored.received_at => {
                            if deps
                                .mails
                                .repair_received_at(
                                    row.id,
                                    fetched.meta.received_at,
                                    received_floor(),
                                    ceiling,
                                )
                                .await?
                            {
                                counts.dates_repaired += 1;
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            // An unavailable or revoked provider fails
                            // every fetch: stop repairing for this pass.
                            // The regular sync handles the account.
                            repair_stopped = matches!(
                                error,
                                MailProviderError::Unavailable { .. }
                                    | MailProviderError::Reconnect { .. }
                            );
                            warn!(
                                account = account.id.get(),
                                code = "received_at_repair_failed",
                                error = error_code(&error),
                                "sync: reception date not repaired"
                            );
                        }
                    }
                }
                if pruned {
                    counts.prune.pruned += 1;
                    if counts_for_breaker(&row.stored.location) {
                        removed_counted += 1;
                    }
                } else if found.is_none() && complete.present {
                    counts.prune.waiting += 1;
                }
            }
            if rows.len() < PAGE {
                break;
            }
        }

        if state.status == PruneStatus::Done {
            state.removed = counts.prune.pruned;
            state.waiting = counts.prune.waiting;
            // The numbers left after the removal decide whether the
            // confirmation is still needed.
            let (kept, missing) = counted;
            clear_accepted = !breaker(
                kept.saturating_sub(removed_counted),
                missing.saturating_sub(removed_counted),
                None,
            );
        }
        state.at = deps.clock.now();
        deps.resync
            .pruned(account.id, &state, clear_accepted)
            .await?;
        Ok(InventoryOutcome::Done(counts))
    }
}

#[cfg(test)]
mod tests {
    use domain::{ActionStatus, AuditAction, FolderPath, Location, Mode};
    use ports::{ActionResult, Clock};

    use super::*;
    use crate::sync::account::tests::{
        LOGS, capture_warnings, hours, location_change, moves, reconciling, row, seed, seed_keyed,
        seed_with, t0, unavailable,
    };
    use crate::testing::StopFlag;

    async fn run(f: &crate::sync::account::tests::Fixture) -> InventoryOutcome {
        run_with(f, &StopFlag::new()).await
    }

    async fn run_with(
        f: &crate::sync::account::tests::Fixture,
        stop: &StopFlag,
    ) -> InventoryOutcome {
        InventoryReconcile::new(f.deps.clone())
            .execute(&f.account, f.provider.as_ref(), stop)
            .await
            .unwrap()
    }

    async fn done(f: &crate::sync::account::tests::Fixture) -> InventoryCounts {
        match run(f).await {
            InventoryOutcome::Done(counts) => counts,
            _ => panic!("not done"),
        }
    }

    fn logs() -> String {
        LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap())
    }

    #[tokio::test]
    async fn old_archived_row_moves_with_a_mailbox_entry() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_location("m1", Location::Archive);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Archive);
        assert_eq!(counts.reconciled.moved, 1);
        assert!(!counts.cut && !counts.failed);
        let entries = moves(&f);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Moved);
        assert_eq!(entries[0].actor.kind, domain::ActorKind::Mailbox);
        assert_eq!(entries[0].resource_id, Some(id.to_string()));
        assert_eq!(entries[0].changes, location_change("inbox", "archive"));
        assert!(f.calls().iter().all(|c| !c.starts_with("locate")));
    }

    #[tokio::test]
    async fn folder_to_folder_move_is_seen() {
        let f = reconciling().await;
        let a = Location::Folder(FolderPath::parse("a").unwrap());
        let b = Location::Folder(FolderPath::parse("b").unwrap());
        let id = seed(&f, "m1", a, t0() - hours(24 * 30)).await;
        f.provider.set_box_location("m1", b.clone());
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, b);
        assert_eq!(counts.reconciled.moved, 1);
        assert_eq!(moves(&f).len(), 1);
    }

    #[tokio::test]
    async fn trashed_then_deleted_row_is_marked_gone() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Trash, t0() - hours(24 * 30)).await;
        // Another mail keeps the inventory from being empty.
        let other = seed(&f, "m2", Location::Inbox, t0() - hours(24 * 31)).await;
        f.provider.remove_from_box("m1");
        let counts = done(&f).await;
        assert_eq!(row(&f, id).gone_since, Some(t0()));
        assert_eq!(row(&f, other).gone_since, None);
        assert_eq!(counts.reconciled.gone, 1);
        assert!(f.mails.audit().is_empty());

        // The mail is back in the mailbox.
        let mut back = crate::sync::account::tests::mail("m1", Location::Trash, t0());
        back.meta.is_read = Some(false);
        f.provider.insert(back);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(counts.reconciled.back, 1);
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn inventory_follows_sent_rows() {
        let f = reconciling().await;
        let gone = seed(&f, "s1", Location::Sent, t0() - hours(24 * 30)).await;
        let moved = seed(&f, "s2", Location::Sent, t0() - hours(24 * 31)).await;
        let kept = seed(&f, "s3", Location::Sent, t0() - hours(24 * 32)).await;
        let folder = Location::Folder(FolderPath::parse("a").unwrap());
        f.provider.remove_from_box("s1");
        f.provider.set_box_location("s2", folder.clone());
        let counts = done(&f).await;
        assert_eq!(row(&f, gone).gone_since, Some(t0()));
        assert_eq!(row(&f, moved).location, folder);
        assert_eq!(row(&f, moved).gone_since, None);
        assert_eq!(row(&f, kept).location, Location::Sent);
        assert_eq!(row(&f, kept).gone_since, None);
        assert_eq!(counts.reconciled.gone, 1);
        assert_eq!(counts.reconciled.moved, 1);
    }

    #[tokio::test]
    async fn cut_presence_marks_nothing_gone() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Trash, t0() - hours(24 * 30)).await;
        seed(&f, "m2", Location::Inbox, t0() - hours(24 * 31)).await;
        f.provider.remove_from_box("m1");
        f.provider.cut_inventory(InventoryComplete {
            present: false,
            locations: true,
            read: true,
        });
        let counts = done(&f).await;
        assert_eq!(row(&f, id).gone_since, None);
        assert!(counts.cut);
        assert_eq!(counts.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn cut_locations_writes_read_only() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_location("m1", Location::Archive);
        f.provider.set_box_read("m1", true);
        f.provider.cut_inventory(InventoryComplete {
            present: true,
            locations: false,
            read: true,
        });
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert_eq!(row(&f, id).is_read, Some(true));
        assert!(counts.cut);
        assert_eq!(counts.reconciled.read, 1);
        assert_eq!(counts.reconciled.moved, 0);
        assert!(moves(&f).is_empty());
    }

    #[tokio::test]
    async fn empty_inventory_over_stored_rows_concludes_nothing() {
        capture_warnings();
        let f = reconciling().await;
        let one = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        let two = seed(&f, "m2", Location::Trash, t0() - hours(24 * 31)).await;
        f.provider.remove_from_box("m1");
        f.provider.remove_from_box("m2");
        let counts = done(&f).await;
        assert_eq!(row(&f, one).gone_since, None);
        assert_eq!(row(&f, two).gone_since, None);
        assert!(counts.cut);
        assert_eq!(counts.reconciled, ReconcileCounts::default());
        assert!(logs().contains("inventory_empty"), "{}", logs());
    }

    #[tokio::test]
    async fn empty_inventory_over_no_stored_rows_is_not_cut() {
        let f = reconciling().await;
        let counts = done(&f).await;
        assert_eq!(counts, InventoryCounts::default());
    }

    #[tokio::test]
    async fn touched_row_is_not_overwritten() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        // The server moved it at `reconcile_from`, the clock's now.
        use ports::MailRepository;
        f.mails
            .record_action(
                id,
                ActionResult {
                    status: ActionStatus::Applied,
                    location: Location::Inbox,
                    provider_id: row(&f, id).provider_id,
                    review: None,
                    at: t0(),
                },
                None,
            )
            .await
            .unwrap();
        f.provider.set_box_location("m1", Location::Archive);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert_eq!(counts.reconciled, ReconcileCounts::default());
        assert!(moves(&f).is_empty());
    }

    #[tokio::test]
    async fn pending_row_is_untouched() {
        let f = reconciling().await;
        let id = seed_with(
            &f,
            "m1",
            Location::Inbox,
            t0() - hours(24 * 30),
            Some(false),
            Some(ActionStatus::Pending),
        )
        .await;
        seed(&f, "m2", Location::Inbox, t0() - hours(24 * 31)).await;
        f.provider.set_box_location("m1", Location::Archive);
        f.provider.remove_from_box("m1");
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(counts.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn inventory_unavailable_ends_the_run() {
        let f = reconciling().await;
        seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.fail_on("inventory", unavailable(None));
        let outcome = run(&f).await;
        assert!(matches!(
            outcome,
            InventoryOutcome::Ended(MailProviderError::Unavailable { .. }, counts)
                if counts == InventoryCounts::default()
        ));
    }

    #[tokio::test]
    async fn inventory_rejected_is_failed() {
        capture_warnings();
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_location("m1", Location::Archive);
        f.provider.fail_on(
            "inventory",
            MailProviderError::Rejected {
                detail: "bad".to_owned(),
            },
        );
        let counts = done(&f).await;
        assert!(counts.failed);
        assert_eq!(counts.reconciled, ReconcileCounts::default());
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert!(logs().contains("inventory_failed"), "{}", logs());
    }

    #[tokio::test]
    async fn stop_during_rows_cuts() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_location("m1", Location::Archive);
        let stop = StopFlag::new();
        stop.stop();
        let outcome = run_with(&f, &stop).await;
        assert!(matches!(outcome, InventoryOutcome::Cut(_)));
        assert_eq!(row(&f, id).location, Location::Inbox);
    }

    #[tokio::test]
    async fn dry_run_applies_the_same() {
        let f = reconciling().await;
        f.settings.store_mode(Mode::DryRun);
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_location("m1", Location::Archive);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Archive);
        assert_eq!(counts.reconciled.moved, 1);
    }

    #[tokio::test]
    async fn key_match_takes_the_new_id() {
        let f = reconciling().await;
        let key = domain::MessageKey::new("<k@example.test>").unwrap();
        let id = seed_keyed(
            &f,
            "old",
            Location::Inbox,
            t0() - hours(24 * 30),
            Some(false),
            None,
            Some(key.clone()),
        )
        .await;
        f.provider.remove_from_box("old");
        let mut moved = crate::sync::account::tests::mail("new", Location::Archive, t0());
        moved.meta.is_read = Some(false);
        moved.message_key = Some(key);
        f.provider.insert(moved);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).provider_id.as_str(), "new");
        assert_eq!(row(&f, id).location, Location::Archive);
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(counts.reconciled.moved, 1);
    }

    #[tokio::test]
    async fn key_match_of_an_id_stored_for_another_row_is_ignored() {
        let f = reconciling().await;
        let key = domain::MessageKey::new("<k@example.test>").unwrap();
        let received = t0() - hours(24 * 30);
        let a = seed_keyed(
            &f,
            "a",
            Location::Inbox,
            received,
            Some(false),
            None,
            Some(key.clone()),
        )
        .await;
        let b = seed_keyed(
            &f,
            "b",
            Location::Inbox,
            received,
            Some(false),
            None,
            Some(key),
        )
        .await;
        f.provider.remove_from_box("a");
        f.provider.set_box_location("b", Location::Archive);
        let counts = done(&f).await;
        // `b` is the entry of row `b` alone: `a` is gone, not moved.
        assert_eq!(row(&f, a).location, Location::Inbox);
        assert_eq!(row(&f, a).provider_id.as_str(), "a");
        assert_eq!(row(&f, a).gone_since, Some(t0()));
        assert_eq!(row(&f, b).location, Location::Archive);
        assert_eq!(counts.reconciled.moved, 1);
        assert_eq!(counts.reconciled.gone, 1);
    }

    #[tokio::test]
    async fn one_inventory_entry_serves_one_row_per_run() {
        let f = reconciling().await;
        let key = domain::MessageKey::new("<k@example.test>").unwrap();
        let received = t0() - hours(24 * 30);
        let mut ids = Vec::new();
        for name in ["a", "b"] {
            ids.push(
                seed_keyed(
                    &f,
                    name,
                    Location::Inbox,
                    received,
                    Some(false),
                    None,
                    Some(key.clone()),
                )
                .await,
            );
            f.provider.remove_from_box(name);
        }
        let mut moved = crate::sync::account::tests::mail("new", Location::Archive, t0());
        moved.meta.is_read = Some(false);
        moved.message_key = Some(key);
        f.provider.insert(moved);
        let counts = done(&f).await;
        let taken: Vec<_> = ids
            .iter()
            .filter(|&&id| row(&f, id).provider_id.as_str() == "new")
            .collect();
        assert_eq!(taken.len(), 1);
        assert_eq!(counts.reconciled.moved, 1);
        assert_eq!(counts.reconciled.gone, 1);
    }

    fn shared_key() -> domain::MessageKey {
        domain::MessageKey::new("<k@example.test>").unwrap()
    }

    async fn seed_shared(
        f: &crate::sync::account::tests::Fixture,
        id: &str,
        location: Location,
    ) -> domain::MailId {
        let received = t0() - hours(24 * 30);
        let key = Some(shared_key());
        seed_keyed(f, id, location, received, Some(false), None, key).await
    }

    /// A mail with the shared key that the box lists and no row stores.
    fn insert_shared(f: &crate::sync::account::tests::Fixture, id: &str, location: Location) {
        let mut mail = crate::sync::account::tests::mail(id, location, t0());
        mail.meta.is_read = Some(false);
        mail.message_key = Some(shared_key());
        f.provider.insert(mail);
    }

    #[tokio::test]
    async fn two_live_copies_keep_their_rows() {
        // A mail sent to oneself: both copies carry one key.
        let f = reconciling().await;
        let s1 = seed_shared(&f, "s1", Location::Sent).await;
        let m1 = seed_shared(&f, "m1", Location::Inbox).await;
        // The box lists them in the other order than the rows.
        let sent = f.provider.mail("s1").unwrap();
        f.provider.remove_from_box("s1");
        f.provider.insert(sent);
        let before = (row(&f, s1), row(&f, m1));

        let counts = done(&f).await;

        assert_eq!((row(&f, s1), row(&f, m1)), before);
        assert_eq!(counts.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn a_copy_under_a_new_id_is_found_behind_the_other() {
        let f = reconciling().await;
        // The box lists `s1` first, then the inbox copy under its new id.
        let s1 = seed_shared(&f, "s1", Location::Sent).await;
        let m1 = seed_shared(&f, "m1", Location::Inbox).await;
        f.provider.change_id("m1", "m2");
        let sent = row(&f, s1);

        let counts = done(&f).await;

        assert_eq!(row(&f, m1).provider_id.as_str(), "m2");
        assert_eq!(row(&f, m1).location, Location::Inbox);
        assert_eq!(row(&f, m1).gone_since, None);
        assert_eq!(row(&f, s1), sent);
        assert_eq!(counts.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn a_new_id_is_sought_on_the_same_side_of_sent() {
        for (stored, other, found) in [
            (Location::Archive, Location::Sent, Location::Inbox),
            (Location::Sent, Location::Inbox, Location::Sent),
        ] {
            let f = reconciling().await;
            // The other copy is listed first, and no row stores it.
            insert_shared(&f, "other", other);
            insert_shared(&f, "new", found.clone());
            let id = seed_shared(&f, "old", stored).await;
            f.provider.remove_from_box("old");

            done(&f).await;

            assert_eq!(row(&f, id).provider_id.as_str(), "new");
            assert_eq!(row(&f, id).location, found);
        }
    }

    #[tokio::test]
    async fn two_rows_take_an_entry_each() {
        let f = reconciling().await;
        let a = seed_shared(&f, "a", Location::Inbox).await;
        let b = seed_shared(&f, "b", Location::Inbox).await;
        f.provider.change_id("a", "a2");
        f.provider.change_id("b", "b2");

        let counts = done(&f).await;

        assert_eq!(row(&f, a).provider_id.as_str(), "a2");
        assert_eq!(row(&f, b).provider_id.as_str(), "b2");
        assert_eq!(counts.reconciled, ReconcileCounts::default());
    }

    #[tokio::test]
    async fn an_id_listed_twice_serves_one_row() {
        let f = reconciling().await;
        let a = seed_shared(&f, "a", Location::Inbox).await;
        let b = seed_shared(&f, "b", Location::Inbox).await;
        for old in ["a", "b"] {
            f.provider.remove_from_box(old);
            insert_shared(&f, "new", Location::Inbox);
        }

        done(&f).await;

        assert_eq!(row(&f, a).provider_id.as_str(), "new");
        assert_eq!(row(&f, b).provider_id.as_str(), "b");
        assert!(row(&f, b).gone_since.is_some());
    }

    #[tokio::test]
    async fn a_cut_inventory_gives_no_new_id() {
        let f = reconciling().await;
        let id = seed_shared(&f, "m1", Location::Archive).await;
        // `m1` may be past the cut; what is listed may be another copy.
        f.provider.remove_from_box("m1");
        insert_shared(&f, "copy", Location::Inbox);
        f.provider.cut_inventory(InventoryComplete {
            present: false,
            locations: true,
            read: true,
        });
        let before = row(&f, id);

        done(&f).await;

        assert_eq!(row(&f, id), before);
    }

    #[tokio::test]
    async fn an_entry_without_a_location_leaves_the_place() {
        let f = reconciling().await;
        let kept = seed_shared(&f, "m1", Location::Archive).await;
        let moved = seed(&f, "m2", Location::Inbox, t0() - hours(24 * 31)).await;
        f.provider.set_box_location("m1", Location::Inbox);
        f.provider.clear_location("m1");
        f.provider.set_box_location("m2", Location::Archive);

        let counts = done(&f).await;

        assert_eq!(row(&f, kept).location, Location::Archive);
        assert_eq!(row(&f, kept).gone_since, None);
        // The other mails still move.
        assert_eq!(row(&f, moved).location, Location::Archive);
        assert_eq!((counts.reconciled.moved, counts.reconciled.gone), (1, 0));
        assert!(!counts.cut);
    }

    #[tokio::test]
    async fn row_touched_before_the_run_is_reconciled() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(24 * 30)).await;
        use ports::MailRepository;
        f.mails
            .record_action(
                id,
                ActionResult {
                    status: ActionStatus::Applied,
                    location: Location::Inbox,
                    provider_id: row(&f, id).provider_id,
                    review: None,
                    at: t0() - hours(1),
                },
                None,
            )
            .await
            .unwrap();
        f.provider.set_box_location("m1", Location::Archive);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Archive);
        assert_eq!(counts.reconciled.moved, 1);
    }

    #[tokio::test]
    async fn rows_are_walked_in_pages() {
        let f = reconciling().await;
        let n = PAGE + 5;
        let mut ids = Vec::new();
        for i in 0..n {
            ids.push(seed(&f, &format!("m{i}"), Location::Inbox, t0() - hours(24 * 30)).await);
            f.provider
                .set_box_location(&format!("m{i}"), Location::Archive);
        }
        let counts = done(&f).await;
        assert_eq!(counts.reconciled.moved, n as u64);
        assert_eq!(row(&f, ids[n - 1]).location, Location::Archive);
    }

    // The prune, ported from Mailbot's `tests/test_prune_gone.py`: rows
    // `id0..` outside the trash, keys `<k0@example.test>..`.

    use std::sync::atomic::{AtomicUsize, Ordering};

    use domain::{ActorKind, AuditValue, MailId, PruneState, PruneStatus};
    use ports::{MailRepository, ResyncRepository};

    use crate::sync::account::tests::{Fixture, mail};

    /// Raised from the `n + 1`-th check on: the first `n` pass.
    struct StopAfter(usize, AtomicUsize);

    impl StopAfter {
        fn new(n: usize) -> StopAfter {
            StopAfter(n, AtomicUsize::new(0))
        }
    }

    impl StopSignal for StopAfter {
        fn stopped(&self) -> bool {
            self.1.fetch_add(1, Ordering::SeqCst) >= self.0
        }
    }

    fn key(i: usize) -> MessageKey {
        MessageKey::new(format!("<k{i}@example.test>")).unwrap()
    }

    /// Stores `id{i}` for each `i`, keyed `key(i)`, in the box too.
    async fn seed_range(
        f: &Fixture,
        range: std::ops::Range<usize>,
        location: Location,
    ) -> Vec<MailId> {
        let mut ids = Vec::new();
        for i in range {
            ids.push(
                seed_keyed(
                    f,
                    &format!("id{i}"),
                    location.clone(),
                    t0() - hours(24 * 30),
                    Some(false),
                    None,
                    Some(key(i)),
                )
                .await,
            );
        }
        ids
    }

    /// Rows `id0..id{n-1}` in the inbox, all in the box.
    async fn inbox_rows(n: usize) -> (Fixture, Vec<MailId>) {
        let f = reconciling().await;
        let ids = seed_range(&f, 0..n, Location::Inbox).await;
        (f, ids)
    }

    /// Puts `id{i}` back in the box, unread, in the inbox.
    fn put_back(f: &Fixture, i: usize) {
        let mut back = mail(&format!("id{i}"), Location::Inbox, t0());
        back.meta.account = f.id();
        back.meta.is_read = Some(false);
        back.message_key = Some(key(i));
        f.provider.insert(back);
    }

    fn remove(f: &Fixture, range: std::ops::Range<usize>) {
        for i in range {
            f.provider.remove_from_box(&format!("id{i}"));
        }
    }

    /// Marks the row gone at `at`, as an earlier pass would have.
    async fn mark(f: &Fixture, id: MailId, at: DateTime<Utc>) {
        assert!(f.mails.mark_gone(id, at, (false, false)).await.unwrap());
    }

    fn prune_of(f: &Fixture) -> PruneState {
        f.resync.state(f.id()).prune.expect("a prune state")
    }

    fn stored(f: &Fixture, id: MailId) -> bool {
        f.mails.now(id).is_some()
    }

    fn marked(f: &Fixture, ids: &[MailId]) -> usize {
        ids.iter()
            .filter(|&&id| f.mails.now(id).is_some_and(|r| r.gone_since.is_some()))
            .count()
    }

    fn pruned_entries(f: &Fixture) -> Vec<AuditEntry> {
        f.mails
            .audit()
            .into_iter()
            .filter(|e| e.action == AuditAction::Pruned)
            .collect()
    }

    fn at(f: &Fixture, h: i64) {
        f.clock.set(t0() + hours(h));
    }

    #[tokio::test]
    async fn incomplete_inventory_skips_prune() {
        enum Case {
            Cut,
            Failed,
            Empty,
        }
        for case in [Case::Cut, Case::Failed, Case::Empty] {
            let (f, ids) = inbox_rows(40).await;
            // id0 was marked 13 h ago and is still absent; id1 is absent.
            mark(&f, ids[0], t0() - hours(13)).await;
            remove(&f, 0..2);
            let mut before = skipped(t0());
            before.status = PruneStatus::Done;
            before.accepted = Some(25);
            f.resync.set(
                f.id(),
                domain::ResyncState {
                    prune: Some(before),
                    ..Default::default()
                },
            );
            match case {
                Case::Cut => f.provider.cut_inventory(InventoryComplete {
                    present: false,
                    locations: true,
                    read: true,
                }),
                Case::Failed => f.provider.fail_on(
                    "inventory",
                    MailProviderError::Rejected {
                        detail: "bad".to_owned(),
                    },
                ),
                Case::Empty => remove(&f, 2..40),
            }
            let counts = done(&f).await;
            assert!(stored(&f, ids[0]));
            assert_eq!(row(&f, ids[0]).gone_since, Some(t0() - hours(13)));
            assert_eq!(row(&f, ids[1]).gone_since, None);
            assert_eq!(counts.prune, PruneCounts::default());
            assert_eq!(
                prune_of(&f),
                PruneState {
                    status: PruneStatus::Skipped,
                    at: t0(),
                    kept: 0,
                    missing: 0,
                    removed: 0,
                    waiting: 0,
                    accepted: Some(25),
                    total: 0,
                }
            );
        }
    }

    #[tokio::test]
    async fn ended_inventory_writes_no_state() {
        let (f, _) = inbox_rows(2).await;
        f.provider.fail_on("inventory", unavailable(None));
        assert!(matches!(run(&f).await, InventoryOutcome::Ended(..)));
        assert_eq!(f.resync.state(f.id()).prune, None);
    }

    #[tokio::test]
    async fn locations_cut_still_prunes() {
        let (f, ids) = inbox_rows(40).await;
        mark(&f, ids[0], t0() - hours(13)).await;
        remove(&f, 0..1);
        f.provider.set_box_location("id1", Location::Archive);
        f.provider.cut_inventory(InventoryComplete {
            present: true,
            locations: false,
            read: true,
        });
        let counts = done(&f).await;
        assert!(!stored(&f, ids[0]));
        assert_eq!(row(&f, ids[1]).location, Location::Inbox);
        assert_eq!(counts.prune.pruned, 1);
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Done);
        assert_eq!((state.kept, state.missing, state.removed), (40, 1, 1));
    }

    #[tokio::test]
    async fn moved_mail_matched_by_key_is_not_missing() {
        let (f, ids) = inbox_rows(40).await;
        remove(&f, 0..3);
        let mut moved = mail("new2", Location::Inbox, t0());
        moved.meta.account = f.id();
        moved.meta.is_read = Some(false);
        moved.message_key = Some(key(2));
        f.provider.insert(moved);
        let counts = done(&f).await;
        assert_eq!(row(&f, ids[0]).gone_since, Some(t0()));
        assert_eq!(row(&f, ids[1]).gone_since, Some(t0()));
        assert_eq!(row(&f, ids[2]).gone_since, None);
        assert_eq!(row(&f, ids[2]).provider_id.as_str(), "new2");
        assert_eq!(f.mails.rows().len(), 40);
        assert_eq!(
            counts.prune,
            PruneCounts {
                pruned: 0,
                waiting: 2,
                suspended: false,
            }
        );
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Done);
        assert_eq!(
            (state.kept, state.missing, state.removed, state.waiting),
            (40, 2, 0, 2)
        );
    }

    #[tokio::test]
    async fn second_pass_under_twelve_hours_removes_nothing() {
        let (f, ids) = inbox_rows(40).await;
        remove(&f, 0..2);
        done(&f).await;
        at(&f, 11);
        let counts = done(&f).await;
        assert_eq!(f.mails.rows().len(), 40);
        assert_eq!(row(&f, ids[0]).gone_since, Some(t0()));
        assert_eq!(counts.prune.pruned, 0);
        assert_eq!(counts.prune.waiting, 2);
        assert!(pruned_entries(&f).is_empty());
    }

    #[tokio::test]
    async fn back_cleared_and_old_absent_removed() {
        let (f, ids) = inbox_rows(40).await;
        remove(&f, 0..2);
        done(&f).await;
        at(&f, 13);
        put_back(&f, 1);
        let counts = done(&f).await;
        assert!(!stored(&f, ids[0]));
        assert_eq!(row(&f, ids[1]).gone_since, None);
        assert_eq!(f.mails.rows().len(), 39);
        assert_eq!(counts.prune.pruned, 1);
        assert_eq!(counts.prune.waiting, 0);
        assert_eq!(counts.reconciled.back, 1);
        let entries = pruned_entries(&f);
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.actor.kind, ActorKind::System);
        assert_eq!(entry.actor.id.as_deref(), Some("prune"));
        assert_eq!(entry.resource, domain::Resource::Mail);
        assert_eq!(entry.resource_id, Some(ids[0].to_string()));
        assert_eq!(entry.resource_label.as_deref(), Some("Invented subject"));
        assert_eq!(entry.account_id, Some(f.id()));
        assert_eq!(entry.at, t0() + hours(13));
        let details: Vec<_> = entry.details.as_ref().unwrap().iter().cloned().collect();
        assert_eq!(
            details,
            [(
                "gone_since".to_owned(),
                AuditValue::Text("2026-12-08T10:00:00.000Z".to_owned())
            )]
        );
        let state = prune_of(&f);
        assert_eq!(state.total, 1);
        assert_eq!((state.removed, state.waiting), (1, 0));
    }

    #[tokio::test]
    async fn breaker_suspends_marking_and_removal() {
        capture_warnings();
        let (f, ids) = inbox_rows(100).await;
        // 25 of 100 missing; id99 among them was marked 13 h ago.
        mark(&f, ids[99], t0() - hours(13)).await;
        remove(&f, 75..100);
        // id0 moved, id1 back after a mark.
        f.provider.set_box_location("id0", Location::Archive);
        mark(&f, ids[1], t0() - hours(1)).await;
        // id2 was read in the mailbox: the read state is written anyway.
        f.provider.set_box_read("id2", true);
        let counts = done(&f).await;
        assert_eq!(row(&f, ids[2]).is_read, Some(true));
        assert_eq!(marked(&f, &ids[75..99]), 0);
        assert!(stored(&f, ids[99]));
        assert!(pruned_entries(&f).is_empty());
        assert_eq!(row(&f, ids[0]).location, Location::Archive);
        assert_eq!(row(&f, ids[1]).gone_since, None);
        assert_eq!(
            counts.prune,
            PruneCounts {
                pruned: 0,
                waiting: 0,
                suspended: true,
            }
        );
        assert!(!counts.cut);
        assert_eq!(
            prune_of(&f),
            PruneState {
                status: PruneStatus::Suspended,
                at: t0(),
                kept: 100,
                missing: 25,
                removed: 0,
                waiting: 0,
                accepted: None,
                total: 0,
            }
        );
        let logs = logs();
        assert!(logs.contains("prune_suspended"), "{logs}");
        assert!(
            logs.contains("kept=100") && logs.contains("missing=25"),
            "{logs}"
        );
        assert!(
            !logs.contains("id99") && !logs.contains("example.test"),
            "{logs}"
        );
        assert!(!logs.contains("Invented subject"), "{logs}");
    }

    /// A deliberate deviation from Mailbot, whose breaker tripped on 10
    /// missing of 40 (25 %): under [`domain::PRUNE_MIN_MISSING`] (spec)
    /// it no longer trips.
    #[tokio::test]
    async fn under_the_floor_does_not_trip() {
        let (f, ids) = inbox_rows(40).await;
        remove(&f, 0..10);
        let counts = done(&f).await;
        assert_eq!(marked(&f, &ids), 10);
        assert!(!counts.prune.suspended);
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Done);
        assert_eq!((state.kept, state.missing), (40, 10));
    }

    #[tokio::test]
    async fn trash_rows_missing_do_not_trip() {
        let (f, ids) = inbox_rows(40).await;
        let trash = seed_range(&f, 40..80, Location::Trash).await;
        remove(&f, 0..1);
        remove(&f, 40..80);
        let counts = done(&f).await;
        assert_eq!(marked(&f, &ids) + marked(&f, &trash), 41);
        assert_eq!(counts.prune.waiting, 41);
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Done);
        assert_eq!((state.kept, state.missing), (40, 1));

        at(&f, 13);
        let counts = done(&f).await;
        assert_eq!(counts.prune.pruned, 41);
        assert_eq!(f.mails.rows().len(), 39);
        assert_eq!(state_total(&f), 41);

        // The breaker still applies outside the trash: 25 of 39.
        at(&f, 14);
        remove(&f, 1..26);
        let counts = done(&f).await;
        assert!(counts.prune.suspended);
        assert_eq!(marked(&f, &ids[1..26]), 0);
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Suspended);
        assert_eq!((state.kept, state.missing), (39, 25));
    }

    fn state_total(f: &Fixture) -> u64 {
        prune_of(f).total
    }

    #[tokio::test]
    async fn gone_rows_count_on_both_sides() {
        // Missing side: 20 gone rows of 100, still absent → trips.
        let (f, ids) = inbox_rows(100).await;
        for &id in &ids[80..] {
            mark(&f, id, t0() - hours(1)).await;
        }
        remove(&f, 80..100);
        let counts = done(&f).await;
        assert!(counts.prune.suspended);
        assert_eq!((prune_of(&f).kept, prune_of(&f).missing), (100, 20));

        // Kept side: the same 20 of 200 is exactly 10 %: holds only
        // because the gone rows count among the kept.
        let (f, ids) = inbox_rows(200).await;
        for &id in &ids[180..] {
            mark(&f, id, t0() - hours(1)).await;
        }
        remove(&f, 180..200);
        let counts = done(&f).await;
        assert!(!counts.prune.suspended);
        assert_eq!(counts.prune.waiting, 20);
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Done);
        assert_eq!((state.kept, state.missing, state.waiting), (200, 20, 20));
    }

    fn accept_entry() -> AuditEntry {
        AuditEntry::new(
            t0(),
            &domain::Actor::system(domain::SystemTask::Cli),
            domain::Resource::Account,
            AuditAction::Updated,
        )
    }

    #[tokio::test]
    async fn accepted_prunes_then_clears() {
        let (f, ids) = inbox_rows(100).await;
        remove(&f, 75..100);
        done(&f).await;
        assert_eq!(prune_of(&f).status, PruneStatus::Suspended);
        assert!(
            f.resync
                .accept_prune(f.id(), 25, accept_entry())
                .await
                .unwrap()
        );

        // Run 2: marked; 25 would still trip without the confirmation.
        at(&f, 1);
        let counts = done(&f).await;
        assert_eq!(marked(&f, &ids[75..]), 25);
        assert_eq!(counts.prune.waiting, 25);
        let state2 = prune_of(&f);
        assert_eq!(state2.status, PruneStatus::Done);
        assert_eq!(state2.accepted, Some(25));

        // Run 3: removed; the count before removal still sees 25, the
        // confirmation is spent once they are gone.
        at(&f, 14);
        let counts = done(&f).await;
        assert_eq!(counts.prune.pruned, 25);
        assert_eq!(f.mails.rows().len(), 75);
        let state3 = prune_of(&f);
        assert_eq!((state3.missing, state3.removed), (25, 25));
        assert_eq!(state3.accepted, None);
        assert_eq!(state3.total, 25);

        // Run 4: nothing missing.
        at(&f, 15);
        done(&f).await;
        let state4 = prune_of(&f);
        assert_eq!(state4.status, PruneStatus::Done);
        assert_eq!((state4.kept, state4.missing), (75, 0));
        assert_eq!(state4.accepted, None);
    }

    #[tokio::test]
    async fn spent_confirmation_does_not_cover_a_later_short_listing() {
        let (f, ids) = inbox_rows(100).await;
        remove(&f, 75..100);
        done(&f).await;
        assert!(
            f.resync
                .accept_prune(f.id(), 25, accept_entry())
                .await
                .unwrap()
        );
        at(&f, 1);
        done(&f).await;
        at(&f, 14);
        done(&f).await;
        assert_eq!(f.mails.rows().len(), 75);

        // 25 healthy mails missing from a short complete listing.
        remove(&f, 50..75);
        at(&f, 15);
        let counts = done(&f).await;
        assert!(counts.prune.suspended);
        assert_eq!(marked(&f, &ids[50..75]), 0);
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Suspended);
        assert_eq!((state.kept, state.missing), (75, 25));
    }

    /// Reads the clock at every check, moving it on: the run's end is
    /// later than its start.
    struct TickingStop(std::sync::Arc<crate::testing::FixedClock>);

    impl ports::StopSignal for TickingStop {
        fn stopped(&self) -> bool {
            self.0.advance(hours(1));
            false
        }
    }

    #[tokio::test]
    async fn state_at_is_when_the_run_ended() {
        let (f, _) = inbox_rows(3).await;
        InventoryReconcile::new(f.deps.clone())
            .execute(
                &f.account,
                f.provider.as_ref(),
                &TickingStop(f.clock.clone()),
            )
            .await
            .unwrap();
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Done);
        assert_eq!(state.at, f.clock.now());
        assert!(state.at > t0() + hours(3));

        // The failed branch writes at its own time too.
        f.clock.set(t0());
        f.provider.fail_on(
            "inventory",
            MailProviderError::Rejected {
                detail: "bad".to_owned(),
            },
        );
        f.clock.set(t0() + hours(40));
        done(&f).await;
        assert_eq!(prune_of(&f).status, PruneStatus::Skipped);
        assert_eq!(prune_of(&f).at, t0() + hours(40));
    }

    #[tokio::test]
    async fn count_and_walk_agree_over_several_pages() {
        let f = reconciling().await;
        let n = 2_500;
        // Two stored rows share one message key, one on the first page,
        // one on the last; the listing holds a single entry under that
        // key, with another id.
        let shared = MessageKey::new("<shared@example.test>").unwrap();
        let twin = async |id: &str| {
            let stored = seed_keyed(
                &f,
                id,
                Location::Inbox,
                t0() - hours(24 * 30),
                Some(false),
                None,
                Some(shared.clone()),
            )
            .await;
            f.provider.remove_from_box(id);
            stored
        };
        let first = twin("dupA").await;
        let mut ids = Vec::new();
        for i in 0..n {
            let location = if i % 10 == 0 {
                Location::Trash
            } else {
                Location::Inbox
            };
            ids.push(seed_range(&f, i..i + 1, location).await[0]);
        }
        let second = twin("dupB").await;
        let mut entry = mail("dupNew", Location::Inbox, t0());
        entry.meta.account = f.id();
        entry.meta.is_read = Some(false);
        entry.message_key = Some(shared);
        f.provider.insert(entry);

        // Absent: 100 healthy rows (i % 25 == 3) and 50 in the trash
        // (i % 50 == 10); every other of them marked 13 h ago.
        let mut old = Vec::new();
        let mut fresh = Vec::new();
        for (i, &id) in ids.iter().enumerate() {
            let healthy = i % 25 == 3 && i % 10 != 0;
            let trash = i % 50 == 10;
            if !healthy && !trash {
                continue;
            }
            f.provider.remove_from_box(&format!("id{i}"));
            if (i / 25) % 2 == 0 {
                mark(&f, id, t0() - hours(13)).await;
                old.push(id);
            } else {
                fresh.push(id);
            }
        }
        // The second twin has no entry left: it is missing too.
        fresh.push(second);

        let healthy_missing = (0..n).filter(|i| i % 25 == 3 && i % 10 != 0).count() + 1;
        let kept = n + 2 - (0..n).filter(|i| i % 10 == 0).count();
        let counts = done(&f).await;
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Done);
        assert_eq!(
            (state.kept as usize, state.missing as usize),
            (kept, healthy_missing)
        );
        assert_eq!(counts.prune.pruned, old.len() as u64);
        assert_eq!(counts.prune.waiting, fresh.len() as u64);
        assert_eq!(f.mails.rows().len(), n + 2 - old.len());
        assert!(old.iter().all(|&id| !stored(&f, id)));
        assert_eq!(marked(&f, &fresh), fresh.len());
        assert_eq!(marked(&f, &[first]), 0);
        assert_eq!(state.removed as usize, old.len());
    }

    #[tokio::test]
    async fn more_missing_than_accepted_trips_again() {
        let (f, ids) = inbox_rows(100).await;
        remove(&f, 75..100);
        done(&f).await;
        assert!(
            f.resync
                .accept_prune(f.id(), 25, accept_entry())
                .await
                .unwrap()
        );
        remove(&f, 74..75);
        at(&f, 1);
        let counts = done(&f).await;
        assert!(counts.prune.suspended);
        assert_eq!(marked(&f, &ids), 0);
        let state = prune_of(&f);
        assert_eq!(state.status, PruneStatus::Suspended);
        assert_eq!(state.missing, 26);
        // Still tripping: the earlier confirmation stays for the user.
        assert_eq!(state.accepted, Some(25));
    }

    #[tokio::test]
    async fn touched_or_pending_row_not_removed() {
        let (f, ids) = inbox_rows(40).await;
        let pending = seed_with(
            &f,
            "p",
            Location::Inbox,
            t0() - hours(24 * 30),
            Some(false),
            Some(ActionStatus::Pending),
        )
        .await;
        mark(&f, pending, t0() - hours(13)).await;
        f.provider.remove_from_box("p");
        remove(&f, 0..2);
        done(&f).await;
        at(&f, 13);
        // The server moved id0 at the run's start.
        f.mails
            .record_action(
                ids[0],
                ActionResult {
                    status: ActionStatus::Applied,
                    location: Location::Inbox,
                    provider_id: row(&f, ids[0]).provider_id,
                    review: None,
                    at: t0() + hours(13),
                },
                None,
            )
            .await
            .unwrap();
        let counts = done(&f).await;
        assert!(stored(&f, ids[0]));
        assert!(!stored(&f, ids[1]));
        assert!(stored(&f, pending));
        assert_eq!(
            (counts.prune.pruned, counts.prune.waiting),
            (1, 1),
            "the refused row waits"
        );
        assert_eq!(prune_of(&f).total, 1);
    }

    /// Three rows, id0 gone 13 h ago and still absent.
    async fn one_ripe() -> (Fixture, Vec<MailId>) {
        let (f, ids) = inbox_rows(3).await;
        mark(&f, ids[0], t0() - hours(13)).await;
        remove(&f, 0..1);
        (f, ids)
    }

    async fn run_until(f: &Fixture, stop: &StopAfter) -> InventoryOutcome {
        InventoryReconcile::new(f.deps.clone())
            .execute(&f.account, f.provider.as_ref(), stop)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn stop_during_count_or_walk_writes_no_state() {
        // During the count (the first three checks), then at the walk's
        // first row.
        for n in [1, 3] {
            let (f, ids) = one_ripe().await;
            let outcome = run_until(&f, &StopAfter::new(n)).await;
            assert!(matches!(outcome, InventoryOutcome::Cut(_)), "{n}");
            assert!(stored(&f, ids[0]), "{n}");
            assert_eq!(f.resync.state(f.id()).prune, None, "{n}");
        }
    }

    #[tokio::test]
    async fn cut_after_removal_keeps_total() {
        let (f, ids) = one_ripe().await;
        let InventoryOutcome::Cut(counts) = run_until(&f, &StopAfter::new(4)).await else {
            panic!("not cut");
        };
        assert!(!stored(&f, ids[0]));
        assert_eq!(counts.prune.pruned, 1);
        assert_eq!(f.resync.state(f.id()).prune, None);
        assert_eq!(f.resync.pruned_total(f.id()), 1);
    }

    #[tokio::test]
    async fn shared_key_count_and_walk_agree() {
        /// `pairs` pairs of rows sharing a key, all absent, one entry by
        /// key each, and `others` rows present.
        async fn shared(pairs: usize, others: usize) -> (Fixture, Vec<MailId>) {
            let f = reconciling().await;
            let mut paired = Vec::new();
            for i in 0..pairs {
                for side in ["a", "b"] {
                    let name = format!("p{i}{side}");
                    paired.push(
                        seed_keyed(
                            &f,
                            &name,
                            Location::Inbox,
                            t0() - hours(24 * 30),
                            Some(false),
                            None,
                            Some(key(i)),
                        )
                        .await,
                    );
                    f.provider.remove_from_box(&name);
                }
                let mut moved = mail(&format!("new{i}"), Location::Inbox, t0());
                moved.meta.account = f.id();
                moved.meta.is_read = Some(false);
                moved.message_key = Some(key(i));
                f.provider.insert(moved);
            }
            seed_range(&f, 1000..1000 + others, Location::Inbox).await;
            (f, paired)
        }

        // One pair: exactly one of the two is absent, in both passes.
        let (f, paired) = shared(1, 0).await;
        let counts = done(&f).await;
        assert_eq!(marked(&f, &paired), 1);
        assert_eq!(counts.prune.waiting, 1);
        assert_eq!((prune_of(&f).kept, prune_of(&f).missing), (2, 1));

        // 22 pairs over 220 rows: 22 missing is 10 %, it holds, and the
        // walk marks as many as the count found.
        let (f, paired) = shared(22, 176).await;
        let counts = done(&f).await;
        assert!(!counts.prune.suspended);
        assert_eq!((prune_of(&f).kept, prune_of(&f).missing), (220, 22));
        assert_eq!(marked(&f, &paired), 22);

        // 22 pairs alone: 22 of 44 trips, nothing is marked.
        let (f, paired) = shared(22, 0).await;
        let counts = done(&f).await;
        assert!(counts.prune.suspended);
        assert_eq!((prune_of(&f).kept, prune_of(&f).missing), (44, 22));
        assert_eq!(marked(&f, &paired), 0);
    }

    #[tokio::test]
    async fn dry_run_prunes_the_same() {
        let (f, ids) = one_ripe().await;
        f.settings.store_mode(Mode::DryRun);
        let counts = done(&f).await;
        assert!(!stored(&f, ids[0]));
        assert_eq!(counts.prune.pruned, 1);
        assert_eq!(pruned_entries(&f).len(), 1);
    }

    #[tokio::test]
    async fn gone_by_locate_removed_after_twelve_hours() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        seed(&f, "m2", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.remove_from_box("m1");
        f.pass().await;
        assert_eq!(row(&f, id).gone_since, Some(t0()));

        at(&f, 13);
        let counts = done(&f).await;
        assert!(!stored(&f, id));
        assert_eq!(counts.prune.pruned, 1);
    }

    fn epoch() -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH
    }

    fn fixed() -> DateTime<Utc> {
        t0() - hours(24 * 9)
    }

    fn stored_date(f: &Fixture, id: MailId) -> DateTime<Utc> {
        f.mails
            .rows()
            .into_iter()
            .find(|(row_id, _, _)| *row_id == id)
            .unwrap()
            .1
            .meta
            .received_at
    }

    fn fetches(f: &Fixture) -> Vec<String> {
        f.calls()
            .into_iter()
            .filter(|c| c.starts_with("fetch"))
            .collect()
    }

    #[tokio::test]
    async fn implausible_matched_row_is_refetched_and_repaired() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, epoch()).await;
        f.provider.set_box_received_at("m1", fixed());
        let counts = done(&f).await;
        assert_eq!(fetches(&f).len(), 1);
        assert!(fetches(&f)[0].contains("m1"));
        assert_eq!(stored_date(&f, id), fixed());
        assert_eq!(counts.dates_repaired, 1);
    }

    #[tokio::test]
    async fn plausible_row_is_not_fetched() {
        let f = reconciling().await;
        seed(&f, "m1", Location::Inbox, t0() - hours(24 * 7)).await;
        let counts = done(&f).await;
        assert!(fetches(&f).is_empty());
        assert_eq!(counts.dates_repaired, 0);
    }

    #[tokio::test]
    async fn unmatched_implausible_row_is_not_fetched() {
        let f = reconciling().await;
        seed(&f, "m1", Location::Inbox, epoch()).await;
        f.provider.remove_from_box("m1");
        done(&f).await;
        assert!(fetches(&f).is_empty());
    }

    #[tokio::test]
    async fn gone_implausible_row_is_not_fetched() {
        for matched in [true, false] {
            let f = reconciling().await;
            let id = seed(&f, "m1", Location::Inbox, epoch()).await;
            mark(&f, id, t0() - hours(1)).await;
            if !matched {
                f.provider.remove_from_box("m1");
            }
            done(&f).await;
            assert!(fetches(&f).is_empty(), "matched: {matched}");
        }
    }

    #[tokio::test]
    async fn pruned_row_is_not_fetched() {
        let (f, ids) = inbox_rows(3).await;
        let old = seed_keyed(
            &f,
            "old",
            Location::Inbox,
            epoch(),
            Some(false),
            None,
            Some(key(9)),
        )
        .await;
        mark(&f, old, t0() - hours(13)).await;
        f.provider.remove_from_box("old");
        let counts = done(&f).await;
        assert_eq!(counts.prune.pruned, 1);
        assert!(!stored(&f, old));
        assert!(fetches(&f).is_empty());
        assert_eq!(ids.len(), 3);
    }

    #[tokio::test]
    async fn repair_fetches_the_mailbox_id() {
        let f = reconciling().await;
        let k = domain::MessageKey::new("<k@example.test>").unwrap();
        let id = seed_keyed(
            &f,
            "old",
            Location::Inbox,
            epoch(),
            Some(false),
            None,
            Some(k.clone()),
        )
        .await;
        f.provider.remove_from_box("old");
        let mut moved = crate::sync::account::tests::mail("new", Location::Inbox, fixed());
        moved.meta.is_read = Some(false);
        moved.message_key = Some(k);
        f.provider.insert(moved);
        let counts = done(&f).await;
        let calls = fetches(&f);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].contains("new"), "{calls:?}");
        assert_eq!(stored_date(&f, id), fixed());
        assert_eq!(counts.dates_repaired, 1);
    }

    #[tokio::test]
    async fn failed_repair_fetch_logs_and_continues() {
        capture_warnings();
        let f = reconciling().await;
        let bad = seed(&f, "badmail7", Location::Inbox, epoch()).await;
        let other = seed(&f, "m2", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_location("m2", Location::Archive);
        f.provider.fail_on(
            "fetch badmail7",
            MailProviderError::Failed {
                detail: "boom".to_owned(),
            },
        );
        let counts = done(&f).await;
        assert!(!counts.failed);
        assert_eq!(counts.dates_repaired, 0);
        assert_eq!(stored_date(&f, bad), epoch());
        assert_eq!(row(&f, other).location, Location::Archive);
        let logs = logs();
        assert!(logs.contains("received_at_repair_failed"), "{logs}");
        assert!(logs.contains("boom"), "{logs}");
        assert!(!logs.contains("badmail7"), "no mail id in the log: {logs}");
    }

    #[tokio::test]
    async fn unavailable_repair_fetch_stops_the_repairs() {
        capture_warnings();
        let f = reconciling().await;
        let first = seed(&f, "m1", Location::Inbox, epoch()).await;
        let second = seed(&f, "m2", Location::Inbox, epoch()).await;
        let third = seed(&f, "m3", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_received_at("m1", fixed());
        f.provider.set_box_received_at("m2", fixed());
        f.provider.set_box_location("m3", Location::Archive);
        f.provider.fail_on(
            "fetch",
            MailProviderError::Unavailable {
                detail: "down".to_owned(),
                retry_at: None,
            },
        );
        let counts = done(&f).await;
        assert_eq!(fetches(&f).len(), 1, "{:?}", fetches(&f));
        assert_eq!(counts.dates_repaired, 0);
        assert_eq!(stored_date(&f, first), epoch());
        assert_eq!(stored_date(&f, second), epoch());
        assert_eq!(row(&f, third).location, Location::Archive);
        let logs = logs();
        assert_eq!(
            logs.matches("received_at_repair_failed").count(),
            1,
            "{logs}"
        );
    }

    #[tokio::test]
    async fn future_dated_row_is_refetched_and_repaired() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, t0() + hours(24 * 30)).await;
        f.provider.set_box_received_at("m1", fixed());
        let counts = done(&f).await;
        assert_eq!(fetches(&f).len(), 1);
        assert_eq!(stored_date(&f, id), fixed());
        assert_eq!(counts.dates_repaired, 1);
        assert_eq!(
            f.mails.repair_bounds(),
            vec![(domain::received_floor(), t0() + hours(24))]
        );
    }

    #[tokio::test]
    async fn row_inside_the_margin_is_not_fetched() {
        let f = reconciling().await;
        seed(&f, "m1", Location::Inbox, t0() + hours(12)).await;
        let counts = done(&f).await;
        assert!(fetches(&f).is_empty());
        assert_eq!(counts.dates_repaired, 0);
    }

    #[tokio::test]
    async fn repair_follows_a_written_update() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, epoch()).await;
        f.provider.set_box_received_at("m1", fixed());
        f.provider.set_box_location("m1", Location::Archive);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Archive);
        assert_eq!(fetches(&f).len(), 1);
        assert_eq!(stored_date(&f, id), fixed());
        assert_eq!(counts.dates_repaired, 1);
    }

    #[tokio::test]
    async fn repair_follows_an_update_refused_by_the_guard() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, epoch()).await;
        use ports::MailRepository;
        f.mails
            .record_action(
                id,
                ActionResult {
                    status: ActionStatus::Applied,
                    location: Location::Inbox,
                    provider_id: row(&f, id).provider_id,
                    review: None,
                    at: t0(),
                },
                None,
            )
            .await
            .unwrap();
        f.provider.set_box_received_at("m1", fixed());
        f.provider.set_box_location("m1", Location::Archive);
        let counts = done(&f).await;
        assert_eq!(row(&f, id).location, Location::Inbox);
        assert_eq!(fetches(&f).len(), 1);
        assert_eq!(stored_date(&f, id), fixed());
        assert_eq!(counts.dates_repaired, 1);
    }

    #[tokio::test]
    async fn same_date_is_not_counted() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, epoch()).await;
        let counts = done(&f).await;
        assert_eq!(fetches(&f).len(), 1);
        assert_eq!(stored_date(&f, id), epoch());
        assert_eq!(counts.dates_repaired, 0);
    }

    #[tokio::test]
    async fn refused_repair_is_not_counted() {
        let f = reconciling().await;
        let id = seed(&f, "m1", Location::Inbox, epoch()).await;
        f.provider.set_box_received_at("m1", fixed());
        f.mails.refuse_repairs();
        let counts = done(&f).await;
        assert_eq!(fetches(&f).len(), 1);
        assert_eq!(stored_date(&f, id), epoch());
        assert_eq!(counts.dates_repaired, 0);
    }

    #[tokio::test]
    async fn reconnect_repair_fetch_stops_the_repairs() {
        capture_warnings();
        let f = reconciling().await;
        let first = seed(&f, "m1", Location::Inbox, epoch()).await;
        let second = seed(&f, "m2", Location::Inbox, epoch()).await;
        let third = seed(&f, "m3", Location::Inbox, t0() - hours(24 * 30)).await;
        f.provider.set_box_received_at("m1", fixed());
        f.provider.set_box_received_at("m2", fixed());
        f.provider.set_box_location("m3", Location::Archive);
        f.provider.fail_on(
            "fetch",
            MailProviderError::Reconnect {
                detail: "revoked".to_owned(),
                refused: None,
            },
        );
        let counts = done(&f).await;
        assert_eq!(fetches(&f).len(), 1, "{:?}", fetches(&f));
        assert_eq!(counts.dates_repaired, 0);
        assert_eq!(stored_date(&f, first), epoch());
        assert_eq!(stored_date(&f, second), epoch());
        assert_eq!(row(&f, third).location, Location::Archive);
        let logs = logs();
        assert_eq!(
            logs.matches("received_at_repair_failed").count(),
            1,
            "{logs}"
        );
    }

    #[tokio::test]
    async fn not_found_repair_fetch_continues() {
        capture_warnings();
        let f = reconciling().await;
        let first = seed(&f, "m1", Location::Inbox, epoch()).await;
        let second = seed(&f, "m2", Location::Inbox, epoch()).await;
        f.provider.set_box_received_at("m2", fixed());
        f.provider.fail_on("fetch m1", MailProviderError::NotFound);
        let counts = done(&f).await;
        assert_eq!(fetches(&f).len(), 2, "{:?}", fetches(&f));
        assert_eq!(stored_date(&f, first), epoch());
        assert_eq!(stored_date(&f, second), fixed());
        assert_eq!(counts.dates_repaired, 1);
        let logs = logs();
        assert_eq!(
            logs.matches("received_at_repair_failed").count(),
            1,
            "{logs}"
        );
        assert!(logs.contains("not_found"), "{logs}");
    }
}
