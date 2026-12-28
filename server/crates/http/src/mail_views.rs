//! A mail as HTML, in a document of its own that an iframe loads.
//!
//! The HTML is a stranger's. The policy of the document is the barrier: no
//! script, and no request to any server but this one, whatever the
//! sanitizer let through. An iframe sends no bearer token, so the address
//! holds a short-lived one, for this view only.

use std::time::Duration;

use application::OpenView;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use domain::MailId;
use ports::{CleanMail, MailLink};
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
const DOCUMENT_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin";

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
    /// The address answers 404 from then on: ask for a new view.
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
    /// The distinct links, in the order of the mail, 200 at most.
    pub links: Vec<MailLinkDto>,
    /// The mail was too long, and cut.
    pub truncated: bool,
}

impl From<Option<OpenView>> for MailViewDto {
    fn from(view: Option<OpenView>) -> Self {
        let Some(view) = view else {
            return MailViewDto {
                document: None,
                links: vec![],
                truncated: false,
            };
        };
        MailViewDto {
            document: Some(MailDocumentDto {
                url: format!("/api/v1/mail-views/document?t={}", view.token.as_str()),
                expires_at: view.expires_at,
            }),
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
    params(("t" = String, Query, description = "The token of the view")),
    responses(
        (status = 200, description = "The document", body = String, content_type = "text/html"),
        (status = 404, description = "Unknown or expired token, revoked device, or a mail that may no longer be shown as HTML; the body is empty"),
    ))]
async fn get_mail_document(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let Some(token) = query.as_deref().and_then(only_token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match state.read_mail_view.execute(token).await {
        Ok(Some(mail)) => (document_headers(), document(&mail)).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "storage error while showing a mail");
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

/// The value of `t`, given once. A token holds nothing to decode.
fn only_token(query: &str) -> Option<&str> {
    let mut tokens = query
        .split('&')
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .filter(|(key, _)| *key == "t")
        .map(|(_, value)| value);
    let token = tokens.next()?;
    tokens.next().is_none().then_some(token)
}

fn document_headers() -> HeaderMap {
    HeaderMap::from_iter(
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, DOCUMENT_CSP),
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

/// The mail between our own tags. The slots of its remote images stay
/// empty: none loads.
fn document(mail: &CleanMail) -> String {
    let body = mail.pieces.concat();
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>{DOCUMENT_STYLE}</style>\
         </head><body>{body}</body></html>"
    )
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(open_mail_view))
        .routes(routes!(get_mail_document))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_given_once() {
        assert_eq!(only_token("t=abc"), Some("abc"));
        assert_eq!(only_token("x=1&t=abc"), Some("abc"));
        for query in ["", "x=1", "T=abc", "t=abc&t=abc", "t=abc&t"] {
            assert_eq!(only_token(query), None, "{query}");
        }
    }

    #[test]
    fn a_remote_image_is_left_without_a_source() {
        let mail = CleanMail {
            pieces: vec!["<img alt=\"a\"".into(), ">".into()],
            slots: vec![0],
            remote_images: vec!["https://host.test/x.png".into()],
            links: vec![],
            truncated: false,
        };
        let html = document(&mail);
        assert!(html.contains("<body><img alt=\"a\"></body>"), "{html}");
        assert!(!html.contains("host.test"), "{html}");
    }
}
