//! The audit log route: who changed what, and when.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use domain::{
    AUDIT_PAGE_DEFAULT, AUDIT_PAGE_MAX, AUDIT_QUERY_MAX_CHARS, AccountId, ActorKind, AuditAction,
    AuditRecord, AuditValue, Resource,
};
use ports::{AuditPage, AuditQuery};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::ApiQuery;
use crate::state::AppState;

/// Who made a change.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActorKindDto {
    /// A paired device.
    Device,
    /// The server itself: its tasks and its command line.
    System,
    Claude,
    Rule,
    Mailbox,
}

impl From<ActorKindDto> for ActorKind {
    fn from(kind: ActorKindDto) -> Self {
        match kind {
            ActorKindDto::Device => ActorKind::Device,
            ActorKindDto::System => ActorKind::System,
            ActorKindDto::Claude => ActorKind::Claude,
            ActorKindDto::Rule => ActorKind::Rule,
            ActorKindDto::Mailbox => ActorKind::Mailbox,
        }
    }
}

impl From<ActorKind> for ActorKindDto {
    fn from(kind: ActorKind) -> Self {
        match kind {
            ActorKind::Device => ActorKindDto::Device,
            ActorKind::System => ActorKindDto::System,
            ActorKind::Claude => ActorKindDto::Claude,
            ActorKind::Rule => ActorKindDto::Rule,
            ActorKind::Mailbox => ActorKindDto::Mailbox,
        }
    }
}

/// What a change touched.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResourceDto {
    Tag,
    TrustedSender,
    Device,
    PairingCode,
    Setting,
    Audit,
    Account,
    Mail,
}

impl From<ResourceDto> for Resource {
    fn from(resource: ResourceDto) -> Self {
        match resource {
            ResourceDto::Tag => Resource::Tag,
            ResourceDto::TrustedSender => Resource::TrustedSender,
            ResourceDto::Device => Resource::Device,
            ResourceDto::PairingCode => Resource::PairingCode,
            ResourceDto::Setting => Resource::Setting,
            ResourceDto::Audit => Resource::Audit,
            ResourceDto::Account => Resource::Account,
            ResourceDto::Mail => Resource::Mail,
        }
    }
}

impl From<Resource> for ResourceDto {
    fn from(resource: Resource) -> Self {
        match resource {
            Resource::Tag => ResourceDto::Tag,
            Resource::TrustedSender => ResourceDto::TrustedSender,
            Resource::Device => ResourceDto::Device,
            Resource::PairingCode => ResourceDto::PairingCode,
            Resource::Setting => ResourceDto::Setting,
            Resource::Audit => ResourceDto::Audit,
            Resource::Account => ResourceDto::Account,
            Resource::Mail => ResourceDto::Mail,
        }
    }
}

/// What was done.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditActionDto {
    Created,
    Updated,
    Deleted,
    Added,
    Removed,
    Paired,
    Revoked,
    Purged,
    Reconnected,
    Disconnected,
    Classified,
    Moved,
    Rescued,
    Locked,
    Unlocked,
    Muted,
    Unmuted,
    Corrected,
    PhishingFlagged,
    PhishingCleared,
    SpamConfirmed,
    SpamUnconfirmed,
    LeftOut,
    CountedAgain,
    Settled,
    Unsettled,
    Pruned,
    ClassificationAbandoned,
}

impl From<AuditActionDto> for AuditAction {
    fn from(action: AuditActionDto) -> Self {
        match action {
            AuditActionDto::Created => AuditAction::Created,
            AuditActionDto::Updated => AuditAction::Updated,
            AuditActionDto::Deleted => AuditAction::Deleted,
            AuditActionDto::Added => AuditAction::Added,
            AuditActionDto::Removed => AuditAction::Removed,
            AuditActionDto::Paired => AuditAction::Paired,
            AuditActionDto::Revoked => AuditAction::Revoked,
            AuditActionDto::Purged => AuditAction::Purged,
            AuditActionDto::Reconnected => AuditAction::Reconnected,
            AuditActionDto::Disconnected => AuditAction::Disconnected,
            AuditActionDto::Classified => AuditAction::Classified,
            AuditActionDto::Moved => AuditAction::Moved,
            AuditActionDto::Rescued => AuditAction::Rescued,
            AuditActionDto::Locked => AuditAction::Locked,
            AuditActionDto::Unlocked => AuditAction::Unlocked,
            AuditActionDto::Muted => AuditAction::Muted,
            AuditActionDto::Unmuted => AuditAction::Unmuted,
            AuditActionDto::Corrected => AuditAction::Corrected,
            AuditActionDto::PhishingFlagged => AuditAction::PhishingFlagged,
            AuditActionDto::PhishingCleared => AuditAction::PhishingCleared,
            AuditActionDto::SpamConfirmed => AuditAction::SpamConfirmed,
            AuditActionDto::SpamUnconfirmed => AuditAction::SpamUnconfirmed,
            AuditActionDto::LeftOut => AuditAction::LeftOut,
            AuditActionDto::CountedAgain => AuditAction::CountedAgain,
            AuditActionDto::Settled => AuditAction::Settled,
            AuditActionDto::Unsettled => AuditAction::Unsettled,
            AuditActionDto::Pruned => AuditAction::Pruned,
            AuditActionDto::ClassificationAbandoned => AuditAction::ClassificationAbandoned,
        }
    }
}

impl From<AuditAction> for AuditActionDto {
    fn from(action: AuditAction) -> Self {
        match action {
            AuditAction::Created => AuditActionDto::Created,
            AuditAction::Updated => AuditActionDto::Updated,
            AuditAction::Deleted => AuditActionDto::Deleted,
            AuditAction::Added => AuditActionDto::Added,
            AuditAction::Removed => AuditActionDto::Removed,
            AuditAction::Paired => AuditActionDto::Paired,
            AuditAction::Revoked => AuditActionDto::Revoked,
            AuditAction::Purged => AuditActionDto::Purged,
            AuditAction::Reconnected => AuditActionDto::Reconnected,
            AuditAction::Disconnected => AuditActionDto::Disconnected,
            AuditAction::Classified => AuditActionDto::Classified,
            AuditAction::Moved => AuditActionDto::Moved,
            AuditAction::Rescued => AuditActionDto::Rescued,
            AuditAction::Locked => AuditActionDto::Locked,
            AuditAction::Unlocked => AuditActionDto::Unlocked,
            AuditAction::Muted => AuditActionDto::Muted,
            AuditAction::Unmuted => AuditActionDto::Unmuted,
            AuditAction::Corrected => AuditActionDto::Corrected,
            AuditAction::PhishingFlagged => AuditActionDto::PhishingFlagged,
            AuditAction::PhishingCleared => AuditActionDto::PhishingCleared,
            AuditAction::SpamConfirmed => AuditActionDto::SpamConfirmed,
            AuditAction::SpamUnconfirmed => AuditActionDto::SpamUnconfirmed,
            AuditAction::LeftOut => AuditActionDto::LeftOut,
            AuditAction::CountedAgain => AuditActionDto::CountedAgain,
            AuditAction::Settled => AuditActionDto::Settled,
            AuditAction::Unsettled => AuditActionDto::Unsettled,
            AuditAction::Pruned => AuditActionDto::Pruned,
            AuditAction::ClassificationAbandoned => AuditActionDto::ClassificationAbandoned,
        }
    }
}

/// Who made a change, as it was when the change was made.
#[derive(Debug, Serialize, ToSchema)]
pub struct AuditActorDto {
    pub kind: ActorKindDto,
    /// A device id, a task code…; null when the kind says it all.
    #[schema(required = true)]
    pub id: Option<String>,
    /// The actor's name at the time of the change.
    #[schema(required = true)]
    pub label: Option<String>,
    /// The classifier's engine, model, effort and served model for a
    /// `claude` actor; null otherwise.
    #[schema(required = true, value_type = Option<BTreeMap<String, Value>>)]
    pub detail: Option<serde_json::Map<String, Value>>,
}

/// What a change touched, as it was when the change was made.
#[derive(Debug, Serialize, ToSchema)]
pub struct AuditResourceDto {
    pub kind: ResourceDto,
    #[schema(required = true)]
    pub id: Option<String>,
    #[schema(required = true)]
    pub label: Option<String>,
}

/// One change. Codes and values only, never a sentence: the client
/// translates them.
#[derive(Debug, Serialize, ToSchema)]
pub struct AuditEntryDto {
    /// Increases with time: the cursor of the list.
    pub id: i64,
    pub at: DateTime<Utc>,
    pub actor: AuditActorDto,
    pub resource: AuditResourceDto,
    #[schema(required = true)]
    pub account_id: Option<i64>,
    pub action: AuditActionDto,
    /// `{field: [before, after]}`; each value is null, a boolean, an
    /// integer or a string. Null when the entry has no before and after.
    #[schema(required = true, value_type = Option<BTreeMap<String, Vec<Value>>>)]
    pub changes: Option<BTreeMap<String, [Value; 2]>>,
    /// `{field: value}` for the facts that are not a before and after.
    #[schema(required = true, value_type = Option<BTreeMap<String, Value>>)]
    pub details: Option<serde_json::Map<String, Value>>,
}

fn json_value(value: &AuditValue) -> Value {
    match value {
        AuditValue::Null => Value::Null,
        AuditValue::Bool(b) => Value::Bool(*b),
        AuditValue::Int(i) => Value::from(*i),
        AuditValue::Text(t) => Value::String(t.clone()),
    }
}

impl From<AuditRecord> for AuditEntryDto {
    fn from(record: AuditRecord) -> Self {
        let entry = record.entry;
        AuditEntryDto {
            id: record.id,
            at: entry.at,
            actor: AuditActorDto {
                kind: entry.actor.kind.into(),
                id: entry.actor.id,
                label: entry.actor.label,
                detail: entry.actor.detail.map(|detail| {
                    detail
                        .iter()
                        .map(|(field, value)| (field.clone(), json_value(value)))
                        .collect()
                }),
            },
            resource: AuditResourceDto {
                kind: entry.resource.into(),
                id: entry.resource_id,
                label: entry.resource_label,
            },
            account_id: entry.account_id.map(AccountId::get),
            action: entry.action.into(),
            changes: entry.changes.map(|changes| {
                changes
                    .iter()
                    .map(|(field, before, after)| {
                        (field.clone(), [json_value(before), json_value(after)])
                    })
                    .collect()
            }),
            details: entry.details.map(|details| {
                details
                    .iter()
                    .map(|(field, value)| (field.clone(), json_value(value)))
                    .collect()
            }),
        }
    }
}

/// A page of the log, newest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct AuditPageDto {
    pub items: Vec<AuditEntryDto>,
    /// Pass it as `before` to get the next page; null on the last page.
    #[schema(required = true)]
    pub next_before: Option<i64>,
}

impl From<AuditPage> for AuditPageDto {
    fn from(page: AuditPage) -> Self {
        AuditPageDto {
            items: page.items.into_iter().map(AuditEntryDto::from).collect(),
            next_before: page.next_before,
        }
    }
}

/// Filters and cursor of the audit list; they combine with AND.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditQueryDto {
    pub actor: Option<ActorKindDto>,
    /// Exact id of the actor, such as a device id.
    pub actor_id: Option<String>,
    pub resource: Option<ResourceDto>,
    /// Exact id of the resource, such as a tag key.
    pub resource_id: Option<String>,
    pub action: Option<AuditActionDto>,
    pub account_id: Option<i64>,
    /// Entries at or after this time (RFC 3339).
    pub since: Option<DateTime<Utc>>,
    /// Entries at or before this time (RFC 3339).
    pub until: Option<DateTime<Utc>>,
    /// Text searched, without case for ASCII letters, in the labels, the
    /// resource id and the values of the changes and details. `%`, `_` and
    /// `\` match themselves. Trimmed; at most 200 characters, else 422.
    pub q: Option<String>,
    /// The `next_before` of the previous page.
    pub before: Option<i64>,
    /// Page size, 1 to 500; 50 when absent.
    #[param(minimum = 1, maximum = 500)]
    pub limit: Option<u16>,
}

impl AuditQueryDto {
    fn into_query(self) -> Result<AuditQuery, ApiError> {
        let limit = self.limit.unwrap_or(AUDIT_PAGE_DEFAULT);
        if !(1..=AUDIT_PAGE_MAX).contains(&limit) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "limit must be between 1 and 500",
            ));
        }
        let q = self.q.map(|q| q.trim().to_owned());
        if q.as_deref()
            .is_some_and(|q| q.chars().count() > AUDIT_QUERY_MAX_CHARS)
        {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "q must be at most 200 characters",
            ));
        }
        Ok(AuditQuery {
            actor: self.actor.map(Into::into),
            actor_id: self.actor_id,
            resource: self.resource.map(Into::into),
            resource_id: self.resource_id,
            action: self.action.map(Into::into),
            account_id: self.account_id.map(AccountId::new),
            since: self.since,
            until: self.until,
            q,
            before: self.before,
            limit,
        })
    }
}

/// Lists the audit log, newest first, a page at a time.
#[utoipa::path(get, path = "/audit", operation_id = "list_audit",
    params(AuditQueryDto),
    responses(
        (status = 200, description = "A page of the log", body = AuditPageDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 422, description = "Unknown code, bad date, `limit` outside 1..500 or `q` over 200 characters", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_audit(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<AuditQueryDto>,
) -> Result<Json<AuditPageDto>, ApiError> {
    let page = state.list_audit.execute(query.into_query()?).await?;
    Ok(Json(page.into()))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(list_audit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_actions_round_trip_through_the_dto() {
        for (code, action) in [
            ("locked", AuditAction::Locked),
            ("unlocked", AuditAction::Unlocked),
            ("pruned", AuditAction::Pruned),
            (
                "classification_abandoned",
                AuditAction::ClassificationAbandoned,
            ),
        ] {
            let dto: AuditActionDto = serde_json::from_value(Value::from(code)).unwrap();
            assert_eq!(AuditAction::from(dto), action);
            let back = serde_json::to_value(AuditActionDto::from(action)).unwrap();
            assert_eq!(back, Value::from(code));
        }
    }
}
