//! How a mail is processed: the mode, what the classifier did, and what
//! the code planned and did about it.
//!
//! These enums only carry stable codes. They are stored and exposed as
//! codes, never as sentences: the client translates them.

use chrono::TimeDelta;

use crate::audit::coded_enum;
use crate::moves::Move;

coded_enum! {
    /// Whether automatic actions change the mailbox.
    Mode {
        DryRun => "dry_run",
        Active => "active",
    }
}

coded_enum! {
    /// Where an action on the mailbox comes from. Dry-run mode skips the
    /// automatic origins and applies the ones the user or a rule asked
    /// for. The `W:` and `M:` references are Mailbot's `worker.py` and
    /// `main.py` lines.
    ActionOrigin {
        /// The move decided from Claude's classification (`W:720`, `W:742`).
        ClaudeDecision => "claude_decision",
        /// The mirror of a lock to the mailbox (`W:443`).
        LockMirror => "lock_mirror",
        /// The writes of the 90-day check label (`W:1023`).
        LabelCheck => "label_check",
        /// The label write after a re-classification (`W:978`).
        Reclassify => "reclassify",
        /// A user rule matched the mail (`W:666`).
        Rule => "rule",
        /// The purge of old spam (`W:607`).
        SpamPurge => "spam_purge",
        /// A muted thread or sender (`W:639`).
        Mute => "mute",
        /// The user rescued a mail from spam (`W:888`).
        Rescue => "rescue",
        /// The user trusted a sender (`W:905`).
        TrustSender => "trust_sender",
        /// The user confirmed a mail as spam (`M:2183`).
        ConfirmSpam => "confirm_spam",
        /// The user cleared a phishing flag (`M:2183`).
        ClearPhishing => "clear_phishing",
        /// A manual label sync (`W:1115`).
        LabelSync => "label_sync",
        /// A manual push of the locks (`W:1218`).
        LockPush => "lock_push",
        /// A manual category change; Mailbot skips it in dry-run, this
        /// rewrite applies it (`W:926`).
        CategoryChange => "category_change",
        /// The user marked mails read or unread.
        MarkRead => "mark_read",
        /// The user moved mails, or took it back.
        Move => "move",
    }
}

impl ActionOrigin {
    /// Whether dry-run mode lets this origin change the mailbox. The
    /// `match` has no wildcard arm: a new origin must be decided here.
    pub fn applies_in_dry_run(self) -> bool {
        match self {
            ActionOrigin::ClaudeDecision
            | ActionOrigin::LockMirror
            | ActionOrigin::LabelCheck
            | ActionOrigin::Reclassify => false,
            ActionOrigin::Rule
            | ActionOrigin::SpamPurge
            | ActionOrigin::Mute
            | ActionOrigin::Rescue
            | ActionOrigin::TrustSender
            | ActionOrigin::ConfirmSpam
            | ActionOrigin::ClearPhishing
            | ActionOrigin::LabelSync
            | ActionOrigin::LockPush
            | ActionOrigin::CategoryChange
            | ActionOrigin::MarkRead
            | ActionOrigin::Move => true,
        }
    }
}

/// How long a planned action waits after its failure number `failures`
/// (from 1) before the next try; `None` once it must be given up.
pub fn action_retry_delay(failures: u32) -> Option<TimeDelta> {
    match failures {
        0 | 1 => Some(TimeDelta::minutes(5)),
        2 => Some(TimeDelta::minutes(30)),
        3 => Some(TimeDelta::hours(2)),
        4 => Some(TimeDelta::hours(6)),
        5 => Some(TimeDelta::hours(24)),
        _ => None,
    }
}

impl Mode {
    /// Whether an action of this origin changes the mailbox: always when
    /// `Active`, only the user and rule origins in dry-run.
    pub fn applies(self, origin: ActionOrigin) -> bool {
        self == Mode::Active || origin.applies_in_dry_run()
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
    fn an_action_is_given_up_at_its_sixth_failure() {
        let waits: Vec<_> = (1..=7).map(action_retry_delay).collect();
        assert_eq!(
            waits,
            [
                Some(TimeDelta::minutes(5)),
                Some(TimeDelta::minutes(30)),
                Some(TimeDelta::hours(2)),
                Some(TimeDelta::hours(6)),
                Some(TimeDelta::hours(24)),
                None,
                None,
            ]
        );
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
    fn dry_run_applies_only_the_user_and_rule_origins() {
        use ActionOrigin::*;
        // (origin, applies in dry-run)
        let table: [(ActionOrigin, bool); 15] = [
            (ClaudeDecision, false),
            (LockMirror, false),
            (LabelCheck, false),
            (Reclassify, false),
            (Rule, true),
            (SpamPurge, true),
            (Mute, true),
            (Rescue, true),
            (TrustSender, true),
            (ConfirmSpam, true),
            (ClearPhishing, true),
            (LabelSync, true),
            (LockPush, true),
            (CategoryChange, true),
            (MarkRead, true),
        ];
        for (origin, in_dry_run) in table {
            assert_eq!(origin.applies_in_dry_run(), in_dry_run, "{origin:?}");
            assert_eq!(Mode::DryRun.applies(origin), in_dry_run, "{origin:?}");
            assert!(Mode::Active.applies(origin), "{origin:?}");
        }
    }

    #[test]
    fn origin_codes_round_trip() {
        assert_eq!(ActionOrigin::ClaudeDecision.code(), "claude_decision");
        assert_eq!(ActionOrigin::CategoryChange.code(), "category_change");
        assert_eq!(
            ActionOrigin::from_code("lock_push"),
            Some(ActionOrigin::LockPush)
        );
    }
}
