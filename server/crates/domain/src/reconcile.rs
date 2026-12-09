//! Webmail reconciliation: what to do about one stored mail when the
//! mailbox may have moved, read or removed it behind the server's back.
//!
//! Ported from Mailbot `app/worker.py:821-884`. Everything here is pure:
//! the use case lists the mailbox, matches the listing to the stored
//! mails ([`match_listed`]), asks for a step, and applies it.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};

use crate::mail::{Location, MessageKey, ProviderMailId};
use crate::processing::Review;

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
    /// The provider stopped having the mail (`gone_since` is set).
    pub gone: bool,
}

/// A mail as a listing shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub provider_id: ProviderMailId,
    pub key: Option<MessageKey>,
    /// `Inbox` or `Junk`: the folders that are listed.
    pub location: Location,
    pub is_read: bool,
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
}

/// The provider no longer has the mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gone;

/// The date from which a missing mail is conclusive: the most recent
/// reach of the listings, plus [`ABSENCE_MARGIN`].
///
/// `sinces` holds, per listing, the date of its oldest entry (or the
/// start of the window when it was not cut). Must not be empty.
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
    if listings_complete && listed_place && stored.received_at >= covered && !stored.gone {
        Absence::Conclusive
    } else {
        Absence::Unknown
    }
}

/// The step for one stored mail given its listed entry, if any.
///
/// With an entry: an update of what differs, `Nothing` when all agree.
/// A mail back from `Junk` to `Inbox` is marked `Rescued`; a listed mail
/// is no longer gone. Without an entry: a conclusive absence asks to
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
    if stored.is_read != Some(seen.is_read) {
        update.is_read = Some(seen.is_read);
    }
    if seen.provider_id != stored.provider_id {
        update.provider_id = Some(seen.provider_id.clone());
    }
    if let Some(key) = &seen.key
        && stored.message_key.as_ref() != Some(key)
    {
        update.message_key = Some(key.clone());
    }
    if stored.gone {
        update.gone = Some(false);
    }
    if update.is_empty() {
        ReconcileStep::Nothing
    } else {
        ReconcileStep::Update(update)
    }
}

/// The step for one stored mail after asking the provider where it is.
pub fn located_step(stored: &Stored, located: Result<Location, Gone>) -> ReconcileStep {
    match located {
        Ok(location) if location == stored.location => ReconcileStep::Nothing,
        Ok(location) => ReconcileStep::Update(MailUpdate {
            review: rescued(&stored.location, &location),
            location: Some(location),
            gone: stored.gone.then_some(false),
            ..MailUpdate::default()
        }),
        Err(Gone) if stored.gone => ReconcileStep::Nothing,
        Err(Gone) => ReconcileStep::Update(MailUpdate {
            gone: Some(true),
            ..MailUpdate::default()
        }),
    }
}

/// For each stored mail, the index of its listed entry: by provider id,
/// else by message key, unless that entry's id is another stored mail's
/// (the entry then belongs to that mail).
pub fn match_listed(stored: &[Stored], seen: &[Seen]) -> Vec<Option<usize>> {
    // Hash indexes keep this linear; the first entry wins, as a scan would.
    let stored_ids: HashSet<&ProviderMailId> = stored.iter().map(|m| &m.provider_id).collect();
    let mut by_id: HashMap<&ProviderMailId, usize> = HashMap::new();
    let mut by_key: HashMap<&MessageKey, usize> = HashMap::new();
    for (i, s) in seen.iter().enumerate() {
        by_id.entry(&s.provider_id).or_insert(i);
        if let Some(key) = &s.key
            && !stored_ids.contains(&s.provider_id)
        {
            by_key.entry(key).or_insert(i);
        }
    }
    stored
        .iter()
        .map(|mail| {
            by_id.get(&mail.provider_id).copied().or_else(|| {
                let key = mail.message_key.as_ref()?;
                by_key.get(key).copied()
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
            gone: false,
        }
    }

    fn seen(location: Location) -> Seen {
        Seen {
            provider_id: id("m1"),
            key: Some(key("<a@example.test>")),
            location,
            is_read: false,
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

    #[test]
    fn read_in_the_box() {
        let mut s = seen(Location::Inbox);
        s.is_read = true;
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
        m.gone = true;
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
        s.is_read = true;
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
        m.gone = true;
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

    #[test]
    fn located_same_is_nothing() {
        let m = stored(Location::Archive);
        assert_eq!(
            located_step(&m, Ok(Location::Archive)),
            ReconcileStep::Nothing
        );
    }

    #[test]
    fn located_folder_moves() {
        let deep = Location::Folder(FolderPath::parse("Work/2026").unwrap());
        let shallow = Location::Folder(FolderPath::parse("Work").unwrap());
        let m = stored(shallow);
        let u = update(located_step(&m, Ok(deep.clone())));
        assert_eq!(u.location, Some(deep));
    }

    #[test]
    fn located_clears_gone_and_rescues() {
        let mut m = stored(Location::Junk);
        m.gone = true;
        let u = update(located_step(&m, Ok(Location::Inbox)));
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
        m.gone = true;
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
            is_read: false,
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
}
