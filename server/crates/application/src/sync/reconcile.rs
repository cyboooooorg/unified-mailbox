//! `Reconcile`: the database follows the mailbox for the mails the pass
//! listed, and for those that left the inbox or the junk folder.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use domain::{
    Account, Actor, AuditAction, AuditEntry, AuditValue, Changes, Gone, Location, MailUpdate,
    ReconcileStep, Resource, Seen, SyncFolder, absence, covered_since, located_step, match_listed,
    reconcile_step,
};
use ports::{MailProvider, MailProviderError, ReconcileRow, RepositoryError, StopSignal};
use tracing::{info, warn};

use super::account::FolderListing;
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
    fn is_zero(&self) -> bool {
        *self == Self::default()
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
/// ([`reconcile_step`]). A mail stored in the inbox or junk, received
/// inside the listings' reach and missing from both complete listings is
/// located ([`MailProvider::locate`], at most [`LOCATE_PER_PASS`] per
/// pass, newest first): it takes its real location, or is marked gone
/// when the provider no longer has it. Writes are compare-and-set and
/// skip a row the server touched since `reconcile_from`: a lost one
/// waits for the next pass. A location change is audited with the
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
    ) -> Result<ReconcileOutcome, RepositoryError> {
        let outcome = self
            .run(account, provider, listings, reconcile_from, stop)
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

        let mut to_locate = Vec::new();
        for (row, matched) in rows.iter().zip(matches) {
            if stop.stopped() {
                return Ok(ReconcileOutcome::Cut(counts));
            }
            let absent = absence(&row.stored, complete, covered);
            match reconcile_step(&row.stored, matched.map(|i| &seen[i]), absent) {
                ReconcileStep::Nothing => {}
                ReconcileStep::Update(update) => {
                    self.write(account, row, &update, reconcile_from, &mut counts)
                        .await?;
                }
                ReconcileStep::Locate => {
                    if to_locate.len() < LOCATE_PER_PASS {
                        to_locate.push(row);
                    } else {
                        counts.locate_deferred += 1;
                    }
                }
            }
        }

        for row in to_locate {
            if stop.stopped() {
                return Ok(ReconcileOutcome::Cut(counts));
            }
            let located = match provider.locate(&row.stored.provider_id).await {
                Ok(location) => Ok(location),
                Err(MailProviderError::NotFound) => Err(Gone),
                Err(
                    error @ (MailProviderError::Reconnect { .. }
                    | MailProviderError::Unavailable { .. }),
                ) => return Ok(ReconcileOutcome::Ended(error, counts)),
                Err(_) => {
                    warn!(
                        account = account.id.get(),
                        code = "reconcile_locate_failed",
                        "sync: mail not located"
                    );
                    counts.locate_failed += 1;
                    continue;
                }
            };
            if let ReconcileStep::Update(update) = located_step(&row.stored, located) {
                self.write(account, row, &update, reconcile_from, &mut counts)
                    .await?;
            }
        }

        Ok(ReconcileOutcome::Done(counts))
    }

    /// Writes one update, with its audit entry when the location changes,
    /// and counts it when the compare-and-set won.
    async fn write(
        &self,
        account: &Account,
        row: &ReconcileRow,
        update: &MailUpdate,
        reconcile_from: DateTime<Utc>,
        counts: &mut ReconcileCounts,
    ) -> Result<(), RepositoryError> {
        let deps = &self.0;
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
                        is_read: *is_read,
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
}
