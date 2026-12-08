//! Settings routes: the language of the user and the mode.

use axum::Json;
use axum::extract::State;
use domain::{Language, Mode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::extract::ApiJson;
use crate::state::AppState;

/// A language the interface and Claude's text can be in.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LanguageDto {
    En,
    Fr,
}

impl From<Language> for LanguageDto {
    fn from(language: Language) -> Self {
        match language {
            Language::En => LanguageDto::En,
            Language::Fr => LanguageDto::Fr,
        }
    }
}

impl From<LanguageDto> for Language {
    fn from(language: LanguageDto) -> Self {
        match language {
            LanguageDto::En => Language::En,
            LanguageDto::Fr => Language::Fr,
        }
    }
}

/// The language the user chose.
#[derive(Debug, Serialize, ToSchema)]
pub struct LanguageSettingDto {
    /// Always present, `null` until the user chooses one; the client then
    /// follows its own locale.
    // `inline`: for an `Option` of a `$ref`, utoipa 5 puts this doc comment
    // on the `$ref` branch of the `oneOf`, where generated clients drop it;
    // inlined, it lands on the property (#81).
    #[schema(required = true, inline)]
    pub language: Option<LanguageDto>,
}

/// The language to choose.
#[derive(Debug, Deserialize, ToSchema)]
pub struct LanguageUpdateDto {
    pub language: LanguageDto,
}

/// Returns the language the user chose, `null` when they have not.
#[utoipa::path(get, path = "/settings/language", operation_id = "get_language",
    responses(
        (status = 200, description = "The chosen language", body = LanguageSettingDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn get_language(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<LanguageSettingDto>, ApiError> {
    let language = state.get_language.execute().await?;
    Ok(Json(LanguageSettingDto {
        language: language.map(Into::into),
    }))
}

/// Chooses the language; every client is told through the event stream.
#[utoipa::path(put, path = "/settings/language", operation_id = "set_language",
    request_body = LanguageUpdateDto,
    responses(
        (status = 200, description = "The language now chosen", body = LanguageSettingDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body or unknown language", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn set_language(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(update): ApiJson<LanguageUpdateDto>,
) -> Result<Json<LanguageSettingDto>, ApiError> {
    let language = Language::from(update.language);
    state
        .set_language
        .execute(&device.actor(), language)
        .await?;
    Ok(Json(LanguageSettingDto {
        language: Some(language.into()),
    }))
}

/// How the server treats mail: `dry_run` changes nothing in the mailboxes
/// except actions the user asked for, `active` applies the decided actions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModeDto {
    DryRun,
    Active,
}

impl From<Mode> for ModeDto {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::DryRun => ModeDto::DryRun,
            Mode::Active => ModeDto::Active,
        }
    }
}

impl From<ModeDto> for Mode {
    fn from(mode: ModeDto) -> Self {
        match mode {
            ModeDto::DryRun => Mode::DryRun,
            ModeDto::Active => Mode::Active,
        }
    }
}

/// The mode in effect.
#[derive(Debug, Serialize, ToSchema)]
pub struct ModeSettingDto {
    pub mode: ModeDto,
}

/// The mode to set.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ModeUpdateDto {
    pub mode: ModeDto,
    /// Must be `true` to go active; ignored for `dry_run`.
    #[serde(default)]
    pub confirm: bool,
}

/// Returns the mode in effect: the one stored, else `DRY_RUN`.
#[utoipa::path(get, path = "/settings/mode", operation_id = "get_mode",
    responses(
        (status = 200, description = "The mode in effect", body = ModeSettingDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn get_mode(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<ModeSettingDto>, ApiError> {
    let mode = state.effective_mode.execute().await?;
    Ok(Json(ModeSettingDto { mode: mode.into() }))
}

/// Sets the mode. Going active needs `confirm: true`; otherwise
/// `409 confirmation_required`.
#[utoipa::path(put, path = "/settings/mode", operation_id = "set_mode",
    request_body = ModeUpdateDto,
    responses(
        (status = 200, description = "The mode now in effect", body = ModeSettingDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 409, description = "Going active was not confirmed", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body or unknown mode", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn set_mode(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(update): ApiJson<ModeUpdateDto>,
) -> Result<Json<ModeSettingDto>, ApiError> {
    let mode = Mode::from(update.mode);
    state
        .set_mode
        .execute(&device.actor(), mode, update.confirm)
        .await?;
    Ok(Json(ModeSettingDto { mode: mode.into() }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_language, set_language))
        .routes(routes!(get_mode, set_mode))
}
