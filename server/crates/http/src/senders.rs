//! Trusted-sender routes: list, add and remove the addresses and domains
//! whose mail is trusted.

use application::TrustedSenderSummary;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use domain::{PatternKind, PatternSource};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiPath};
use crate::state::AppState;

/// What a trusted pattern designates.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrustedSenderKindDto {
    /// One address.
    Address,
    /// A domain and its subdomains.
    Domain,
}

impl From<PatternKind> for TrustedSenderKindDto {
    fn from(kind: PatternKind) -> Self {
        match kind {
            PatternKind::Address => TrustedSenderKindDto::Address,
            PatternKind::Domain => TrustedSenderKindDto::Domain,
        }
    }
}

/// Where a trusted pattern comes from.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrustedSenderSourceDto {
    /// `TRUSTED_SENDERS`: it cannot be removed through the API.
    Config,
    /// Added through the API.
    User,
}

/// An address or a domain whose mail is trusted.
#[derive(Debug, Serialize, ToSchema)]
pub struct TrustedSenderDto {
    /// Lowercase: an address, or a domain without `@`.
    pub pattern: String,
    pub kind: TrustedSenderKindDto,
    pub source: TrustedSenderSourceDto,
    /// When it was added; null for a pattern of the configuration.
    #[schema(required = true)]
    pub created_at: Option<DateTime<Utc>>,
}

impl From<TrustedSenderSummary> for TrustedSenderDto {
    fn from(summary: TrustedSenderSummary) -> Self {
        TrustedSenderDto {
            pattern: summary.pattern.as_str().to_owned(),
            kind: summary.pattern.kind().into(),
            source: match summary.source {
                PatternSource::Config => TrustedSenderSourceDto::Config,
                PatternSource::User => TrustedSenderSourceDto::User,
            },
            created_at: summary.created_at,
        }
    }
}

/// A sender to trust.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TrustedSenderCreateDto {
    /// An address (`name@example.com`) or a domain (`example.com`, with or
    /// without a leading `@`); trimmed and lowercased. A webmail domain
    /// such as `gmail.com` is refused.
    pub pattern: String,
}

/// Lists the trusted senders: the configured ones, then the added ones.
#[utoipa::path(get, path = "/trusted-senders", operation_id = "list_trusted_senders",
    responses(
        (status = 200, description = "The trusted senders", body = Vec<TrustedSenderDto>),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_trusted_senders(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<Vec<TrustedSenderDto>>, ApiError> {
    let senders = state.list_trusted_senders.execute().await?;
    Ok(Json(senders.into_iter().map(Into::into).collect()))
}

/// Trusts an address or a domain.
#[utoipa::path(post, path = "/trusted-senders", operation_id = "add_trusted_sender",
    request_body = TrustedSenderCreateDto,
    responses(
        (status = 201, description = "The new trusted sender", body = TrustedSenderDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 409, description = "Already trusted (`trusted_sender_exists`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body or invalid pattern; the message is `pattern_empty`, `pattern_invalid_address`, `pattern_invalid_domain` or `public_domain`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn add_trusted_sender(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<TrustedSenderCreateDto>,
) -> Result<(StatusCode, Json<TrustedSenderDto>), ApiError> {
    let added = state
        .add_trusted_sender
        .execute(&device.actor(), &body.pattern)
        .await?;
    Ok((StatusCode::CREATED, Json(added.into())))
}

/// Stops trusting a pattern; the path is parsed like the body of the add
/// route (`%40Example.COM` removes `example.com`).
#[utoipa::path(delete, path = "/trusted-senders/{pattern}", operation_id = "remove_trusted_sender",
    params(("pattern" = String, Path, description = "Address or domain, as written when adding it")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Not a stored trusted sender", body = ErrorBody),
        (status = 409, description = "Set in the configuration (`trusted_sender_from_config`)", body = ErrorBody),
        (status = 422, description = "Invalid pattern; the message is `pattern_empty`, `pattern_invalid_address`, `pattern_invalid_domain` or `public_domain`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn remove_trusted_sender(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(pattern): ApiPath<String>,
) -> Result<StatusCode, ApiError> {
    state
        .remove_trusted_sender
        .execute(&device.actor(), &pattern)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_trusted_senders, add_trusted_sender))
        .routes(routes!(remove_trusted_sender))
}
