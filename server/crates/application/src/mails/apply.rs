//! What applying a decision to a mailbox does, shared by the use cases
//! that apply one.

use chrono::{DateTime, Utc};
use domain::{
    AccountId, ActionStatus, Actor, AuditAction, AuditEntry, AuditValue, Changes, Location, MailId,
    MessageKey, Move, ProviderMailId, Resource, Review, TagKey, action_retry_delay,
};
use ports::{MailProvider, MailProviderError, RecordError, RepositoryError};
use tracing::warn;

use crate::Deps;
use crate::sync::locate::locate_row;

/// The mail an action applies to, as the mailbox has it.
pub(crate) struct Subject<'a> {
    pub(crate) account: AccountId,
    pub(crate) id: &'a ProviderMailId,
    pub(crate) key: Option<&'a MessageKey>,
    /// Where it sits.
    pub(crate) from: &'a Location,
}

/// How the action ended.
pub(crate) struct Applied {
    /// `Applied`, `Failed`, or `Pending` for a failure worth another try:
    /// the caller then calls [`postpone`].
    pub(crate) status: ActionStatus,
    pub(crate) location: Location,
    pub(crate) provider_id: ProviderMailId,
    pub(crate) review: Option<Review>,
    pub(crate) error: Option<MailProviderError>,
}

/// Writes the tag, when there is one, then the move. A failed tag skips
/// the move; a tag written and a move that failed counts as a failure
/// too: the tag matches the stored category, so only the move is missing.
///
/// A move that failed without saying whether it was done is looked up at
/// once: found at its target, it is applied.
pub(crate) async fn apply_action(
    deps: &Deps,
    provider: &dyn MailProvider,
    mail: Subject<'_>,
    category: Option<&TagKey>,
    planned: Option<Move>,
) -> Applied {
    let Subject { id, from, .. } = mail;
    let failed = |error: MailProviderError| {
        warn!(mail = id.as_str(), %error, "mail action failed");
        let transient = matches!(
            error,
            MailProviderError::Unavailable { .. } | MailProviderError::Reconnect { .. }
        );
        Applied {
            status: if transient {
                ActionStatus::Pending
            } else {
                ActionStatus::Failed
            },
            location: from.clone(),
            provider_id: id.clone(),
            review: None,
            error: Some(error),
        }
    };
    if category.is_some()
        && let Err(error) = provider.set_tag(id, category).await
    {
        return failed(error);
    }
    let Some(target) = planned else {
        return Applied {
            status: ActionStatus::Applied,
            location: from.clone(),
            provider_id: id.clone(),
            review: None,
            error: None,
        };
    };
    let provider_id = match provider.move_to(id, from, &target).await {
        Ok(provider_id) => provider_id,
        Err(error) => match moved_anyway(deps, provider, &mail, &target, &error).await {
            Ok(Some(provider_id)) => provider_id,
            Ok(None) => return failed(error),
            Err(lookup) => return failed(lookup),
        },
    };
    Applied {
        status: ActionStatus::Applied,
        review: rescue(from, &target),
        location: match target {
            Move::Inbox => Location::Inbox,
            Move::Archive => Location::Archive,
            Move::Junk => Location::Junk,
            Move::Trash => Location::Trash,
            Move::Folder(path) => Location::Folder(path),
        },
        provider_id,
        error: None,
    }
}

/// The mail's id when a move that ended in `error` was done all the same.
/// `None` when it was not, when the error rules it out, or when nobody can
/// tell: a retry reads the mail again. A service that said when to come
/// back is not asked before; when the lookup is the one that says so, or
/// asks for a reconnection, that is the error to act on.
async fn moved_anyway(
    deps: &Deps,
    provider: &dyn MailProvider,
    mail: &Subject<'_>,
    target: &Move,
    error: &MailProviderError,
) -> Result<Option<ProviderMailId>, MailProviderError> {
    if !matches!(
        error,
        MailProviderError::Unavailable { retry_at: None, .. } | MailProviderError::Failed { .. }
    ) {
        return Ok(None);
    }
    match locate_row(deps, mail.account, provider, mail.id, mail.key).await {
        Ok(Ok(located)) if is_at(&located.location, target) => Ok(Some(located.id)),
        Ok(Err(lookup)) if ends_pass(&lookup) => Err(lookup),
        _ => Ok(None),
    }
}

/// Whether an action that failed with `error` ends the account's pass: a
/// reconnection, or a service that says when to come back. Any other
/// failure is the mail's own and lets the pass go on.
pub(crate) fn ends_pass(error: &MailProviderError) -> bool {
    matches!(
        error,
        MailProviderError::Reconnect { .. }
            | MailProviderError::Unavailable {
                retry_at: Some(_),
                ..
            }
    )
}

/// The review of a move out of the junk folder: to the inbox, or to the
/// archive when its conversation is muted.
pub(crate) fn rescue(from: &Location, target: &Move) -> Option<Review> {
    (matches!(target, Move::Inbox | Move::Archive) && *from == Location::Junk)
        .then_some(Review::Rescued)
}

/// Where Claude's move goes: what leaves the junk does not come to the inbox
/// when its conversation is muted.
pub(crate) fn unless_muted(target: Move, muted: bool) -> Move {
    if muted && target == Move::Inbox {
        Move::Archive
    } else {
        target
    }
}

/// Whether the mail already sits where the move would put it.
pub(crate) fn is_at(current: &Location, target: &Move) -> bool {
    match (current, target) {
        (Location::Inbox, Move::Inbox)
        | (Location::Archive, Move::Archive)
        | (Location::Junk, Move::Junk)
        | (Location::Trash, Move::Trash) => true,
        (Location::Folder(at), Move::Folder(to)) => at == to,
        _ => false,
    }
}

/// Keeps the pending action of `id` for a later try, after `error` and
/// `attempts` earlier failures. `false` when it was the last one: the
/// caller records the action failed. A `Reconnect` spends no try: the
/// account waits for its reconnection.
pub(crate) async fn postpone(
    deps: &Deps,
    id: MailId,
    attempts: u32,
    error: &MailProviderError,
) -> Result<bool, RepositoryError> {
    let asked = match error {
        MailProviderError::Reconnect { .. } => return Ok(true),
        MailProviderError::Unavailable { retry_at, .. } => *retry_at,
        _ => None,
    };
    let failures = attempts.saturating_add(1);
    let Some(delay) = action_retry_delay(failures) else {
        warn!(mail = %id, failures, code = "action_gave_up", "mail action given up");
        return Ok(false);
    };
    let ours = deps.clock.now() + delay;
    let next = asked.map_or(ours, |asked| asked.max(ours));
    match deps.mails.defer_action(id, failures, next).await {
        Ok(()) => Ok(true),
        Err(RecordError::NotFound) => {
            warn!(mail = %id, "mail gone before its action was deferred");
            Ok(true)
        }
        Err(RecordError::Repository(error)) => Err(error),
    }
}

/// The audit entry of a move the code applied.
#[allow(clippy::too_many_arguments)]
pub(crate) fn location_entry(
    at: DateTime<Utc>,
    actor: &Actor,
    stored: MailId,
    account: AccountId,
    subject: &str,
    before: &Location,
    after: &Location,
    review: Option<Review>,
) -> AuditEntry {
    let action = if review == Some(Review::Rescued) {
        AuditAction::Rescued
    } else {
        AuditAction::Moved
    };
    AuditEntry::new(at, actor, Resource::Mail, action)
        .resource_id(stored.to_string())
        .resource_label(subject.to_owned())
        .account_id(account)
        .changes(move_changes((before, None), (after, review)))
}

/// What a move changed: the place and the verdict.
pub(crate) fn move_changes(
    (from, review_before): (&Location, Option<Review>),
    (to, review_after): (&Location, Option<Review>),
) -> Changes {
    let path = |location: &Location| {
        location
            .folder_path()
            .map(|path| path.to_path_string())
            .map_or(AuditValue::Null, AuditValue::Text)
    };
    let code = |review: Option<Review>| review.map_or(AuditValue::Null, |r| r.code().into());
    Changes::diff([
        (
            "location",
            AuditValue::from(from.code()),
            AuditValue::from(to.code()),
        ),
        ("folder_path", path(from), path(to)),
        ("review", code(review_before), code(review_after)),
    ])
}
