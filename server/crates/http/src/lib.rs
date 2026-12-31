//! Inbound HTTP adapter: axum routes under `/api/v1`, the error format and
//! the OpenAPI contract (`api/openapi.json`, `mise run openapi`), plus the
//! public OAuth callbacks ([`GOOGLE_CALLBACK_PATH`],
//! [`MICROSOFT_CALLBACK_PATH`]), outside the contract.

mod accounts;
mod attachments;
mod audit;
mod auth;
mod classifier;
mod client;
mod codes;
mod corrections;
mod devices;
mod error;
mod events;
mod extract;
mod health;
mod jobs;
mod locks;
mod mail_views;
mod mails;
mod moves;
mod mutes;
mod oauth;
mod senders;
mod settings;
mod settle;
mod state;
mod sync;
mod tags;

use axum::Router;
use axum::http::{HeaderName, HeaderValue, header};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;
use utoipa::openapi::OpenApi;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme};
use utoipa::{Modify, OpenApi as _};
use utoipa_axum::router::OpenApiRouter;

use events::EventDiscriminator;

pub use auth::CurrentDevice;
pub use client::ClientDir;
pub use error::{ApiError, ErrorBody, ErrorCode, ErrorDetail};
pub use extract::{ApiJson, ApiPath};
pub use oauth::{GOOGLE_CALLBACK_PATH, MICROSOFT_CALLBACK_PATH};
pub use state::AppState;

#[derive(utoipa::OpenApi)]
#[openapi(
    info(
        title = "Unified Mailbox API",
        description = "API of the Unified Mailbox server. Every route but /health, /pairing, /mail-views and /attachments/download requires a per-device bearer token."
    ),
    modifiers(&Bearer, &EventDiscriminator),
    components(schemas(
        ErrorBody,
        ErrorDetail,
        ErrorCode,
        jobs::JobDto,
        jobs::JobStatusDto,
        events::EventDto,
        classifier::ClassifierStatusDto,
        settings::LanguageDto,
        settings::LanguageSettingDto,
        settings::LanguageUpdateDto,
        settings::ModeDto,
        settings::ModeSettingDto,
        settings::ModeUpdateDto,
        audit::AuditPageDto,
        audit::AuditEntryDto,
        audit::AuditActorDto,
        audit::AuditResourceDto,
        audit::ActorKindDto,
        audit::ResourceDto,
        audit::AuditActionDto,
        mails::MailPageDto,
        mails::MailCountsDto,
        mails::TagCountDto,
        mails::MailDto,
        mails::MailLocationDto,
        mails::MailScopeDto,
        mails::MailFoldersDto,
        mails::MailFolderDto,
        tags::TagDto,
        tags::TagCreateDto,
        tags::TagUpdateDto,
        senders::TrustedSenderDto,
        senders::TrustedSenderKindDto,
        senders::TrustedSenderSourceDto,
        senders::TrustedSenderCreateDto,
        accounts::AccountsDto,
        accounts::AccountDto,
        accounts::PruneStateDto,
        accounts::PruneStatusDto,
        sync::ResyncRequest,
        accounts::AccountStatusDto,
        accounts::ProviderDto,
        accounts::ConnectRequest,
        accounts::AuthorizeDto,
        accounts::HistoryRequest,
        accounts::JobStartedDto,
        sync::SyncStatusDto,
        sync::SyncPausedDto
    ))
)]
struct ApiDoc;

/// Declares the `bearer` scheme and requires it everywhere by default.
struct Bearer;

impl Modify for Bearer {
    fn modify(&self, openapi: &mut OpenApi) {
        openapi.info.version = env!("CARGO_PKG_VERSION").to_owned();
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some("Per-device token obtained by pairing"))
                    .build(),
            ),
        );
        openapi.security = Some(vec![SecurityRequirement::new(
            "bearer",
            Vec::<String>::new(),
        )]);
    }
}

fn api() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi()).nest(
        "/api/v1",
        health::routes()
            .merge(devices::routes())
            .merge(jobs::routes())
            .merge(classifier::routes())
            .merge(settings::routes())
            .merge(tags::routes())
            .merge(senders::routes())
            .merge(audit::routes())
            .merge(mails::routes())
            .merge(moves::routes())
            .merge(locks::routes())
            .merge(corrections::routes())
            .merge(codes::routes())
            .merge(settle::routes())
            .merge(mutes::routes())
            .merge(mail_views::routes())
            .merge(attachments::routes())
            .merge(accounts::routes())
            .merge(sync::routes())
            .merge(events::routes()),
    )
}

/// The API alone, layers included: every path outside it is the JSON 404.
pub fn router(state: AppState) -> Router {
    router_with_client(state, None)
}

/// The API and the OAuth callbacks, and with `client` the web client served
/// next to them: a file of the directory, `index.html` for an app page, a
/// plain 404 for a missing asset. An unknown `/api` path stays the JSON
/// `not_found`.
pub fn router_with_client(state: AppState, client: Option<ClientDir>) -> Router {
    let (router, _) = api().split_for_parts();
    router
        .merge(oauth::routes())
        .fallback(move |request| client::fallback(client.clone(), request))
        .method_not_allowed_fallback(|| async {
            ApiError::new(ErrorCode::MethodNotAllowed, "method not allowed")
        })
        .with_state(state)
        // Not overriding: the static handler sets its own `Cache-Control`.
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(
            TraceLayer::new_for_http()
                // The path only: the query string and the headers may carry
                // a secret.
                .make_span_with(|request: &axum::http::Request<_>| {
                    tracing::info_span!(
                        "request",
                        method = %request.method(),
                        path = request.uri().path(),
                    )
                })
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
}

/// The OpenAPI document, built from the same routes as [`router`].
pub fn openapi() -> OpenApi {
    let mut doc = api().split_for_parts().1;
    sync::make_resync_body_optional(&mut doc);
    doc
}
