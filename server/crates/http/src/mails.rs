//! The mails of every account and their folders, as the clients list them.
//!
//! The text of a mail (subject, summary, preview) goes out as plain text:
//! a client never renders it as HTML.

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use domain::{AccountId, Category, FolderPath, Location, MailId, TagKey};
use ports::{
    MAIL_PAGE_DEFAULT, MAIL_PAGE_MAX, MailFolder, MailListPage, MailListQuery, MailPosition,
    MailSummary, TagFilter,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::ApiQueryMany;
use crate::state::AppState;

/// A place every account has, to filter on.
#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailScopeDto {
    Inbox,
    Archive,
    Junk,
    Sent,
    Trash,
}

impl From<MailScopeDto> for Location {
    fn from(scope: MailScopeDto) -> Self {
        match scope {
            MailScopeDto::Inbox => Location::Inbox,
            MailScopeDto::Archive => Location::Archive,
            MailScopeDto::Junk => Location::Junk,
            MailScopeDto::Sent => Location::Sent,
            MailScopeDto::Trash => Location::Trash,
        }
    }
}

/// Where a mail sits; `folder` is a user folder, named by `folder_path`.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailLocationDto {
    Inbox,
    Archive,
    Junk,
    Sent,
    Trash,
    Folder,
}

impl From<&Location> for MailLocationDto {
    fn from(location: &Location) -> Self {
        match location {
            Location::Inbox => MailLocationDto::Inbox,
            Location::Archive => MailLocationDto::Archive,
            Location::Junk => MailLocationDto::Junk,
            Location::Sent => MailLocationDto::Sent,
            Location::Trash => MailLocationDto::Trash,
            Location::Folder(_) => MailLocationDto::Folder,
        }
    }
}

/// A mail of the list.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailDto {
    pub id: i64,
    pub account_id: i64,
    pub received_at: DateTime<Utc>,
    /// Null when the mail names no valid address.
    #[schema(required = true)]
    pub sender: Option<String>,
    #[schema(required = true)]
    pub sender_name: Option<String>,
    pub recipients: Vec<String>,
    /// May be empty.
    pub subject: String,
    pub location: MailLocationDto,
    /// The path of a user folder, levels separated by `/`.
    #[schema(required = true)]
    pub folder_path: Option<String>,
    /// Sent by the user: it is never sorted.
    pub sent: bool,
    /// The key of its tag; null when it has none.
    #[schema(required = true)]
    pub tag: Option<String>,
    /// Whether it was sorted, even when no tag came out of it.
    pub sorted: bool,
    pub is_phishing: bool,
    /// Null when the server does not know: shown as read.
    #[schema(required = true)]
    pub is_read: Option<bool>,
    pub locked: bool,
    /// No longer found in its mailbox.
    pub gone: bool,
    /// The classifier's summary.
    #[schema(required = true)]
    pub summary: Option<String>,
    /// The start of the text, at most 200 characters.
    pub preview: String,
}

impl From<MailSummary> for MailDto {
    fn from(mail: MailSummary) -> Self {
        MailDto {
            id: mail.id.get(),
            account_id: mail.account.get(),
            received_at: mail.received_at,
            sender: mail.sender.map(|s| s.as_str().to_owned()),
            sender_name: mail.sender_name,
            recipients: mail
                .recipients
                .iter()
                .map(|r| r.as_str().to_owned())
                .collect(),
            subject: mail.subject,
            location: (&mail.location).into(),
            folder_path: mail.location.folder_path().map(FolderPath::to_path_string),
            sent: mail.sent,
            sorted: mail.category.is_some(),
            tag: match mail.category {
                Some(Category::Tag(key)) => Some(key.as_str().to_owned()),
                Some(Category::Unknown) | None => None,
            },
            is_phishing: mail.is_phishing,
            is_read: mail.is_read,
            locked: mail.locked,
            gone: mail.gone,
            summary: mail.summary,
            preview: mail.preview,
        }
    }
}

/// A page of the list, newest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailPageDto {
    pub items: Vec<MailDto>,
    /// How many mails match, on every page.
    pub total: u64,
    /// Pass it as `before` to get the next page; null on the last page.
    #[schema(required = true)]
    pub next_before: Option<String>,
}

impl From<MailListPage> for MailPageDto {
    fn from(page: MailListPage) -> Self {
        MailPageDto {
            items: page.items.into_iter().map(MailDto::from).collect(),
            total: page.total,
            next_before: page.next.map(cursor),
        }
    }
}

/// A position as the opaque `before`: milliseconds, then the id.
fn cursor(position: MailPosition) -> String {
    format!(
        "{}_{}",
        position.received_at.timestamp_millis(),
        position.id.get()
    )
}

fn parse_cursor(raw: &str) -> Option<MailPosition> {
    let (at, id) = raw.split_once('_')?;
    Some(MailPosition {
        received_at: DateTime::from_timestamp_millis(at.parse().ok()?)?,
        id: MailId::new(id.parse().ok()?),
    })
}

/// `<account id>:<path>`; the path may hold a `:` itself.
fn parse_folder(raw: &str) -> Option<(AccountId, FolderPath)> {
    let (account, path) = raw.split_once(':')?;
    Some((
        AccountId::new(account.parse().ok()?),
        FolderPath::parse(path).ok()?,
    ))
}

/// Which mails to list. `location` and `folder` widen together, the values
/// of `account_id` widen among themselves, and so do those of `tag` with
/// `untagged`; everything else narrows.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MailQueryDto {
    /// Without a `location` nor a `folder`: every place but the trash, the
    /// sent mails and the junk.
    #[serde(default)]
    pub location: Vec<MailScopeDto>,
    /// `<account id>:<path>`, as `GET /folders` gives them; subfolders are
    /// included, and the case is ignored.
    #[serde(default)]
    pub folder: Vec<String>,
    #[serde(default)]
    pub account_id: Vec<i64>,
    /// Keys of tags.
    #[serde(default)]
    pub tag: Vec<String>,
    /// The mails that have no tag.
    #[serde(default)]
    pub untagged: bool,
    /// Only the unread mails.
    #[serde(default)]
    pub unread: bool,
    /// Only the locked mails.
    #[serde(default)]
    pub locked: bool,
    /// Only the mails no longer found in their mailbox.
    #[serde(default)]
    pub gone: bool,
    /// Leaves out the mails tagged `spam` or flagged as phishing.
    #[serde(default)]
    pub hide_spam: bool,
    /// Received at or after this time (RFC 3339).
    pub since: Option<DateTime<Utc>>,
    /// Received before this time (RFC 3339), excluded.
    pub until: Option<DateTime<Utc>>,
    /// The `next_before` of the previous page.
    pub before: Option<String>,
    /// Page size, 1 to 200; 50 when absent.
    #[param(minimum = 1, maximum = 200)]
    pub limit: Option<u16>,
}

impl MailQueryDto {
    fn into_query(self) -> Result<MailListQuery, ApiError> {
        let invalid = |message| ApiError::new(ErrorCode::InvalidRequest, message);
        let limit = self.limit.unwrap_or(MAIL_PAGE_DEFAULT);
        if !(1..=MAIL_PAGE_MAX).contains(&limit) {
            return Err(invalid("limit must be between 1 and 200"));
        }
        let mut tags = self
            .tag
            .iter()
            .map(|key| TagKey::from_stored(key).map(TagFilter::Key))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| {
                invalid("tag must be the key of a tag; untagged finds the mails without one")
            })?;
        if self.untagged {
            tags.push(TagFilter::Untagged);
        }
        Ok(MailListQuery {
            locations: self.location.into_iter().map(Location::from).collect(),
            folders: self
                .folder
                .iter()
                .map(|raw| parse_folder(raw))
                .collect::<Option<_>>()
                .ok_or_else(|| invalid("folder must be <account id>:<path>"))?,
            accounts: self.account_id.into_iter().map(AccountId::new).collect(),
            tags,
            unread: self.unread,
            locked: self.locked,
            gone: self.gone,
            hide_spam: self.hide_spam,
            since: self.since,
            until: self.until,
            before: self
                .before
                .map(|raw| parse_cursor(&raw).ok_or_else(|| invalid("before is not a cursor")))
                .transpose()?,
            limit,
        })
    }
}

/// Lists the mails of every account, newest first, a page at a time.
#[utoipa::path(get, path = "/mails", operation_id = "list_mails",
    params(MailQueryDto),
    responses(
        (status = 200, description = "A page of the mails that match", body = MailPageDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 422, description = "Unknown location, malformed folder, tag, date or cursor, or `limit` outside 1..200", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_mails(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiQueryMany(query): ApiQueryMany<MailQueryDto>,
) -> Result<Json<MailPageDto>, ApiError> {
    let page = state.list_mails.execute(query.into_query()?).await?;
    Ok(Json(page.into()))
}

/// A user folder that holds at least one mail.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailFolderDto {
    pub account_id: i64,
    /// Levels separated by `/`; a parent without a mail of its own is only
    /// named by its subfolders.
    pub path: String,
}

impl From<MailFolder> for MailFolderDto {
    fn from(folder: MailFolder) -> Self {
        MailFolderDto {
            account_id: folder.account.get(),
            path: folder.path.to_path_string(),
        }
    }
}

/// The user folders, by account then by path.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailFoldersDto {
    pub folders: Vec<MailFolderDto>,
}

/// Lists the user folders of every account that hold at least one mail the
/// server knows. The inbox, archive, junk, sent and trash are not listed:
/// every account has them.
#[utoipa::path(get, path = "/folders", operation_id = "list_mail_folders",
    responses(
        (status = 200, description = "The folders", body = MailFoldersDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_mail_folders(
    _: CurrentDevice,
    State(state): State<AppState>,
) -> Result<Json<MailFoldersDto>, ApiError> {
    let folders = state.list_mail_folders.execute().await?;
    Ok(Json(MailFoldersDto {
        folders: folders.into_iter().map(MailFolderDto::from).collect(),
    }))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_mails))
        .routes(routes!(list_mail_folders))
}
