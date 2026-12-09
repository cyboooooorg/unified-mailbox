//! What applying a decision to a mailbox does, shared by the use cases
//! that apply one.

use chrono::{DateTime, Utc};
use domain::{
    AccountId, ActionStatus, Actor, AuditAction, AuditEntry, AuditValue, Changes, Location, MailId,
    Move, ProviderMailId, Resource, Review, TagKey,
};
use ports::{MailProvider, MailProviderError};
use tracing::warn;

/// How the action ended.
pub(crate) struct Applied {
    pub(crate) status: ActionStatus,
    pub(crate) location: Location,
    pub(crate) provider_id: ProviderMailId,
    pub(crate) review: Option<Review>,
    pub(crate) error: Option<MailProviderError>,
}

/// Writes the tag, then the move. A failed tag skips the move; a tag
/// written and a move that failed counts as failed too: the tag matches
/// the stored category, so only the move is missing.
pub(crate) async fn apply_action(
    provider: &dyn MailProvider,
    id: &ProviderMailId,
    from: &Location,
    category: &TagKey,
    planned: Option<Move>,
) -> Applied {
    let failed = |error: MailProviderError| {
        warn!(mail = id.as_str(), %error, "mail action failed");
        Applied {
            status: ActionStatus::Failed,
            location: from.clone(),
            provider_id: id.clone(),
            review: None,
            error: Some(error),
        }
    };
    if let Err(error) = provider.set_tag(id, Some(category)).await {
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
    match provider.move_to(id, from, &target).await {
        Ok(provider_id) => Applied {
            status: ActionStatus::Applied,
            review: (target == Move::Inbox && *from == Location::Junk).then_some(Review::Rescued),
            location: match target {
                Move::Inbox => Location::Inbox,
                Move::Archive => Location::Archive,
                Move::Junk => Location::Junk,
                Move::Trash => Location::Trash,
                Move::Folder(path) => Location::Folder(path),
            },
            provider_id,
            error: None,
        },
        Err(error) => failed(error),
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
    let path = |location: &Location| {
        location
            .folder_path()
            .map(|path| path.to_path_string())
            .map_or(AuditValue::Null, AuditValue::Text)
    };
    let action = if review == Some(Review::Rescued) {
        AuditAction::Rescued
    } else {
        AuditAction::Moved
    };
    let review = review.map_or(AuditValue::Null, |r| AuditValue::from(r.code()));
    AuditEntry::new(at, actor, Resource::Mail, action)
        .resource_id(stored.to_string())
        .resource_label(subject.to_owned())
        .account_id(account)
        .changes(Changes::diff([
            (
                "location",
                AuditValue::from(before.code()),
                AuditValue::from(after.code()),
            ),
            ("folder_path", path(before), path(after)),
            ("review", AuditValue::Null, review),
        ]))
}
