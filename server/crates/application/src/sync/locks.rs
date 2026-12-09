//! `MirrorLocks`: keeps the lock of each mail the same in the mailbox
//! and on the server.

use std::collections::HashSet;

use domain::{
    Account, ActionOrigin, Actor, AuditAction, AuditEntry, AuditValue, Changes, LockStep, Resource,
    lock_step,
};
use ports::{LockState, MailProvider, MailProviderError, RepositoryError, StopSignal};
use tracing::{info, warn};

use crate::Deps;
use crate::settings::EffectiveMode;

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
/// is dry-run. A cut listing never unlocks a mail. Rows are read once: a
/// lock changed meanwhile fails the compare-and-set and wins, and the
/// mirror catches up on the next pass. Logs carry codes, never a mail id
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
                        Err(
                            error @ (MailProviderError::Reconnect { .. }
                            | MailProviderError::Unavailable { .. }),
                        ) => return Ok(LockOutcome::Ended(error)),
                        // The mail is gone from the mailbox: the prune
                        // (#32) deals with the row.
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

/// The two lock columns as read.
fn state(row: &LockState) -> (bool, bool) {
    (row.locked, row.locked_remote)
}
