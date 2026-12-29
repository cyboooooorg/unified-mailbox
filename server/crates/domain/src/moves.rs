//! Where the code may move a mail.

use chrono::{DateTime, Utc};

use crate::audit::coded_enum;
use crate::mail::{FolderPath, Location};
use crate::processing::Review;

/// A move the code may apply to a mail.
///
/// There is deliberately no `Delete`: nothing in Unified Mailbox deletes a
/// mail permanently. Spam goes to the provider's junk folder, confirmed
/// spam to its trash, where the provider purges it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Move {
    Inbox,
    Archive,
    Junk,
    Trash,
    Folder(FolderPath),
}

impl Move {
    /// The move that puts a mail back where it was. `None` for the sent
    /// mails: no provider move leads there.
    pub fn back_to(place: &Location) -> Option<Move> {
        match place {
            Location::Inbox => Some(Move::Inbox),
            Location::Archive => Some(Move::Archive),
            Location::Junk => Some(Move::Junk),
            Location::Trash => Some(Move::Trash),
            Location::Folder(path) => Some(Move::Folder(path.clone())),
            Location::Sent => None,
        }
    }
}

coded_enum! {
    /// Where the user may send mails by hand.
    UserMove {
        Archive => "archive",
        Inbox => "inbox",
        Junk => "junk",
        Trash => "trash",
    }
}

/// The user's verdict on a mail, and when it was given.
pub type Reviewed = Option<(Review, DateTime<Utc>)>;

impl UserMove {
    pub fn as_move(self) -> Move {
        match self {
            UserMove::Archive => Move::Archive,
            UserMove::Inbox => Move::Inbox,
            UserMove::Junk => Move::Junk,
            UserMove::Trash => Move::Trash,
        }
    }

    pub fn location(self) -> Location {
        match self {
            UserMove::Archive => Location::Archive,
            UserMove::Inbox => Location::Inbox,
            UserMove::Junk => Location::Junk,
            UserMove::Trash => Location::Trash,
        }
    }

    /// Whether the move leaves a mail at `from` alone: already there, or
    /// in the trash, which a mail leaves for the inbox only. A mail the
    /// user sent (`sent`) never moves: it could not be put back.
    pub fn skips(self, from: &Location, sent: bool) -> bool {
        sent || *from == Location::Sent
            || *from == self.location()
            || (*from == Location::Trash && self != UserMove::Inbox)
    }

    /// The verdict once the mail has moved from `from`. Out of the junk to
    /// the inbox is a rescue; to the junk confirms the spam, and any other
    /// way out of it withdraws that.
    pub fn review(self, from: &Location, before: Reviewed, at: DateTime<Utc>) -> Reviewed {
        match (self, from) {
            (UserMove::Junk, _) => Some((Review::Confirmed, at)),
            (UserMove::Inbox, Location::Junk) => Some((Review::Rescued, at)),
            (_, Location::Junk) => before.filter(|(review, _)| *review != Review::Confirmed),
            _ => before,
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, TimeZone};

    use super::*;

    fn folder() -> Location {
        Location::Folder(FolderPath::parse("Bills/Power").unwrap())
    }

    #[test]
    fn what_each_move_leaves_alone() {
        use Location::{Archive, Inbox, Junk, Sent, Trash};
        for (to, skipped) in [
            (UserMove::Archive, vec![Archive, Trash, Sent]),
            (UserMove::Junk, vec![Junk, Trash, Sent]),
            (UserMove::Trash, vec![Trash, Sent]),
            (UserMove::Inbox, vec![Inbox, Sent]),
        ] {
            for from in [Inbox, Archive, Junk, Trash, Sent, folder()] {
                assert_eq!(
                    to.skips(&from, false),
                    skipped.contains(&from),
                    "{to:?} {from:?}"
                );
                // Sent by the user, wherever it was moved to since.
                assert!(to.skips(&from, true), "{to:?} {from:?}");
            }
        }
    }

    #[test]
    fn the_verdict_follows_the_junk_folder() {
        use Review::{Confirmed, Rescued};
        let before = Utc.with_ymd_and_hms(2026, 12, 1, 8, 0, 0).unwrap();
        let now = before + TimeDelta::days(3);
        let (old, new) = (|r| Some((r, before)), |r| Some((r, now)));
        for (to, from, was, then) in [
            (UserMove::Inbox, Location::Junk, None, new(Rescued)),
            (
                UserMove::Inbox,
                Location::Junk,
                old(Confirmed),
                new(Rescued),
            ),
            (
                UserMove::Inbox,
                Location::Trash,
                old(Confirmed),
                old(Confirmed),
            ),
            (UserMove::Inbox, Location::Archive, None, None),
            (UserMove::Junk, Location::Inbox, None, new(Confirmed)),
            (
                UserMove::Junk,
                Location::Inbox,
                old(Rescued),
                new(Confirmed),
            ),
            (UserMove::Archive, Location::Junk, old(Confirmed), None),
            (UserMove::Trash, Location::Junk, old(Confirmed), None),
            (UserMove::Archive, Location::Junk, None, None),
            (UserMove::Trash, Location::Junk, old(Rescued), old(Rescued)),
            (
                UserMove::Archive,
                Location::Inbox,
                old(Rescued),
                old(Rescued),
            ),
        ] {
            assert_eq!(to.review(&from, was, now), then, "{to:?} {from:?} {was:?}");
        }
    }

    #[test]
    fn a_place_has_its_way_back() {
        for to in [
            UserMove::Archive,
            UserMove::Inbox,
            UserMove::Junk,
            UserMove::Trash,
        ] {
            assert_eq!(Move::back_to(&to.location()), Some(to.as_move()));
        }
        let path = FolderPath::parse("Bills/Power").unwrap();
        assert_eq!(Move::back_to(&folder()), Some(Move::Folder(path)));
        assert_eq!(Move::back_to(&Location::Sent), None);
    }
}
