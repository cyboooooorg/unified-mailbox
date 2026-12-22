//! The OAuth callback: where the provider sends the browser back after
//! the consent page. Public (no device token: the browser has none),
//! outside `/api/v1` and outside the OpenAPI contract, since the client
//! never calls it.
//!
//! It always answers a 303 to the client's `/accounts/oauth?result=<outcome>`,
//! even for a malformed query: the user lands on a page, never on a JSON
//! error. Its query (`code`, `state`, `error_description`…) is never
//! logged.

use application::CallbackParams;
use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use domain::{ConnectOutcome, ProviderKind};
use percent_encoding::percent_decode_str;

use crate::state::AppState;

/// The path of Google's callback. Equal to `gmail::REDIRECT_PATH`, which
/// `app` checks: `http` does not depend on the Gmail adapter.
pub const GOOGLE_CALLBACK_PATH: &str = "/oauth/google/callback";

/// The path of Microsoft's callback. Equal to `outlook::REDIRECT_PATH`,
/// which `app` checks too.
pub const MICROSOFT_CALLBACK_PATH: &str = "/oauth/microsoft/callback";

/// The client page the browser is sent to, before `?result=<outcome>`.
const CLIENT_PAGE: &str = "/accounts/oauth";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(GOOGLE_CALLBACK_PATH, get(google_callback))
        .route(MICROSOFT_CALLBACK_PATH, get(microsoft_callback))
}

async fn google_callback(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    callback(state, ProviderKind::Gmail, query).await
}

async fn microsoft_callback(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    callback(state, ProviderKind::Outlook, query).await
}

/// Ends the connection of a `provider` account. A `state` started for
/// another provider is `expired`.
async fn callback(state: AppState, provider: ProviderKind, query: Option<String>) -> Response {
    let params = parse(query.as_deref().unwrap_or(""));
    let outcome = state
        .finish_connect
        .execute(provider, params)
        .await
        .unwrap_or_else(|err| {
            tracing::error!(error = %err, "storage error in the OAuth callback");
            ConnectOutcome::Failed
        });
    redirect(outcome)
}

fn redirect(outcome: ConnectOutcome) -> Response {
    let location = format!("{CLIENT_PAGE}?result={}", outcome.as_code());
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::LOCATION,
        HeaderValue::from_str(&location).expect("outcome codes are ASCII"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// `state`, `code` and `error` of a query string, leniently: a repeated
/// key keeps its first value, and a value that does not decode to UTF-8
/// is missing.
fn parse(query: &str) -> CallbackParams {
    let mut params = CallbackParams {
        state: None,
        code: None,
        error: None,
    };
    let mut seen = [false; 3];
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (slot, index) = match key {
            "state" => (&mut params.state, 0),
            "code" => (&mut params.code, 1),
            "error" => (&mut params.error, 2),
            _ => continue,
        };
        if std::mem::replace(&mut seen[index], true) {
            continue;
        }
        *slot = decode(value);
    }
    params
}

/// A form-encoded value: `+` is a space, then percent-decoding.
fn decode(value: &str) -> Option<String> {
    let plus = value.replace('+', " ");
    percent_decode_str(&plus)
        .decode_utf8()
        .ok()
        .map(|decoded| decoded.into_owned())
}
