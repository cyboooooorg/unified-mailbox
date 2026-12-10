//! `InventoryReconcile`: the database follows the mailbox for every
//! stored mail, from the provider's full inventory.

use std::collections::{HashMap, HashSet};

use domain::{
    Account, Inventoried, InventoryComplete, MessageKey, ProviderMailId, ReconcileStep,
    inventory_step,
};
use ports::{MailProvider, MailProviderError, RepositoryError, StopSignal};
use tracing::{info, warn};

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
}

/// How the inventory reconciliation ended.
pub(crate) enum InventoryOutcome {
    Done(InventoryCounts),
    /// The provider ended the pass (`Reconnect` or `Unavailable`).
    Ended(MailProviderError, InventoryCounts),
    /// The stop was raised before the reconciliation was done.
    Cut(InventoryCounts),
}

/// Reconciles every stored mail of an account, gone ones included, with
/// the provider's full inventory ([`MailProvider::inventory`]).
///
/// Each stored row is matched by provider id, else by message key unless
/// the entry's id is another stored row's, and takes the entry's location,
/// read state, id and key ([`inventory_step`]). A row absent from a
/// complete inventory is marked gone; a gone row found again is cleared.
/// A cut inventory concludes nothing about what it did not reach, and an
/// empty one over stored mails concludes nothing at all. Writes are
/// compare-and-set and skip a row the server touched since the inventory
/// was asked for. A location change is audited with the `mailbox` actor,
/// as [`super::reconcile::Reconcile`] does. Nothing is written to the
/// mailbox, so dry-run reconciles the same way. Logs carry codes and
/// counters, never a mail id or an address.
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

        let mut by_id: HashMap<&ProviderMailId, usize> = HashMap::new();
        let mut by_key: HashMap<&MessageKey, usize> = HashMap::new();
        for (i, entry) in inventory.mails.iter().enumerate() {
            by_id.entry(&entry.provider_id).or_insert(i);
            if let Some(key) = &entry.key {
                by_key.entry(key).or_insert(i);
            }
        }

        let mut used: HashSet<usize> = HashSet::new();
        let mut after = None;
        let mut first = true;
        loop {
            let rows = deps.mails.inventory_rows(account.id, after, PAGE).await?;
            let Some(last) = rows.last() else {
                break;
            };
            after = Some(last.id);
            if first && inventory.mails.is_empty() {
                // A mailbox that lists nothing over stored mails is a
                // failed read, not an emptied mailbox.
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
            first = false;

            // A key match whose id another stored row holds belongs to
            // that row.
            let key_matched: Vec<&Inventoried> = rows
                .iter()
                .filter(|row| !by_id.contains_key(&row.stored.provider_id))
                .filter_map(|row| row.stored.message_key.as_ref())
                .filter_map(|key| by_key.get(key))
                .map(|&i| &inventory.mails[i])
                .collect();
            let ids: Vec<_> = key_matched.iter().map(|e| e.provider_id.clone()).collect();
            let known: HashSet<ProviderMailId> = if ids.is_empty() {
                HashSet::new()
            } else {
                deps.mails.known(account.id, &ids).await?
            };

            for row in &rows {
                if stop.stopped() {
                    return Ok(InventoryOutcome::Cut(counts));
                }
                // An entry serves one stored row per run: a second row
                // with the same key would take the same provider id.
                let matched = match by_id.get(&row.stored.provider_id) {
                    Some(&i) => Some(i),
                    None => row
                        .stored
                        .message_key
                        .as_ref()
                        .and_then(|key| by_key.get(key))
                        .copied()
                        .filter(|&i| !known.contains(&inventory.mails[i].provider_id)),
                }
                .filter(|i| used.insert(*i));
                let found = matched.map(|i| &inventory.mails[i]);
                if let ReconcileStep::Update(update) =
                    inventory_step(&row.stored, found, complete, reconcile_from)
                {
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
            }
            if rows.len() < PAGE {
                break;
            }
        }
        Ok(InventoryOutcome::Done(counts))
    }
}

#[cfg(test)]
mod tests {
    use domain::{ActionStatus, AuditAction, FolderPath, Location, Mode};
    use ports::ActionResult;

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
}
