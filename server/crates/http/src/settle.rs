//! What is still expected of the conversations, as the user settles it.

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::corrections::many;
use crate::error::{ApiError, ErrorBody};
use crate::extract::ApiJson;
use crate::state::AppState;

#[derive(Debug, Deserialize, ToSchema)]
pub struct SettleRequest {
    /// 1 to 1,000 mails.
    pub ids: Vec<i64>,
    /// `false` takes the mark off these mails, and no other.
    pub settled: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SettledDto {
    /// The mails that changed, the earlier ones of the conversations
    /// included: the ones to undo. May hold more than 1,000.
    pub changed: Vec<i64>,
}

/// Says that nothing more is expected of conversations, up to these mails.
///
/// They and the earlier mails of their conversations are no longer to reply,
/// nor waiting for a reply; a later mail can be, again. Nothing changes in the
/// mailbox. A mail unknown or already so is left alone.
#[utoipa::path(post, path = "/mails/settle", operation_id = "settle_mails",
    request_body = SettleRequest,
    responses(
        (status = 200, description = "The mails that changed", body = SettledDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body, no mail, or more than 1,000", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn settle_mails(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<SettleRequest>,
) -> Result<Json<SettledDto>, ApiError> {
    let ids = many(body.ids)?;
    let settle = &state.settle_mails;
    let changed = settle.execute(&ids, body.settled, &device.actor()).await?;
    Ok(Json(SettledDto {
        changed: changed.into_iter().map(|id| id.get()).collect(),
    }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(settle_mails))
}
