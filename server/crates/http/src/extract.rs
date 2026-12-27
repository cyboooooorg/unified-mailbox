//! Extractors whose rejections use the API error format.

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{
    FromRequest, FromRequestParts, Json, OptionalFromRequest, Path, Query, Request,
};
use axum::http::StatusCode;
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use crate::error::{ApiError, ErrorCode};

/// `axum::Json` with API errors: 413, 415, and 422 for any other failure.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        match <Json<T> as FromRequest<S>>::from_request(req, state).await {
            Ok(Json(value)) => Ok(ApiJson(value)),
            Err(rejection) => Err(json_error(rejection)),
        }
    }
}

/// An optional body: `None` when the request has no `Content-Type`
/// (an empty body), the same rejections as [`ApiJson`] otherwise.
impl<S, T> OptionalFromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Option<Self>, ApiError> {
        match <Json<T> as OptionalFromRequest<S>>::from_request(req, state).await {
            Ok(value) => Ok(value.map(|Json(value)| ApiJson(value))),
            Err(rejection) => Err(json_error(rejection)),
        }
    }
}

fn json_error(rejection: JsonRejection) -> ApiError {
    match rejection.status() {
        StatusCode::PAYLOAD_TOO_LARGE => {
            ApiError::new(ErrorCode::PayloadTooLarge, "request body too large")
        }
        StatusCode::UNSUPPORTED_MEDIA_TYPE => ApiError::new(
            ErrorCode::UnsupportedMediaType,
            "content type must be application/json",
        ),
        _ => ApiError::new(ErrorCode::InvalidRequest, "invalid request body"),
    }
}

/// `axum::extract::Path` whose rejection is a `not_found`.
pub struct ApiPath<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiPath<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        Path::<T>::from_request_parts(parts, state)
            .await
            .map(|Path(value)| ApiPath(value))
            .map_err(|_: PathRejection| ApiError::new(ErrorCode::NotFound, "not found"))
    }
}

/// [`ApiQuery`] for parameters that repeat (`tag=a&tag=b`), read as a `Vec`.
/// A parameter without a value is refused: it would otherwise pass for an
/// absent one, and an empty cursor for the first page.
pub struct ApiQueryMany<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiQueryMany<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let invalid = || ApiError::new(ErrorCode::InvalidRequest, "invalid query string");
        let empty = |pair: &str| {
            pair.split_once('=')
                .is_none_or(|(_, value)| value.is_empty())
        };
        if parts
            .uri
            .query()
            .is_some_and(|q| q.split('&').filter(|pair| !pair.is_empty()).any(empty))
        {
            return Err(invalid());
        }
        axum_extra::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum_extra::extract::Query(value)| ApiQueryMany(value))
            .map_err(|_| invalid())
    }
}

/// `axum::extract::Query` whose rejection is a 422 `invalid_request`.
pub struct ApiQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| ApiQuery(value))
            .map_err(|_: QueryRejection| {
                ApiError::new(ErrorCode::InvalidRequest, "invalid query string")
            })
    }
}
