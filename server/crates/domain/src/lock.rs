//! The lock mirror: what to do when a mail's lock differs between the
//! mailbox and the server.

/// What the sync does about one mail's lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockStep {
    /// Nothing differs, or the mail was not seen and nothing waits to be
    /// sent: leave everything.
    Nothing,
    /// The mailbox and the server agree on a value that differs from
    /// the last one mirrored: record it as the last mirrored value.
    Refresh(bool),
    /// Only the mailbox changed: the server takes its value.
    TakeFromBox(bool),
    /// Only the server changed: push its value to the mailbox.
    PushToBox(bool),
}

/// Decides the lock step of one mail.
///
/// - `in_box`: the lock in the mailbox; `None` when the mail is absent
///   from a cut listing: only a change made on the server can be sent.
/// - `ours`: the lock on the server.
/// - `last`: the value mirrored the last time both sides agreed.
///
/// The side that differs from `last` wins; when both agree, only `last`
/// is refreshed; when both changed and disagree, the server wins and is
/// pushed to the mailbox.
pub fn lock_step(in_box: Option<bool>, ours: bool, last: bool) -> LockStep {
    let Some(theirs) = in_box else {
        return if ours == last {
            LockStep::Nothing
        } else {
            LockStep::PushToBox(ours)
        };
    };
    if theirs == ours {
        return if ours == last {
            LockStep::Nothing
        } else {
            LockStep::Refresh(ours)
        };
    }
    if ours == last {
        LockStep::TakeFromBox(theirs)
    } else {
        LockStep::PushToBox(ours)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(in_box: Option<bool>, ours: bool, last: bool) -> LockStep {
        match (in_box, ours, last) {
            (None, true, true) | (None, false, false) => LockStep::Nothing,
            (None, true, false) => LockStep::PushToBox(true),
            (None, false, true) => LockStep::PushToBox(false),
            (Some(true), true, true) | (Some(false), false, false) => LockStep::Nothing,
            (Some(true), true, false) => LockStep::Refresh(true),
            (Some(false), false, true) => LockStep::Refresh(false),
            (Some(true), false, false) => LockStep::TakeFromBox(true),
            (Some(false), true, true) => LockStep::TakeFromBox(false),
            (Some(false), true, false) => LockStep::PushToBox(true),
            (Some(true), false, true) => LockStep::PushToBox(false),
        }
    }

    #[test]
    fn lock_step_table() {
        for in_box in [None, Some(true), Some(false)] {
            for ours in [true, false] {
                for last in [true, false] {
                    assert_eq!(
                        lock_step(in_box, ours, last),
                        expected(in_box, ours, last),
                        "in_box={in_box:?} ours={ours} last={last}"
                    );
                }
            }
        }
    }
}
