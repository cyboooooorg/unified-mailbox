//! The classifier's budget and pause, for the clients to show.

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::state::AppState;

/// This month's classifier spend and whether the classifier is paused.
#[derive(Debug, Serialize, ToSchema)]
pub struct ClassifierStatusDto {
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
        month: view.month.as_code(),
        spent_nanodollars: view.spent.nanodollars(),
        budget_nanodollars: view.budget.limit().map(|limit| limit.nanodollars()),
        warned: view.warned,
        reached: view.reached,
        paused_until: view.paused_until,
    }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(get_classifier_status))
}
