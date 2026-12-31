//! The mails of every account and their folders, as the clients list them.
//!
//! The text of a mail (subject, summary, preview) goes out as plain text:
//! a client never renders it as HTML.

use application::OpenedMail;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, Category, EmailAddress, FolderPath, Location, MailId, SearchError, SearchText,
    TagKey,
};
use ports::{
    Conversation, ConversationListPage, ConversationSummary, MAIL_PAGE_DEFAULT, MAIL_PAGE_MAX,
    MailCounts, MailFolder, MailListPage, MailListQuery, MailPosition, MailSummary,
    SEARCH_TEXTS_MAX, SenderCount, TagCount, TagFilter,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::accounts::JobStartedDto;
use crate::auth::CurrentDevice;
use crate::error::{ApiError, ErrorBody, ErrorCode};
use crate::extract::{ApiJson, ApiPath, ApiQueryMany};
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
    /// Its conversation is muted: what arrives in it is archived.
    pub muted: bool,
    /// No longer found in its mailbox.
    pub gone: bool,
    /// In the junk, and confirmed as spam by the user.
    pub spam_confirmed: bool,
    /// Left out of the statistics by the user.
    pub left_out: bool,
    /// It waits for the user's answer.
    pub to_reply: bool,
    /// Sent by the user, it waits for a reply.
    pub waiting: bool,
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
            muted: mail.muted,
            gone: mail.gone,
            spam_confirmed: mail.spam_confirmed,
            left_out: mail.left_out,
            to_reply: mail.to_reply,
            waiting: mail.waiting,
            summary: mail.summary,
            preview: mail.preview,
        }
    }
}

/// One mail, as its reader shows it.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailDetailDto {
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
    /// Its conversation is muted: what arrives in it is archived.
    pub muted: bool,
    /// No longer found in its mailbox.
    pub gone: bool,
    /// In the junk, and confirmed as spam by the user.
    pub spam_confirmed: bool,
    /// Left out of the statistics by the user.
    pub left_out: bool,
    /// It waits for the user's answer.
    pub to_reply: bool,
    /// Sent by the user, it waits for a reply.
    pub waiting: bool,
    /// The classifier's summary.
    #[schema(required = true)]
    pub summary: Option<String>,
    /// The mail passed DMARC.
    pub authenticated: bool,
    /// The classifier's reason; null when the classifier gave none.
    #[schema(required = true)]
    pub reason: Option<String>,
    /// When it went missing from its mailbox.
    #[schema(required = true)]
    pub gone_since: Option<DateTime<Utc>>,
    /// The stored text, 50,000 characters at most; null when the mail has no
    /// text stored.
    #[schema(required = true)]
    pub text: Option<String>,
    /// The text reached that limit.
    pub text_truncated: bool,
    /// The mail may be shown as HTML.
    pub formatted: bool,
    /// Null when the user did not correct its tag.
    #[schema(required = true, nullable, inline)]
    pub corrected: Option<CorrectedDto>,
}

/// What a corrected mail was sorted into before.
#[derive(Debug, Serialize, ToSchema)]
pub struct CorrectedDto {
    /// The key of its first tag, which may be deleted since; null when it had
    /// none.
    #[schema(required = true)]
    pub from: Option<String>,
    /// Claude had chosen that tag; the mailbox held it otherwise.
    pub by_claude: bool,
}

impl From<OpenedMail> for MailDetailDto {
    fn from(opened: OpenedMail) -> Self {
        let detail = opened.detail;
        let mail = MailDto::from(detail.mail);
        MailDetailDto {
            id: mail.id,
            account_id: mail.account_id,
            received_at: mail.received_at,
            sender: mail.sender,
            sender_name: mail.sender_name,
            recipients: mail.recipients,
            subject: mail.subject,
            location: mail.location,
            folder_path: mail.folder_path,
            sent: mail.sent,
            tag: mail.tag,
            sorted: mail.sorted,
            is_phishing: mail.is_phishing,
            is_read: mail.is_read,
            locked: mail.locked,
            muted: mail.muted,
            gone: mail.gone,
            spam_confirmed: mail.spam_confirmed,
            left_out: mail.left_out,
            to_reply: mail.to_reply,
            waiting: mail.waiting,
            summary: mail.summary,
            authenticated: detail.authenticated,
            reason: detail.reason,
            gone_since: detail.gone_since,
            text: detail.text,
            text_truncated: opened.text_truncated,
            formatted: opened.formatted,
            corrected: detail.corrected.map(|corrected| CorrectedDto {
                from: corrected.from.map(|key| key.as_str().to_owned()),
                by_claude: corrected.by_claude,
            }),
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

/// A conversation of the grouped list.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConversationItemDto {
    /// Names the conversation: the id of its oldest mail. It changes when an
    /// older one is indexed.
    pub id: i64,
    /// Its mails that match the filters, newest first: at least one.
    #[schema(min_items = 1)]
    pub mails: Vec<MailDto>,
    /// How many mails it has. As for the next two, those in the trash are
    /// left out, unless they are in `mails`.
    pub count: u64,
    /// Who else wrote, by name or address: the last three, in order of first
    /// appearance.
    #[schema(max_items = 3)]
    pub participants: Vec<String>,
    /// The user sent one of its mails.
    pub user_wrote: bool,
}

impl From<ConversationSummary> for ConversationItemDto {
    fn from(one: ConversationSummary) -> Self {
        ConversationItemDto {
            id: one.id.get(),
            mails: one.mails.into_iter().map(MailDto::from).collect(),
            count: one.count,
            participants: one.participants,
            user_wrote: one.user_wrote,
        }
    }
}

/// A page of conversations, by their newest mail that matches, newest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConversationPageDto {
    pub items: Vec<ConversationItemDto>,
    /// How many conversations have a mail that matches, on every page.
    pub total: u64,
    /// Pass it as `before` to get the next page; null on the last page.
    #[schema(required = true)]
    pub next_before: Option<String>,
}

impl From<ConversationListPage> for ConversationPageDto {
    fn from(page: ConversationListPage) -> Self {
        ConversationPageDto {
            items: page
                .items
                .into_iter()
                .map(ConversationItemDto::from)
                .collect(),
            total: page.total,
            next_before: page.next.map(cursor),
        }
    }
}

/// The mails of one tag.
#[derive(Debug, Serialize, ToSchema)]
pub struct TagCountDto {
    /// The key of the tag; null for the mails without one.
    #[schema(required = true)]
    pub tag: Option<String>,
    pub count: u64,
}

/// How many mails match.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailCountsDto {
    pub total: u64,
    /// The tags that have a mail, most mails first; they add up to `total`.
    pub tags: Vec<TagCountDto>,
}

impl From<MailCounts> for MailCountsDto {
    fn from(counts: MailCounts) -> Self {
        MailCountsDto {
            total: counts.total,
            tags: counts
                .tags
                .into_iter()
                .map(|TagCount { tag, count }| TagCountDto {
                    tag: tag.map(|key| key.as_str().to_owned()),
                    count,
                })
                .collect(),
        }
    }
}

/// The mails of one address.
#[derive(Debug, Serialize, ToSchema)]
pub struct SenderCountDto {
    pub address: String,
    /// The name on the newest of these mails; null when it has none.
    #[schema(required = true)]
    pub name: Option<String>,
    pub count: u64,
}

/// Who sent the mails that match.
#[derive(Debug, Serialize, ToSchema)]
pub struct MailSendersDto {
    /// Most mails first, then by address.
    pub senders: Vec<SenderCountDto>,
}

impl From<Vec<SenderCount>> for MailSendersDto {
    fn from(senders: Vec<SenderCount>) -> Self {
        MailSendersDto {
            senders: senders
                .into_iter()
                .map(|sender| SenderCountDto {
                    address: sender.address.as_str().to_owned(),
                    name: sender.name,
                    count: sender.count,
                })
                .collect(),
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
    /// sent mails and the junk; with `waiting`, every place but the trash.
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
    /// Only the mails of the muted conversations.
    #[serde(default)]
    pub muted: bool,
    /// Only the mails no longer found in their mailbox.
    #[serde(default)]
    pub gone: bool,
    /// Leaves out the mails tagged `spam` or flagged as phishing.
    #[serde(default)]
    pub hide_spam: bool,
    /// Only the mails flagged as phishing.
    #[serde(default)]
    pub phishing: bool,
    /// Only the mails that have a tag.
    #[serde(default)]
    pub tagged: bool,
    /// Only the mails without a tag that could not be sorted: the
    /// classifier refused or failed, or its budget was spent. A mail too
    /// old to be sorted is not one of them.
    #[serde(default)]
    pub sort_failed: bool,
    /// Only the mails that wait for the user's answer: the newest one of each
    /// conversation.
    #[serde(default)]
    pub to_reply: bool,
    /// Only the mails the user sent that wait for a reply. Without a
    /// `location` nor a `folder`, they are searched everywhere but in the
    /// trash.
    #[serde(default)]
    pub waiting: bool,
    /// `true` for only the mails left out of the statistics, `false` for
    /// only the others; both when absent.
    pub left_out: Option<bool>,
    /// Only the mails of this address, whatever the case.
    pub sender: Option<String>,
    /// The mails whose sender, name or address, has every word of this
    /// value, each one the start of a word; accents and case are ignored.
    /// Several values, and `sender`, widen the list. At most 10 values of
    /// 200 characters, each with a letter or a digit.
    #[serde(default)]
    pub from: Vec<String>,
    /// Only the mails that have every word of this value in their subject,
    /// sender, body or summary, read as in `from`. Several values narrow
    /// the list. Same limits as `from`.
    #[serde(default)]
    pub text: Vec<String>,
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

fn parse_texts(raw: &[String]) -> Result<Vec<SearchText>, ApiError> {
    let invalid = |message| ApiError::new(ErrorCode::InvalidRequest, message);
    if raw.len() > SEARCH_TEXTS_MAX {
        return Err(invalid("text and from take at most 10 values each"));
    }
    raw.iter()
        .map(|raw| SearchText::parse(raw))
        .collect::<Result<_, _>>()
        .map_err(|err| {
            invalid(match err {
                SearchError::TooLong => "text and from take at most 200 characters",
                SearchError::NoWord => "text and from need a letter or a digit",
            })
        })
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
            muted: self.muted,
            gone: self.gone,
            hide_spam: self.hide_spam,
            phishing: self.phishing,
            tagged: self.tagged,
            sort_failed: self.sort_failed,
            to_reply: self.to_reply,
            waiting: self.waiting,
            left_out: self.left_out,
            sender: self
                .sender
                .map(|raw| {
                    EmailAddress::parse(&raw).map_err(|_| invalid("sender must be an address"))
                })
                .transpose()?,
            from: parse_texts(&self.from)?,
            text: parse_texts(&self.text)?,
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
        (status = 422, description = "Unknown location, malformed folder, tag, sender, search, date or cursor, or `limit` outside 1..200", body = ErrorBody),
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

/// Lists the conversations of the mails that `GET /mails` lists for the same
/// filters, a page at a time. `limit` is how many conversations.
#[utoipa::path(get, path = "/conversations", operation_id = "list_conversations",
    params(MailQueryDto),
    responses(
        (status = 200, description = "A page of the conversations that match", body = ConversationPageDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 422, description = "As for `GET /mails`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn list_conversations(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiQueryMany(query): ApiQueryMany<MailQueryDto>,
) -> Result<Json<ConversationPageDto>, ApiError> {
    let page = state
        .list_conversations
        .execute(query.into_query()?)
        .await?;
    Ok(Json(page.into()))
}

/// Counts the mails that `GET /mails` lists for the same filters, on every
/// page (`before` and `limit` change nothing), and by tag.
#[utoipa::path(get, path = "/mails/counts", operation_id = "count_mails",
    params(MailQueryDto),
    responses(
        (status = 200, description = "How many mails match", body = MailCountsDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 422, description = "As for `GET /mails`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn count_mails(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiQueryMany(query): ApiQueryMany<MailQueryDto>,
) -> Result<Json<MailCountsDto>, ApiError> {
    let counts = state.count_mails.execute(query.into_query()?).await?;
    Ok(Json(counts.into()))
}

/// Counts the mails that `GET /mails` lists for the same filters, on every
/// page, by sender. `limit` is how many senders (`before` changes nothing);
/// the mails without a sender are left out.
#[utoipa::path(get, path = "/mails/senders", operation_id = "count_senders",
    params(MailQueryDto),
    responses(
        (status = 200, description = "The senders with the most mails", body = MailSendersDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 422, description = "As for `GET /mails`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn count_senders(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiQueryMany(query): ApiQueryMany<MailQueryDto>,
) -> Result<Json<MailSendersDto>, ApiError> {
    let senders = state.count_senders.execute(query.into_query()?).await?;
    Ok(Json(senders.into()))
}

/// Reads one mail: its facts and its stored text.
///
/// Read from the index: it answers with the mailbox out of reach.
#[utoipa::path(get, path = "/mails/{id}", operation_id = "get_mail",
    params(("id" = i64, Path, description = "Mail id")),
    responses(
        (status = 200, description = "The mail", body = MailDetailDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or one whose account is being removed; an id that is not a number", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn get_mail(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<MailDetailDto>, ApiError> {
    let opened = state
        .get_mail
        .execute(MailId::new(id))
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "mail not found"))?;
    Ok(Json(opened.into()))
}

/// The mails of a conversation.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConversationDto {
    /// Oldest first; the 100 newest when there are more.
    pub mails: Vec<MailDto>,
    /// How many mails the conversation has, those not in `mails` included.
    pub total: u64,
}

impl From<Conversation> for ConversationDto {
    fn from(conversation: Conversation) -> Self {
        ConversationDto {
            mails: conversation.mails.into_iter().map(MailDto::from).collect(),
            total: conversation.total,
        }
    }
}

/// Reads the conversation of a mail, those the user sent included.
///
/// What is in the trash is left out, except the mail asked for. A mail that
/// its mailbox puts in no conversation is alone. Read from the index: it
/// answers with the mailbox out of reach.
#[utoipa::path(get, path = "/mails/{id}/conversation", operation_id = "get_conversation",
    params(("id" = i64, Path, description = "Mail id")),
    responses(
        (status = 200, description = "The mails of the conversation", body = ConversationDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or one whose account is being removed; an id that is not a number", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn get_conversation(
    _: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<ConversationDto>, ApiError> {
    let conversation = state
        .get_conversation
        .execute(MailId::new(id))
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "mail not found"))?;
    Ok(Json(conversation.into()))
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

/// Most mails `POST /mails/read` takes at once.
const MARK_READ_MAX: usize = 1_000;

#[derive(Debug, Deserialize, ToSchema)]
pub struct MarkReadRequest {
    /// `false` marks the mail unread.
    pub read: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MarkManyReadRequest {
    /// 1 to 1,000 mails.
    #[schema(min_items = 1, max_items = 1000)]
    pub ids: Vec<i64>,
    /// `false` marks the mails unread.
    pub read: bool,
}

/// Marks a mail read or unread, in its mailbox then here.
///
/// Answers once the mailbox has taken it; after an error nothing changed.
/// Applies in dry-run mode too.
#[utoipa::path(put, path = "/mails/{id}/read", operation_id = "mark_mail_read",
    params(("id" = i64, Path, description = "Mail id")),
    request_body = MarkReadRequest,
    responses(
        (status = 204, description = "Marked"),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 404, description = "Unknown mail, or one its mailbox no longer has", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "The mailbox cannot be reached, must be reconnected, or did not take the change (`provider_unavailable`)", body = ErrorBody),
    ))]
async fn mark_mail_read(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<MarkReadRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .mark_read
        .execute(MailId::new(id), body.read, &device.actor())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Marks mails read or unread, in a `mails_read` job.
///
/// A mail that fails, or that no longer exists, counts in the job's
/// `failed` and the others go on. Applies in dry-run mode too.
#[utoipa::path(post, path = "/mails/read", operation_id = "mark_mails_read",
    request_body = MarkManyReadRequest,
    responses(
        (status = 202, description = "Job started", body = JobStartedDto),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 413, description = "Body too large", body = ErrorBody),
        (status = 415, description = "Body is not JSON", body = ErrorBody),
        (status = 422, description = "Malformed body, no mail, or more than 1,000", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ))]
async fn mark_mails_read(
    device: CurrentDevice,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<MarkManyReadRequest>,
) -> Result<(StatusCode, Json<JobStartedDto>), ApiError> {
    if body.ids.is_empty() || body.ids.len() > MARK_READ_MAX {
        let message = format!("ids must hold 1 to {MARK_READ_MAX} mails");
        return Err(ApiError::new(ErrorCode::InvalidRequest, message));
    }
    let ids: Vec<MailId> = body.ids.into_iter().map(MailId::new).collect();
    let started = state
        .mark_many_read
        .execute(&ids, body.read, &device.actor())
        .await?;
    tokio::spawn(started.work);
    Ok((
        StatusCode::ACCEPTED,
        Json(JobStartedDto {
            job_id: started.job_id.get(),
        }),
    ))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_mails))
        .routes(routes!(list_conversations))
        .routes(routes!(count_mails))
        .routes(routes!(count_senders))
        .routes(routes!(get_mail))
        .routes(routes!(get_conversation))
        .routes(routes!(list_mail_folders))
        .routes(routes!(mark_mail_read))
        .routes(routes!(mark_mails_read))
}
