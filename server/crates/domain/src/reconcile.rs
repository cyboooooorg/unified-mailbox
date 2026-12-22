//! Webmail reconciliation: what to do about one stored mail when the
//! mailbox may have moved, read or removed it behind the server's back.
//!
//! Ported from Mailbot `app/worker.py:821-884`. Everything here is pure:
//! the use case lists the mailbox, matches the listing to the stored
//! mails ([`match_listed`]), asks for a step, and applies it.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{DateTime, TimeDelta, Utc};

use crate::mail::{Location, MessageKey, ProviderMailId};
use crate::processing::Review;
use crate::prune::PRUNE_DELAY;

/// Slack added to the oldest listing's reach: a mail received just
/// before it may be missing from the listing for provider reasons.
pub const ABSENCE_MARGIN: TimeDelta = TimeDelta::hours(1);

/// A mail as stored, the fields reconciliation compares. Pending rows
/// are filtered out by the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub provider_id: ProviderMailId,
    pub message_key: Option<MessageKey>,
    /// With its folder path.
    pub location: Location,
    /// `None` when never known.
    pub is_read: Option<bool>,
    pub received_at: DateTime<Utc>,
    /// When the provider stopped having the mail; `None` while it has it.
    pub gone_since: Option<DateTime<Utc>>,
}

impl Stored {
    /// Whether the provider stopped having the mail.
    pub fn is_gone(&self) -> bool {
        self.gone_since.is_some()
    }
}

/// A mail as a listing shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub provider_id: ProviderMailId,
    pub key: Option<MessageKey>,
    /// `Inbox` or `Junk`: the folders that are reconciled (`Sent` is
    /// listed apart and never reconciled).
    pub location: Location,
    /// `None` when the provider could not tell it: the stored read
    /// state is kept.
    pub is_read: Option<bool>,
}

/// What a mail missing from the listings tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Absence {
    /// The listings reached this mail, so its absence means it moved.
    Conclusive,
    /// The listings may simply not reach it: say nothing.
    Unknown,
}

/// The fields to change on a stored mail; `None` leaves a field alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailUpdate {
    pub location: Option<Location>,
    pub is_read: Option<bool>,
    pub provider_id: Option<ProviderMailId>,
    pub message_key: Option<MessageKey>,
    /// Only ever `Some(Review::Rescued)`.
    pub review: Option<Review>,
    /// `Some(true)` sets `gone_since`, `Some(false)` clears it.
    pub gone: Option<bool>,
}

impl MailUpdate {
    /// Whether no field would change.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What to do about one stored mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileStep {
    Nothing,
    Update(MailUpdate),
    /// Ask the provider where the mail is now.
    Locate,
    /// Remove the row from the index: gone for at least `PRUNE_DELAY` and
    /// absent from a complete inventory.
    Prune,
}

/// The provider no longer has the mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gone;

/// The date from which a missing mail is conclusive: the most recent
/// reach of the listings, plus [`ABSENCE_MARGIN`].
///
/// `sinces` holds, per listing, the `since` it was requested with.
/// Must not be empty.
pub fn covered_since(sinces: &[DateTime<Utc>]) -> DateTime<Utc> {
    let latest = sinces
        .iter()
        .max()
        .expect("covered_since needs at least one listing");
    *latest + ABSENCE_MARGIN
}

/// Whether a mail missing from the listings is conclusively gone from
/// them: the listings are all complete (or reach back past the mail),
/// the mail was in `Inbox` or `Junk`, was received at or after
/// `covered`, and is not already marked gone.
pub fn absence(stored: &Stored, listings_complete: bool, covered: DateTime<Utc>) -> Absence {
    let listed_place = matches!(stored.location, Location::Inbox | Location::Junk);
    if listings_complete && listed_place && stored.received_at >= covered && !stored.is_gone() {
        Absence::Conclusive
    } else {
        Absence::Unknown
    }
}

/// The step for one stored mail given its listed entry, if any.
///
/// With an entry: an update of what differs, `Nothing` when all agree.
/// A mail back from `Junk` to `Inbox` is marked `Rescued`; a listed mail
/// is no longer gone. An entry whose read state is unknown leaves the
/// stored one as it is. Without an entry: a conclusive absence asks to
/// locate the mail, otherwise nothing is said.
pub fn reconcile_step(stored: &Stored, seen: Option<&Seen>, absence: Absence) -> ReconcileStep {
    let Some(seen) = seen else {
        return match absence {
            Absence::Conclusive => ReconcileStep::Locate,
            Absence::Unknown => ReconcileStep::Nothing,
        };
    };
    let mut update = MailUpdate::default();
    if seen.location != stored.location {
        update.location = Some(seen.location.clone());
        update.review = rescued(&stored.location, &seen.location);
    }
    if let Some(is_read) = seen.is_read
        && stored.is_read != Some(is_read)
    {
        update.is_read = Some(is_read);
    }
    if seen.provider_id != stored.provider_id {
        update.provider_id = Some(seen.provider_id.clone());
    }
    if let Some(key) = &seen.key
        && stored.message_key.as_ref() != Some(key)
    {
        update.message_key = Some(key.clone());
    }
    if stored.is_gone() {
        update.gone = Some(false);
    }
    if update.is_empty() {
        ReconcileStep::Nothing
    } else {
        ReconcileStep::Update(update)
    }
}

/// Where the provider has a mail now, and under which id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub id: ProviderMailId,
    pub location: Location,
}

/// The step for one stored mail after asking the provider where it is.
///
/// `Nothing` when the id and the location are unchanged; otherwise an
/// update of what differs, which also clears a gone mark.
pub fn located_step(stored: &Stored, located: Result<Located, Gone>) -> ReconcileStep {
    match located {
        Ok(Located { id, location }) => {
            let mut update = MailUpdate::default();
            if location != stored.location {
                update.review = rescued(&stored.location, &location);
                update.location = Some(location);
            }
            if id != stored.provider_id {
                update.provider_id = Some(id);
            }
            if update.is_empty() {
                return ReconcileStep::Nothing;
            }
            update.gone = stored.is_gone().then_some(false);
            ReconcileStep::Update(update)
        }
        Err(Gone) if stored.is_gone() => ReconcileStep::Nothing,
        Err(Gone) => ReconcileStep::Update(MailUpdate {
            gone: Some(true),
            ..MailUpdate::default()
        }),
    }
}

/// A mail as the full inventory shows it. Fields the inventory could not
/// read are `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inventoried {
    pub provider_id: ProviderMailId,
    pub key: Option<MessageKey>,
    pub location: Option<Location>,
    pub is_read: Option<bool>,
}

/// What a full inventory covered: a cut inventory concludes nothing about
/// what it did not reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InventoryComplete {
    /// Every mail was reached: a missing one is gone.
    pub present: bool,
    /// Locations are reliable.
    pub locations: bool,
    /// Read states are reliable.
    pub read: bool,
}

/// The step for one stored mail given the full inventory's entry, if any.
///
/// Returns `Update`, `Nothing` or `Prune`, never `Locate`: the inventory is
/// authoritative. Absent and complete: the mail is gone. Found: what
/// differs is updated, within what the inventory covered; a gone mail
/// that is found is no longer gone. A mail gone for at least
/// [`PRUNE_DELAY`] and absent again from a complete inventory is pruned.
pub fn inventory_step(
    stored: &Stored,
    found: Option<&Inventoried>,
    complete: InventoryComplete,
    now: DateTime<Utc>,
) -> ReconcileStep {
    let mut update = MailUpdate::default();
    match found {
        None => {
            if complete.present {
                match stored.gone_since {
                    None => update.gone = Some(true),
                    Some(since) if now - since >= PRUNE_DELAY => return ReconcileStep::Prune,
                    Some(_) => {}
                }
            }
        }
        Some(found) => {
            if complete.locations
                && let Some(location) = &found.location
                && *location != stored.location
            {
                update.review = rescued(&stored.location, location);
                update.location = Some(location.clone());
            }
            if complete.read
                && let Some(is_read) = found.is_read
                && stored.is_read != Some(is_read)
            {
                update.is_read = Some(is_read);
            }
            if found.provider_id != stored.provider_id {
                update.provider_id = Some(found.provider_id.clone());
            }
            if let Some(key) = &found.key
                && stored.message_key.as_ref() != Some(key)
            {
                update.message_key = Some(key.clone());
            }
            if stored.is_gone() {
                update.gone = Some(false);
            }
        }
    }
    if update.is_empty() {
        ReconcileStep::Nothing
    } else {
        ReconcileStep::Update(update)
    }
}

/// For each stored mail, the index of its listed entry: by provider id,
/// else the first one with its message key whose id is no stored mail's (it
/// would belong to that mail). An entry serves one stored mail.
///
/// A match by key alone does not tell that the stored id is dead: the
/// listed mail may be another copy, and the caller checks the id first.
pub fn match_listed(stored: &[Stored], seen: &[Seen]) -> Vec<Option<usize>> {
    // Hash indexes keep this linear; entries are taken in listed order.
    let stored_ids: HashSet<&ProviderMailId> = stored.iter().map(|m| &m.provider_id).collect();
    let mut by_id: HashMap<&ProviderMailId, usize> = HashMap::new();
    let mut by_key: HashMap<&MessageKey, VecDeque<usize>> = HashMap::new();
    for (i, s) in seen.iter().enumerate() {
        // An id listed twice is one mail.
        if *by_id.entry(&s.provider_id).or_insert(i) != i {
            continue;
        }
        if let Some(key) = &s.key
            && !stored_ids.contains(&s.provider_id)
        {
            by_key.entry(key).or_default().push_back(i);
        }
    }
    stored
        .iter()
        .map(|mail| {
            by_id.get(&mail.provider_id).copied().or_else(|| {
                let key = mail.message_key.as_ref()?;
                by_key.get_mut(key)?.pop_front()
            })
        })
        .collect()
}

fn rescued(from: &Location, to: &Location) -> Option<Review> {
    (*from == Location::Junk && *to == Location::Inbox).then_some(Review::Rescued)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::FolderPath;
    use chrono::TimeZone;

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 1, hour, 0, 0).unwrap()
    }

    fn id(s: &str) -> ProviderMailId {
        ProviderMailId::new(s).unwrap()
    }

    fn key(s: &str) -> MessageKey {
        MessageKey::new(s).unwrap()
    }

    fn stored(location: Location) -> Stored {
        Stored {
            provider_id: id("m1"),
            message_key: Some(key("<a@example.test>")),
            location,
            is_read: Some(false),
            received_at: at(10),
            gone_since: None,
        }
    }

    fn seen(location: Location) -> Seen {
        Seen {
            provider_id: id("m1"),
            key: Some(key("<a@example.test>")),
            location,
            is_read: Some(false),
        }
    }

    fn update(step: ReconcileStep) -> MailUpdate {
        match step {
            ReconcileStep::Update(u) => u,
            other => panic!("expected an update, got {other:?}"),
        }
    }

    fn step(stored: &Stored, seen: &Seen) -> ReconcileStep {
        reconcile_step(stored, Some(seen), Absence::Unknown)
    }

    const ALL: InventoryComplete = InventoryComplete {
        present: true,
        locations: true,
        read: true,
    };

    fn found(location: Location) -> Inventoried {
        Inventoried {
            provider_id: id("m1"),
            key: Some(key("<a@example.test>")),
            location: Some(location),
            is_read: Some(false),
        }
    }

    fn inv(stored: &Stored, found: Option<&Inventoried>, c: InventoryComplete) -> ReconcileStep {
        inventory_step(stored, found, c, at(23))
    }

    fn gone_at(t0: DateTime<Utc>) -> Stored {
        Stored {
            gone_since: Some(t0),
            ..stored(Location::Inbox)
        }
    }

    #[test]
    fn inventory_prunes_a_row_gone_for_the_delay() {
        let t0 = at(1);
        assert_eq!(
            inventory_step(&gone_at(t0), None, ALL, t0 + PRUNE_DELAY),
            ReconcileStep::Prune
        );
    }

    #[test]
    fn inventory_waits_before_the_delay() {
        let t0 = at(1);
        let almost = t0 + PRUNE_DELAY - TimeDelta::minutes(1);
        assert_eq!(
            inventory_step(&gone_at(t0), None, ALL, almost),
            ReconcileStep::Nothing
        );
    }

    #[test]
    fn inventory_never_prunes_on_a_cut_inventory() {
        let t0 = at(1);
        let cut = InventoryComplete {
            present: false,
            ..ALL
        };
        assert_eq!(
            inventory_step(&gone_at(t0), None, cut, t0 + TimeDelta::hours(13)),
            ReconcileStep::Nothing
        );
    }

    #[test]
    fn inventory_clears_gone_on_a_found_row_past_the_delay() {
        let t0 = at(1);
        let u = update(inventory_step(
            &gone_at(t0),
            Some(&found(Location::Inbox)),
            ALL,
            t0 + TimeDelta::hours(13),
        ));
        assert_eq!(u.gone, Some(false));
    }

    #[test]
    fn inventory_moves_an_archived_row() {
        let u = update(inv(
            &stored(Location::Inbox),
            Some(&found(Location::Archive)),
            ALL,
        ));
        assert_eq!(u.location, Some(Location::Archive));
        assert_eq!(u.review, None);
    }

    #[test]
    fn inventory_moves_folder_to_folder() {
        let a = Location::Folder(FolderPath::parse("a").unwrap());
        let b = Location::Folder(FolderPath::parse("b").unwrap());
        let u = update(inv(&stored(a), Some(&found(b.clone())), ALL));
        assert_eq!(u.location, Some(b));
    }

    #[test]
    fn inventory_junk_to_inbox_is_rescued() {
        let u = update(inv(
            &stored(Location::Junk),
            Some(&found(Location::Inbox)),
            ALL,
        ));
        assert_eq!(u.review, Some(Review::Rescued));
    }

    #[test]
    fn inventory_writes_read_from_null() {
        let mut s = stored(Location::Inbox);
        s.is_read = None;
        let mut f = found(Location::Inbox);
        f.is_read = Some(true);
        let u = update(inv(&s, Some(&f), ALL));
        assert_eq!(u.is_read, Some(true));
        assert_eq!(u.location, None);
    }

    #[test]
    fn inventory_marks_an_absent_row_gone() {
        let u = update(inv(&stored(Location::Inbox), None, ALL));
        assert_eq!(u.gone, Some(true));
    }

    #[test]
    fn inventory_leaves_a_gone_row_gone() {
        let mut s = stored(Location::Inbox);
        s.gone_since = Some(at(20));
        assert_eq!(inv(&s, None, ALL), ReconcileStep::Nothing);
    }

    #[test]
    fn inventory_clears_gone_when_found() {
        let mut s = stored(Location::Inbox);
        s.gone_since = Some(at(1));
        let u = update(inv(&s, Some(&found(Location::Inbox)), ALL));
        assert_eq!(u.gone, Some(false));
    }

    #[test]
    fn inventory_cut_presence_concludes_no_absence() {
        let c = InventoryComplete {
            present: false,
            ..ALL
        };
        assert_eq!(
            inv(&stored(Location::Inbox), None, c),
            ReconcileStep::Nothing
        );
    }

    #[test]
    fn inventory_cut_locations_keep_location_but_write_read() {
        let c = InventoryComplete {
            locations: false,
            ..ALL
        };
        let mut f = found(Location::Archive);
        f.is_read = Some(true);
        let u = update(inv(&stored(Location::Inbox), Some(&f), c));
        assert_eq!(
            u,
            MailUpdate {
                is_read: Some(true),
                ..MailUpdate::default()
            }
        );
    }

    #[test]
    fn inventory_cut_read_keeps_read() {
        let c = InventoryComplete { read: false, ..ALL };
        let mut f = found(Location::Archive);
        f.is_read = Some(true);
        let u = update(inv(&stored(Location::Inbox), Some(&f), c));
        assert_eq!(u.is_read, None);
        assert_eq!(u.location, Some(Location::Archive));
    }

    #[test]
    fn inventory_takes_new_id_and_key_from_a_key_match() {
        let mut f = found(Location::Inbox);
        f.provider_id = id("m2");
        f.key = Some(key("<b@example.test>"));
        let u = update(inv(&stored(Location::Inbox), Some(&f), ALL));
        assert_eq!(u.provider_id, Some(id("m2")));
        assert_eq!(u.message_key, Some(key("<b@example.test>")));
    }

    #[test]
    fn inventory_in_agreement_is_nothing() {
        assert_eq!(
            inv(&stored(Location::Inbox), Some(&found(Location::Inbox)), ALL),
            ReconcileStep::Nothing
        );
    }

    #[test]
    fn read_in_the_box() {
        let mut s = seen(Location::Inbox);
        s.is_read = Some(true);
        let u = update(step(&stored(Location::Inbox), &s));
        assert_eq!(
            u,
            MailUpdate {
                is_read: Some(true),
                ..MailUpdate::default()
            }
        );
    }

    #[test]
    fn unknown_read_state_writes_nothing() {
        let mut s = seen(Location::Inbox);
        s.is_read = None;
        let mut st = stored(Location::Inbox);
        st.is_read = Some(true);
        assert_eq!(step(&st, &s), ReconcileStep::Nothing);
        st.is_read = None;
        assert_eq!(step(&st, &s), ReconcileStep::Nothing);
    }

    #[test]
    fn unknown_read_state_keeps_other_updates() {
        let mut s = seen(Location::Junk);
        s.is_read = None;
        s.provider_id = id("m2");
        s.key = Some(key("<b@example.test>"));
        let mut st = stored(Location::Inbox);
        st.is_read = Some(true);
        st.gone_since = Some(at(9));
        let u = update(step(&st, &s));
        assert_eq!(u.location, Some(Location::Junk));
        assert_eq!(u.provider_id, Some(id("m2")));
        assert_eq!(u.message_key, Some(key("<b@example.test>")));
        assert_eq!(u.gone, Some(false));
        assert_eq!(u.is_read, None);
    }

    #[test]
    fn read_from_unknown() {
        let mut m = stored(Location::Inbox);
        m.is_read = None;
        let u = update(step(&m, &seen(Location::Inbox)));
        assert_eq!(u.is_read, Some(false));
    }

    #[test]
    fn inbox_to_junk() {
        let u = update(step(&stored(Location::Inbox), &seen(Location::Junk)));
        assert_eq!(u.location, Some(Location::Junk));
        assert_eq!(u.review, None);
    }

    #[test]
    fn junk_to_inbox_is_rescued() {
        let u = update(step(&stored(Location::Junk), &seen(Location::Inbox)));
        assert_eq!(u.location, Some(Location::Inbox));
        assert_eq!(u.review, Some(Review::Rescued));
    }

    #[test]
    fn back_from_archive() {
        let u = update(step(&stored(Location::Archive), &seen(Location::Inbox)));
        assert_eq!(u.location, Some(Location::Inbox));
        assert_eq!(u.review, None);
    }

    #[test]
    fn back_from_folder() {
        let folder = Location::Folder(FolderPath::parse("Work/2026").unwrap());
        let u = update(step(&stored(folder), &seen(Location::Inbox)));
        assert_eq!(u.location, Some(Location::Inbox));
        assert_eq!(u.review, None);
    }

    #[test]
    fn back_from_trash() {
        let u = update(step(&stored(Location::Trash), &seen(Location::Inbox)));
        assert_eq!(u.location, Some(Location::Inbox));
        assert_eq!(u.review, None);
    }

    #[test]
    fn listed_again_clears_gone() {
        let mut m = stored(Location::Inbox);
        m.gone_since = Some(at(1));
        let u = update(step(&m, &seen(Location::Inbox)));
        assert_eq!(
            u,
            MailUpdate {
                gone: Some(false),
                ..MailUpdate::default()
            }
        );
    }

    #[test]
    fn id_and_key_follow_the_listing() {
        let mut m = stored(Location::Inbox);
        m.message_key = None;
        let mut s = seen(Location::Inbox);
        s.provider_id = id("m9");
        let u = update(step(&m, &s));
        assert_eq!(u.provider_id, Some(id("m9")));
        assert_eq!(u.message_key, Some(key("<a@example.test>")));
        s.key = None;
        let u = update(step(&m, &s));
        assert_eq!(u.message_key, None);
    }

    #[test]
    fn same_state_is_nothing() {
        let step = step(&stored(Location::Inbox), &seen(Location::Inbox));
        assert_eq!(step, ReconcileStep::Nothing);
        let mut m = stored(Location::Inbox);
        m.is_read = Some(true);
        let mut s = seen(Location::Inbox);
        s.is_read = Some(true);
        assert_eq!(
            super::reconcile_step(&m, Some(&s), Absence::Conclusive),
            ReconcileStep::Nothing
        );
    }

    fn absence_of(m: &Stored, complete: bool, covered: DateTime<Utc>) -> Absence {
        absence(m, complete, covered)
    }

    #[test]
    fn absent_cut_listing_is_nothing() {
        let m = stored(Location::Inbox);
        let a = absence_of(&m, false, at(9));
        assert_eq!(a, Absence::Unknown);
        assert_eq!(reconcile_step(&m, None, a), ReconcileStep::Nothing);
    }

    #[test]
    fn absent_before_covered_is_nothing() {
        let m = stored(Location::Inbox);
        let a = absence_of(&m, true, at(11));
        assert_eq!(a, Absence::Unknown);
        assert_eq!(reconcile_step(&m, None, a), ReconcileStep::Nothing);
        // Received exactly at the covered date is conclusive.
        assert_eq!(absence_of(&m, true, at(10)), Absence::Conclusive);
    }

    #[test]
    fn absent_gone_is_nothing() {
        let mut m = stored(Location::Inbox);
        m.gone_since = Some(at(1));
        let a = absence_of(&m, true, at(9));
        assert_eq!(a, Absence::Unknown);
        assert_eq!(reconcile_step(&m, None, a), ReconcileStep::Nothing);
    }

    #[test]
    fn absent_outside_listed_folders_is_unknown() {
        let m = stored(Location::Archive);
        assert_eq!(absence_of(&m, true, at(9)), Absence::Unknown);
    }

    #[test]
    fn absent_conclusive_locates() {
        let m = stored(Location::Junk);
        let a = absence_of(&m, true, at(9));
        assert_eq!(a, Absence::Conclusive);
        assert_eq!(reconcile_step(&m, None, a), ReconcileStep::Locate);
    }

    fn at_same_id(m: &Stored, location: Location) -> Result<Located, Gone> {
        Ok(Located {
            id: m.provider_id.clone(),
            location,
        })
    }

    #[test]
    fn located_under_a_new_id_updates_the_id() {
        let m = mail("m1", None);
        let located = Located {
            id: id("m2"),
            location: Location::Archive,
        };
        let u = update(located_step(&m, Ok(located)));
        assert_eq!(u.provider_id, Some(id("m2")));
        assert_eq!(u.location, Some(Location::Archive));
    }

    #[test]
    fn located_in_place_under_a_new_id_updates_only_the_id() {
        let m = mail("m1", None);
        let located = Located {
            id: id("m2"),
            location: Location::Inbox,
        };
        assert_eq!(
            update(located_step(&m, Ok(located))),
            MailUpdate {
                provider_id: Some(id("m2")),
                ..MailUpdate::default()
            }
        );
    }

    #[test]
    fn located_in_place_under_a_new_id_clears_gone() {
        let mut m = mail("m1", None);
        m.gone_since = Some(at(1));
        let located = Located {
            id: id("m2"),
            location: Location::Inbox,
        };
        let u = update(located_step(&m, Ok(located)));
        assert_eq!(u.gone, Some(false));
    }

    #[test]
    fn located_same_is_nothing() {
        let m = stored(Location::Archive);
        assert_eq!(
            located_step(&m, at_same_id(&m, Location::Archive)),
            ReconcileStep::Nothing
        );
    }

    #[test]
    fn located_folder_moves() {
        let deep = Location::Folder(FolderPath::parse("Work/2026").unwrap());
        let shallow = Location::Folder(FolderPath::parse("Work").unwrap());
        let m = stored(shallow);
        let u = update(located_step(&m, at_same_id(&m, deep.clone())));
        assert_eq!(u.location, Some(deep));
    }

    #[test]
    fn located_clears_gone_and_rescues() {
        let mut m = stored(Location::Junk);
        m.gone_since = Some(at(1));
        let u = update(located_step(&m, at_same_id(&m, Location::Inbox)));
        assert_eq!(u.review, Some(Review::Rescued));
        assert_eq!(u.gone, Some(false));
    }

    #[test]
    fn located_gone_marks() {
        let m = stored(Location::Inbox);
        let u = update(located_step(&m, Err(Gone)));
        assert_eq!(
            u,
            MailUpdate {
                gone: Some(true),
                ..MailUpdate::default()
            }
        );
    }

    #[test]
    fn located_gone_twice_is_nothing() {
        let mut m = stored(Location::Inbox);
        m.gone_since = Some(at(1));
        assert_eq!(located_step(&m, Err(Gone)), ReconcileStep::Nothing);
    }

    #[test]
    fn covered_since_is_max_plus_one_hour() {
        assert_eq!(covered_since(&[at(8), at(12), at(10)]), at(13));
    }

    fn listed(id_: &str, k: Option<&str>) -> Seen {
        Seen {
            provider_id: id(id_),
            key: k.map(key),
            location: Location::Inbox,
            is_read: Some(false),
        }
    }

    fn mail(id_: &str, k: Option<&str>) -> Stored {
        Stored {
            provider_id: id(id_),
            message_key: k.map(key),
            ..stored(Location::Inbox)
        }
    }

    #[test]
    fn match_by_id() {
        let stored = [mail("a", None), mail("b", None), mail("c", None)];
        let seen = [listed("b", None), listed("a", None)];
        assert_eq!(match_listed(&stored, &seen), vec![Some(1), Some(0), None]);
    }

    #[test]
    fn match_by_key() {
        // Outlook changed the id on a move: the key finds the entry.
        let stored = [mail("old", Some("<k@example.test>"))];
        let seen = [listed("new", Some("<k@example.test>"))];
        assert_eq!(match_listed(&stored, &seen), vec![Some(0)]);
    }

    #[test]
    fn key_match_skipped_when_id_stored_elsewhere() {
        // Two stored mails share a key; the entry is the other one's.
        let stored = [
            mail("a", Some("<k@example.test>")),
            mail("b", Some("<k@example.test>")),
        ];
        let seen = [listed("b", Some("<k@example.test>"))];
        assert_eq!(match_listed(&stored, &seen), vec![None, Some(0)]);
    }

    #[test]
    fn key_match_skips_stored_id_among_several_rows() {
        // The first entry with the key is another row's; the second is free.
        let stored = [
            mail("a", Some("<k@example.test>")),
            mail("b", None),
            mail("c", None),
        ];
        let seen = [
            listed("b", Some("<k@example.test>")),
            listed("new", Some("<k@example.test>")),
        ];
        assert_eq!(match_listed(&stored, &seen), vec![Some(1), Some(0), None]);
    }

    #[test]
    fn an_entry_serves_one_row() {
        let k = Some("<k@example.test>");
        let stored = [mail("a", k), mail("b", k)];
        assert_eq!(
            match_listed(&stored, &[listed("new", k)]),
            vec![Some(0), None]
        );
        // Each row takes one of its own when there are enough.
        let seen = [listed("new", k), listed("newer", k)];
        assert_eq!(match_listed(&stored, &seen), vec![Some(0), Some(1)]);
        // An id listed twice is one mail.
        let seen = [listed("new", k), listed("new", k)];
        assert_eq!(match_listed(&stored, &seen), vec![Some(0), None]);
    }
}
