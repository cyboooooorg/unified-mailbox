//! `MirrorLocks`: keeps the lock of each mail the same in the mailbox
//! and on the server.

use std::collections::HashSet;

use domain::{
    Account, ActionOrigin, Actor, AuditAction, AuditEntry, AuditValue, BLOCKED_PASSES, Changes,
    LockStep, Resource, lock_step,
};
use ports::{LockState, MailProvider, MailProviderError, RepositoryError, StopSignal};
use tracing::{info, warn};

use super::locate::locate_row;
use crate::Deps;
use crate::settings::EffectiveMode;

/// Most mails located in one pass to tell a gone mail from an unlock.
const LOCATE_PER_PASS: usize = 50;

/// How the mirror ended.
pub(crate) enum LockOutcome {
    /// The mirror ran; `failed` when the listing or a push failed.
    Done { failed: bool },
    /// The provider ended the pass (`Reconnect` or `Unavailable`).
    Ended(MailProviderError),
    /// The stop was raised before the mirror was done.
    Cut,
}

/// Mirrors the locks of one account, once per pass, after the folders.
///
/// The mailbox's lock listing is compared with each stored mail's two
/// lock columns (`locked`, the server's; `locked_remote`, the last value
/// both sides agreed on) through [`lock_step`]. A change made in the
/// mailbox is taken into the database with a `mailbox` audit entry; a
/// change made on the server is pushed to the mailbox, unless the mode
/// is dry-run. A cut listing never unlocks a mail. A locked mail absent
/// from a complete listing is located first: an unlock is taken only
/// when the mailbox still has the mail; when it does not, the row is
/// marked gone and keeps its lock. A mail found under a new id that the
/// listing holds is still locked; the new id is not written here. At most [`LOCATE_PER_PASS`] mails
/// are located per pass, the others wait for the next one. Rows are read once: a
/// lock changed meanwhile fails the compare-and-set and wins, and the
/// mirror catches up on the next pass. A push or a lookup the mailbox
/// refuses for now ends the pass, until [`BLOCKED_PASSES`]: from then on it
/// is still tried, but the locks after it are mirrored too. Logs carry codes, never a mail id
/// or an address.
pub(crate) struct MirrorLocks(Deps);

impl MirrorLocks {
    pub(crate) fn new(deps: Deps) -> Self {
        MirrorLocks(deps)
    }

    pub(crate) async fn execute(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        stop: &dyn StopSignal,
    ) -> Result<LockOutcome, RepositoryError> {
        let deps = &self.0;
        let push = EffectiveMode::new(deps.clone())
            .execute()
            .await?
            .applies(ActionOrigin::LockMirror);

        let listed = match provider.locked_ids().await {
            Ok(listed) => listed,
            Err(
                error @ (MailProviderError::Reconnect { .. }
                | MailProviderError::Unavailable { .. }),
            ) => return Ok(LockOutcome::Ended(error)),
            Err(_) => {
                warn!(
                    account = account.id.get(),
                    code = "lock_listing_failed",
                    "sync: locks not mirrored"
                );
                return Ok(LockOutcome::Done { failed: true });
            }
        };
        if !listed.complete {
            warn!(
                account = account.id.get(),
                code = "lock_listing_cut",
                "sync: lock listing cut"
            );
        }
        let in_box: HashSet<_> = listed.ids.iter().collect();
        let rows = deps.mails.lock_states(account.id, &listed.ids).await?;

        let (mut to_db, mut to_box, mut simulated) = (0u64, 0u64, 0u64);
        let mut failed = false;
        let mut located = 0usize;
        for row in rows {
            if stop.stopped() {
                return Ok(LockOutcome::Cut);
            }
            let seen = if in_box.contains(&row.provider_id) {
                Some(true)
            } else if listed.complete {
                Some(false)
            } else {
                None
            };
            match lock_step(seen, row.locked, row.locked_remote) {
                LockStep::Nothing => {}
                LockStep::Refresh(value) => {
                    deps.mails
                        .mirror_lock(row.id, state(&row), row.locked, value, None)
                        .await?;
                }
                LockStep::TakeFromBox(value) => {
                    if !value && seen == Some(false) {
                        if located >= LOCATE_PER_PASS {
                            continue;
                        }
                        located += 1;
                        let found = locate_row(
                            deps,
                            account.id,
                            provider,
                            &row.provider_id,
                            row.message_key.as_ref(),
                        )
                        .await?;
                        match found {
                            // Listed under its new id: still locked. The
                            // reconciliation or the inventory writes it.
                            Ok(located)
                                if located.id != row.provider_id
                                    && in_box.contains(&located.id) =>
                            {
                                continue;
                            }
                            Ok(_) => {}
                            Err(MailProviderError::NotFound) => {
                                if deps
                                    .mails
                                    .mark_gone(row.id, deps.clock.now(), state(&row))
                                    .await?
                                {
                                    info!(
                                        account = account.id.get(),
                                        code = "lock_gone",
                                        "sync: locked mail gone from the mailbox"
                                    );
                                }
                                continue;
                            }
                            Err(error @ MailProviderError::Unavailable { retry_at: None, .. }) => {
                                if !gives_up(deps, account, &row).await? {
                                    return Ok(LockOutcome::Ended(error));
                                }
                                failed = true;
                                continue;
                            }
                            Err(
                                error @ (MailProviderError::Reconnect { .. }
                                | MailProviderError::Unavailable { .. }),
                            ) => return Ok(LockOutcome::Ended(error)),
                            Err(_) => {
                                warn!(
                                    account = account.id.get(),
                                    code = "lock_locate_failed",
                                    "sync: lock not mirrored"
                                );
                                failed = true;
                                continue;
                            }
                        }
                    }
                    let action = if value {
                        AuditAction::Locked
                    } else {
                        AuditAction::Unlocked
                    };
                    let entry = AuditEntry::new(
                        deps.clock.now(),
                        &Actor::mailbox(account.id, &account.email),
                        Resource::Mail,
                        action,
                    )
                    .resource_id(row.id.to_string())
                    .resource_label(row.subject.clone())
                    .account_id(account.id)
                    .changes(Changes::diff([(
                        "locked",
                        AuditValue::Bool(row.locked),
                        AuditValue::Bool(value),
                    )]));
                    let written = deps
                        .mails
                        .mirror_lock(row.id, state(&row), value, value, Some(entry))
                        .await?;
                    if written {
                        to_db += 1;
                    }
                }
                LockStep::PushToBox(value) => {
                    if !push {
                        simulated += 1;
                        continue;
                    }
                    match provider.set_locked(&row.provider_id, value).await {
                        Ok(()) => {
                            let written = deps
                                .mails
                                .mirror_lock(row.id, state(&row), row.locked, value, None)
                                .await?;
                            if written {
                                to_box += 1;
                            }
                        }
                        Err(error @ MailProviderError::Unavailable { retry_at: None, .. }) => {
                            if !gives_up(deps, account, &row).await? {
                                return Ok(LockOutcome::Ended(error));
                            }
                            failed = true;
                        }
                        Err(
                            error @ (MailProviderError::Reconnect { .. }
                            | MailProviderError::Unavailable { .. }),
                        ) => return Ok(LockOutcome::Ended(error)),
                        // The mail is gone from the mailbox: the
                        // reconciliation marks the row, the lock stays.
                        Err(MailProviderError::NotFound) => {
                            warn!(
                                account = account.id.get(),
                                code = "lock_push_not_found",
                                "sync: lock not pushed"
                            );
                        }
                        Err(_) => {
                            warn!(
                                account = account.id.get(),
                                code = "lock_push_failed",
                                "sync: lock not pushed"
                            );
                            failed = true;
                        }
                    }
                }
            }
        }
        if to_db + to_box + simulated > 0 {
            info!(
                account = account.id.get(),
                to_db, to_box, simulated, "sync: locks mirrored"
            );
        }
        Ok(LockOutcome::Done { failed })
    }
}

/// Whether the mirror goes on after the mailbox refused, for now, the
/// lookup or the lock of `row`: from the [`BLOCKED_PASSES`]th such pass on.
/// Counts this one.
async fn gives_up(
    deps: &Deps,
    account: &Account,
    row: &LockState,
) -> Result<bool, RepositoryError> {
    let tries = row.lock_tries.saturating_add(1);
    if tries <= BLOCKED_PASSES {
        deps.mails.lock_refused(row.id, tries).await?;
    }
    if tries < BLOCKED_PASSES {
        return Ok(false);
    }
    warn!(
        account = account.id.get(),
        code = "lock_refused",
        "sync: lock not mirrored"
    );
    Ok(true)
}

/// The two lock columns as read.
fn state(row: &LockState) -> (bool, bool) {
    (row.locked, row.locked_remote)
}

#[cfg(test)]
mod tests {
    use domain::{AuditAction, Location, MailId, MessageKey};

    use super::*;
    use crate::sync::account::tests::{Fixture, hours, row, seed_keyed, t0, unavailable};
    use crate::testing::StopFlag;

    /// A mail locked on both sides, which the box then renames `m2`.
    async fn renamed(locked_in_box: bool) -> (Fixture, MailId) {
        let f = crate::sync::account::tests::fixture();
        let key = MessageKey::new("<a@example.test>").unwrap();
        let id = seed_keyed(
            &f,
            "m1",
            Location::Inbox,
            t0() - hours(1),
            Some(false),
            None,
            Some(key),
        )
        .await;
        f.mails.set_lock(id, true, true);
        f.provider.change_id("m1", "m2");
        f.provider.set_box_lock("m2", locked_in_box);
        (f, id)
    }

    async fn mirror(f: &Fixture) {
        MirrorLocks::new(f.deps.clone())
            .execute(&f.account, f.provider.as_ref(), &StopFlag::new())
            .await
            .unwrap();
    }

    fn lock_actions(f: &Fixture) -> Vec<AuditAction> {
        f.mails
            .audit()
            .into_iter()
            .map(|e| e.action)
            .filter(|a| matches!(a, AuditAction::Locked | AuditAction::Unlocked))
            .collect()
    }

    #[tokio::test]
    async fn a_locked_mail_under_a_new_id_stays_locked() {
        let (f, id) = renamed(true).await;
        mirror(&f).await;
        assert_eq!(f.mails.lock(id), (true, true));
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(row(&f, id).provider_id.as_str(), "m1");
        assert_eq!(lock_actions(&f), []);
    }

    #[tokio::test]
    async fn a_mail_unlocked_under_a_new_id_is_unlocked() {
        let (f, id) = renamed(false).await;
        mirror(&f).await;
        assert_eq!(f.mails.lock(id), (false, false));
        assert_eq!(row(&f, id).gone_since, None);
        assert_eq!(lock_actions(&f), [AuditAction::Unlocked]);
    }

    #[tokio::test]
    async fn a_locked_mail_whose_sent_copy_is_left_is_gone_not_unlocked() {
        let f = crate::sync::account::tests::fixture();
        let mut ids = Vec::new();
        for (id, location) in [("m1", Location::Inbox), ("s1", Location::Sent)] {
            let key = MessageKey::new("<a@example.test>").unwrap();
            let received = t0() - hours(1);
            ids.push(seed_keyed(&f, id, location, received, Some(false), None, Some(key)).await);
        }
        f.mails.set_lock(ids[0], true, true);
        f.provider.remove_from_box("m1");

        mirror(&f).await;

        assert!(row(&f, ids[0]).gone_since.is_some());
        assert_eq!(f.mails.lock(ids[0]), (true, true));
        assert_eq!(row(&f, ids[1]).gone_since, None);
        assert_eq!(lock_actions(&f), []);
    }

    /// Two mails locked on the server only.
    async fn two_to_push() -> (Fixture, [MailId; 2]) {
        let f = crate::sync::account::tests::fixture();
        let mut ids = Vec::new();
        for id in ["m1", "m2"] {
            let received = t0() - hours(1);
            let id = seed_keyed(&f, id, Location::Inbox, received, Some(false), None, None).await;
            f.mails.set_lock(id, true, false);
            ids.push(id);
        }
        (f, [ids[0], ids[1]])
    }

    async fn outcome(f: &Fixture) -> LockOutcome {
        MirrorLocks::new(f.deps.clone())
            .execute(&f.account, f.provider.as_ref(), &StopFlag::new())
            .await
            .unwrap()
    }

    async fn tries(f: &Fixture, id: MailId) -> u32 {
        let states = f.deps.mails.lock_states(f.account.id, &[]).await.unwrap();
        states.iter().find(|s| s.id == id).unwrap().lock_tries
    }

    #[tokio::test]
    async fn a_lock_refused_at_every_pass_lets_the_next_ones_through() {
        let (f, [first, second]) = two_to_push().await;
        for pass in 1..BLOCKED_PASSES {
            f.provider.fail_on("set_locked m1", unavailable(None));
            assert!(matches!(outcome(&f).await, LockOutcome::Ended(_)));
            assert_eq!(tries(&f, first).await, pass);
            assert_eq!(f.mails.lock(second), (true, false));
        }
        // From the last allowed pass on, and still tried.
        for _ in 0..2 {
            f.provider.fail_on("set_locked m1", unavailable(None));
            assert!(matches!(
                outcome(&f).await,
                LockOutcome::Done { failed: true }
            ));
            assert_eq!(tries(&f, first).await, BLOCKED_PASSES);
            assert_eq!(f.mails.lock(second), (true, true));
        }
        assert!(matches!(
            outcome(&f).await,
            LockOutcome::Done { failed: false }
        ));
        assert_eq!(f.mails.lock(first), (true, true));
        assert_eq!(tries(&f, first).await, 0);
    }

    #[tokio::test]
    async fn only_a_refusal_for_now_counts_against_a_lock() {
        let reconnect = || MailProviderError::Reconnect {
            detail: "token_expired".to_owned(),
            refused: None,
        };
        let later = || unavailable(Some(t0() + hours(1)));
        for error in [&reconnect as &dyn Fn() -> MailProviderError, &later] {
            let (f, [first, _]) = two_to_push().await;
            for _ in 0..=BLOCKED_PASSES {
                f.provider.fail_on("set_locked m1", error());
                assert!(matches!(outcome(&f).await, LockOutcome::Ended(_)));
            }
            assert_eq!(tries(&f, first).await, 0);
        }
    }

    #[tokio::test]
    async fn an_unlocked_mail_never_found_lets_the_next_ones_through() {
        let (f, [first, second]) = two_to_push().await;
        // Unlocked in the mailbox: looked up before that is believed.
        f.mails.set_lock(first, true, true);
        for _ in 1..BLOCKED_PASSES {
            f.provider.fail_on("locate m1", unavailable(None));
            assert!(matches!(outcome(&f).await, LockOutcome::Ended(_)));
            assert_eq!(f.mails.lock(second), (true, false));
        }
        f.provider.fail_on("locate m1", unavailable(None));
        assert!(matches!(
            outcome(&f).await,
            LockOutcome::Done { failed: true }
        ));
        assert_eq!(f.mails.lock(first), (true, true));
        assert_eq!(f.mails.lock(second), (true, true));
        assert_eq!(tries(&f, first).await, BLOCKED_PASSES);
    }
}
