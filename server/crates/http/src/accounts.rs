//! Account routes: list the mailboxes, connect or reconnect one through
//! the provider's OAuth consent or with a password, remove one, turn its history import on or
//! off. The provider's callback is in [`crate::oauth`].

use application::{AuthorizeUrl, HistoryView, PasswordConnected};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use domain::{
    Account, AccountId, AccountStatus, HistoryErrorCode, ProviderKind, PruneState, PruneStatus,
};
use ports::{PasswordLogin, Secret, ServerTls};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiPath};
use crate::state::AppState;

/// A mail provider. The client holds the display names.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDto {
    Gmail,
    Outlook,
    /// Any IMAP mailbox, Proton Mail through Proton Mail Bridge included.
    Imap,
}

impl From<ProviderKind> for ProviderDto {
    fn from(kind: ProviderKind) -> ProviderDto {
        match kind {
            ProviderKind::Gmail => ProviderDto::Gmail,
            ProviderKind::Outlook => ProviderDto::Outlook,
            ProviderKind::Imap => ProviderDto::Imap,
        }
    }
}

impl From<ProviderDto> for ProviderKind {
    fn from(dto: ProviderDto) -> ProviderKind {
        match dto {
            ProviderDto::Gmail => ProviderKind::Gmail,
            ProviderDto::Outlook => ProviderKind::Outlook,
            ProviderDto::Imap => ProviderKind::Imap,
        }
    }
}

/// Whether the server can use an account's credentials.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatusDto {
    Connected,
    /// The provider refused the stored credentials: offer a reconnect.
    NeedsReconnect,
}

impl From<AccountStatus> for AccountStatusDto {
    fn from(status: AccountStatus) -> AccountStatusDto {
        match status {
            AccountStatus::Connected => AccountStatusDto::Connected,
            AccountStatus::NeedsReconnect => AccountStatusDto::NeedsReconnect,
        }
    }
}

/// A connected mailbox. An account being removed is not listed.
#[derive(Debug, Serialize, ToSchema)]
pub struct AccountDto {
    pub id: i64,
    pub provider: ProviderDto,
    /// The address the provider granted, or for `imap` the one the user
    /// gave, lowercased.
    pub email: String,
    pub status: AccountStatusDto,
    /// Always present: `null`, or the snake_case code of the last failure,
    /// never a provider message. Two kinds, both an open set that grows
    /// with the providers; show a generic message for an unknown code.
    ///
    /// With `status` `needs_reconnect`, why the account must be connected
    /// again: a provider detail such as `gmail_invalid_grant` (the grant
    /// was revoked or expired), or `secret_undecryptable` (the server's
    /// encryption key changed). Cleared by a successful connect.
    ///
    /// With `status` `connected`, how the last sync pass ended:
    /// `provider_unavailable` (the provider could not be reached),
    /// `mails_failed` (some mails could not be processed),
    /// `locks_failed` (locks could not be read or written),
    /// `classifier_paused` (mails wait for the classifier). Cleared by the
    /// next clean pass.
    #[schema(required = true, nullable)]
    pub last_error: Option<String>,
    /// Whether the account's history is indexed in the background: the
    /// mail in the archive, in folders or labels, and the inbox mail older
    /// than the sync window. Off by default. See `history` for where it
    /// stands.
    pub history_enabled: bool,
    pub created_at: DateTime<Utc>,
    /// Always present, `null` until the first sync.
    #[schema(required = true, nullable)]
    pub last_sync_at: Option<DateTime<Utc>>,
    /// Always present, `null` until the first full resync that reached
    /// the prune. The prune removes from the index the mails the mailbox
    /// no longer has (never from the mailbox itself), once they have been
    /// gone for 12 hours and a complete inventory still lacks them.
    /// `status`: `done` (the prune ran), `suspended` (more than 10 % of
    /// the account's mails outside trash and junk, and at least 20, are missing: nothing was
    /// removed; confirm with `POST /api/v1/sync/resync`) or `skipped`
    /// (the inventory was not complete: nothing was decided).
    /// `accepted` is the number of missing mails the user confirmed, or
    /// `null`; the prune stays suspended while more are missing than
    /// that.
    #[schema(required = true, nullable, inline)]
    pub prune: Option<PruneStateDto>,
    /// Where the import of the account's history stands. Always present,
    /// whether `history_enabled` is on or not.
    pub history: HistoryDto,
}

/// The code of the problem met by the last history pass. An open set:
/// show a generic message for an unknown code.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistoryErrorDto {
    /// The account must be connected again.
    Reconnect,
    /// The provider could not be reached.
    Unavailable,
    /// The mailbox listing failed.
    ListingFailed,
    /// Too many fetches failed in a row: the pass was aborted.
    TooManyFailures,
    /// Some mails could not be fetched; the pass still completed.
    MailsFailed,
    /// The listing was cut at 500,000 mails; what was listed is indexed.
    ListingCut,
}

impl From<HistoryErrorCode> for HistoryErrorDto {
    fn from(code: HistoryErrorCode) -> HistoryErrorDto {
        match code {
            HistoryErrorCode::Reconnect => HistoryErrorDto::Reconnect,
            HistoryErrorCode::Unavailable => HistoryErrorDto::Unavailable,
            HistoryErrorCode::ListingFailed => HistoryErrorDto::ListingFailed,
            HistoryErrorCode::TooManyFailures => HistoryErrorDto::TooManyFailures,
            HistoryErrorCode::MailsFailed => HistoryErrorDto::MailsFailed,
            HistoryErrorCode::ListingCut => HistoryErrorDto::ListingCut,
        }
    }
}

/// How the import of an account's history stands.
#[derive(Debug, Serialize, ToSchema)]
pub struct HistoryDto {
    /// A pass runs now.
    pub running: bool,
    /// The running pass's job, to follow on SSE. Always present, `null`
    /// when no pass runs.
    #[schema(required = true, nullable)]
    pub job_id: Option<i64>,
    /// Mails stored by history passes, all passes summed.
    pub indexed: u64,
    /// Always present: start of the last pass, complete or not.
    #[schema(required = true, nullable)]
    pub last_run_at: Option<DateTime<Utc>>,
    /// Always present: end of the last complete pass.
    #[schema(required = true, nullable)]
    pub done_at: Option<DateTime<Utc>>,
    /// Always present: when the next pass is due. `null` while a pass
    /// runs or when the switch is off.
    #[schema(required = true, nullable)]
    pub next_run_at: Option<DateTime<Utc>>,
    /// Always present: the problem met by the last pass, or `null`.
    #[schema(required = true, nullable, inline)]
    pub error: Option<HistoryErrorDto>,
}

impl From<HistoryView> for HistoryDto {
    fn from(view: HistoryView) -> HistoryDto {
        HistoryDto {
            running: view.job.is_some(),
            job_id: view.job.map(|job| job.get()),
            indexed: view.state.indexed,
            last_run_at: view.state.run_at,
            done_at: view.state.done_at,
            next_run_at: view.next_run_at,
            error: view.state.error.map(HistoryErrorDto::from),
        }
    }
}

/// How the last prune of an account ended.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PruneStatusDto {
    Done,
    Suspended,
    Skipped,
}

impl From<PruneStatus> for PruneStatusDto {
    fn from(status: PruneStatus) -> PruneStatusDto {
        match status {
            PruneStatus::Done => PruneStatusDto::Done,
            PruneStatus::Suspended => PruneStatusDto::Suspended,
            PruneStatus::Skipped => PruneStatusDto::Skipped,
        }
    }
}

/// What the last prune of an account did.
#[derive(Debug, Serialize, ToSchema)]
pub struct PruneStateDto {
    pub status: PruneStatusDto,
    /// When the run ended.
    pub at: DateTime<Utc>,
    /// Every stored mail within the prune's scope (trash and junk
    /// excluded), the missing ones included.
    pub kept: u64,
    /// Those of them the inventory did not list.
    pub missing: u64,
    /// Rows removed by this run.
    pub removed: u64,
    /// Gone mails still within the 12 hour delay.
    pub waiting: u64,
    /// Always present: the missing mails the user confirmed, or `null`.
    #[schema(required = true, nullable)]
    pub accepted: Option<u64>,
    /// Rows removed over the account's life.
    pub total: u64,
}

impl From<PruneState> for PruneStateDto {
    fn from(state: PruneState) -> PruneStateDto {
        PruneStateDto {
            status: state.status.into(),
            at: state.at,
            kept: state.kept,
            missing: state.missing,
            removed: state.removed,
            waiting: state.waiting,
            accepted: state.accepted,
            total: state.total,
        }
    }
}

impl AccountDto {
    /// The account with its last prune state and its history state.
    pub fn new(account: Account, prune: Option<PruneState>, history: HistoryView) -> AccountDto {
        AccountDto {
            id: account.id.get(),
            provider: account.provider.into(),
            email: account.email.as_str().to_owned(),
            status: account.status.into(),
            last_error: account.last_error,
            history_enabled: account.history_enabled,
            created_at: account.created_at,
            last_sync_at: account.last_sync_at,
            prune: prune.map(PruneStateDto::from),
            history: history.into(),
        }
    }
}

/// The accounts, and the providers a new account may use.
#[derive(Debug, Serialize, ToSchema)]
pub struct AccountsDto {
    /// Oldest first.
    pub accounts: Vec<AccountDto>,
    /// The providers a new account can be connected to, by code: those with
    /// an OAuth client configured on the server, through
    /// `POST /accounts/connect`, and `imap`, through `POST /accounts/imap`.
    pub connectable: Vec<ProviderDto>,
}

/// The provider to connect a new account of.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ConnectRequest {
    pub provider: ProviderDto,
}

// Not `Debug`: the URL carries the `state`, which is never logged.
/// Where to send the user to grant access.
#[derive(Serialize, ToSchema)]
pub struct AuthorizeDto {
    /// The provider's consent page. Open it in the browser (the in-app
    /// browser on mobile) within ten minutes; it is single use. The
    /// provider then sends the browser back to the server, which
    /// redirects it to the client's `/accounts/oauth?result=<outcome>`
    /// and publishes `accounts_changed` on success. Never log it.
    pub authorize_url: String,
}

impl From<AuthorizeUrl> for AuthorizeDto {
    fn from(url: AuthorizeUrl) -> AuthorizeDto {
        AuthorizeDto {
            authorize_url: url.0,
        }
    }
}

/// How the connection to the mail server is encrypted. It always is.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImapTlsDto {
    /// TLS from the first byte, usually on port 993.
    Tls,
    /// `STARTTLS` before the login: Proton Mail Bridge, on port 1143.
    StartTls,
}

// Not `Debug`: it carries the password.
/// How to reach an IMAP mailbox.
#[derive(Deserialize, ToSchema)]
pub struct ImapLoginDto {
    /// As the server reaches it: for Proton Mail Bridge, the machine it
    /// runs on.
    pub host: String,
    pub port: u16,
    pub tls: ImapTlsDto,
    pub username: String,
    /// For Proton Mail Bridge, the password Bridge shows, not Proton's.
    #[schema(format = Password)]
    pub password: String,
    /// The SHA-256 of the only certificate to accept, as 64 hexadecimal
    /// digits: the `fingerprint` the user confirmed. Leave it out for the
    /// usual verification.
    pub certificate: Option<String>,
    /// The server name whose `Authentication-Results` headers are believed.
    /// Without it, no sender of a generic mailbox passes DMARC. Not needed
    /// for Proton Mail.
    pub authserv_id: Option<String>,
}

impl From<ImapLoginDto> for PasswordLogin {
    fn from(dto: ImapLoginDto) -> PasswordLogin {
        PasswordLogin {
            host: dto.host,
            port: dto.port,
            tls: match dto.tls {
                ImapTlsDto::Tls => ServerTls::Tls,
                ImapTlsDto::StartTls => ServerTls::StartTls,
            },
            username: dto.username,
            password: Secret::new(dto.password),
            certificate: dto.certificate,
            authserv_id: dto.authserv_id,
        }
    }
}

// Not `Debug`: it carries the password.
/// A new IMAP account.
#[derive(Deserialize, ToSchema)]
pub struct ConnectImapRequest {
    /// The address of the mailbox. The server cannot verify it.
    pub email: String,
    #[serde(flatten)]
    pub login: ImapLoginDto,
}

/// Where the connection of an IMAP account stands.
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ImapConnectDto {
    Connected {
        account_id: i64,
    },
    Reconnected {
        account_id: i64,
    },
    /// The server's certificate is not trusted, or not the one given.
    /// Nothing was sent to it and nothing is stored. Ask the user to compare
    /// `fingerprint` with the server's, then send the request again with it
    /// as `certificate`.
    CertificateUnknown {
        /// The SHA-256 of the certificate, as 64 hexadecimal digits.
        fingerprint: String,
    },
}

impl From<PasswordConnected> for ImapConnectDto {
    fn from(connected: PasswordConnected) -> ImapConnectDto {
        match connected {
            PasswordConnected::Connected(id) => ImapConnectDto::Connected {
                account_id: id.get(),
            },
            PasswordConnected::Reconnected(id) => ImapConnectDto::Reconnected {
                account_id: id.get(),
            },
            PasswordConnected::CertificateUnknown { fingerprint } => {
                ImapConnectDto::CertificateUnknown { fingerprint }
            }
        }
    }
}

/// Turns the import of an account's history on or off.
#[derive(Debug, Deserialize, ToSchema)]
pub struct HistoryRequest {
    pub enabled: bool,
}

/// The first answer of a route that starts a job: follow it with the
/// `job` events on SSE and with `GET /api/v1/jobs/{id}`.
#[derive(Debug, Serialize, ToSchema)]
pub struct JobStartedDto {
    pub job_id: i64,
}

/// Lists the accounts and the providers a new account may use.
#[utoipa::path(get, path = "/accounts", operation_id = "list_accounts",
    responses(
        (status = 200, description = "The accounts", body = AccountsDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_accounts(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<AccountsDto>, ApiError> {
    let list = state.list_accounts.execute().await?;
    let mut prune = list.prune;
    let mut history = list.history;
    Ok(Json(AccountsDto {
        accounts: list
            .accounts
            .into_iter()
            .map(|account| {
                let state = prune.remove(&account.id);
                // The list holds a view for each account; a bare one
                // (no running job, no due date) is the safe fallback.
                let view = history.remove(&account.id).unwrap_or_else(|| HistoryView {
                    state: account.history.clone(),
                    job: None,
                    next_run_at: None,
                });
                AccountDto::new(account, state, view)
            })
            .collect(),
        connectable: list
            .connectable
            .into_iter()
            .map(ProviderDto::from)
            .collect(),
    }))
}

/// Starts the connection of a new account: returns the provider's consent
/// page. The account is created when the provider sends the browser back.
#[utoipa::path(post, path = "/accounts/connect", operation_id = "connect_account",
    request_body = ConnectRequest,
    responses(
        (status = 200, description = "The consent page to open", body = AuthorizeDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Unknown provider (`invalid_request`), no OAuth client configured for it (`provider_not_configured`), or a provider that takes a password (`provider_uses_password`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn connect_account(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<ConnectRequest>,
) -> Result<Json<AuthorizeDto>, ApiError> {
    let url = state
        .start_connect
        .execute(body.provider.into(), &device.actor())
        .await?;
    Ok(Json(url.into()))
}

/// Starts a new authorization for an existing account, whatever its
/// status; the provider must grant the same address.
#[utoipa::path(post, path = "/accounts/{id}/reconnect", operation_id = "reconnect_account",
    params(("id" = i64, Path, description = "Account id")),
    responses(
        (status = 200, description = "The consent page to open", body = AuthorizeDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown account, or one being removed", body = ErrorBody),
        (status = 422, description = "No OAuth client configured for its provider (`provider_not_configured`), or a provider that takes a password (`provider_uses_password`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn reconnect_account(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<AuthorizeDto>, ApiError> {
    let url = state
        .start_reconnect
        .execute(AccountId::new(id), &device.actor())
        .await?;
    Ok(Json(url.into()))
}

/// Connects a new IMAP account: Proton Mail through Proton Mail Bridge, or
/// any other IMAP mailbox. The login is tried once; the answer may take 30
/// seconds.
#[utoipa::path(post, path = "/accounts/imap", operation_id = "connect_imap_account",
    request_body = ConnectImapRequest,
    responses(
        (status = 200, description = "Connected, or the certificate to confirm: see `status`", body = ImapConnectDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 409, description = "Address already connected (`account_exists`) or being removed (`account_removing`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body or invalid field (`invalid_request`), user name or password refused (`login_refused`), or server without `STARTTLS` or `MOVE` (`server_unsupported`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "The mail server cannot be reached or used now (`provider_unavailable`)", body = ErrorBody),
    ))]
async fn connect_imap_account(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<ConnectImapRequest>,
) -> Result<Json<ImapConnectDto>, ApiError> {
    let connected = state
        .connect_with_password
        .execute(
            ProviderKind::Imap,
            &body.email,
            &body.login.into(),
            &device.actor(),
        )
        .await?;
    Ok(Json(connected.into()))
}

/// Gives an IMAP account a new login, whatever its status. Every field is
/// needed again: the refused ones are erased.
#[utoipa::path(post, path = "/accounts/{id}/reconnect/imap", operation_id = "reconnect_imap_account",
    params(("id" = i64, Path, description = "Account id")),
    request_body = ImapLoginDto,
    responses(
        (status = 200, description = "Connected, or the certificate to confirm: see `status`", body = ImapConnectDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown account, one being removed, or not an IMAP one", body = ErrorBody),
        (status = 409, description = "The removal started meanwhile (`account_removing`)", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body or invalid field (`invalid_request`), user name or password refused (`login_refused`), or server without `STARTTLS` or `MOVE` (`server_unsupported`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "The mail server cannot be reached or used now (`provider_unavailable`)", body = ErrorBody),
    ))]
async fn reconnect_imap_account(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<ImapLoginDto>,
) -> Result<Json<ImapConnectDto>, ApiError> {
    let connected = state
        .reconnect_with_password
        .execute(AccountId::new(id), &body.into(), &device.actor())
        .await?;
    Ok(Json(connected.into()))
}

/// Removes an account: it disappears from the list at once; its mails are
/// deleted from the server (never from the mailbox) and its grant revoked
/// in an `account_removal` job.
#[utoipa::path(delete, path = "/accounts/{id}", operation_id = "remove_account",
    params(("id" = i64, Path, description = "Account id")),
    responses(
        (status = 202, description = "Removal started", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown account, or its removal already started", body = ErrorBody),
        (status = 500, description = "Internal error. When the job could not be stored, the removal still started: the account is hidden and a retry answers 404; the next server start finishes the removal", body = ErrorBody),
    ))]
async fn remove_account(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    let started = state
        .remove_account
        .execute(AccountId::new(id), &device.actor())
        .await?;
    tokio::spawn(started.work);
    Ok((
        StatusCode::ACCEPTED,
        Json(JobStartedDto {
            job_id: started.job_id.get(),
        }),
    ))
}

/// Turns the background indexing of an account's history on or off.
///
/// `true` resets the last complete pass and the last error, and starts a
/// pass at once, even when the switch was already on; a pass already
/// running counts as that pass. `false` stops the running pass at its
/// next checkpoint and keeps what it stored.
#[utoipa::path(put, path = "/accounts/{id}/history", operation_id = "set_account_history",
    params(("id" = i64, Path, description = "Account id")),
    request_body = HistoryRequest,
    responses(
        (status = 200, description = "The account with the new value", body = AccountDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown account, or one being removed", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn set_account_history(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<HistoryRequest>,
) -> Result<Json<AccountDto>, ApiError> {
    let (account, prune, history) = state
        .set_history
        .execute(AccountId::new(id), body.enabled, &device.actor())
        .await?;
    Ok(Json(AccountDto::new(account, prune, history)))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_accounts))
        .routes(routes!(connect_account))
        .routes(routes!(reconnect_account))
        .routes(routes!(connect_imap_account))
        .routes(routes!(reconnect_imap_account))
        .routes(routes!(remove_account))
        .routes(routes!(set_account_history))
}
