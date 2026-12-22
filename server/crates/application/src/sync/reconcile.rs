//! `Reconcile`: the database follows the mailbox for the mails the pass
//! listed, and for those that left the inbox or the junk folder.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use domain::{
    Absence, Account, Actor, AuditAction, AuditEntry, AuditValue, Changes, Gone, Location,
    MailUpdate, ReconcileStep, Resource, Seen, SyncFolder, absence, covered_since, located_step,
    match_listed, reconcile_step,
};
use ports::{MailProvider, MailProviderError, ReconcileRow, RepositoryError, StopSignal};
use tracing::{info, warn};

use super::account::FolderListing;
use super::locate::locate_row;
use crate::Deps;

/// Most `locate` calls per pass and account; the other candidates wait
/// for the next pass.
pub const LOCATE_PER_PASS: usize = 100;

/// What one reconciliation wrote, and what it could not ask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileCounts {
    /// Locations taken from the mailbox.
    pub moved: u64,
    /// Read states taken from the mailbox over a known one.
    pub read: u64,
    /// Mails the provider no longer has: `gone_since` set.
    pub gone: u64,
    /// Gone mails listed or located again: `gone_since` cleared.
    pub back: u64,
    /// `locate` calls that failed; the mail stays a candidate.
    pub locate_failed: u64,
    /// Candidates over [`LOCATE_PER_PASS`], left for the next pass.
    pub locate_deferred: u64,
}

impl ReconcileCounts {
    pub(crate) fn is_zero(&self) -> bool {
        *self == Self::default()
    }

    /// Adds `other`'s counts to these.
    pub(crate) fn add(&mut self, other: &ReconcileCounts) {
        self.moved += other.moved;
        self.read += other.read;
        self.gone += other.gone;
        self.back += other.back;
        self.locate_failed += other.locate_failed;
        self.locate_deferred += other.locate_deferred;
    }
}

/// How the reconciliation ended.
pub(crate) enum ReconcileOutcome {
    Done(ReconcileCounts),
    /// The provider ended the pass (`Reconnect` or `Unavailable`).
    Ended(MailProviderError, ReconcileCounts),
    /// The stop was raised before the reconciliation was done.
    Cut(ReconcileCounts),
}

/// Reconciles one account's stored mails with the pass's listings of the
/// inbox and the junk folder, before they are indexed.
///
/// A listed mail takes the mailbox's location and read state
/// ([`reconcile_step`]). One matched by its message key alone is looked up
/// by its stored id first: an id the mailbox still has wins, and only a
/// dead one gives way to the listed id.
///
/// A mail stored in the inbox or junk, received inside the listings'
/// reach and missing from both complete listings is located
/// ([`MailProvider::locate`], at most [`LOCATE_PER_PASS`] per pass, newest
/// first): it takes its real location and id, or is marked gone when the
/// provider no longer has it (or the id it finds is another row's).
///
/// Writes are compare-and-set and skip a row the server touched since
/// `reconcile_from`: a lost one waits for the next pass. A location change is audited with the
/// `mailbox` actor; a read state or a gone mark is not. Nothing is
/// written to the mailbox, so dry-run reconciles the same way. Logs
/// carry codes and counters, never a mail id or an address.
pub(crate) struct Reconcile(Deps);

impl Reconcile {
    pub(crate) fn new(deps: Deps) -> Self {
        Reconcile(deps)
    }

    pub(crate) async fn execute(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        listings: &[FolderListing],
        reconcile_from: DateTime<Utc>,
        stop: &dyn StopSignal,
        locate: bool,
    ) -> Result<ReconcileOutcome, RepositoryError> {
        let outcome = self
            .run(account, provider, listings, reconcile_from, stop, locate)
            .await?;
        // Also when the pass was cut or ended: what was written stays.
        let (ReconcileOutcome::Done(counts)
        | ReconcileOutcome::Ended(_, counts)
        | ReconcileOutcome::Cut(counts)) = &outcome;
        if !counts.is_zero() {
            info!(
                account = account.id.get(),
                moved = counts.moved,
                read = counts.read,
                gone = counts.gone,
                back = counts.back,
                locate_failed = counts.locate_failed,
                locate_deferred = counts.locate_deferred,
                "sync: reconciled"
            );
        }
        Ok(outcome)
    }

    async fn run(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        listings: &[FolderListing],
        reconcile_from: DateTime<Utc>,
        stop: &dyn StopSignal,
        locate: bool,
    ) -> Result<ReconcileOutcome, RepositoryError> {
        let deps = &self.0;
        let mut counts = ReconcileCounts::default();
        let Some(oldest) = listings.iter().map(|l| l.since).min() else {
            return Ok(ReconcileOutcome::Done(counts));
        };
        let sinces: Vec<_> = listings.iter().map(|l| l.since).collect();
        let covered = covered_since(&sinces);
        let complete = listings.iter().all(|l| l.listing.complete);

        let seen = seen_of(listings);
        let listed: Vec<_> = seen.iter().map(|s| s.provider_id.clone()).collect();
        let rows = deps
            .mails
            .reconcile_rows(account.id, oldest, &listed)
            .await?;
        let stored: Vec<_> = rows.iter().map(|row| row.stored.clone()).collect();
        let matches = match_listed(&stored, &seen);

        let mut by_key = Vec::new();
        let mut to_locate = Vec::new();
        for (row, matched) in rows.iter().zip(matches) {
            if stop.stopped() {
                return Ok(ReconcileOutcome::Cut(counts));
            }
            let listed = matched.map(|i| &seen[i]);
            if let Some(entry) = listed
                && entry.provider_id != row.stored.provider_id
            {
                by_key.push((row, Some(entry)));
                continue;
            }
            let absent = absence(&row.stored, complete, covered);
            match reconcile_step(&row.stored, listed, absent) {
                // Only the full inventory produces `Prune`.
                ReconcileStep::Nothing | ReconcileStep::Prune => {}
                ReconcileStep::Update(update) => {
                    write(deps, account, row, &update, reconcile_from, &mut counts).await?;
                }
                // The full resync's inventory settles these rows instead.
                ReconcileStep::Locate if !locate => {}
                ReconcileStep::Locate => {
                    if to_locate.len() < LOCATE_PER_PASS {
                        to_locate.push((row, None));
                    } else {
                        counts.locate_deferred += 1;
                    }
                }
            }
        }

        // The key matches come first, so that a row located by its key
        // finds the ids they took already stored. They are not capped: the
        // listing bounds them, and one left out would be indexed as a new
        // mail.
        for (row, listed) in by_key.into_iter().chain(to_locate) {
            if stop.stopped() {
                return Ok(ReconcileOutcome::Cut(counts));
            }
            // A row matched by its key alone is looked up by id only: the
            // listed entry already is what its key finds.
            let key = row.stored.message_key.as_ref();
            let found = locate_row(
                deps,
                account.id,
                provider,
                &row.stored.provider_id,
                key.filter(|_| listed.is_none()),
            )
            .await?;
            let step = match (found, listed) {
                (Ok(located), _) => located_step(&row.stored, Ok(located)),
                (Err(MailProviderError::NotFound), Some(entry)) => {
                    reconcile_step(&row.stored, Some(entry), Absence::Unknown)
                }
                (Err(MailProviderError::NotFound), None) => located_step(&row.stored, Err(Gone)),
                (
                    Err(
                        error @ (MailProviderError::Reconnect { .. }
                        | MailProviderError::Unavailable { .. }),
                    ),
                    _,
                ) => return Ok(ReconcileOutcome::Ended(error, counts)),
                (Err(_), _) => {
                    warn!(
                        account = account.id.get(),
                        code = "reconcile_locate_failed",
                        "sync: mail not located"
                    );
                    counts.locate_failed += 1;
                    continue;
                }
            };
            if let ReconcileStep::Update(update) = step {
                write(deps, account, row, &update, reconcile_from, &mut counts).await?;
            }
        }

        Ok(ReconcileOutcome::Done(counts))
    }
}

/// Writes one update, with its audit entry when the location changes,
/// and counts it when the compare-and-set won. Shared by the incremental
/// reconciliation and the full resync's inventory.
pub(crate) async fn write(
    deps: &Deps,
    account: &Account,
    row: &ReconcileRow,
    update: &MailUpdate,
    reconcile_from: DateTime<Utc>,
    counts: &mut ReconcileCounts,
) -> Result<(), RepositoryError> {
    let at = deps.clock.now();
    let entry = update
        .location
        .as_ref()
        .map(|to| moved_entry(account, row, update, to, at));
    let written = deps
        .mails
        .reconcile(row.id, &row.stored, update, reconcile_from, at, entry)
        .await?;
    if !written {
        return Ok(());
    }
    if update.location.is_some() {
        counts.moved += 1;
    }
    if update.is_read.is_some() && row.stored.is_read.is_some() {
        counts.read += 1;
    }
    match update.gone {
        Some(true) => counts.gone += 1,
        Some(false) => counts.back += 1,
        None => {}
    }
    Ok(())
}

/// The `mailbox` entry of a location taken from the mailbox.
fn moved_entry(
    account: &Account,
    row: &ReconcileRow,
    update: &MailUpdate,
    to: &Location,
    at: DateTime<Utc>,
) -> AuditEntry {
    let action = if update.review.is_some() {
        AuditAction::Rescued
    } else {
        AuditAction::Moved
    };
    let from = &row.stored.location;
    let mut changes = vec![(
        "location",
        AuditValue::Text(from.code().to_owned()),
        AuditValue::Text(to.code().to_owned()),
    )];
    if from.folder_path().is_some() || to.folder_path().is_some() {
        changes.push(("folder_path", folder_value(from), folder_value(to)));
    }
    AuditEntry::new(
        at,
        &Actor::mailbox(account.id, &account.email),
        Resource::Mail,
        action,
    )
    .resource_id(row.id.to_string())
    .resource_label(row.subject.clone())
    .account_id(account.id)
    .changes(Changes::diff(changes))
}

fn folder_value(location: &Location) -> AuditValue {
    location.folder_path().map_or(AuditValue::Null, |path| {
        AuditValue::Text(path.to_path_string())
    })
}

/// The listed mails of both folders; an id in both is `Junk`, as a
/// provider that files a mail in both reports it (Gmail's `SPAM` wins
/// over `INBOX`).
fn seen_of(listings: &[FolderListing]) -> Vec<Seen> {
    let mut seen: Vec<Seen> = Vec::new();
    let mut at: HashMap<domain::ProviderMailId, usize> = HashMap::new();
    for listing in listings {
        let location = match listing.folder {
            SyncFolder::Inbox => Location::Inbox,
            SyncFolder::Junk => Location::Junk,
            // The Sent listing is never reconciled; the arm only keeps
            // the match total.
            SyncFolder::Sent => Location::Sent,
        };
        for item in &listing.listing.items {
            match at.get(&item.id) {
                Some(&i) => {
                    if location == Location::Junk {
                        seen[i].location = Location::Junk;
                    }
                }
                None => {
                    at.insert(item.id.clone(), seen.len());
                    seen.push(Seen {
                        provider_id: item.id.clone(),
                        key: item.key.clone(),
                        location: location.clone(),
                        is_read: item.is_read,
                    });
                }
            }
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::ProviderMailId;
    use ports::{Listed, Listing, SyncState};

    use super::*;
    use crate::sync::account::tests::{fixture, hours, row, seed, seed_keyed, t0};
    use crate::testing::StopFlag;

    fn folder(folder: SyncFolder, items: &[(&str, bool)]) -> FolderListing {
        let now = Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap();
        FolderListing {
            folder,
            state: SyncState::default(),
            now,
            since: now,
            complete: true,
            window_days: 2,
            listing: Listing {
                items: items
                    .iter()
                    .map(|(id, is_read)| Listed {
                        id: ProviderMailId::new(*id).unwrap(),
                        key: None,
                        is_read: Some(*is_read),
                    })
                    .collect(),
                complete: true,
            },
        }
    }

    #[test]
    fn seen_of_puts_a_mail_in_both_listings_in_junk() {
        let listings = [
            folder(SyncFolder::Inbox, &[("a", false), ("both", true)]),
            folder(SyncFolder::Junk, &[("both", true), ("j", false)]),
        ];
        let seen = seen_of(&listings);
        let at = |id: &str| {
            seen.iter()
                .filter(|s| s.provider_id.as_str() == id)
                .map(|s| s.location.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(seen.len(), 3);
        assert_eq!(at("a"), [Location::Inbox]);
        assert_eq!(at("both"), [Location::Junk]);
        assert_eq!(at("j"), [Location::Junk]);

        // Whichever listing comes first.
        let listings = [
            folder(SyncFolder::Junk, &[("both", true)]),
            folder(SyncFolder::Inbox, &[("both", true)]),
        ];
        let seen = seen_of(&listings);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].location, Location::Junk);
    }

    /// An inbox mail the box moved to the archive, missing from complete
    /// listings: the case `locate` settles.
    async fn archived_in_box() -> crate::sync::account::tests::Fixture {
        let f = fixture();
        seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        f.provider.set_box_location("m1", Location::Archive);
        f
    }

    async fn reconcile(f: &crate::sync::account::tests::Fixture, locate: bool) -> ReconcileOutcome {
        let mut listings = [
            folder(SyncFolder::Inbox, &[]),
            folder(SyncFolder::Junk, &[]),
        ];
        for listing in &mut listings {
            listing.since = t0() - chrono::TimeDelta::days(2);
        }
        Reconcile::new(f.deps.clone())
            .execute(
                &f.account,
                f.provider.as_ref(),
                &listings,
                t0(),
                &StopFlag::new(),
                locate,
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn reconcile_without_locate_calls_no_locate() {
        let f = archived_in_box().await;
        let ReconcileOutcome::Done(counts) = reconcile(&f, false).await else {
            panic!("not done");
        };
        assert!(f.provider.calls().iter().all(|c| !c.starts_with("locate")));
        assert_eq!(counts, ReconcileCounts::default());
        assert_eq!(row(&f, f.mails.rows()[0].0).location, Location::Inbox);

        // With `locate`, the same pass settles it.
        let ReconcileOutcome::Done(counts) = reconcile(&f, true).await else {
            panic!("not done");
        };
        assert_eq!(f.provider.calls(), ["locate m1"]);
        assert_eq!(counts.moved, 1);
    }

    fn key() -> domain::MessageKey {
        domain::MessageKey::new("<a@example.test>").unwrap()
    }

    async fn seeded(
        f: &crate::sync::account::tests::Fixture,
        id: &str,
        location: Location,
    ) -> domain::MailId {
        let received = t0() - hours(1);
        seed_keyed(f, id, location, received, Some(false), None, Some(key())).await
    }

    #[tokio::test]
    async fn a_mail_moved_under_a_new_id_keeps_its_row() {
        let f = fixture();
        let m1 = seeded(&f, "m1", Location::Inbox).await;
        f.provider.change_id("m1", "m2");
        f.provider.set_box_location("m2", Location::Archive);

        let ReconcileOutcome::Done(counts) = reconcile(&f, true).await else {
            panic!("not done");
        };
        assert_eq!(row(&f, m1).provider_id.as_str(), "m2");
        assert_eq!(row(&f, m1).location, Location::Archive);
        assert_eq!((counts.moved, counts.gone), (1, 0));
    }

    #[tokio::test]
    async fn an_id_held_by_another_row_is_gone() {
        let f = fixture();
        let m1 = seeded(&f, "m1", Location::Inbox).await;
        let s1 = seeded(&f, "s1", Location::Sent).await;
        f.provider.remove_from_box("m1");
        let sent = row(&f, s1);

        let ReconcileOutcome::Done(counts) = reconcile(&f, true).await else {
            panic!("not done");
        };
        assert_eq!(row(&f, m1).provider_id.as_str(), "m1");
        assert!(row(&f, m1).gone_since.is_some());
        assert_eq!(row(&f, s1), sent);
        assert_eq!((counts.moved, counts.gone), (0, 1));
    }

    /// Reconciles against complete listings whose inbox holds `ids`, each
    /// with [`key`].
    async fn reconcile_listed(
        f: &crate::sync::account::tests::Fixture,
        ids: &[&str],
        locate: bool,
    ) -> ReconcileCounts {
        let items: Vec<_> = ids.iter().map(|id| (*id, false)).collect();
        let mut listings = [
            folder(SyncFolder::Inbox, &items),
            folder(SyncFolder::Junk, &[]),
        ];
        for listing in &mut listings {
            listing.since = t0() - chrono::TimeDelta::days(2);
            for item in &mut listing.listing.items {
                item.key = Some(key());
            }
        }
        let outcome = Reconcile::new(f.deps.clone())
            .execute(
                &f.account,
                f.provider.as_ref(),
                &listings,
                t0(),
                &StopFlag::new(),
                locate,
            )
            .await
            .unwrap();
        match outcome {
            ReconcileOutcome::Done(counts) => counts,
            _ => panic!("not done"),
        }
    }

    #[tokio::test]
    async fn a_new_id_in_the_listing_is_taken_when_the_old_one_is_dead() {
        for locate in [true, false] {
            let f = fixture();
            let m1 = seeded(&f, "m1", Location::Inbox).await;
            f.provider.change_id("m1", "m2");

            let counts = reconcile_listed(&f, &["m2"], locate).await;

            assert_eq!(f.provider.calls(), ["locate m1"]);
            assert_eq!(row(&f, m1).provider_id.as_str(), "m2");
            assert_eq!(row(&f, m1).gone_since, None);
            assert_eq!(counts, ReconcileCounts::default());
        }
    }

    #[tokio::test]
    async fn a_dead_id_takes_the_listed_copy_not_another() {
        let f = fixture();
        let m1 = seeded(&f, "m1", Location::Inbox).await;
        let mut copy = f.provider.mail("m1").unwrap();
        // By its key, the box would find the archived copy first.
        f.provider.change_id("m1", "archived");
        f.provider.set_box_location("archived", Location::Archive);
        copy.meta.provider_id = ProviderMailId::new("m2").unwrap();
        f.provider.insert(copy);

        reconcile_listed(&f, &["m2"], true).await;

        assert_eq!(row(&f, m1).provider_id.as_str(), "m2");
        assert_eq!(row(&f, m1).location, Location::Inbox);
    }

    #[tokio::test]
    async fn a_live_id_wins_over_a_listed_copy() {
        for locate in [true, false] {
            let f = fixture();
            let m1 = seeded(&f, "m1", Location::Inbox).await;
            f.provider.set_box_location("m1", Location::Archive);

            let counts = reconcile_listed(&f, &["copy"], locate).await;

            assert_eq!(row(&f, m1).provider_id.as_str(), "m1");
            assert_eq!(row(&f, m1).location, Location::Archive);
            assert_eq!((counts.moved, counts.gone), (1, 0));
        }
    }

    #[tokio::test]
    async fn an_id_that_cannot_be_checked_is_kept() {
        let f = fixture();
        let m1 = seeded(&f, "m1", Location::Inbox).await;
        let before = row(&f, m1);
        let error = MailProviderError::Rejected {
            detail: "folder_unknown".to_owned(),
        };
        f.provider.fail_on("locate m1", error);

        let counts = reconcile_listed(&f, &["copy"], true).await;

        assert_eq!(row(&f, m1), before);
        assert_eq!(counts.locate_failed, 1);
    }

    #[tokio::test]
    async fn one_listed_copy_serves_one_of_two_rows() {
        let f = fixture();
        let a = seeded(&f, "a", Location::Inbox).await;
        let b = seeded(&f, "b", Location::Inbox).await;
        f.provider.remove_from_box("a");
        f.provider.change_id("b", "new");

        let counts = reconcile_listed(&f, &["new"], true).await;

        let ids = [a, b].map(|id| row(&f, id).provider_id.as_str().to_owned());
        assert_eq!(ids.iter().filter(|id| *id == "new").count(), 1);
        assert_eq!(counts.gone, 1);
    }

    #[tokio::test]
    async fn a_copy_left_by_a_live_id_goes_to_the_row_that_lost_its_own() {
        let f = fixture();
        // Rows come newest id first: `live` is matched to the copy first.
        let dead = seeded(&f, "dead", Location::Inbox).await;
        let live = seeded(&f, "live", Location::Inbox).await;
        f.provider.set_box_location("live", Location::Archive);
        f.provider.remove_from_box("dead");
        let mut copy = f.provider.mail("live").unwrap();
        f.provider.remove_from_box("live");
        copy.meta.provider_id = ProviderMailId::new("new").unwrap();
        copy.meta.location = Location::Inbox;
        f.provider.insert(copy.clone());
        copy.meta.provider_id = ProviderMailId::new("live").unwrap();
        copy.meta.location = Location::Archive;
        f.provider.insert(copy);

        let counts = reconcile_listed(&f, &["new"], true).await;

        assert_eq!(row(&f, live).provider_id.as_str(), "live");
        assert_eq!(row(&f, live).location, Location::Archive);
        assert_eq!(row(&f, dead).provider_id.as_str(), "new");
        assert_eq!((counts.moved, counts.gone), (1, 0));
    }
}
