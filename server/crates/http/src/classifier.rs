//! The classifier's budget and pause, for the clients to show.

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use domain::ClassifierEngine;
use ports::{SubscriptionUsage, UsageWindowKind};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::state::AppState;

/// How the classifier is reached: the API, billed by the token, or the
/// Claude Code CLI, billed to a subscription.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClassifierEngineDto {
    Api,
    ClaudeCode,
}

impl From<ClassifierEngine> for ClassifierEngineDto {
    fn from(engine: ClassifierEngine) -> Self {
        match engine {
            ClassifierEngine::Api => ClassifierEngineDto::Api,
            ClassifierEngine::ClaudeCode => ClassifierEngineDto::ClaudeCode,
        }
    }
}

/// A period a subscription limits the use of.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageWindowKindDto {
    FiveHour,
    SevenDay,
}

/// How much of one period's limit is used.
#[derive(Debug, Serialize, ToSchema)]
pub struct UsageWindowDto {
    pub window: UsageWindowKindDto,
    /// 0 to 1, or more past the limit.
    #[schema(minimum = 0)]
    pub utilization: f64,
    pub resets_at: DateTime<Utc>,
}

/// The use of the subscription, as the last mail sorted told it.
#[derive(Debug, Serialize, ToSchema)]
pub struct SubscriptionUsageDto {
    pub observed_at: DateTime<Utc>,
    /// The periods still running, the shortest first; at least one.
    pub windows: Vec<UsageWindowDto>,
}

impl From<SubscriptionUsage> for SubscriptionUsageDto {
    fn from(usage: SubscriptionUsage) -> Self {
        SubscriptionUsageDto {
            observed_at: usage.observed_at,
            windows: usage
                .windows
                .into_iter()
                .map(|window| UsageWindowDto {
                    window: match window.kind {
                        UsageWindowKind::FiveHour => UsageWindowKindDto::FiveHour,
                        UsageWindowKind::SevenDay => UsageWindowKindDto::SevenDay,
                    },
                    utilization: window.utilization,
                    resets_at: window.resets_at,
                })
                .collect(),
        }
    }
}

/// This month's classifier spend and whether the classifier is paused.
#[derive(Debug, Serialize, ToSchema)]
pub struct ClassifierStatusDto {
    pub engine: ClassifierEngineDto,
    /// The configured model, such as `claude-haiku-5-5`.
    pub model: String,
    /// The UTC month the spend counts, such as `2026-12`.
    pub month: String,
    /// What the API calls cost this month, in nanodollars (1e-9 USD).
    pub spent_nanodollars: u64,
    /// Always present, `null` when the budget is unlimited.
    #[schema(required = true, nullable)]
    pub budget_nanodollars: Option<u64>,
    /// The 80 % alert was raised this month.
    pub warned: bool,
    /// The budget was reached this month: mails are indexed without AI.
    pub reached: bool,
    /// Always present, `null` unless the classifier is paused after a
    /// transient failure.
    #[schema(required = true, nullable)]
    pub paused_until: Option<DateTime<Utc>>,
    /// Always present, `null` while unknown: with `api`, and with
    /// `claude_code` from a start of the server until a mail is sorted.
    #[schema(required = true, nullable, inline)]
    pub usage: Option<SubscriptionUsageDto>,
}

/// Returns the classifier's budget, spend and pause.
#[utoipa::path(get, path = "/classifier/status", operation_id = "get_classifier_status",
    responses(
        (status = 200, description = "The classifier status", body = ClassifierStatusDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn get_classifier_status(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<ClassifierStatusDto>, ApiError> {
    let view = state.classifier_status.execute().await?;
    Ok(Json(ClassifierStatusDto {
        engine: view.identity.engine.into(),
        model: view.identity.model,
        month: view.month.as_code(),
        spent_nanodollars: view.spent.nanodollars(),
        budget_nanodollars: view.budget.limit().map(|limit| limit.nanodollars()),
        warned: view.warned,
        reached: view.reached,
        paused_until: view.paused_until,
        usage: view.usage.map(SubscriptionUsageDto::from),
    }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(get_classifier_status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_engine_keeps_its_code() {
        for engine in [ClassifierEngine::Api, ClassifierEngine::ClaudeCode] {
            let sent = serde_json::to_value(ClassifierEngineDto::from(engine)).unwrap();
            assert_eq!(sent, engine.code());
        }
    }
}
