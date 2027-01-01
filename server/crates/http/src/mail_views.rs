//! A mail as HTML, in a document of its own that an iframe loads.
//!
//! The HTML is a stranger's. The policy of the document is the barrier: no
//! script, and nothing loads from any server but this one, whatever the
//! sanitizer let through. It does not stop a click on a link, nor the
//! `preconnect` of WebKit: there the sanitizer is the barrier, and the
//! `default-src 'self'` of the app's own page keeps the iframe on our origin.
//!
//! Nor does it stop a flood of requests to this server from the CSS: the
//! sanitizer leaves no address in it.
//!
//! `data:` is not a source either: an SVG hidden in the CSS could freeze the
//! app. The images have an address of their own here, those of the internet
//! too: this server fetches them.
//!
//! An iframe sends no bearer token, so the addresses hold a short-lived one,
//! for this view only.

use std::time::Duration;

use application::ShownMail;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use domain::MailId;
use ports::{CleanMail, MailLink, RepositoryError, ViewImage};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::ApiPath;
use crate::state::AppState;

/// The longest a mailbox may take to give a mail.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);

/// `allow-same-origin` lets the app measure the document. It is only safe
/// without `allow-scripts`: the two never go together. `sandbox` is here as
/// well as on the iframe, for an address opened in a tab.
const DOCUMENT_CSP: &str = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin";

/// A file alone, image or attachment, should its address be opened in a tab.
pub(crate) const BARE_CSP: &str = "default-src 'none'; sandbox";

const DOCUMENT_PATH: &str = "/api/v1/mail-views/document";
const IMAGE_PATH: &str = "/api/v1/mail-views/image";

/// The mail stays on white, in a dark app too.
const DOCUMENT_STYLE: &str = "html{background:#fff;color-scheme:only light}\
     body{margin:0;padding:16px;color:#1f1f1f;font:16px/1.5 system-ui,-apple-system,\
     \"Segoe UI\",sans-serif;overflow-wrap:anywhere}\
     img{max-width:100%;height:auto}a[title]{cursor:help}";

/// Where the document of a view is.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailDocumentDto {
    /// Relative to the server. It needs no bearer token: whoever has it can
    /// read the mail until it expires.
    pub url: String,
    /// The same document with its remote images, which this server fetches:
    /// their senders learn that the mail was opened. Null without any.
    #[schema(required = true)]
    pub url_with_images: Option<String>,
    /// The addresses answer 404 from then on: ask for a new view.
    pub expires_at: DateTime<Utc>,
}

/// A link of the mail. The document shows none that can be clicked.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailLinkDto {
    /// What the mail shows for it; may be empty.
    pub text: String,
    /// Where it really leads: `http:`, `https:` or `mailto:`, the host in its
    /// ASCII form.
    pub url: String,
}

impl From<&MailLink> for MailLinkDto {
    fn from(link: &MailLink) -> Self {
        MailLinkDto {
            text: link.text.clone(),
            url: link.url.clone(),
        }
    }
}

/// A mail ready to be shown as HTML.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailViewDto {
    /// Null when the mail has no HTML to show: show its text.
    #[schema(required = true, inline)]
    pub document: Option<MailDocumentDto>,
    /// Show `url_with_images` at once, if there is one: the sender is
    /// trusted, and the mail passed DMARC.
    pub load_images: bool,
    /// How many remote images the mail has, 100 at most.
    pub remote_images: usize,
    /// The `id`s of the files of the mail that the document shows as images
    /// of its text, 50 at most; empty without a document.
    pub shown_images: Vec<String>,
    /// The distinct links, in the order of the mail, 200 at most.
    pub links: Vec<MailLinkDto>,
    /// The mail was too long, and cut.
    pub truncated: bool,
}

impl From<Option<ShownMail>> for MailViewDto {
    fn from(shown: Option<ShownMail>) -> Self {
        let Some(ShownMail { view, load_images }) = shown else {
            return MailViewDto {
                document: None,
                load_images: false,
                remote_images: 0,
                shown_images: vec![],
                links: vec![],
                truncated: false,
            };
        };
        let images = view.mail.images.iter();
        let remote_images = images
            .filter(|image| matches!(image, ViewImage::Remote { .. }))
            .count();
        let shown = view.mail.shown_files.iter();
        let shown_images = shown.map(|file| file.as_str().to_owned());
        let url = format!("{DOCUMENT_PATH}?t={}", view.token.as_str());
        MailViewDto {
            document: Some(MailDocumentDto {
                url_with_images: (remote_images > 0).then(|| format!("{url}&images=1")),
                url,
                expires_at: view.expires_at,
            }),
            load_images,
            remote_images,
            shown_images: shown_images.collect(),
            links: view.mail.links.iter().map(MailLinkDto::from).collect(),
            truncated: view.mail.truncated,
        }
    }
}

/// Reads the HTML of a mail from its mailbox and makes it safe to show.
///
/// The document lives 10 minutes; asking again returns the same one while it
/// has 5 minutes left. It stops answering as soon as the mail may no longer
/// be shown as HTML.
#[utoipa::path(post, path = "/mails/{id}/view", operation_id = "open_mail_view",
    params(("id" = i64, Path, description = "Mail id")),
    responses(
        (status = 200, description = "The view", body = MailViewDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 403, description = "The mail may only be shown as text: `formatted` is false (`formatted_view_refused`)", body = ErrorBody),
        (status = 404, description = "Unknown mail, or one whose account is being removed; an id that is not a number", body = ErrorBody),
        (status = 409, description = "Its mailbox no longer has the mail (`mail_missing`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "The mailbox cannot be reached, refuses, must be reconnected, or took more than 30 seconds (`provider_unavailable`)", body = ErrorBody),
    ))]
async fn open_mail_view(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<MailViewDto>, ApiError> {
    let opening = state.open_mail_view.execute(MailId::new(id), device.id);
    let view = tokio::time::timeout(OPEN_TIMEOUT, opening)
        .await
        .map_err(|_| {
            ApiError::new(
                ErrorCode::ProviderUnavailable,
                "the mailbox took too long to answer",
            )
        })??;
    Ok(Json(view.into()))
}

/// Shows a mail as an HTML document, for an iframe with
/// `sandbox="allow-same-origin"`.
///
/// Needs no bearer token but the `t` of the address `POST /mails/{id}/view`
/// gave. Any refusal is the same empty 404.
#[utoipa::path(get, path = "/mail-views/document", operation_id = "get_mail_document",
    security(()),
    params(
        ("t" = String, Query, description = "The token of the view"),
        ("images" = Option<String>, Query, description = "`1` for the document with its remote images"),
    ),
    responses(
        (status = 200, description = "The document", body = String, content_type = "text/html"),
        (status = 404, description = "Unknown or expired token, revoked device, or a mail that may no longer be shown as HTML; the body is empty"),
    ))]
async fn get_mail_document(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let query = query.unwrap_or_default();
    let Some(token) = only(&query, "t") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let remote = only(&query, "images") == Some("1");
    match or_logged(state.read_mail_view.execute(token).await) {
        Some(mail) => (
            headers("text/html; charset=utf-8", DOCUMENT_CSP),
            document(&mail, token, remote),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The body of an image, for the contract only.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[expect(dead_code, reason = "only its schema is used")]
struct ImageBytes(Vec<u8>);

/// Gives an image of a mail, for the document of its view.
///
/// One the mail points to on the internet is fetched by this server, 4 at once
/// for a view; those not received 20 seconds after the first one was asked for
/// fail, until the view is asked for again.
///
/// Needs no bearer token but the `t` of the view. Any refusal is the same
/// empty 404 as for the document.
#[utoipa::path(get, path = "/mail-views/image", operation_id = "get_mail_image",
    security(()),
    params(
        ("t" = String, Query, description = "The token of the view"),
        ("n" = u32, Query, description = "The number of the image in the document"),
    ),
    responses(
        (status = 200, description = "The image: PNG, GIF, JPEG, WebP or BMP", body = inline(ImageBytes), content_type = "image/*"),
        (status = 404, description = "The document would not show either, it has no such image, or a remote one could not be had; the body is empty"),
    ))]
async fn get_mail_image(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let query = query.unwrap_or_default();
    let number = only(&query, "n").and_then(image_number);
    let (Some(token), Some(number)) = (only(&query, "t"), number) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match or_logged(state.read_mail_image.execute(token, number).await) {
        Some((kind, bytes)) => (headers(kind.mime(), BARE_CSP), bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `None` whatever the reason: a failure is only told in the logs.
pub(crate) fn or_logged<T>(read: Result<Option<T>, RepositoryError>) -> Option<T> {
    read.unwrap_or_else(|error| {
        tracing::error!(%error, "storage error while reading a mail");
        None
    })
}

/// The value of `key`, given once. Ours hold nothing to decode.
pub(crate) fn only<'q>(query: &'q str, key: &str) -> Option<&'q str> {
    let mut values = query
        .split('&')
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .filter(|(name, _)| *name == key)
        .map(|(_, value)| value);
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

/// Digits only: `parse` alone accepts a sign.
fn image_number(text: &str) -> Option<usize> {
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| digits)
}

pub(crate) fn headers(content_type: &'static str, policy: &'static str) -> HeaderMap {
    HeaderMap::from_iter(
        [
            (header::CONTENT_TYPE, content_type),
            (header::CONTENT_SECURITY_POLICY, policy),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
            (
                HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ]
        .map(|(name, value)| (name, HeaderValue::from_static(value))),
    )
}

/// The mail between our own tags. A remote image has a source only when
/// `remote` asks for it. `token` is the one its view was found by.
fn document(mail: &CleanMail, token: &str, remote: bool) -> String {
    let mut body = String::new();
    for (at, piece) in mail.pieces.iter().enumerate() {
        body += piece;
        if let Some(&n) = mail.slots.get(at)
            && let Some(image) = mail.images.get(n)
            && (remote || matches!(image, ViewImage::Inline { .. }))
        {
            body += &format!(" src=\"{IMAGE_PATH}?t={token}&amp;n={n}\"");
        }
    }
    // The client tells it from an error page by this head: `MailFrame.svelte`.
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>{DOCUMENT_STYLE}</style>\
         </head><body>{body}</body></html>"
    )
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(open_mail_view))
        .routes(routes!(get_mail_document))
        .routes(routes!(get_mail_image))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_given_once() {
        assert_eq!(only("t=abc", "t"), Some("abc"));
        assert_eq!(only("n=1&t=abc", "t"), Some("abc"));
        for query in ["", "x=1", "T=abc", "t=abc&t=abc", "t=abc&t"] {
            assert_eq!(only(query, "t"), None, "{query}");
        }
    }

    #[test]
    fn a_remote_image_has_a_source_only_when_asked_and_never_its_own() {
        let mail = CleanMail {
            pieces: vec!["<img alt=\"a\"".into(), "><img".into(), ">".into()],
            slots: vec![0, 1],
            images: vec![
                ViewImage::Remote {
                    url: "https://host.test/x.png".into(),
                },
                ViewImage::Inline {
                    kind: domain::ImageKind::Png,
                    bytes: vec![],
                },
            ],
            shown_files: vec![],
            links: vec![],
            truncated: false,
        };
        let source = |n| format!(" src=\"/api/v1/mail-views/image?t=abc&amp;n={n}\"");
        for (remote, first) in [(false, String::new()), (true, source(0))] {
            let html = document(&mail, "abc", remote);
            let body = format!("<body><img alt=\"a\"{first}><img{}></body>", source(1));
            assert!(html.contains(&body), "{html}");
            assert!(!html.contains("host.test"), "{html}");
        }
    }
}
