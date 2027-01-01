//! The files of a mail: listed, then downloaded one at a time through a
//! temporary link.
//!
//! A link does not carry the bearer token, so the address holds a short-lived
//! one, for one file and one device. The file is a stranger's: whatever the
//! mail declares it to be, it is given as bytes to be saved, never shown.

use std::sync::Arc;

use application::{AttachmentFile, Download, MailAttachment, MailAttachments};
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{RawQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use domain::{AttachmentId, AttachmentWarning, MailId};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiPath};
use crate::mail_views::{BARE_CSP, headers, only, or_logged};
use crate::state::AppState;

const DOWNLOAD_PATH: &str = "/api/v1/attachments/download";

/// What RFC 5987 lets a `filename*` hold as it is, letters and digits aside.
const ENCODED_IN_NAME: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'!')
    .remove(b'#')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b'-')
    .remove(b'.')
    .remove(b'^')
    .remove(b'_')
    .remove(b'`')
    .remove(b'|')
    .remove(b'~');

/// Why to think before opening a file.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentWarningDto {
    /// The mail is junk, flagged as phishing or tagged spam.
    DangerousMail,
    /// The file may run code.
    RiskyType,
}

impl From<AttachmentWarning> for AttachmentWarningDto {
    fn from(warning: AttachmentWarning) -> Self {
        match warning {
            AttachmentWarning::DangerousMail => AttachmentWarningDto::DangerousMail,
            AttachmentWarning::RiskyType => AttachmentWarningDto::RiskyType,
        }
    }
}

/// Whether a file can be downloaded.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentDownloadDto {
    Yes,
    /// Over 50 MB.
    TooLarge,
    /// A link to a file kept elsewhere: open it in its mailbox.
    CloudLink,
}

impl From<Download> for AttachmentDownloadDto {
    fn from(download: Download) -> Self {
        match download {
            Download::Yes => AttachmentDownloadDto::Yes,
            Download::TooLarge => AttachmentDownloadDto::TooLarge,
            Download::CloudLink => AttachmentDownloadDto::CloudLink,
        }
    }
}

/// One file of a mail.
#[derive(Debug, Serialize, ToSchema)]
pub struct AttachmentDto {
    /// Opaque: give it back to ask for a link.
    pub id: String,
    /// Cleaned: safe to show and to save under.
    pub name: String,
    /// In bytes, an estimate; null when the mailbox does not tell it.
    #[schema(required = true)]
    pub size: Option<u64>,
    /// Null without any. A file with one is linked only with `confirmed`.
    #[schema(required = true, inline)]
    pub warning: Option<AttachmentWarningDto>,
    #[schema(inline)]
    pub download: AttachmentDownloadDto,
    /// An image the text of the mail refers to. Leave it out while the
    /// formatted view shows it: when its `id` is among the `shown_images` of
    /// `POST /mails/{id}/view`.
    pub in_text: bool,
}

/// The files of a mail.
#[derive(Debug, Serialize, ToSchema)]
pub struct AttachmentListDto {
    /// In the order of the mail.
    pub files: Vec<AttachmentDto>,
    /// False when the mail may have other files: it holds more than can be
    /// listed, or too many levels. Its mailbox shows them.
    pub complete: bool,
}

impl From<MailAttachments> for AttachmentListDto {
    fn from(listed: MailAttachments) -> Self {
        AttachmentListDto {
            files: listed.files.into_iter().map(AttachmentDto::from).collect(),
            complete: listed.complete,
        }
    }
}

impl From<MailAttachment> for AttachmentDto {
    fn from(file: MailAttachment) -> Self {
        AttachmentDto {
            id: file.id.as_str().to_owned(),
            name: file.name,
            size: file.size,
            warning: file.warning.map(AttachmentWarningDto::from),
            download: file.download.into(),
            in_text: file.in_text,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewAttachmentLinkDto {
    /// The `id` of a file of the list.
    pub attachment_id: String,
    /// The user accepted the warning about the file.
    #[serde(default)]
    pub confirmed: bool,
}

/// Where a file is downloaded.
#[derive(Debug, Serialize, ToSchema)]
pub struct AttachmentLinkDto {
    /// Relative to the server. It needs no bearer token: whoever has it can
    /// download the file until it expires.
    pub url: String,
    /// The address answers 404 from then on: ask for a new link.
    pub expires_at: DateTime<Utc>,
}

/// Lists the files of a mail, in its order, as its mailbox has them now.
///
/// The images of its text are among them, told by `in_text`. The answer may take 2 minutes,
/// where the whole message is read for it.
#[utoipa::path(get, path = "/mails/{id}/attachments", operation_id = "list_attachments",
    params(("id" = i64, Path, description = "Mail id")),
    responses(
        (status = 200, description = "The files", body = AttachmentListDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or one whose account is being removed; an id that is not a number", body = ErrorBody),
        (status = 409, description = "Its mailbox no longer has the mail (`mail_missing`)", body = ErrorBody),
        (status = 413, description = "The mail is too large to be read whole, where it must be to tell its files (`attachment_too_large`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "The mailbox cannot be reached, refuses, must be reconnected, or took more than 2 minutes (`provider_unavailable`)", body = ErrorBody),
    ))]
async fn list_attachments(
    _device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<AttachmentListDto>, ApiError> {
    let listed = state.list_attachments.execute(MailId::new(id)).await?;
    Ok(Json(listed.into()))
}

/// Reads one file of a mail from its mailbox and gives the address to
/// download it from.
///
/// The link works for 5 minutes, more than once. The answer comes once the
/// file is read: 2 minutes at most for the list of the mail, then 2 for the
/// file, and two files are read at once, so a third waits for its turn.
#[utoipa::path(post, path = "/mails/{id}/attachment-links", operation_id = "create_attachment_link",
    params(("id" = i64, Path, description = "Mail id")),
    request_body = NewAttachmentLinkDto,
    responses(
        (status = 200, description = "The link", body = AttachmentLinkDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or one whose account is being removed (`not_found`); the mail has no such file (`attachment_not_found`)", body = ErrorBody),
        (status = 409, description = "Its mailbox no longer has the mail (`mail_missing`); the file is a link to one kept elsewhere (`attachment_not_downloadable`); it has a warning and `confirmed` is not true (`confirmation_required`)", body = ErrorBody),
        (status = 413, description = "The file is over 50 MB, or the mail too large to be read whole where it must be (`attachment_too_large`); or the body too large (`payload_too_large`)", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "The mailbox cannot be reached, refuses, must be reconnected, or took more than 2 minutes to list the files or to give the file (`provider_unavailable`)", body = ErrorBody),
    ))]
async fn create_attachment_link(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<NewAttachmentLinkDto>,
) -> Result<Json<AttachmentLinkDto>, ApiError> {
    // No mail has a file under what is not an identifier.
    let attachment = AttachmentId::new(body.attachment_id)
        .map_err(|_| application::AttachmentError::UnknownAttachment)?;
    let prepared = state
        .prepare_attachment
        .execute(MailId::new(id), device.id, &attachment, body.confirmed)
        .await?;
    Ok(Json(AttachmentLinkDto {
        url: format!("{DOWNLOAD_PATH}?t={}", prepared.token.as_str()),
        expires_at: prepared.expires_at,
    }))
}

/// The body of a file, for the contract only.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[expect(dead_code, reason = "only its schema is used")]
struct FileBytes(Vec<u8>);

/// Downloads a file of a mail.
///
/// Needs no bearer token but the `t` of the address
/// `POST /mails/{id}/attachment-links` gave. Any refusal is the same empty
/// 404.
#[utoipa::path(get, path = "/attachments/download", operation_id = "download_attachment",
    security(()),
    params(("t" = String, Query, description = "The token of the link")),
    responses(
        (status = 200, description = "The file, to be saved under the name of `Content-Disposition`", body = inline(FileBytes), content_type = "application/octet-stream"),
        (status = 404, description = "Unknown or expired token, revoked device, or a mail that became dangerous since, unless the warning confirmed for the link was that one; the body is empty"),
    ))]
async fn download_attachment(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let query = query.unwrap_or_default();
    let Some(token) = only(&query, "t") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match or_logged(state.read_attachment.execute(token).await) {
        Some(file) => download(file),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The bytes of a kept file, sent without a copy of them.
struct Kept(Arc<AttachmentFile>);

impl AsRef<[u8]> for Kept {
    fn as_ref(&self) -> &[u8] {
        &self.0.bytes
    }
}

fn download(file: Arc<AttachmentFile>) -> Response {
    let mut headers = headers("application/octet-stream", BARE_CSP);
    // Printable ASCII by construction: it cannot be refused.
    if let Ok(disposition) = HeaderValue::from_str(&disposition(&file.name)) {
        headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    (headers, Body::from(Bytes::from_owner(Kept(file)))).into_response()
}

/// `filename` for a client that reads nothing else, in ASCII: what it cannot
/// hold becomes `_`. `filename*` has the name as it is.
fn disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' => '_',
            ' '..='~' => c,
            _ => '_',
        })
        .collect();
    let encoded = utf8_percent_encode(name, ENCODED_IN_NAME);
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_attachments))
        .routes(routes!(create_attachment_link))
        .routes(routes!(download_attachment))
}
