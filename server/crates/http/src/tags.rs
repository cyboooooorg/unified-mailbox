//! Tag routes: list, create, update and delete the categories mail is
//! sorted into.

use application::TagSummary;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::state::AppState;

/// A tag. `name` and `description` are null for a default tag the user
/// has not edited: show `tag_default_<key>` / `tag_default_<key>_description`.
#[derive(Debug, Serialize, ToSchema)]
pub struct TagDto {
    /// Stable identifier, derived from the name at creation and never
    /// changed.
    pub key: String,
    #[schema(required = true)]
    pub name: Option<String>,
    #[schema(required = true)]
    pub description: Option<String>,
    /// `#rrggbb`.
    pub color: String,
    /// Whether the tag is one of the eight created on first start.
    pub is_default: bool,
    /// `false` for `spam`, which can be renamed but not deleted.
    pub deletable: bool,
    /// Mails filed under the tag, trash excluded.
    pub mail_count: u64,
}

impl From<TagSummary> for TagDto {
    fn from(summary: TagSummary) -> Self {
        let tag = summary.tag;
        TagDto {
            is_default: tag.is_default(),
            deletable: tag.can_delete(),
            key: tag.key.as_str().to_owned(),
            name: tag.name.map(|n| n.as_str().to_owned()),
            description: tag.description.map(|d| d.as_str().to_owned()),
            color: tag.color.as_str().to_owned(),
            mail_count: summary.mail_count,
        }
    }
}

/// A new tag.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TagCreateDto {
    /// Trimmed, 1 to 40 characters, unique case-insensitively.
    pub name: String,
    /// What the classifier files under this tag, 1 to 500 characters.
    pub description: String,
    /// `#rrggbb`; a grey when absent.
    pub color: Option<String>,
}

fn required_nullable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}

/// Replaces the whole tag; every field is required, `null` resets a default's text.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TagUpdateDto {
    #[serde(deserialize_with = "required_nullable")]
    #[schema(required = true)]
    pub name: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    #[schema(required = true)]
    pub description: Option<String>,
    pub color: String,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeleteTagQuery {
    /// Key of the tag the deleted tag's mails are re-filed under; without
    /// it they become uncategorized.
    pub move_to: Option<String>,
}

/// Lists the tags in display order, with their mail counts.
#[utoipa::path(get, path = "/tags", operation_id = "list_tags",
    responses(
        (status = 200, description = "The tags", body = Vec<TagDto>),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_tags(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<Vec<TagDto>>, ApiError> {
    let tags = state.list_tags.execute().await?;
    Ok(Json(tags.into_iter().map(TagDto::from).collect()))
}

/// Creates a tag; its key is derived from the name.
#[utoipa::path(post, path = "/tags", operation_id = "create_tag",
    request_body = TagCreateDto,
    responses(
        (status = 201, description = "The new tag", body = TagDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 409, description = "A tag already has this name (`tag_name_taken`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body or invalid field", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn create_tag(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<TagCreateDto>,
) -> Result<(StatusCode, Json<TagDto>), ApiError> {
    let created = state
        .create_tag
        .execute(
            &device.actor(),
            &body.name,
            &body.description,
            body.color.as_deref(),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Replaces a tag's name, description and color; the key never changes.
#[utoipa::path(put, path = "/tags/{key}", operation_id = "update_tag",
    params(("key" = String, Path, description = "Tag key")),
    request_body = TagUpdateDto,
    responses(
        (status = 200, description = "The tag now stored", body = TagDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown or malformed key", body = ErrorBody),
        (status = 409, description = "Another tag has this name (`tag_name_taken`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body or invalid field", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn update_tag(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(key): ApiPath<String>,
    ApiJson(body): ApiJson<TagUpdateDto>,
) -> Result<Json<TagDto>, ApiError> {
    let updated = state
        .update_tag
        .execute(
            &device.actor(),
            &key,
            body.name.as_deref(),
            body.description.as_deref(),
            &body.color,
        )
        .await?;
    Ok(Json(updated.into()))
}

/// Deletes a tag; its mails go to `move_to`, else become uncategorized.
#[utoipa::path(delete, path = "/tags/{key}", operation_id = "delete_tag",
    params(("key" = String, Path, description = "Tag key"), DeleteTagQuery),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown or malformed key", body = ErrorBody),
        (status = 409, description = "The tag is protected (`tag_protected`) or listed in ARCHIVE_CATEGORIES (`tag_in_use`)", body = ErrorBody),
        (status = 422, description = "Invalid `move_to` or query string", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn delete_tag(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(key): ApiPath<String>,
    ApiQuery(query): ApiQuery<DeleteTagQuery>,
) -> Result<StatusCode, ApiError> {
    state
        .delete_tag
        .execute(&device.actor(), &key, query.move_to.as_deref())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_tags, create_tag))
        .routes(routes!(update_tag, delete_tag))
}
