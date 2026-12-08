//! How a mail is processed: the mode, what the classifier did, and what
//! the code planned and did about it.
//!
//! These enums only carry stable codes. They are stored and exposed as
//! codes, never as sentences: the client translates them.

use crate::audit::coded_enum;
use crate::moves::Move;

coded_enum! {
    /// Whether automatic actions change the mailbox.
    Mode {
        DryRun => "dry_run",
        Active => "active",
    }
}

impl Mode {
    /// Only `Active` lets the code move a mail on its own; in dry-run
    /// mode the plan is recorded and only the actions the user confirmed
    /// are applied.
    pub fn applies_automatic_actions(self) -> bool {
        self == Mode::Active
    }
}

coded_enum! {
    /// What happened when the classifier was asked about a mail.
    AiOutcome {
        Classified => "classified",
        Adopted => "adopted",
        Refused => "refused",
        Truncated => "truncated",
        OverBudget => "over_budget",
        Rejected => "rejected",
        Failed => "failed",
        NotAsked => "not_asked",
    }
}

coded_enum! {
    /// The move the code planned for a mail.
    ///
    /// Narrower than [`Move`] on purpose: automatic decisions only reach
    /// junk, archive or inbox, never trash or a user folder.
    PlannedAction {
        None => "none",
        Junk => "junk",
        Archive => "archive",
        Inbox => "inbox",
    }
}

impl PlannedAction {
    /// The plan for a decided move. A move the automatic rules never
    /// produce (trash, a folder) is a bug: it trips a debug assertion and
    /// plans nothing in release builds, so no mail goes somewhere
    /// unexpected.
    pub fn from_move(planned: Option<&Move>) -> PlannedAction {
        match planned {
            None => PlannedAction::None,
            Some(Move::Junk) => PlannedAction::Junk,
            Some(Move::Archive) => PlannedAction::Archive,
            Some(Move::Inbox) => PlannedAction::Inbox,
            Some(Move::Trash | Move::Folder(_)) => {
                debug_assert!(false, "automatic rules never plan trash or a folder");
                PlannedAction::None
            }
        }
    }

    /// The move to apply, `None` when nothing is planned.
    pub fn as_move(self) -> Option<Move> {
        match self {
            PlannedAction::None => None,
            PlannedAction::Junk => Some(Move::Junk),
            PlannedAction::Archive => Some(Move::Archive),
            PlannedAction::Inbox => Some(Move::Inbox),
        }
    }
}

coded_enum! {
    /// Where a planned action stands.
    ActionStatus {
        Pending => "pending",
        Applied => "applied",
        Simulated => "simulated",
        Failed => "failed",
    }
}

coded_enum! {
    /// The user's verdict on an automatic move.
    Review {
        Rescued => "rescued",
        Confirmed => "confirmed",
    }
}

coded_enum! {
    /// How the classifier is reached.
    ClassifierEngine {
        Api => "api",
        ClaudeCode => "claude_code",
    }
}

/// Which classifier is configured, recorded in the audit log with the
/// model the provider actually served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifierIdentity {
    pub engine: ClassifierEngine,
    pub model: String,
    pub effort: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::FolderPath;

    #[test]
    fn codes_round_trip() {
        for code in ["dry_run", "active"] {
            assert_eq!(Mode::from_code(code).unwrap().code(), code);
        }
        for code in [
            "classified",
            "adopted",
            "refused",
            "truncated",
            "over_budget",
            "rejected",
            "failed",
            "not_asked",
        ] {
            assert_eq!(AiOutcome::from_code(code).unwrap().code(), code);
        }
        for code in ["none", "junk", "archive", "inbox"] {
            assert_eq!(PlannedAction::from_code(code).unwrap().code(), code);
        }
        for code in ["pending", "applied", "simulated", "failed"] {
            assert_eq!(ActionStatus::from_code(code).unwrap().code(), code);
        }
        for code in ["rescued", "confirmed"] {
            assert_eq!(Review::from_code(code).unwrap().code(), code);
        }
        for code in ["api", "claude_code"] {
            assert_eq!(ClassifierEngine::from_code(code).unwrap().code(), code);
        }
        assert_eq!(Mode::from_code("live"), None);
        assert_eq!(PlannedAction::from_code("trash"), None);
    }

    #[test]
    fn planned_action_from_move() {
        assert_eq!(PlannedAction::from_move(None), PlannedAction::None);
        assert_eq!(
            PlannedAction::from_move(Some(&Move::Junk)),
            PlannedAction::Junk
        );
        assert_eq!(
            PlannedAction::from_move(Some(&Move::Archive)),
            PlannedAction::Archive
        );
        assert_eq!(
            PlannedAction::from_move(Some(&Move::Inbox)),
            PlannedAction::Inbox
        );
    }

    #[test]
    fn planned_action_as_move_inverts_from_move() {
        assert_eq!(PlannedAction::None.as_move(), None);
        for planned in [Move::Junk, Move::Archive, Move::Inbox] {
            assert_eq!(
                PlannedAction::from_move(Some(&planned)).as_move(),
                Some(planned)
            );
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "never plan trash")]
    fn planning_trash_trips_the_debug_assertion() {
        PlannedAction::from_move(Some(&Move::Trash));
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "never plan trash")]
    fn planning_a_folder_trips_the_debug_assertion() {
        let folder = Move::Folder(FolderPath::parse("A").unwrap());
        PlannedAction::from_move(Some(&folder));
    }

    #[test]
    fn only_active_applies_automatic_actions() {
        assert!(Mode::Active.applies_automatic_actions());
        assert!(!Mode::DryRun.applies_automatic_actions());
    }
}
