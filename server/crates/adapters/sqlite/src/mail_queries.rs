//! `MailQueries` over SQLite: what the mail screens read.

use std::collections::{BTreeSet, HashMap, HashSet};

use domain::{
    AccountId, Category, EmailAddress, FolderPath, FollowUpWindow, Location, MailId, NO_REPLY,
    Review, SearchText, TagKey,
};
use ports::{
    CONVERSATION_MAX, Conversation, ConversationListPage, ConversationSummary, Corrected,
    MailCounts, MailDetail, MailFolder, MailListPage, MailListQuery, MailPosition, MailQueries,
    MailSummary, PARTICIPANTS_MAX, PREVIEW_MAX_CHARS, RepositoryError, SenderCount, TagCount,
    TagFilter,
};
use serde_json::json;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::Store;
use crate::mails::category_from_code;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

/// The user folders stored, by account then path, as (account, path).
async fn stored_folders(
    conn: &mut SqliteConnection,
    gone_too: bool,
) -> Result<Vec<(i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT DISTINCT account_id, folder_path FROM mails \
         WHERE location = 'folder' AND folder_path IS NOT NULL \
         AND (? OR gone_since IS NULL) \
         AND account_id IN (SELECT id FROM accounts WHERE removing_at IS NULL) \
         ORDER BY account_id, folder_path",
    )
    .bind(gone_too)
    .fetch_all(conn)
    .await
}

/// Whether `path` is `parent` or under it. The case is compared here:
/// SQLite only folds ASCII.
fn is_within(path: &FolderPath, parent: &FolderPath) -> bool {
    let (path, parent) = (path.levels(), parent.levels());
    path.len() >= parent.len()
        && parent
            .iter()
            .zip(path)
            .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
}

/// The stored spellings of the folders asked for, their subfolders
/// included.
fn resolve(
    asked: &[(AccountId, FolderPath)],
    stored: Vec<(i64, String)>,
) -> BTreeSet<(i64, String)> {
    stored
        .into_iter()
        .filter(|(account, raw)| {
            FolderPath::parse(raw).is_ok_and(|path| {
                asked
                    .iter()
                    .any(|(a, parent)| a.get() == *account && is_within(&path, parent))
            })
        })
        .collect()
}

/// The list's table, read through the index that holds every column it
/// filters on: whatever the filters, only the mails of the page are read
/// from the table, whose rows carry the bodies.
const LISTED: &str = " FROM mails INDEXED BY mails_list";

/// The words of `texts` as an FTS5 expression: all of them, in any order and
/// column, each one the start of a word. In quotes, nothing typed is syntax,
/// and what punctuation separates must follow in the mail too. A word typed
/// twice counts once: the index is read for each.
fn every_word<'a>(texts: impl IntoIterator<Item = &'a SearchText>) -> String {
    let mut seen = HashSet::new();
    texts
        .into_iter()
        .flat_map(SearchText::words)
        .filter(|word| seen.insert(word.to_lowercase()))
        .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// The FTS5 expression of the mails from one of `senders`.
fn any_sender(senders: &[SearchText]) -> String {
    senders
        .iter()
        .map(|sender| format!("{{sender sender_name}} : ({})", every_word([sender])))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Appends the condition on the mails an FTS5 `expression` finds.
fn push_match(sql: &mut QueryBuilder<'_, Sqlite>, expression: String) {
    sql.push("id IN (SELECT rowid FROM mails_fts WHERE mails_fts MATCH ")
        .push_bind(expression)
        .push(")");
}

/// What makes the mail `alias` one to reply, apart from its window, the
/// mute and what follows it in its conversation.
fn expects_answer(alias: &str) -> String {
    format!(
        "{alias}.needs_reply = 1 AND {alias}.settled = 0 AND {alias}.source <> 'sent' \
         AND {alias}.location = 'inbox' AND {alias}.category IS NOT 'spam' \
         AND {alias}.is_phishing = 0"
    )
}

/// The conversation of the mail `alias` is not muted.
fn not_muted(alias: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM muted_threads AS silenced \
         WHERE silenced.account_id = {alias}.account_id \
         AND silenced.thread_id = {alias}.thread_id)"
    )
}

/// Written by the user from one of the accounts: `alias` is the copy the user
/// kept, or the one that came back to the inbox.
fn from_the_user(alias: &str) -> String {
    format!(
        "({alias}.source = 'sent' OR EXISTS (SELECT 1 FROM accounts AS own \
         WHERE own.email = {alias}.sender))"
    )
}

/// Appends what makes the mail `asking` one to reply: the newest of its
/// conversation, unless the user wrote after it.
fn push_asks(sql: &mut QueryBuilder<'_, Sqlite>, window: &FollowUpWindow) {
    sql.push(expects_answer("asking"))
        .push(" AND asking.received_at >= ")
        .push_bind(to_db(window.reply_since))
        .push(" AND ")
        .push(not_muted("asking"))
        .push(
            " AND NOT EXISTS (SELECT 1 FROM mails AS follower \
             WHERE follower.account_id = asking.account_id \
             AND follower.thread_id = asking.thread_id \
             AND follower.received_at >= asking.received_at \
             AND ((follower.received_at > asking.received_at AND ",
        )
        .push(from_the_user("follower"))
        .push(") OR ((follower.received_at > asking.received_at OR follower.id > asking.id) AND ")
        .push(expects_answer("follower"))
        .push(")))");
}

/// Appends what makes the mail `asking`, sent by the user, one that waits for
/// a reply: the last of its conversation, to at least one address that may
/// answer. The copy that the user receives of their own mail is no reply.
fn push_waits(sql: &mut QueryBuilder<'_, Sqlite>, window: &FollowUpWindow) {
    sql.push(
        "asking.source = 'sent' AND asking.settled = 0 \
         AND asking.thread_id IS NOT NULL AND asking.location <> 'trash' \
         AND asking.received_at >= ",
    )
    .push_bind(to_db(window.sent_since))
    .push(" AND asking.received_at <= ")
    .push_bind(to_db(window.sent_until))
    .push(" AND ")
    .push(not_muted("asking"))
    .push(
        " AND NOT EXISTS (SELECT 1 FROM mails AS follower \
         WHERE follower.account_id = asking.account_id \
         AND follower.thread_id = asking.thread_id \
         AND follower.received_at > asking.received_at \
         AND (follower.source = 'sent' OR NOT ",
    )
    .push(from_the_user("follower"))
    .push(
        ")) AND EXISTS (SELECT 1 FROM json_each(asking.recipients) AS recipient \
         WHERE recipient.value NOT IN (SELECT email FROM accounts) \
         AND NOT EXISTS (SELECT 1 FROM json_each(",
    )
    .push_bind(json!(NO_REPLY).to_string())
    .push(") AS robot WHERE instr(recipient.value, robot.value) > 0))");
}

/// Appends the `WHERE` of `query`, without its position.
fn push_filters(
    sql: &mut QueryBuilder<'_, Sqlite>,
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
) {
    sql.push(" WHERE account_id NOT IN (SELECT id FROM accounts WHERE removing_at IS NOT NULL)");
    if query.locations.is_empty() && query.folders.is_empty() {
        sql.push(if query.waiting {
            " AND location <> 'trash'"
        } else {
            " AND location NOT IN ('trash', 'sent', 'junk')"
        });
    } else {
        sql.push(" AND (location IN (");
        let mut codes = sql.separated(", ");
        for location in &query.locations {
            codes.push_bind(location.code());
        }
        // The folders as one JSON value: one condition each would pass
        // SQLite's depth limit on a mailbox with a thousand subfolders.
        sql.push(
            ") OR (location = 'folder' AND (account_id, folder_path) IN \
             (SELECT value ->> 0, value ->> 1 FROM json_each(",
        )
        .push_bind(json!(folders).to_string())
        .push("))))");
    }
    if !query.accounts.is_empty() {
        sql.push(" AND account_id IN (");
        let mut ids = sql.separated(", ");
        for account in &query.accounts {
            ids.push_bind(account.get());
        }
        sql.push(")");
    }
    if !query.tags.is_empty() {
        sql.push(" AND (category IN (");
        let mut keys = sql.separated(", ");
        for tag in &query.tags {
            if let TagFilter::Key(key) = tag {
                keys.push_bind(key.as_str().to_owned());
            }
        }
        sql.push(")");
        if query.tags.contains(&TagFilter::Untagged) {
            sql.push(" OR category IS NULL OR category = ")
                .push_bind(TagKey::RESERVED);
        }
        sql.push(")");
    }
    if query.unread {
        sql.push(" AND is_read = 0");
    }
    if query.locked {
        sql.push(" AND locked = 1");
    }
    if query.muted {
        // From the few conversations muted, by the index of the threads.
        sql.push(
            " AND id IN (SELECT mail.id FROM muted_threads AS muted JOIN mails AS mail \
             ON mail.account_id = muted.account_id AND mail.thread_id = muted.thread_id)",
        );
    }
    if query.gone {
        sql.push(" AND gone_since IS NOT NULL");
    }
    if query.hide_spam {
        sql.push(" AND category IS NOT 'spam' AND is_phishing = 0");
    }
    if query.phishing {
        sql.push(" AND is_phishing = 1");
    }
    if query.tagged {
        sql.push(" AND category IS NOT NULL AND category <> ")
            .push_bind(TagKey::RESERVED);
    }
    if query.sort_failed {
        sql.push(" AND (category IS NULL OR category = ")
            .push_bind(TagKey::RESERVED)
            .push(
                ") AND ai_outcome IN \
                 ('refused', 'truncated', 'over_budget', 'rejected', 'failed')",
            );
    }
    if query.to_reply {
        sql.push(
            " AND id IN (SELECT asking.id FROM mails AS asking INDEXED BY mails_to_reply WHERE ",
        );
        push_asks(sql, window);
        sql.push(")");
    }
    if query.waiting {
        sql.push(
            " AND id IN (SELECT asking.id FROM mails AS asking INDEXED BY mails_waiting WHERE ",
        );
        push_waits(sql, window);
        sql.push(")");
    }
    if let Some(left_out) = query.left_out {
        sql.push(" AND left_out = ").push_bind(left_out);
    }
    match (&query.sender, query.from.is_empty()) {
        (Some(sender), true) => {
            sql.push(" AND sender = ")
                .push_bind(sender.as_str().to_owned());
        }
        (None, false) => {
            sql.push(" AND ");
            push_match(sql, any_sender(&query.from));
        }
        (Some(sender), false) => {
            sql.push(" AND (sender = ")
                .push_bind(sender.as_str().to_owned())
                .push(" OR ");
            push_match(sql, any_sender(&query.from));
            sql.push(")");
        }
        (None, true) => {}
    }
    if !query.text.is_empty() {
        sql.push(" AND ");
        push_match(sql, every_word(&query.text));
    }
    if let Some(since) = query.since {
        sql.push(" AND received_at >= ").push_bind(to_db(since));
    }
    if let Some(until) = query.until {
        sql.push(" AND received_at < ").push_bind(to_db(until));
    }
}

/// The columns of a [`Row`], but the last ones: see [`push_columns`].
const COLUMNS: &str = "SELECT id, account_id, received_at, sender, sender_name, recipients, \
     subject, location, folder_path, source = 'sent' AS sent, category, is_phishing, is_read, \
     locked, EXISTS (SELECT 1 FROM muted_threads AS muted \
     WHERE muted.account_id = mails.account_id AND muted.thread_id = mails.thread_id) AS muted, \
     gone_since IS NOT NULL AS gone, \
     (location = 'junk' AND review IS 'confirmed') AS spam_confirmed, left_out, summary, \
     substr(coalesce(body, ''), 1, ";

/// Appends the columns of a [`Row`]. The two states are asked of each mail
/// read, not of the whole mailbox.
fn push_columns(sql: &mut QueryBuilder<'_, Sqlite>, window: &FollowUpWindow) {
    const THIS: &str = "EXISTS (SELECT 1 FROM mails AS asking WHERE asking.id = mails.id AND ";
    sql.push(COLUMNS)
        .push_bind(PREVIEW_MAX_CHARS as i64)
        .push(") AS preview, ")
        .push(THIS);
    push_asks(sql, window);
    sql.push(") AS to_reply, ").push(THIS);
    push_waits(sql, window);
    sql.push(") AS waiting");
}

fn page_query<'a>(
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new("");
    push_columns(&mut sql, window);
    sql.push(" FROM mails WHERE id IN (SELECT id").push(LISTED);
    push_filters(&mut sql, query, folders, window);
    push_page(&mut sql, query);
    sql.push(") ORDER BY received_at DESC, id DESC");
    sql
}

/// Appends the position of `query`, the order of the list and its limit, plus
/// one to know whether another page follows.
fn push_page(sql: &mut QueryBuilder<'_, Sqlite>, query: &MailListQuery) {
    if let Some(before) = query.before {
        let at = to_db(before.received_at);
        sql.push(" AND received_at <= ")
            .push_bind(at.clone())
            .push(" AND (received_at < ")
            .push_bind(at)
            .push(" OR id < ")
            .push_bind(before.id.get())
            .push(")");
    }
    sql.push(" ORDER BY received_at DESC, id DESC LIMIT ")
        .push_bind(i64::from(query.limit) + 1);
}

/// What the mails of one conversation share, and no others: without a thread
/// id, a mail is alone in its own.
const GROUP: &str = "account_id, thread_id, CASE WHEN thread_id IS NULL THEN id END";

/// How many conversations [`heads_query`] gives, over all the pages.
fn conversations_count_query<'a>(
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new("SELECT count(*) FROM (SELECT DISTINCT ");
    sql.push(GROUP).push(LISTED);
    push_filters(&mut sql, query, folders, window);
    sql.push(")");
    sql
}

/// The newest mail that matches of each conversation, a page of them.
fn heads_query<'a>(
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new(
        "SELECT id, account_id, thread_id, received_at FROM (SELECT id, account_id, thread_id, \
         received_at, row_number() OVER (PARTITION BY ",
    );
    sql.push(GROUP)
        .push(" ORDER BY received_at DESC, id DESC) AS place")
        .push(LISTED);
    push_filters(&mut sql, query, folders, window);
    sql.push(") WHERE place = 1");
    push_page(&mut sql, query);
    sql
}

/// A conversation: an account and a thread id.
type Thread = (i64, String);

/// Appends that a mail is of one of `threads`.
fn push_threads(sql: &mut QueryBuilder<'_, Sqlite>, threads: &[Thread]) {
    sql.push(
        "(account_id, thread_id) IN \
         (SELECT value ->> 0, value ->> 1 FROM json_each(",
    )
    .push_bind(json!(threads).to_string())
    .push("))");
}

/// The mails that match of `threads`, and those of `alone`, newest first.
fn chosen_query<'a>(
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
    threads: &[Thread],
    alone: &[i64],
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new("");
    push_columns(&mut sql, window);
    sql.push(", thread_id FROM mails WHERE id IN (SELECT id")
        .push(LISTED);
    push_filters(&mut sql, query, folders, window);
    sql.push(" AND (");
    push_threads(&mut sql, threads);
    sql.push(" OR id IN (SELECT value FROM json_each(")
        .push_bind(json!(alone).to_string())
        .push(")))) ORDER BY received_at DESC, id DESC");
    sql
}

/// Who wrote each mail of `threads`, oldest first.
fn writers_query<'a>(threads: &[Thread]) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new(
        "SELECT id, account_id, thread_id, sender, sender_name, source = 'sent' AS sent, \
         location = 'trash' AS thrown FROM mails INDEXED BY mails_thread WHERE ",
    );
    push_threads(&mut sql, threads);
    sql.push(" ORDER BY received_at, id");
    sql
}

fn count_query<'a>(
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new("SELECT count(*)");
    sql.push(LISTED);
    push_filters(&mut sql, query, folders, window);
    sql
}

/// As [`count_query`], one row for each tag. What has no tag for the user
/// is one row, whose key is NULL.
fn tag_counts_query<'a>(
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new("SELECT nullif(category, ");
    sql.push_bind(TagKey::RESERVED)
        .push(") AS tag, count(*) AS mails")
        .push(LISTED);
    push_filters(&mut sql, query, folders, window);
    sql.push(" GROUP BY tag ORDER BY mails DESC, tag");
    sql
}

/// The senders of what `query` lists. The name is read from the table, once
/// for each sender kept: `id` is the one of the row `max` picks.
fn senders_query<'a>(
    query: &MailListQuery,
    folders: &BTreeSet<(i64, String)>,
    window: &FollowUpWindow,
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new(
        "SELECT sender, (SELECT sender_name FROM mails WHERE id = newest) AS name, mails \
         FROM (SELECT sender, count(*) AS mails, id AS newest, max(received_at)",
    );
    sql.push(LISTED);
    push_filters(&mut sql, query, folders, window);
    sql.push(" AND sender IS NOT NULL GROUP BY sender ORDER BY mails DESC, sender LIMIT ")
        .push_bind(i64::from(query.limit))
        .push(") ORDER BY mails DESC, sender");
    sql
}

/// The user folders `query` names, as they are stored.
async fn named_folders(
    conn: &mut SqliteConnection,
    query: &MailListQuery,
) -> Result<BTreeSet<(i64, String)>, RepositoryError> {
    if query.folders.is_empty() {
        return Ok(BTreeSet::new());
    }
    let stored = stored_folders(conn, true).await.map_err(fail)?;
    Ok(resolve(&query.folders, stored))
}

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    account_id: i64,
    received_at: String,
    sender: Option<String>,
    sender_name: Option<String>,
    recipients: String,
    subject: String,
    location: String,
    folder_path: Option<String>,
    sent: bool,
    category: Option<String>,
    is_phishing: bool,
    is_read: Option<bool>,
    locked: bool,
    muted: bool,
    gone: bool,
    spam_confirmed: bool,
    left_out: bool,
    summary: Option<String>,
    preview: String,
    to_reply: bool,
    waiting: bool,
}

#[derive(sqlx::FromRow)]
struct ChosenRow {
    #[sqlx(flatten)]
    row: Row,
    thread_id: Option<String>,
}

#[derive(Clone, sqlx::FromRow)]
struct WriterRow {
    id: i64,
    account_id: i64,
    thread_id: String,
    sender: Option<String>,
    sender_name: Option<String>,
    sent: bool,
    thrown: bool,
}

/// A conversation from its mails chosen, newest first, and from `writers`,
/// who wrote each of its mails, oldest first.
fn conversation_summary(
    mails: Vec<MailSummary>,
    writers: &[WriterRow],
) -> Option<ConversationSummary> {
    let head = mails.first()?;
    // An address may write under several names: the first one with a name.
    let mut names: Vec<(&str, Option<&str>)> = Vec::new();
    let mut user_wrote = false;
    let mut count = 0;
    let chosen: HashSet<i64> = mails.iter().map(|mail| mail.id.get()).collect();
    for writer in writers {
        if writer.thrown && !chosen.contains(&writer.id) {
            continue;
        }
        count += 1;
        if writer.sent {
            user_wrote = true;
            continue;
        }
        let name = writer.sender_name.as_deref().map(str::trim);
        let name = name.filter(|name| !name.is_empty());
        let Some(who) = writer.sender.as_deref().or(name) else {
            continue;
        };
        match names.iter_mut().find(|(known, _)| *known == who) {
            Some((_, known)) => *known = known.or(name),
            None => names.push((who, name)),
        }
    }
    // One person may have several addresses.
    let mut participants: Vec<String> = Vec::new();
    for (address, name) in names {
        let shown = name.unwrap_or(address);
        if !participants.iter().any(|known| known == shown) {
            participants.push(shown.to_owned());
        }
    }
    let skipped = participants.len().saturating_sub(PARTICIPANTS_MAX);
    participants.drain(..skipped);
    Some(ConversationSummary {
        id: writers
            .first()
            .map_or(head.id, |writer| MailId::new(writer.id)),
        count,
        participants,
        user_wrote,
        mails,
    })
}

fn summary(row: Row) -> Result<MailSummary, RepositoryError> {
    let recipients: Vec<String> = serde_json::from_str(&row.recipients).map_err(fail)?;
    Ok(MailSummary {
        id: MailId::new(row.id),
        account: AccountId::new(row.account_id),
        received_at: from_db(&row.received_at)
            .ok_or_else(|| RepositoryError("stored time is invalid".into()))?,
        sender: row.sender.and_then(|s| EmailAddress::parse(&s).ok()),
        sender_name: row.sender_name,
        recipients: recipients
            .iter()
            .filter_map(|r| EmailAddress::parse(r).ok())
            .collect(),
        subject: row.subject,
        location: Location::from_stored(&row.location, row.folder_path.as_deref()).map_err(fail)?,
        sent: row.sent,
        category: row
            .category
            .as_deref()
            .map(category_from_code)
            .transpose()?,
        is_phishing: row.is_phishing,
        is_read: row.is_read,
        locked: row.locked,
        muted: row.muted,
        gone: row.gone,
        spam_confirmed: row.spam_confirmed,
        left_out: row.left_out,
        to_reply: row.to_reply,
        waiting: row.waiting,
        summary: row.summary,
        preview: row.preview,
    })
}

#[derive(sqlx::FromRow)]
struct DetailRow {
    #[sqlx(flatten)]
    row: Row,
    authenticated: bool,
    reason: Option<String>,
    gone_since: Option<String>,
    text: Option<String>,
    seen_in_junk: bool,
    review: Option<String>,
    corrected: bool,
    corrected_from: Option<String>,
    by_claude: bool,
}

fn detail_query<'a>(id: MailId, window: &FollowUpWindow) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new("");
    push_columns(&mut sql, window);
    sql.push(
        ", dmarc_passed AS authenticated, reason, gone_since, \
             body AS text, source = 'junk' AS seen_in_junk, review, \
             corrected_at IS NOT NULL AS corrected, corrected_from, \
             ai_outcome IS 'classified' AS by_claude FROM mails \
             WHERE account_id IN (SELECT id FROM accounts WHERE removing_at IS NULL) \
             AND id = ",
    )
    .push_bind(id.get());
    sql
}

/// Appends the conversation of the mail `id`, read by the index of the
/// threads. Without a thread, the mail itself.
fn push_conversation(sql: &mut QueryBuilder<'_, Sqlite>, id: MailId, of: &(i64, Option<String>)) {
    let (account, thread) = of;
    match thread {
        Some(thread) => sql
            .push(" FROM mails WHERE account_id = ")
            .push_bind(*account)
            .push(" AND thread_id = ")
            .push_bind(thread.clone())
            .push(" AND (location <> 'trash' OR id = ")
            .push_bind(id.get())
            .push(")"),
        None => sql.push(" FROM mails WHERE id = ").push_bind(id.get()),
    };
}

fn conversation_query<'a>(
    id: MailId,
    of: &(i64, Option<String>),
    window: &FollowUpWindow,
) -> QueryBuilder<'a, Sqlite> {
    let mut sql = QueryBuilder::new("");
    push_columns(&mut sql, window);
    push_conversation(&mut sql, id, of);
    sql.push(" ORDER BY received_at DESC, id DESC LIMIT ")
        .push_bind(i64::from(CONVERSATION_MAX));
    sql
}

fn detail(row: DetailRow) -> Result<MailDetail, RepositoryError> {
    let gone_since = row
        .gone_since
        .map(|at| from_db(&at).ok_or_else(|| RepositoryError("stored time is invalid".into())))
        .transpose()?;
    let review = row
        .review
        .map(|code| {
            Review::from_code(&code)
                .ok_or_else(|| RepositoryError("stored review is invalid".into()))
        })
        .transpose()?;
    let from = row.corrected_from.as_deref().map(category_from_code);
    let from = match from.transpose()? {
        Some(Category::Tag(key)) => Some(key),
        Some(Category::Unknown) | None => None,
    };
    let corrected = row.corrected.then(|| Corrected {
        by_claude: from.is_some() && row.by_claude,
        from,
    });
    Ok(MailDetail {
        mail: summary(row.row)?,
        authenticated: row.authenticated,
        reason: row.reason,
        gone_since,
        text: row.text,
        seen_in_junk: row.seen_in_junk,
        review,
        corrected,
    })
}

#[async_trait::async_trait]
impl MailQueries for Store {
    async fn list(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<MailListPage, RepositoryError> {
        // One transaction: the total and the page tell the same moment.
        let mut tx = self.read().begin().await.map_err(fail)?;
        let folders = named_folders(&mut tx, query).await?;
        let total: i64 = count_query(query, &folders, window)
            .build_query_scalar()
            .fetch_one(&mut *tx)
            .await
            .map_err(fail)?;
        let rows: Vec<Row> = page_query(query, &folders, window)
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        let mut items = rows
            .into_iter()
            .map(summary)
            .collect::<Result<Vec<_>, _>>()?;
        let limit = usize::from(query.limit);
        let next = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|mail| MailPosition {
                received_at: mail.received_at,
                id: mail.id,
            })
        } else {
            None
        };
        Ok(MailListPage {
            items,
            total: total as u64,
            next,
        })
    }

    async fn conversations(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<ConversationListPage, RepositoryError> {
        // One transaction: the total, the page and who wrote tell the same
        // moment.
        let mut tx = self.read().begin().await.map_err(fail)?;
        let folders = named_folders(&mut tx, query).await?;
        let total: i64 = conversations_count_query(query, &folders, window)
            .build_query_scalar()
            .fetch_one(&mut *tx)
            .await
            .map_err(fail)?;
        let mut heads: Vec<(i64, i64, Option<String>, String)> =
            heads_query(query, &folders, window)
                .build_query_as()
                .fetch_all(&mut *tx)
                .await
                .map_err(fail)?;
        let more = heads.len() > usize::from(query.limit);
        heads.truncate(usize::from(query.limit));
        let mut threads = Vec::new();
        let mut alone = Vec::new();
        for (id, account, thread, _) in &heads {
            match thread {
                Some(thread) => threads.push((*account, thread.clone())),
                None => alone.push(*id),
            }
        }
        let rows: Vec<ChosenRow> = chosen_query(query, &folders, window, &threads, &alone)
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?;
        let writers: Vec<WriterRow> = writers_query(&threads)
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;

        let mut wrote: HashMap<Thread, Vec<WriterRow>> = HashMap::new();
        for writer in writers {
            let thread = (writer.account_id, writer.thread_id.clone());
            wrote.entry(thread).or_default().push(writer);
        }
        let mut chosen: HashMap<Thread, Vec<MailSummary>> = HashMap::new();
        let mut single: HashMap<i64, (MailSummary, WriterRow)> = HashMap::new();
        for ChosenRow { row, thread_id } in rows {
            match thread_id {
                Some(thread) => chosen
                    .entry((row.account_id, thread))
                    .or_default()
                    .push(summary(row)?),
                None => {
                    let writer = WriterRow {
                        id: row.id,
                        account_id: row.account_id,
                        thread_id: String::new(),
                        sender: row.sender.clone(),
                        sender_name: row.sender_name.clone(),
                        sent: row.sent,
                        thrown: false,
                    };
                    single.insert(row.id, (summary(row)?, writer));
                }
            }
        }
        let next = match heads.last() {
            Some((id, _, _, at)) if more => Some(MailPosition {
                received_at: from_db(at)
                    .ok_or_else(|| RepositoryError("stored time is invalid".into()))?,
                id: MailId::new(*id),
            }),
            _ => None,
        };
        let items = heads
            .into_iter()
            .filter_map(|(id, account, thread, _)| match thread {
                Some(thread) => {
                    let thread = (account, thread);
                    let writers = wrote.remove(&thread).unwrap_or_default();
                    conversation_summary(chosen.remove(&thread)?, &writers)
                }
                None => {
                    let (mail, writer) = single.remove(&id)?;
                    conversation_summary(vec![mail], &[writer])
                }
            })
            .collect();
        Ok(ConversationListPage {
            items,
            total: total as u64,
            next,
        })
    }

    async fn counts(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<MailCounts, RepositoryError> {
        // One transaction: the folders and the mails tell the same moment.
        let mut tx = self.read().begin().await.map_err(fail)?;
        let folders = named_folders(&mut tx, query).await?;
        let rows: Vec<(Option<String>, i64)> = tag_counts_query(query, &folders, window)
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        let tags = rows
            .into_iter()
            .map(|(tag, count)| {
                Ok(TagCount {
                    tag: tag
                        .map(|key| TagKey::from_stored(&key))
                        .transpose()
                        .map_err(fail)?,
                    count: count as u64,
                })
            })
            .collect::<Result<Vec<_>, RepositoryError>>()?;
        Ok(MailCounts {
            total: tags.iter().map(|tag| tag.count).sum(),
            tags,
        })
    }

    async fn senders(
        &self,
        query: &MailListQuery,
        window: &FollowUpWindow,
    ) -> Result<Vec<SenderCount>, RepositoryError> {
        // One transaction: the folders and the mails tell the same moment.
        let mut tx = self.read().begin().await.map_err(fail)?;
        let folders = named_folders(&mut tx, query).await?;
        let rows: Vec<(String, Option<String>, i64)> = senders_query(query, &folders, window)
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(rows
            .into_iter()
            // As in the list, an address that does not parse is no sender.
            .filter_map(|(address, name, count)| {
                Some(SenderCount {
                    address: EmailAddress::parse(&address).ok()?,
                    name: name.filter(|name| !name.trim().is_empty()),
                    count: count as u64,
                })
            })
            .collect())
    }

    async fn folders(&self) -> Result<Vec<MailFolder>, RepositoryError> {
        let mut conn = self.read().acquire().await.map_err(fail)?;
        stored_folders(&mut conn, false)
            .await
            .map_err(fail)?
            .into_iter()
            .map(|(account, path)| {
                Ok(MailFolder {
                    account: AccountId::new(account),
                    path: FolderPath::parse(&path).map_err(fail)?,
                })
            })
            .collect()
    }

    async fn detail(
        &self,
        id: MailId,
        window: &FollowUpWindow,
    ) -> Result<Option<MailDetail>, RepositoryError> {
        let row: Option<DetailRow> = detail_query(id, window)
            .build_query_as()
            .fetch_optional(self.read())
            .await
            .map_err(fail)?;
        row.map(detail).transpose()
    }

    async fn conversation(
        &self,
        id: MailId,
        window: &FollowUpWindow,
    ) -> Result<Option<Conversation>, RepositoryError> {
        // One transaction: the total and the mails tell the same moment.
        let mut tx = self.read().begin().await.map_err(fail)?;
        let of: Option<(i64, Option<String>)> = sqlx::query_as(
            "SELECT account_id, thread_id FROM mails WHERE id = ? \
             AND account_id IN (SELECT id FROM accounts WHERE removing_at IS NULL)",
        )
        .bind(id.get())
        .fetch_optional(&mut *tx)
        .await
        .map_err(fail)?;
        let Some(of) = of else {
            return Ok(None);
        };
        let mut count = QueryBuilder::new("SELECT count(*)");
        push_conversation(&mut count, id, &of);
        let total: i64 = count
            .build_query_scalar()
            .fetch_one(&mut *tx)
            .await
            .map_err(fail)?;
        let rows: Vec<Row> = conversation_query(id, &of, window)
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        Ok(Some(Conversation {
            mails: rows
                .into_iter()
                .rev()
                .map(summary)
                .collect::<Result<Vec<_>, _>>()?,
            total: total as u64,
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::schema_tests::{account, mail};
    use crate::store::test_store;
    use chrono::{DateTime, TimeZone, Utc};

    /// The default days, on 8 December 2026 at noon: a mail is to reply since
    /// 8 November, and waits when sent from 9 October to 5 December.
    pub(crate) fn window() -> FollowUpWindow {
        domain::FollowUpPolicy::default().window(at(12))
    }

    /// A store with one account, and its id.
    async fn one_account() -> (Store, tempfile::TempDir, i64) {
        let (store, dir) = test_store().await;
        let id = account(store.write(), "gmail", "alice@example.test")
            .await
            .unwrap();
        (store, dir, id)
    }

    /// Stores a mail with each set of columns, and returns the ids.
    async fn mails<const N: usize>(
        store: &Store,
        account: i64,
        rows: [&[(&str, &str)]; N],
    ) -> [i64; N] {
        let mut ids = [0; N];
        for (id, row) in ids.iter_mut().zip(rows) {
            *id = mail(store.write(), account, row).await.unwrap();
        }
        ids
    }

    async fn page(store: &Store, query: MailListQuery) -> MailListPage {
        store.list(&query, &window()).await.unwrap()
    }

    /// The ids listed, sorted: these tests look at what matches.
    async fn found(store: &Store, query: MailListQuery) -> Vec<i64> {
        let page = page(store, query).await;
        assert_eq!(page.total, page.items.len() as u64);
        let mut ids: Vec<i64> = page.items.iter().map(|m| m.id.get()).collect();
        ids.sort_unstable();
        ids
    }

    fn all() -> MailListQuery {
        MailListQuery::default()
    }

    fn folder(account: i64, path: &str) -> (AccountId, FolderPath) {
        (AccountId::new(account), FolderPath::parse(path).unwrap())
    }

    fn in_folders(folders: Vec<(AccountId, FolderPath)>) -> MailListQuery {
        MailListQuery { folders, ..all() }
    }

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, hour, 0, 0).unwrap()
    }

    fn tag(key: &str) -> TagFilter {
        TagFilter::Key(TagKey::from_stored(key).unwrap())
    }

    #[tokio::test]
    async fn without_a_scope_leaves_out_trash_sent_and_junk() {
        let (store, _dir, a) = one_account().await;
        let [inbox, archive, filed, _, _, _] = mails(
            &store,
            a,
            [
                &[("location", "'inbox'")],
                &[("location", "'archive'")],
                &[("location", "'folder'"), ("folder_path", "'Clients'")],
                &[("location", "'trash'")],
                &[("location", "'sent'")],
                &[("location", "'junk'")],
            ],
        )
        .await;
        assert_eq!(found(&store, all()).await, [inbox, archive, filed]);
    }

    #[tokio::test]
    async fn locations_and_folders_widen_together() {
        let (store, _dir, a) = one_account().await;
        let [inbox, _, trash, filed] = mails(
            &store,
            a,
            [
                &[("location", "'inbox'")],
                &[("location", "'archive'")],
                &[("location", "'trash'")],
                &[("location", "'folder'"), ("folder_path", "'Clients'")],
            ],
        )
        .await;
        let query = |folders| MailListQuery {
            locations: vec![Location::Inbox, Location::Trash],
            folders,
            ..all()
        };
        assert_eq!(found(&store, query(vec![])).await, [inbox, trash]);
        assert_eq!(
            found(&store, query(vec![folder(a, "Clients")])).await,
            [inbox, trash, filed]
        );
    }

    #[tokio::test]
    async fn a_folder_holds_its_subfolders_whatever_the_case() {
        let (store, _dir, a) = one_account().await;
        let b = account(store.write(), "imap", "bob@example.test")
            .await
            .unwrap();
        let filed = |path: &'static str| [("location", "'folder'"), ("folder_path", path)];
        let [clients, acme, _, summer, percent, _] = mails(
            &store,
            a,
            [
                &filed("'Clients'"),
                &filed("'clients/Acme'"),
                &filed("'Clients2'"),
                &filed("'Été/2026'"),
                &filed("'100%_done: yes'"),
                &filed("'100 is done: yes'"),
            ],
        )
        .await;
        mails(&store, b, [&filed("'Clients'")]).await;
        for (asked, expected) in [
            ("CLIENTS", vec![clients, acme]),
            ("Clients/Acme", vec![acme]),
            ("été", vec![summer]),
            ("100%_done: yes", vec![percent]),
            ("Unknown", vec![]),
        ] {
            let query = in_folders(vec![folder(a, asked)]);
            assert_eq!(found(&store, query).await, expected, "{asked}");
        }
    }

    #[tokio::test]
    async fn accounts_widen_among_themselves() {
        let (store, _dir, a) = one_account().await;
        let mut ids = vec![a];
        for email in ["bob@example.test", "carol@example.test"] {
            ids.push(account(store.write(), "imap", email).await.unwrap());
        }
        let mut stored = Vec::new();
        for id in &ids {
            stored.extend(mails(&store, *id, [&[]]).await);
        }
        let query = |accounts: &[i64]| MailListQuery {
            accounts: accounts.iter().copied().map(AccountId::new).collect(),
            ..all()
        };
        assert_eq!(found(&store, query(&[])).await, stored);
        assert_eq!(found(&store, query(&ids[..2])).await, stored[..2]);
        assert!(found(&store, query(&[999])).await.is_empty());
    }

    #[tokio::test]
    async fn tags_widen_and_untagged_holds_what_has_no_tag() {
        let (store, _dir, a) = one_account().await;
        let [work, news, unknown, unsorted] = mails(
            &store,
            a,
            [
                &[("category", "'work'")],
                &[("category", "'newsletters'")],
                &[("category", "'unknown'")],
                &[],
            ],
        )
        .await;
        let query = |tags| MailListQuery { tags, ..all() };
        assert_eq!(found(&store, query(vec![tag("work")])).await, [work]);
        assert_eq!(
            found(&store, query(vec![tag("work"), tag("newsletters")])).await,
            [work, news]
        );
        assert_eq!(
            found(&store, query(vec![TagFilter::Untagged])).await,
            [unknown, unsorted]
        );
        assert_eq!(
            found(&store, query(vec![TagFilter::Untagged, tag("work")])).await,
            [work, unknown, unsorted]
        );
        assert!(found(&store, query(vec![tag("other")])).await.is_empty());
    }

    #[tokio::test]
    async fn unread_leaves_out_an_unknown_state() {
        let (store, _dir, a) = one_account().await;
        let [unread, _, _] = mails(
            &store,
            a,
            [
                &[("is_read", "0")],
                &[("is_read", "1")],
                &[("is_read", "NULL")],
            ],
        )
        .await;
        let query = MailListQuery {
            unread: true,
            ..all()
        };
        assert_eq!(found(&store, query).await, [unread]);
    }

    #[tokio::test]
    async fn locked_and_gone_keep_only_those_and_narrow_each_other() {
        let (store, _dir, a) = one_account().await;
        let gone_at = "'2026-12-08T09:00:00.000Z'";
        let [_, locked, gone, both] = mails(
            &store,
            a,
            [
                &[],
                &[("locked", "1")],
                &[("gone_since", gone_at)],
                &[("locked", "1"), ("gone_since", gone_at)],
            ],
        )
        .await;
        let query = |locked, gone| MailListQuery {
            locked,
            gone,
            ..all()
        };
        assert_eq!(found(&store, query(true, false)).await, [locked, both]);
        assert_eq!(found(&store, query(false, true)).await, [gone, both]);
        assert_eq!(found(&store, query(true, true)).await, [both]);
    }

    async fn mute(store: &Store, account: i64, thread: &str) {
        sqlx::query("INSERT INTO muted_threads VALUES (?, ?, '2026-12-08T09:00:00.000Z')")
            .bind(account)
            .bind(thread)
            .execute(store.write())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn muted_keeps_the_mails_of_the_muted_conversations() {
        let (store, _dir, a) = one_account().await;
        let b = account(store.write(), "gmail", "bob@example.test");
        let b = b.await.unwrap();
        let [first, archived, _, _, _] = mails(
            &store,
            a,
            [
                &[("thread_id", "'t1'")],
                &[("thread_id", "'t1'"), ("location", "'archive'")],
                &[("thread_id", "'t1'"), ("location", "'trash'")],
                &[("thread_id", "'t2'")],
                &[],
            ],
        )
        .await;
        mails(&store, b, [&[("thread_id", "'t1'")]]).await;
        let query = MailListQuery {
            muted: true,
            ..all()
        };
        assert!(found(&store, query.clone()).await.is_empty());
        mute(&store, a, "t1").await;
        assert_eq!(found(&store, query).await, [first, archived]);

        let shown = page(&store, all()).await.items;
        let muted: Vec<i64> = shown
            .iter()
            .filter(|m| m.muted)
            .map(|m| m.id.get())
            .collect();
        assert_eq!(muted.len(), 2);
        assert!(muted.contains(&first) && muted.contains(&archived));
        let detail = store
            .detail(MailId::new(first), &window())
            .await
            .unwrap()
            .unwrap();
        assert!(detail.mail.muted);
    }

    #[tokio::test]
    async fn left_out_keeps_the_marked_mails_the_others_or_both() {
        let (store, _dir, a) = one_account().await;
        let news = ("sender", "'news@example.test'");
        let [marked, counted] = mails(&store, a, [&[("left_out", "1"), news], &[news]]).await;
        for (left_out, expected) in [
            (Some(true), vec![marked]),
            (Some(false), vec![counted]),
            (None, vec![marked, counted]),
        ] {
            let query = MailListQuery { left_out, ..all() };
            let many = expected.len() as u64;
            assert_eq!(counts(&store, &query).await.total, many);
            assert_eq!(senders(&store, &query).await[0].count, many);
            assert_eq!(found(&store, query).await, expected);
        }
        for (id, left_out) in [(marked, true), (counted, false)] {
            let detail = store
                .detail(MailId::new(id), &window())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(detail.mail.left_out, left_out);
        }
    }

    #[tokio::test]
    async fn hide_spam_drops_the_spam_tag_and_phishing_only() {
        let (store, _dir, a) = one_account().await;
        let [_, _, work, unsorted] = mails(
            &store,
            a,
            [
                &[("category", "'spam'")],
                &[("category", "'work'"), ("is_phishing", "1")],
                &[("category", "'work'")],
                &[],
            ],
        )
        .await;
        let query = MailListQuery {
            hide_spam: true,
            ..all()
        };
        assert_eq!(found(&store, query.clone()).await, [work, unsorted]);
        assert_eq!(found(&store, all()).await.len(), 4);
        // Unlike Mailbot, asking for the tag does not lift it: the client
        // decides when to send it.
        let asked = MailListQuery {
            tags: vec![tag("spam")],
            ..query
        };
        assert!(found(&store, asked).await.is_empty());
    }

    #[tokio::test]
    async fn phishing_keeps_only_what_is_flagged_whatever_its_tag() {
        let (store, _dir, a) = one_account().await;
        let [work, bare, _, _] = mails(
            &store,
            a,
            [
                &[("category", "'work'"), ("is_phishing", "1")],
                &[("is_phishing", "1")],
                &[("category", "'spam'")],
                &[],
            ],
        )
        .await;
        let query = MailListQuery {
            phishing: true,
            ..all()
        };
        assert_eq!(found(&store, query).await, [work, bare]);
    }

    #[tokio::test]
    async fn tagged_is_the_opposite_of_untagged() {
        let (store, _dir, a) = one_account().await;
        let [work, deleted, _, _] = mails(
            &store,
            a,
            [
                &[("category", "'work'")],
                // The key of a tag deleted since.
                &[("category", "'old-clients'")],
                &[("category", "'unknown'")],
                &[],
            ],
        )
        .await;
        let query = MailListQuery {
            tagged: true,
            ..all()
        };
        assert_eq!(found(&store, query.clone()).await, [work, deleted]);
        let both = MailListQuery {
            tags: vec![TagFilter::Untagged],
            ..query
        };
        assert!(found(&store, both).await.is_empty());
    }

    #[tokio::test]
    async fn sort_failed_keeps_the_mails_claude_was_asked_about_in_vain() {
        let (store, _dir, a) = one_account().await;
        let [refused, truncated, over_budget, rejected, failed] = mails(
            &store,
            a,
            [
                &[("ai_outcome", "'refused'"), ("category", "'unknown'")],
                &[("ai_outcome", "'truncated'"), ("category", "'unknown'")],
                &[("ai_outcome", "'over_budget'")],
                &[("ai_outcome", "'rejected'")],
                &[("ai_outcome", "'failed'")],
            ],
        )
        .await;
        mails(
            &store,
            a,
            [
                &[("ai_outcome", "'classified'"), ("category", "'work'")],
                &[("ai_outcome", "'adopted'"), ("category", "'work'")],
                // Too old to be asked about.
                &[("ai_outcome", "'not_asked'")],
                // Failed, then tagged from the mailbox.
                &[("ai_outcome", "'failed'"), ("category", "'work'")],
                &[],
            ],
        )
        .await;
        let query = MailListQuery {
            sort_failed: true,
            ..all()
        };
        assert_eq!(
            found(&store, query).await,
            [refused, truncated, over_budget, rejected, failed]
        );
    }

    #[tokio::test]
    async fn the_filters_of_home_narrow_each_other() {
        let (store, _dir, a) = one_account().await;
        let [phishing, _, failed, _, _] = mails(
            &store,
            a,
            [
                &[("is_phishing", "1"), ("is_read", "0")],
                &[("is_phishing", "1"), ("is_read", "1")],
                &[("ai_outcome", "'failed'"), ("is_read", "0")],
                &[("ai_outcome", "'failed'"), ("is_read", "1")],
                &[
                    ("ai_outcome", "'failed'"),
                    ("is_read", "0"),
                    ("location", "'archive'"),
                ],
            ],
        )
        .await;
        let unread = MailListQuery {
            locations: vec![Location::Inbox],
            unread: true,
            ..all()
        };
        let query = MailListQuery {
            phishing: true,
            ..unread.clone()
        };
        assert_eq!(found(&store, query).await, [phishing]);
        let query = MailListQuery {
            sort_failed: true,
            hide_spam: true,
            ..unread
        };
        assert_eq!(found(&store, query).await, [failed]);
    }

    async fn counts(store: &Store, query: &MailListQuery) -> MailCounts {
        store.counts(query, &window()).await.unwrap()
    }

    fn count(key: Option<&str>, count: u64) -> TagCount {
        TagCount {
            tag: key.map(|key| TagKey::from_stored(key).unwrap()),
            count,
        }
    }

    #[tokio::test]
    async fn counts_go_by_tag_most_mails_first_then_by_key() {
        let (store, _dir, a) = one_account().await;
        mails(
            &store,
            a,
            [
                &[("category", "'work'")],
                &[("category", "'newsletter'")],
                &[("category", "'newsletter'")],
                &[("category", "'important'")],
                // The key of a tag deleted since.
                &[("category", "'old-clients'")],
                // Both have no tag for the user.
                &[],
                &[("category", "'unknown'")],
            ],
        )
        .await;
        assert_eq!(
            counts(&store, &all()).await,
            MailCounts {
                total: 7,
                tags: vec![
                    count(None, 2),
                    count(Some("newsletter"), 2),
                    count(Some("important"), 1),
                    count(Some("old-clients"), 1),
                    count(Some("work"), 1),
                ],
            }
        );
    }

    #[tokio::test]
    async fn counting_no_mail_gives_nothing() {
        let (store, _dir, _) = one_account().await;
        assert_eq!(counts(&store, &all()).await, MailCounts::default());
    }

    /// The number shown is the number the list then holds, for every filter
    /// and whatever the size of the page.
    #[tokio::test]
    async fn counts_agree_with_the_list_for_every_filter() {
        let (store, _dir, a) = one_account().await;
        let gone_at = "'2026-12-08T09:00:00.000Z'";
        mails(
            &store,
            a,
            [
                &[("category", "'work'"), ("is_read", "0")],
                &[("category", "'spam'"), ("location", "'junk'")],
                &[("category", "'work'"), ("is_phishing", "1")],
                &[("ai_outcome", "'failed'"), ("locked", "1")],
                &[("gone_since", gone_at)],
                &[("location", "'folder'"), ("folder_path", "'Clients/Acme'")],
                &[("received_at", "'2026-12-08T10:00:00.000Z'")],
                &[
                    ("location", "'archive'"),
                    ("category", "'personal'"),
                    ("thread_id", "'t1'"),
                ],
                &[("sender", "'news@example.test'"), ("is_read", "0")],
                &[("sender", "'news@example.test'"), ("location", "'junk'")],
                &[("left_out", "1")],
                &[("subject", "'Facture'"), ("sender", "'shop@example.test'")],
                &[("subject", "'Facture'"), ("location", "'trash'")],
            ],
        )
        .await;
        mute(&store, a, "t1").await;
        // Before every mail: a page from there is empty, the count is not.
        let before = Some(MailPosition {
            received_at: DateTime::UNIX_EPOCH,
            id: MailId::new(1),
        });
        assert_eq!(
            page(&store, MailListQuery { before, ..all() }).await.items,
            []
        );
        let queries = [
            all(),
            MailListQuery { before, ..all() },
            MailListQuery {
                locations: vec![Location::Inbox, Location::Junk],
                ..all()
            },
            in_folders(vec![folder(a, "clients")]),
            MailListQuery {
                accounts: vec![AccountId::new(a)],
                ..all()
            },
            MailListQuery {
                tags: vec![tag("work"), TagFilter::Untagged],
                ..all()
            },
            MailListQuery {
                unread: true,
                ..all()
            },
            MailListQuery {
                locked: true,
                ..all()
            },
            MailListQuery {
                muted: true,
                ..all()
            },
            MailListQuery {
                gone: true,
                ..all()
            },
            MailListQuery {
                hide_spam: true,
                ..all()
            },
            MailListQuery {
                phishing: true,
                ..all()
            },
            MailListQuery {
                tagged: true,
                ..all()
            },
            MailListQuery {
                sort_failed: true,
                ..all()
            },
            MailListQuery {
                left_out: Some(false),
                ..all()
            },
            MailListQuery {
                sender: Some(address("news@example.test")),
                ..all()
            },
            MailListQuery {
                from: texts(["shop", "news"]),
                ..all()
            },
            MailListQuery {
                text: texts(["facture"]),
                ..all()
            },
            MailListQuery {
                since: Some(at(10)),
                ..all()
            },
            MailListQuery {
                until: Some(at(10)),
                ..all()
            },
        ];
        for query in queries {
            let counted = counts(&store, &query).await;
            assert!(counted.total > 0, "{query:?}");
            assert_eq!(
                counted.tags.iter().map(|tag| tag.count).sum::<u64>(),
                counted.total
            );
            let listed = page(
                &store,
                MailListQuery {
                    limit: 1,
                    ..query.clone()
                },
            )
            .await;
            assert_eq!(counted.total, listed.total, "{query:?}");
            // The senders are those of the same mails.
            let mut expected = std::collections::BTreeMap::new();
            let whole = MailListQuery {
                before: None,
                ..query.clone()
            };
            for mail in page(&store, whole).await.items {
                if let Some(sender) = mail.sender {
                    *expected.entry(sender.as_str().to_owned()).or_insert(0) += 1;
                }
            }
            let senders: std::collections::BTreeMap<String, u64> = senders(&store, &query)
                .await
                .into_iter()
                .map(|sender| (sender.address.as_str().to_owned(), sender.count))
                .collect();
            assert_eq!(senders, expected, "{query:?}");
        }
    }

    const NOTHING: [i64; 0] = [];

    fn texts<const N: usize>(raw: [&str; N]) -> Vec<SearchText> {
        raw.map(|raw| SearchText::parse(raw).unwrap()).to_vec()
    }

    fn text(raw: &str) -> MailListQuery {
        MailListQuery {
            text: texts([raw]),
            ..all()
        }
    }

    fn from<const N: usize>(raw: [&str; N]) -> MailListQuery {
        MailListQuery {
            from: texts(raw),
            ..all()
        }
    }

    #[tokio::test]
    async fn text_ignores_accents_and_case_and_takes_the_start_of_a_word() {
        let (store, _dir, a) = one_account().await;
        let [accented, plain] = mails(
            &store,
            a,
            [
                &[("subject", "'Relevé de FACTURE'")],
                &[("subject", "'releve'")],
            ],
        )
        .await;
        for raw in ["releve", "RELEVÉ", "rel", "rele\u{301}ve"] {
            assert_eq!(found(&store, text(raw)).await, [accented, plain], "{raw}");
        }
        assert_eq!(found(&store, text("fact")).await, [accented]);
        assert_eq!(found(&store, text("acture")).await, NOTHING);
    }

    #[tokio::test]
    async fn text_looks_in_every_column_and_wants_every_word() {
        let (store, _dir, a) = one_account().await;
        let [subject, sender, name, body, summary, two] = mails(
            &store,
            a,
            [
                &[("subject", "'pelican'")],
                &[("sender", "'pelican@example.test'")],
                &[("sender_name", "'Pelican'")],
                &[("body", "'a pelican here'")],
                &[("summary", "'About a pelican'")],
                &[("subject", "'pelican'"), ("body", "'the heron'")],
            ],
        )
        .await;
        assert_eq!(
            found(&store, text("pelican")).await,
            [subject, sender, name, body, summary, two]
        );
        assert_eq!(found(&store, text("heron pelican")).await, [two]);
        let narrowed = MailListQuery {
            text: texts(["pelican", "heron"]),
            ..all()
        };
        assert_eq!(found(&store, narrowed).await, [two]);
    }

    #[tokio::test]
    async fn punctuation_in_a_word_wants_its_parts_in_a_row() {
        let (store, _dir, a) = one_account().await;
        let [row, _] = mails(
            &store,
            a,
            [
                &[("subject", "'Relevé d''août'")],
                &[("subject", "'août d''abord'")],
            ],
        )
        .await;
        assert_eq!(found(&store, text("d'aout")).await, [row]);
    }

    /// What FTS5 would read as an operator, a column or the end of a string.
    #[tokio::test]
    async fn the_syntax_of_the_index_is_plain_text() {
        let (store, _dir, a) = one_account().await;
        let [odd, _, _] = mails(
            &store,
            a,
            [
                &[("subject", "'this or that, near x: a b'")],
                &[("subject", "'this'")],
                &[("subject", "'that'")],
            ],
        )
        .await;
        for raw in [
            "this OR that",
            "NEAR(x) this",
            "this* that*",
            "a\"b",
            "\"this \"or",
            "a\0b",
            "(this) ^that",
        ] {
            assert_eq!(found(&store, text(raw)).await, [odd], "{raw:?}");
        }
        assert_eq!(found(&store, text("subject:this")).await, NOTHING);
        assert_eq!(found(&store, text("this NOT that")).await, NOTHING);
    }

    #[tokio::test]
    async fn from_looks_at_the_name_and_the_address_only() {
        let (store, _dir, a) = one_account().await;
        let [jean, helene, _, _] = mails(
            &store,
            a,
            [
                &[
                    ("sender", "'jean.dupont@agency.example'"),
                    ("sender_name", "'Jean Dupont'"),
                ],
                &[
                    ("sender", "'contact@shop.example'"),
                    ("sender_name", "'Hélène Martin'"),
                ],
                &[
                    ("subject", "'Jean Dupont'"),
                    ("body", "'agency, Hélène'"),
                    ("summary", "'agency'"),
                    ("sender", "'other@example.test'"),
                ],
                &[("sender", "NULL"), ("subject", "'agency'")],
            ],
        )
        .await;
        for raw in [
            "agency",
            "Dupont Jean",
            "dupont agency",
            "jean.dupont@agency.example",
            "@agency.example",
        ] {
            assert_eq!(found(&store, from([raw])).await, [jean], "{raw}");
        }
        assert_eq!(found(&store, from(["helene"])).await, [helene]);
        // Its sender has the first word only, its body the second.
        assert_eq!(found(&store, from(["other agency"])).await, NOTHING);
        // Not in the middle of a word.
        assert_eq!(found(&store, from(["gency"])).await, NOTHING);
        assert_eq!(
            found(&store, from(["agency", "helene"])).await,
            [jean, helene]
        );
        let both = MailListQuery {
            text: texts(["martin"]),
            ..from(["agency", "helene"])
        };
        assert_eq!(found(&store, both).await, [helene]);
    }

    #[tokio::test]
    async fn a_search_does_not_change_the_places() {
        let (store, _dir, a) = one_account().await;
        let shop = ("sender", "'shop@example.test'");
        let [inbox, trash, _, _] = mails(
            &store,
            a,
            [
                &[shop],
                &[shop, ("location", "'trash'")],
                &[shop, ("location", "'sent'")],
                &[shop, ("location", "'junk'")],
            ],
        )
        .await;
        for query in [text("shop"), from(["shop"])] {
            assert_eq!(found(&store, query.clone()).await, [inbox]);
            let locations = vec![Location::Trash];
            let asked = MailListQuery { locations, ..query };
            assert_eq!(found(&store, asked).await, [trash]);
        }
    }

    /// The index is read once for each word: the same one a hundred times
    /// would take seconds on a large mailbox.
    #[test]
    fn a_word_typed_twice_is_searched_once() {
        assert_eq!(
            every_word(&texts(["Été a été", "A b"])),
            r#""Été"* AND "a"* AND "b"*"#
        );
        assert_eq!(
            any_sender(&texts(["a a", "a"])),
            r#"{sender sender_name} : ("a"*) OR {sender sender_name} : ("a"*)"#
        );
    }

    #[tokio::test]
    async fn sender_and_from_widen_together() {
        let (store, _dir, a) = one_account().await;
        let [news, shop, _] = mails(
            &store,
            a,
            [
                &[("sender", "'news@example.test'")],
                &[("sender", "'info@shop.example'")],
                &[("sender", "'other-news@example.test'")],
            ],
        )
        .await;
        let query = MailListQuery {
            sender: Some(address("news@example.test")),
            ..from(["shop"])
        };
        assert_eq!(found(&store, query.clone()).await, [news, shop]);
        // The group still narrows the rest.
        let unread = MailListQuery {
            unread: true,
            ..query
        };
        assert_eq!(found(&store, unread).await, NOTHING);
    }

    #[tokio::test]
    async fn a_summary_written_later_is_found() {
        let (store, _dir, a) = one_account().await;
        let [id] = mails(&store, a, [&[("summary", "'old words'")]]).await;
        sqlx::query("UPDATE mails SET summary = 'pelican' WHERE id = ?")
            .bind(id)
            .execute(store.write())
            .await
            .unwrap();
        assert_eq!(found(&store, text("pelican")).await, [id]);
        assert_eq!(found(&store, text("old")).await, NOTHING);
    }

    #[tokio::test]
    async fn the_largest_search_runs() {
        let (store, _dir, a) = one_account().await;
        let [id] = mails(&store, a, [&[("sender", "'a@example.test'")]]).await;
        let longest = ["a"; SearchText::MAX_CHARS / 2].join(" ");
        let many = vec![SearchText::parse(&longest).unwrap(); ports::SEARCH_TEXTS_MAX];
        let query = MailListQuery {
            from: many.clone(),
            text: many,
            ..all()
        };
        assert_eq!(found(&store, query).await, [id]);
    }

    fn address(raw: &str) -> EmailAddress {
        EmailAddress::parse(raw).unwrap()
    }

    async fn senders(store: &Store, query: &MailListQuery) -> Vec<SenderCount> {
        store.senders(query, &window()).await.unwrap()
    }

    fn sender(raw: &str, name: Option<&str>, count: u64) -> SenderCount {
        SenderCount {
            address: address(raw),
            name: name.map(str::to_owned),
            count,
        }
    }

    #[tokio::test]
    async fn sender_keeps_only_the_mails_of_that_address() {
        let (store, _dir, a) = one_account().await;
        let [news, _, _] = mails(
            &store,
            a,
            [
                &[("sender", "'news@example.test'")],
                &[("sender", "'other-news@example.test'")],
                &[("sender", "NULL")],
            ],
        )
        .await;
        let query = MailListQuery {
            sender: Some(address("News@Example.test")),
            ..all()
        };
        assert_eq!(found(&store, query).await, [news]);
    }

    #[tokio::test]
    async fn senders_go_most_mails_first_then_by_address_up_to_the_limit() {
        let (store, _dir, a) = one_account().await;
        mails(
            &store,
            a,
            [
                &[("sender", "'c@example.test'")],
                &[("sender", "'b@example.test'")],
                &[("sender", "'a@example.test'")],
                &[("sender", "'c@example.test'")],
                &[("sender", "NULL")],
                &[("sender", "'not an address'")],
            ],
        )
        .await;
        let addresses = |found: Vec<SenderCount>| -> Vec<(String, u64)> {
            found
                .into_iter()
                .map(|one| (one.address.as_str().to_owned(), one.count))
                .collect()
        };
        let expected = [
            ("c@example.test".to_owned(), 2),
            ("a@example.test".to_owned(), 1),
            ("b@example.test".to_owned(), 1),
        ];
        assert_eq!(addresses(senders(&store, &all()).await), expected);
        let two = MailListQuery { limit: 2, ..all() };
        assert_eq!(addresses(senders(&store, &two).await), expected[..2]);
    }

    /// Stored out of order: the newest is by reception, not by id, and only
    /// among the mails that match.
    #[tokio::test]
    async fn a_sender_has_the_name_of_its_newest_mail_that_matches() {
        let (store, _dir, a) = one_account().await;
        let named = |name, at| {
            [
                ("sender", "'news@example.test'"),
                ("sender_name", name),
                ("received_at", at),
            ]
        };
        mails(
            &store,
            a,
            [
                &named("'Middle'", "'2026-12-08T09:00:00.000Z'"),
                &named("'Newest'", "'2026-12-08T11:00:00.000Z'"),
                &named("'Oldest'", "'2026-12-08T08:00:00.000Z'"),
                &[
                    ("sender", "'blank@example.test'"),
                    ("sender_name", "' '"),
                    ("received_at", "'2026-12-08T09:00:00.000Z'"),
                ],
            ],
        )
        .await;
        let until = |hour| MailListQuery {
            until: Some(at(hour)),
            ..all()
        };
        assert_eq!(
            senders(&store, &until(12)).await,
            [
                sender("news@example.test", Some("Newest"), 3),
                sender("blank@example.test", None, 1),
            ]
        );
        assert_eq!(
            senders(&store, &until(10)).await[0],
            sender("news@example.test", Some("Middle"), 2)
        );
    }

    #[tokio::test]
    async fn the_senders_of_an_account_being_removed_do_not_show() {
        let (store, _dir, a) = one_account().await;
        mails(&store, a, [&[("sender", "'news@example.test'")]]).await;
        assert_eq!(senders(&store, &all()).await.len(), 1);
        sqlx::query("UPDATE accounts SET removing_at = '2026-12-08T09:00:00.000Z'")
            .execute(store.write())
            .await
            .unwrap();
        assert_eq!(senders(&store, &all()).await, []);
    }

    #[tokio::test]
    async fn since_is_included_and_until_is_not() {
        let (store, _dir, a) = one_account().await;
        let [_, nine, _] = mails(
            &store,
            a,
            [
                &[("received_at", "'2026-12-08T08:59:59.999Z'")],
                &[("received_at", "'2026-12-08T09:00:00.000Z'")],
                &[("received_at", "'2026-12-08T10:00:00.000Z'")],
            ],
        )
        .await;
        let query = MailListQuery {
            since: Some(at(9)),
            until: Some(at(10)),
            ..all()
        };
        assert_eq!(found(&store, query).await, [nine]);
    }

    #[tokio::test]
    async fn pages_neither_lose_nor_repeat_a_mail() {
        let (store, _dir, a) = one_account().await;
        let nine: &[(&str, &str)] = &[("received_at", "'2026-12-08T09:00:00.000Z'")];
        let ten: &[(&str, &str)] = &[("received_at", "'2026-12-08T10:00:00.000Z'")];
        // Three at the same millisecond, across two pages; the latest id
        // is not the latest mail.
        let [t1, n1, n2, n3, t2] = mails(&store, a, [ten, nine, nine, nine, ten]).await;
        let ids =
            |page: &MailListPage| -> Vec<i64> { page.items.iter().map(|m| m.id.get()).collect() };
        let query = |before| MailListQuery {
            before,
            limit: 3,
            ..all()
        };
        let first = page(&store, query(None)).await;
        assert_eq!((ids(&first), first.total), (vec![t2, t1, n3], 5));
        // A mail that arrives meanwhile does not shift the next page.
        mails(
            &store,
            a,
            [&[("received_at", "'2026-12-08T11:00:00.000Z'")]],
        )
        .await;
        let second = page(&store, query(first.next)).await;
        assert_eq!((ids(&second), second.total), (vec![n2, n1], 6));
        assert_eq!(second.next, None);
    }

    #[tokio::test]
    async fn a_full_last_page_has_no_next() {
        let (store, _dir, a) = one_account().await;
        mails(&store, a, [&[], &[]]).await;
        let query = MailListQuery { limit: 2, ..all() };
        let page = page(&store, query).await;
        assert_eq!((page.items.len(), page.next), (2, None));
    }

    #[tokio::test]
    async fn an_account_being_removed_does_not_show() {
        let (store, _dir, a) = one_account().await;
        mails(
            &store,
            a,
            [&[("location", "'folder'"), ("folder_path", "'Clients'")]],
        )
        .await;
        sqlx::query("UPDATE accounts SET removing_at = '2026-12-08T09:00:00.000Z'")
            .execute(store.write())
            .await
            .unwrap();
        assert!(found(&store, all()).await.is_empty());
        let named = in_folders(vec![folder(a, "Clients")]);
        assert!(found(&store, named).await.is_empty());
        assert_eq!(store.folders().await.unwrap(), []);
    }

    #[tokio::test]
    async fn a_listed_mail_carries_what_a_row_shows() {
        let (store, _dir, a) = one_account().await;
        // 201 characters of two bytes: the cut counts characters.
        let body = format!("'{}'", "é".repeat(201));
        let [id] = mails(
            &store,
            a,
            [&[
                ("received_at", "'2026-12-08T09:00:00.000Z'"),
                ("sender", "'sender@example.test'"),
                ("sender_name", "'Sender'"),
                ("recipients", "'[\"alice@example.test\"]'"),
                ("subject", "'Hello'"),
                ("body", &body),
                ("location", "'folder'"),
                ("folder_path", "'Clients/Acme'"),
                ("source", "'sent'"),
                ("is_read", "0"),
                ("locked", "1"),
                ("gone_since", "'2026-12-08T10:00:00.000Z'"),
                ("category", "'work'"),
                ("is_phishing", "1"),
                ("summary", "'A summary'"),
            ]],
        )
        .await;
        assert_eq!(
            page(&store, all()).await.items,
            [MailSummary {
                id: MailId::new(id),
                account: AccountId::new(a),
                received_at: at(9),
                sender: Some(EmailAddress::parse("sender@example.test").unwrap()),
                sender_name: Some("Sender".into()),
                recipients: vec![EmailAddress::parse("alice@example.test").unwrap()],
                subject: "Hello".into(),
                location: Location::Folder(FolderPath::parse("Clients/Acme").unwrap()),
                sent: true,
                category: Some(Category::Tag(TagKey::from_stored("work").unwrap())),
                is_phishing: true,
                is_read: Some(false),
                locked: true,
                muted: false,
                gone: true,
                spam_confirmed: false,
                left_out: false,
                to_reply: false,
                waiting: false,
                summary: Some("A summary".into()),
                preview: "é".repeat(200),
            }]
        );
    }

    #[tokio::test]
    async fn a_mail_with_nothing_known_is_listed_too() {
        let (store, _dir, a) = one_account().await;
        mails(&store, a, [&[], &[("category", "'unknown'")]]).await;
        let items = page(&store, all()).await.items;
        assert_eq!(items[0].category, Some(Category::Unknown));
        let bare = &items[1];
        assert_eq!((&bare.sender, &bare.category), (&None, &None));
        assert_eq!((bare.is_read, bare.preview.as_str()), (None, ""));
        assert!(!bare.sent && !bare.locked && !bare.gone && !bare.is_phishing);
    }

    #[tokio::test]
    async fn folders_are_listed_once_by_account_then_path() {
        let (store, _dir, a) = one_account().await;
        let b = account(store.write(), "imap", "bob@example.test")
            .await
            .unwrap();
        let gone = [
            ("location", "'folder'"),
            ("folder_path", "'Old'"),
            ("gone_since", "'2026-12-08T09:00:00.000Z'"),
        ];
        let filed = |path: &'static str| [("location", "'folder'"), ("folder_path", path)];
        mails(&store, b, [&filed("'Clients'")]).await;
        mails(
            &store,
            a,
            [
                &filed("'Trips'"),
                &filed("'Clients/Acme'"),
                &filed("'Trips'"),
                &gone,
                &[("location", "'inbox'")],
            ],
        )
        .await;
        let listed: Vec<(i64, String)> = store
            .folders()
            .await
            .unwrap()
            .into_iter()
            .map(|f| (f.account.get(), f.path.to_path_string()))
            .collect();
        assert_eq!(
            listed,
            [
                (a, "Clients/Acme".to_owned()),
                (a, "Trips".to_owned()),
                (b, "Clients".to_owned())
            ]
        );
    }

    /// Each group that widens stays narrowed by the other filters, whichever
    /// of its values a mail matches.
    #[tokio::test]
    async fn a_group_that_widens_is_narrowed_by_the_others() {
        let (store, _dir, a) = one_account().await;
        let read = ("is_read", "1");
        let unread = ("is_read", "0");
        let work = ("category", "'work'");
        let filed = [("location", "'folder'"), ("folder_path", "'Clients'")];
        let trash = ("location", "'trash'");
        let [inbox, _, trashed, _, in_folder, _] = mails(
            &store,
            a,
            [
                &[unread, work],
                &[read, work],
                &[unread, trash],
                &[read, trash],
                &[unread, filed[0], filed[1]],
                &[read, filed[0], filed[1]],
            ],
        )
        .await;
        let places = MailListQuery {
            locations: vec![Location::Inbox, Location::Trash],
            folders: vec![folder(a, "Clients")],
            unread: true,
            ..all()
        };
        assert_eq!(found(&store, places).await, [inbox, trashed, in_folder]);
        let tags = MailListQuery {
            tags: vec![tag("work"), TagFilter::Untagged],
            unread: true,
            ..all()
        };
        assert_eq!(found(&store, tags).await, [inbox, in_folder]);
    }

    #[tokio::test]
    async fn a_folder_whose_mails_are_all_gone_still_finds_them() {
        let (store, _dir, a) = one_account().await;
        let [gone] = mails(
            &store,
            a,
            [&[
                ("location", "'folder'"),
                ("folder_path", "'Clients'"),
                ("gone_since", "'2026-12-08T09:00:00.000Z'"),
            ]],
        )
        .await;
        let query = in_folders(vec![folder(a, "Clients")]);
        assert_eq!(found(&store, query).await, [gone]);
    }

    /// Rows stored before an address rule changed must not hide the list.
    #[tokio::test]
    async fn a_stored_address_that_does_not_parse_is_left_out() {
        let (store, _dir, a) = one_account().await;
        mails(
            &store,
            a,
            [&[
                ("sender", "'not an address'"),
                ("recipients", "'[\"nobody\", \"alice@example.test\"]'"),
            ]],
        )
        .await;
        let mail = &page(&store, all()).await.items[0];
        assert_eq!(mail.sender, None);
        assert_eq!(
            mail.recipients,
            [EmailAddress::parse("alice@example.test").unwrap()]
        );
    }

    /// The list is read again at each change of a mail. A mail left out
    /// must not be read: its row holds its body.
    #[tokio::test]
    async fn whatever_the_filters_only_the_page_is_read_from_the_table() {
        let (store, _dir, a) = one_account().await;
        let folders = BTreeSet::from([(a, "Clients".to_owned())]);
        let everything = MailListQuery {
            locations: vec![Location::Inbox, Location::Trash],
            folders: vec![folder(a, "Clients")],
            accounts: vec![AccountId::new(a)],
            tags: vec![tag("work"), TagFilter::Untagged],
            unread: true,
            locked: true,
            muted: false,
            gone: true,
            hide_spam: true,
            phishing: true,
            tagged: true,
            sort_failed: true,
            left_out: Some(false),
            sender: Some(address("news@example.test")),
            since: Some(at(9)),
            until: Some(at(10)),
            before: Some(MailPosition {
                received_at: at(9),
                id: MailId::new(1),
            }),
            ..all()
        };
        let inbox = MailListQuery {
            locations: vec![Location::Inbox],
            hide_spam: true,
            ..all()
        };
        let muted = MailListQuery {
            muted: true,
            ..everything.clone()
        };
        let searched = MailListQuery {
            from: texts(["news", "shop"]),
            text: texts(["facture", "edf"]),
            ..everything.clone()
        };
        let to_reply = MailListQuery {
            to_reply: true,
            ..everything.clone()
        };
        let waiting = MailListQuery {
            waiting: true,
            ..all()
        };
        for query in [inbox, all(), everything, muted, searched, to_reply, waiting] {
            for (sql, is_page) in [
                (count_query(&query, &folders, &window()), false),
                (tag_counts_query(&query, &folders, &window()), false),
                (page_query(&query, &folders, &window()), true),
                (senders_query(&query, &folders, &window()), true),
            ] {
                let plan: Vec<(i64, i64, i64, String)> =
                    sqlx::query_as(&format!("EXPLAIN QUERY PLAN {}", sql.sql()))
                        .fetch_all(store.read())
                        .await
                        .unwrap();
                // How the plan reaches `mails`, each time it does.
                let reads: Vec<&str> = plan
                    .iter()
                    .map(|step| step.3.as_str())
                    .filter(|step| step.contains(" mails "))
                    .collect();
                let (filtered, rows): (Vec<&str>, Vec<&str>) = reads
                    .iter()
                    .partition(|step| step.contains("USING COVERING INDEX mails_list"));
                assert_eq!(filtered.len(), 1, "{plan:?}");
                // The muted conversations are looked up in the index of the
                // threads, alone.
                let by_thread: Vec<&str> = plan
                    .iter()
                    .map(|step| step.3.as_str())
                    .filter(|step| step.contains(" mail ") || step.ends_with(" mail"))
                    .collect();
                assert_eq!(by_thread.len(), usize::from(query.muted), "{plan:?}");
                // A filter takes its candidates from their own index; the
                // columns of a page look at each of its mails alone.
                let asking: Vec<&str> = plan
                    .iter()
                    .map(|step| step.3.as_str())
                    .filter(|step| step.contains(" asking "))
                    .collect();
                let mut expected = Vec::new();
                if query.to_reply {
                    expected.push("INDEX mails_to_reply (received_at>");
                }
                if query.waiting {
                    expected.push("INDEX mails_waiting (received_at>");
                }
                if sql.sql().contains(" AS waiting") {
                    expected.extend(["PRIMARY KEY (rowid=?)"; 2]);
                }
                assert_eq!(asking.len(), expected.len(), "{plan:?}");
                for read in expected {
                    assert!(asking.iter().any(|step| step.contains(read)), "{plan:?}");
                }
                let followers = plan.iter().filter(|step| step.3.contains(" follower "));
                for step in followers {
                    assert!(
                        step.3.contains(
                            "INDEX mails_thread (account_id=? AND thread_id=? AND received_at>"
                        ),
                        "{plan:?}"
                    );
                }
                let covered = |step: &&str| step.contains("USING COVERING INDEX mails_thread");
                assert!(by_thread.iter().all(covered), "{plan:?}");
                let by_id = ["SEARCH mails USING INTEGER PRIMARY KEY (rowid=?)"];
                assert_eq!(rows, if is_page { &by_id[..] } else { &[] }, "{plan:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_folder_with_thousands_of_subfolders_is_listed() {
        let (store, _dir, a) = one_account().await;
        sqlx::query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000) \
             INSERT INTO mails (account_id, provider_id, received_at, location, folder_path, source) \
             SELECT ?, 'p' || i, '2026-12-08T09:00:00.000Z', 'folder', 'Clients/' || i, 'inbox' FROM n",
        )
        .bind(a)
        .execute(store.write())
        .await
        .unwrap();
        let query = in_folders(vec![folder(a, "Clients")]);
        assert_eq!(page(&store, query).await.total, 3000);
    }

    #[tokio::test]
    async fn a_detail_carries_every_field() {
        let (store, _dir, a) = one_account().await;
        let [_, id] = mails(
            &store,
            a,
            [
                &[],
                &[
                    ("received_at", "'2026-12-08T09:00:00.000Z'"),
                    ("sender", "'sender@example.test'"),
                    ("sender_name", "'Sender'"),
                    ("recipients", "'[\"alice@example.test\"]'"),
                    ("subject", "'Hello'"),
                    ("location", "'folder'"),
                    ("folder_path", "'Clients/Acme'"),
                    ("category", "'work'"),
                    ("is_phishing", "1"),
                    ("is_read", "0"),
                    ("locked", "1"),
                    ("summary", "'A summary'"),
                    ("body", "'Hello Alice'"),
                    ("dmarc_passed", "1"),
                    ("reason", "'A reason'"),
                ],
            ],
        )
        .await;
        let found = store
            .detail(MailId::new(id), &window())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            found,
            MailDetail {
                mail: MailSummary {
                    id: MailId::new(id),
                    account: AccountId::new(a),
                    received_at: at(9),
                    sender: Some(EmailAddress::parse("sender@example.test").unwrap()),
                    sender_name: Some("Sender".into()),
                    recipients: vec![EmailAddress::parse("alice@example.test").unwrap()],
                    subject: "Hello".into(),
                    location: Location::Folder(FolderPath::parse("Clients/Acme").unwrap()),
                    sent: false,
                    category: Some(Category::Tag(TagKey::from_stored("work").unwrap())),
                    is_phishing: true,
                    is_read: Some(false),
                    locked: true,
                    muted: false,
                    gone: false,
                    spam_confirmed: false,
                    left_out: false,
                    to_reply: false,
                    waiting: false,
                    summary: Some("A summary".into()),
                    preview: "Hello Alice".into(),
                },
                authenticated: true,
                reason: Some("A reason".into()),
                gone_since: None,
                text: Some("Hello Alice".into()),
                seen_in_junk: false,
                corrected: None,
                review: None,
            }
        );
    }

    #[tokio::test]
    async fn a_detail_tells_a_missing_text_a_gone_mail_and_a_rescue() {
        let (store, _dir, a) = one_account().await;
        let [bare, gone, rescued] = mails(
            &store,
            a,
            [
                &[],
                &[("gone_since", "'2026-12-08T10:00:00.000Z'")],
                &[
                    ("source", "'junk'"),
                    ("review", "'rescued'"),
                    ("review_at", "'2026-12-08T10:00:00.000Z'"),
                ],
            ],
        )
        .await;
        let detail = async |id| {
            store
                .detail(MailId::new(id), &window())
                .await
                .unwrap()
                .unwrap()
        };

        let bare = detail(bare).await;
        assert_eq!((bare.text, bare.authenticated), (None, false));
        assert_eq!((bare.seen_in_junk, bare.review), (false, None));
        let gone = detail(gone).await;
        assert_eq!((gone.gone_since, gone.mail.gone), (Some(at(10)), true));
        let rescued = detail(rescued).await;
        assert_eq!(
            (rescued.seen_in_junk, rescued.review),
            (true, Some(Review::Rescued))
        );
    }

    #[tokio::test]
    async fn a_detail_with_an_invalid_gone_time_is_an_error() {
        let (store, _dir, a) = one_account().await;
        let [id] = mails(&store, a, [&[("gone_since", "'not a date'")]]).await;
        assert!(store.detail(MailId::new(id), &window()).await.is_err());
    }

    #[tokio::test]
    async fn no_detail_for_an_unknown_mail_or_a_removed_account() {
        let (store, _dir, a) = one_account().await;
        let [id] = mails(&store, a, [&[]]).await;
        assert_eq!(
            store.detail(MailId::new(id + 1), &window()).await.unwrap(),
            None
        );
        assert!(
            store
                .detail(MailId::new(id), &window())
                .await
                .unwrap()
                .is_some()
        );
        sqlx::query("UPDATE accounts SET removing_at = '2026-12-08T09:00:00.000Z'")
            .execute(store.write())
            .await
            .unwrap();
        assert_eq!(
            store.detail(MailId::new(id), &window()).await.unwrap(),
            None
        );
    }

    /// The ids of the conversation of a mail, in order, and its total.
    async fn thread(store: &Store, id: i64) -> (Vec<i64>, u64) {
        let read = store.conversation(MailId::new(id), &window()).await;
        let read = read.unwrap().unwrap();
        (read.mails.iter().map(|m| m.id.get()).collect(), read.total)
    }

    #[tokio::test]
    async fn a_conversation_goes_from_the_oldest_to_the_newest_without_the_trash() {
        let (store, _dir, a) = one_account().await;
        let day = |at: &'static str| ("received_at", at);
        let trash = ("location", "'trash'");
        let [late, first, sent, junk, thrown, _other] = mails(
            &store,
            a,
            [
                &[T1, day("'2026-12-05T09:00:00.000Z'")],
                &[
                    T1,
                    day("'2026-12-01T09:00:00.000Z'"),
                    ("location", "'archive'"),
                ],
                &[T1, day("'2026-12-02T09:00:00.000Z'"), SOURCE, SENT],
                &[
                    T1,
                    day("'2026-12-05T09:00:00.000Z'"),
                    ("location", "'junk'"),
                ],
                &[T1, day("'2026-12-04T09:00:00.000Z'"), trash],
                &[("thread_id", "'t2'")],
            ],
        )
        .await;
        for asked in [late, first, sent] {
            assert_eq!(
                thread(&store, asked).await,
                (vec![first, sent, late, junk], 4)
            );
        }
        // The one asked for shows, even thrown away.
        assert_eq!(
            thread(&store, thrown).await,
            (vec![first, sent, thrown, late, junk], 5)
        );
    }

    #[tokio::test]
    async fn a_conversation_is_of_one_account_and_a_mail_without_a_thread_is_alone() {
        let (store, _dir, a) = one_account().await;
        let b = account(store.write(), "outlook", "carol@example.test")
            .await
            .unwrap();
        let [one, alone, _] = mails(&store, a, [&[T1], &[], &[]]).await;
        let [other] = mails(&store, b, [&[T1]]).await;
        assert_eq!(thread(&store, one).await, (vec![one], 1));
        assert_eq!(thread(&store, other).await, (vec![other], 1));
        assert_eq!(thread(&store, alone).await, (vec![alone], 1));
        let nobody = MailId::new(999);
        assert_eq!(store.conversation(nobody, &window()).await.unwrap(), None);
        sqlx::query("UPDATE accounts SET removing_at = '2026-12-08T09:00:00.000Z' WHERE id = ?")
            .bind(b)
            .execute(store.write())
            .await
            .unwrap();
        let removed = MailId::new(other);
        assert_eq!(store.conversation(removed, &window()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_long_conversation_gives_its_hundred_newest_mails() {
        let (store, _dir, a) = one_account().await;
        sqlx::query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 101) \
             INSERT INTO mails (account_id, provider_id, thread_id, received_at, location, source) \
             SELECT ?, 'p' || i, 't1', '2026-12-08T09:00:00.000Z', 'inbox', 'inbox' FROM n",
        )
        .bind(a)
        .execute(store.write())
        .await
        .unwrap();
        let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM mails ORDER BY id")
            .fetch_all(store.read())
            .await
            .unwrap();
        assert_eq!(thread(&store, ids[50]).await, (ids[1..].to_vec(), 101));
    }

    #[tokio::test]
    async fn the_mails_of_a_conversation_carry_their_states() {
        let (store, _dir, a) = one_account().await;
        let [id] = mails(&store, a, [&[T1, ASKS, ("summary", "'Invented'")]]).await;
        let read = store.conversation(MailId::new(id), &window()).await;
        let read = read.unwrap().unwrap();
        assert!(read.mails[0].to_reply);
        assert_eq!(read.mails[0].summary.as_deref(), Some("Invented"));
    }

    #[tokio::test]
    async fn a_conversation_is_read_by_the_index_of_the_threads() {
        let (store, _dir, a) = one_account().await;
        let sql = conversation_query(MailId::new(1), &(a, Some("t1".into())), &window());
        let plan: Vec<(i64, i64, i64, String)> =
            sqlx::query_as(&format!("EXPLAIN QUERY PLAN {}", sql.sql()))
                .fetch_all(store.read())
                .await
                .unwrap();
        let reads: Vec<&str> = plan
            .iter()
            .map(|step| step.3.as_str())
            .filter(|step| step.contains(" mails "))
            .collect();
        assert_eq!(
            reads,
            ["SEARCH mails USING INDEX mails_thread (account_id=? AND thread_id=?)"],
            "{plan:?}"
        );
    }

    async fn grouped(store: &Store, query: MailListQuery) -> ConversationListPage {
        store.conversations(&query, &window()).await.unwrap()
    }

    /// The ids of the mails of each conversation of the page.
    fn chosen(page: &ConversationListPage) -> Vec<Vec<i64>> {
        let ids = |one: &ConversationSummary| one.mails.iter().map(|mail| mail.id.get()).collect();
        page.items.iter().map(ids).collect()
    }

    #[tokio::test]
    async fn a_conversation_is_listed_once_by_its_newest_mail_that_matches() {
        let (store, _dir, a) = one_account().await;
        let b = account(store.write(), "outlook", "carol@example.test")
            .await
            .unwrap();
        let hour = |at: &'static str| ("received_at", at);
        let [one, two, junk, alone, single] = mails(
            &store,
            a,
            [
                &[T1, hour("'2026-12-08T08:00:00.000Z'")],
                &[T1, hour("'2026-12-08T09:00:00.000Z'")],
                &[
                    T1,
                    hour("'2026-12-08T11:00:00.000Z'"),
                    ("location", "'junk'"),
                ],
                &[hour("'2026-12-08T10:00:00.000Z'")],
                &[hour("'2026-12-08T07:00:00.000Z'")],
            ],
        )
        .await;
        // The same thread id, in another mailbox.
        let [other] = mails(&store, b, [&[T1, hour("'2026-12-08T06:00:00.000Z'")]]).await;
        let page = grouped(&store, all()).await;
        assert_eq!(
            chosen(&page),
            [vec![alone], vec![two, one], vec![single], vec![other]]
        );
        assert_eq!((page.total, page.next), (4, None));
        // The mail in the junk is of the conversation, but was not chosen.
        let counts: Vec<u64> = page.items.iter().map(|one| one.count).collect();
        assert_eq!(counts, [1, 3, 1, 1]);
        let ids: Vec<i64> = page.items.iter().map(|item| item.id.get()).collect();
        assert_eq!(ids, [alone, one, single, other]);
        let query = MailListQuery {
            locations: vec![Location::Junk],
            ..all()
        };
        let page = grouped(&store, query).await;
        assert_eq!((chosen(&page), page.total), (vec![vec![junk]], 1));
        assert_eq!((page.items[0].id.get(), page.items[0].count), (one, 3));
    }

    #[tokio::test]
    async fn the_filters_choose_the_mails_of_a_conversation() {
        let (store, _dir, a) = one_account().await;
        let [unread, _, _] = mails(
            &store,
            a,
            [
                &[T1, ("is_read", "0")],
                &[T1, ("is_read", "1")],
                &[("thread_id", "'t2'"), ("is_read", "1")],
            ],
        )
        .await;
        let query = MailListQuery {
            unread: true,
            ..all()
        };
        let page = grouped(&store, query).await;
        assert_eq!((chosen(&page), page.total), (vec![vec![unread]], 1));
        assert_eq!(page.items[0].count, 2);
    }

    #[tokio::test]
    async fn a_folder_and_a_state_choose_the_mails_of_a_conversation() {
        let (store, _dir, a) = one_account().await;
        const OLD: (&str, &str) = ("received_at", "'2026-12-07T09:00:00.000Z'");
        const NEW: (&str, &str) = ("received_at", "'2026-12-08T09:00:00.000Z'");
        const T2: (&str, &str) = ("thread_id", "'t2'");
        let [asks, news, _, _, filed] = mails(
            &store,
            a,
            [
                &[T1, ASKS, OLD],
                &[T1, NEW],
                // The user answered this one.
                &[T2, ASKS, OLD],
                &[T2, SOURCE, SENT, NEW],
                &[
                    T1,
                    OLD,
                    ("location", "'folder'"),
                    ("folder_path", "'Clients/Acme'"),
                ],
            ],
        )
        .await;
        let page = grouped(&store, in_folders(vec![folder(a, "Clients")])).await;
        assert_eq!((chosen(&page), page.total), (vec![vec![filed]], 1));
        let to_reply = MailListQuery {
            to_reply: true,
            ..all()
        };
        let page = grouped(&store, to_reply).await;
        assert_eq!((chosen(&page), page.total), (vec![vec![asks]], 1));
        assert!(page.items[0].mails[0].to_reply);
        assert_eq!(page.items[0].count, 3);
        let inbox = MailListQuery {
            locations: vec![Location::Inbox],
            ..all()
        };
        assert_eq!(chosen(&grouped(&store, inbox).await)[0], [news, asks]);
    }

    #[tokio::test]
    async fn a_participant_is_named_once() {
        let (store, _dir, a) = one_account().await;
        let from = |address: &'static str, name: &'static str| {
            [T1, ("sender", address), ("sender_name", name)]
        };
        // Stored in this order, at the same millisecond.
        let ids = mails(
            &store,
            a,
            [
                &from("'ann@example.test'", "'Ann'"),
                &from("'ann@example.test'", "'Annie'"),
                &from("'ann@example.org'", "'Ann'"),
                &from("NULL", "'No address'"),
                &from("NULL", "NULL"),
            ],
        )
        .await;
        let page = grouped(&store, all()).await;
        assert_eq!(page.items[0].participants, ["Ann", "No address"]);
        assert_eq!(page.items[0].count, 5);
        let newest: Vec<i64> = ids.into_iter().rev().collect();
        assert_eq!(chosen(&page), [newest]);
    }

    #[tokio::test]
    async fn pages_neither_lose_nor_repeat_a_conversation() {
        let (store, _dir, a) = one_account().await;
        const NINE: (&str, &str) = ("received_at", "'2026-12-08T09:00:00.000Z'");
        const TEN: (&str, &str) = ("received_at", "'2026-12-08T10:00:00.000Z'");
        const T2: (&str, &str) = ("thread_id", "'t2'");
        const T3: (&str, &str) = ("thread_id", "'t3'");
        // The older mails of the first ones lie among those of the next page,
        // at the same millisecond.
        let [a1, b1, c1, d1, b2, a2] = mails(
            &store,
            a,
            [
                &[T1, NINE],
                &[T2, NINE],
                &[T3, NINE],
                &[NINE],
                &[T2, TEN],
                &[T1, TEN],
            ],
        )
        .await;
        let query = |before, limit| MailListQuery {
            before,
            limit,
            ..all()
        };
        let first = grouped(&store, query(None, 2)).await;
        assert_eq!(chosen(&first), [vec![a2, a1], vec![b2, b1]]);
        assert_eq!(first.total, 4);
        let position = first.next.unwrap();
        assert_eq!((position.received_at, position.id.get()), (at(10), b2));
        let second = grouped(&store, query(first.next, 2)).await;
        assert_eq!(chosen(&second), [vec![d1], vec![c1]]);
        assert_eq!((second.total, second.next), (4, None));
        // Cut between two mails of the same millisecond.
        let one = grouped(&store, query(first.next, 1)).await;
        assert_eq!(chosen(&one), [vec![d1]]);
        let last = grouped(&store, query(one.next, 1)).await;
        assert_eq!((chosen(&last), last.next), (vec![vec![c1]], None));
    }

    #[tokio::test]
    async fn a_conversation_says_who_wrote_without_the_trash() {
        let (store, _dir, a) = one_account().await;
        let from = |address: &'static str, name: &'static str, at: &'static str| {
            [
                T1,
                ("sender", address),
                ("sender_name", name),
                ("received_at", at),
            ]
        };
        let ann = from("'ann@example.test'", "'Ann'", "'2026-12-01T09:00:00.000Z'");
        let bob = from("'bob@example.test'", "' '", "'2026-12-02T09:00:00.000Z'");
        let again = from("'bob@example.test'", "'Bob'", "'2026-12-03T09:00:00.000Z'");
        let cid = from("'cid@example.test'", "NULL", "'2026-12-04T09:00:00.000Z'");
        let dan = from("'dan@example.test'", "'Dan'", "'2026-12-05T09:00:00.000Z'");
        let last = from(
            "'ann@example.test'",
            "'Annie'",
            "'2026-12-06T09:00:00.000Z'",
        );
        let mut thrown = from("'eve@example.test'", "'Eve'", "'2026-12-07T09:00:00.000Z'").to_vec();
        thrown.push(("location", "'trash'"));
        let [_, _, _, _, _, _, thrown] =
            mails(&store, a, [&ann, &bob, &again, &cid, &dan, &last, &thrown]).await;
        let page = grouped(&store, all()).await;
        // Ann wrote first, and is the one left out.
        assert_eq!(
            page.items[0].participants,
            ["Bob", "cid@example.test", "Dan"]
        );
        assert_eq!((page.items[0].count, page.items[0].user_wrote), (6, false));

        // Chosen, a mail of the trash counts; an answer by the user is told apart.
        mails(&store, a, [&[T1, SOURCE, SENT, ("sender_name", "'Me'")]]).await;
        let trash = MailListQuery {
            locations: vec![Location::Trash],
            ..all()
        };
        let page = grouped(&store, trash).await;
        assert_eq!(chosen(&page), [[thrown]]);
        assert_eq!(
            page.items[0].participants,
            ["cid@example.test", "Dan", "Eve"]
        );
        assert_eq!((page.items[0].count, page.items[0].user_wrote), (8, true));
    }

    #[tokio::test]
    async fn a_mail_without_a_thread_is_listed_as_its_own_conversation() {
        let (store, _dir, a) = one_account().await;
        mails(
            &store,
            a,
            [
                &[SOURCE, SENT, ("received_at", "'2026-12-08T09:00:00.000Z'")],
                &[
                    ("sender_name", "'Ann'"),
                    ("received_at", "'2026-12-08T08:00:00.000Z'"),
                ],
            ],
        )
        .await;
        let query = MailListQuery {
            locations: vec![Location::Inbox, Location::Sent],
            ..all()
        };
        let page = grouped(&store, query).await;
        let said: Vec<(u64, &[String], bool)> = page
            .items
            .iter()
            .map(|one| (one.count, one.participants.as_slice(), one.user_wrote))
            .collect();
        let ann = ["Ann".to_owned()];
        assert_eq!(said, [(1, &[][..], true), (1, &ann[..], false)]);
    }

    #[tokio::test]
    async fn the_conversations_of_an_account_being_removed_do_not_show() {
        let (store, _dir, a) = one_account().await;
        mails(&store, a, [&[T1], &[]]).await;
        sqlx::query("UPDATE accounts SET removing_at = '2026-12-08T09:00:00.000Z'")
            .execute(store.write())
            .await
            .unwrap();
        let page = grouped(&store, all()).await;
        assert_eq!(page, ConversationListPage::default());
    }

    #[tokio::test]
    async fn only_the_conversations_of_the_page_are_read_from_the_table() {
        let (store, _dir, a) = one_account().await;
        let query = MailListQuery {
            unread: true,
            before: Some(MailPosition {
                received_at: at(9),
                id: MailId::new(1),
            }),
            ..all()
        };
        let folders = BTreeSet::new();
        let threads = [(a, "t1".to_owned())];
        let covered = "USING COVERING INDEX mails_list";
        let by_thread = "SEARCH mails USING INDEX mails_thread (account_id=? AND thread_id=?)";
        let by_id = "SEARCH mails USING INTEGER PRIMARY KEY (rowid=?)";
        for (sql, expected) in [
            (
                conversations_count_query(&query, &folders, &window()),
                vec![covered],
            ),
            (heads_query(&query, &folders, &window()), vec![covered]),
            (
                chosen_query(&query, &folders, &window(), &threads, &[1]),
                vec![by_id, covered],
            ),
            (writers_query(&threads), vec![by_thread]),
        ] {
            let plan: Vec<(i64, i64, i64, String)> =
                sqlx::query_as(&format!("EXPLAIN QUERY PLAN {}", sql.sql()))
                    .fetch_all(store.read())
                    .await
                    .unwrap();
            let reads: Vec<&str> = plan
                .iter()
                .map(|step| step.3.as_str())
                .filter(|step| step.contains(" mails "))
                .collect();
            assert_eq!(reads.len(), expected.len(), "{plan:?}");
            for read in expected {
                assert!(reads.iter().any(|step| step.contains(read)), "{plan:?}");
            }
        }
    }

    /// SQL literals, spelled once.
    const T1: (&str, &str) = ("thread_id", "'t1'");
    const ASKS: (&str, &str) = ("needs_reply", "1");
    const SOURCE: (&str, &str) = ("source", "'sent'");
    const SENT: (&str, &str) = ("location", "'sent'");
    const BOB: (&str, &str) = ("recipients", "'[\"bob@example.test\"]'");

    /// A name, the columns that differ, and whether the mail is in the state.
    type StateCase<'a> = (&'a str, &'a [(&'a str, &'a str)], bool);

    fn to_reply() -> MailListQuery {
        MailListQuery {
            to_reply: true,
            ..all()
        }
    }

    fn waiting() -> MailListQuery {
        MailListQuery {
            waiting: true,
            ..all()
        }
    }

    #[tokio::test]
    async fn a_mail_is_to_reply_until_one_condition_fails() {
        let early = ("received_at", "'2026-12-01T09:00:00.000Z'");
        let cases: [StateCase<'_>; 16] = [
            ("plain", &[], true),
            ("read", &[("is_read", "1")], true),
            ("locked", &[("locked", "1")], true),
            ("tagged", &[("category", "'work'")], true),
            ("untagged", &[("category", "NULL")], true),
            ("no thread", &[("thread_id", "NULL")], true),
            ("rescued", &[("source", "'junk'")], true),
            (
                "first day",
                &[("received_at", "'2026-11-08T12:00:00.000Z'")],
                true,
            ),
            (
                "too old",
                &[("received_at", "'2026-11-08T11:59:59.999Z'")],
                false,
            ),
            ("no answer expected", &[("needs_reply", "0")], false),
            ("spam", &[("category", "'spam'")], false),
            ("phishing", &[("is_phishing", "1")], false),
            ("archived", &[("location", "'archive'")], false),
            ("settled", &[("settled", "1")], false),
            ("sent", &[SOURCE], false),
            ("muted", &[("thread_id", "'silent'")], false),
        ];
        for (name, change, expected) in cases {
            let (store, _dir, a) = one_account().await;
            sqlx::query(
                "INSERT INTO muted_threads (account_id, thread_id, created_at) \
                 VALUES (?, 'silent', '2026-12-01T09:00:00.000Z')",
            )
            .bind(a)
            .execute(store.write())
            .await
            .unwrap();
            let mut row = vec![early, T1, ASKS];
            row.retain(|(column, _)| change.iter().all(|(changed, _)| changed != column));
            row.extend_from_slice(change);
            let [id] = mails(&store, a, [&row]).await;
            let expected_ids: &[i64] = if expected { &[id] } else { &[] };
            assert_eq!(found(&store, to_reply()).await, expected_ids, "{name}");
            let counts = store.counts(&to_reply(), &window()).await.unwrap();
            assert_eq!(counts.total, u64::from(expected), "{name}");
            let shown = store.detail(MailId::new(id), &window()).await.unwrap();
            assert_eq!(shown.unwrap().mail.to_reply, expected, "{name}");
        }
    }

    #[tokio::test]
    async fn an_answer_or_a_newer_question_takes_the_place_of_a_mail_to_reply() {
        const NINE: (&str, &str) = ("received_at", "'2026-12-08T09:00:00.000Z'");
        const TEN: (&str, &str) = ("received_at", "'2026-12-08T10:00:00.000Z'");
        const EIGHT: (&str, &str) = ("received_at", "'2026-12-08T08:00:00.000Z'");
        /// Whether the first mail stays, and whether the other one is listed.
        type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], bool, bool);
        let cases: [Case<'_>; 10] = [
            ("answered", &[TEN, T1, SOURCE, SENT], false, false),
            (
                "answered, then filed",
                &[TEN, T1, SOURCE, ("location", "'archive'")],
                false,
                false,
            ),
            ("written before", &[EIGHT, T1, SOURCE, SENT], true, false),
            ("written at once", &[NINE, T1, SOURCE, SENT], true, false),
            (
                "another conversation",
                &[TEN, ("thread_id", "'t2'"), SOURCE, SENT],
                true,
                false,
            ),
            ("asked again", &[TEN, T1, ASKS], false, true),
            ("asked twice at once", &[NINE, T1, ASKS], false, true),
            ("only thanks", &[TEN, T1], true, false),
            (
                "asked again, archived",
                &[TEN, T1, ASKS, ("location", "'archive'")],
                true,
                false,
            ),
            (
                "asked again, settled",
                &[TEN, T1, ASKS, ("settled", "1")],
                true,
                false,
            ),
        ];
        for (name, other, first_stays, other_listed) in cases {
            let (store, _dir, a) = one_account().await;
            let [first, second] = mails(&store, a, [&[NINE, T1, ASKS], other]).await;
            let mut expected = Vec::new();
            expected.extend(first_stays.then_some(first));
            expected.extend(other_listed.then_some(second));
            assert_eq!(found(&store, to_reply()).await, expected, "{name}");
        }
    }

    #[tokio::test]
    async fn the_same_thread_in_two_accounts_is_two_conversations() {
        let (store, _dir, a) = one_account().await;
        let b = account(store.write(), "outlook", "carol@example.test")
            .await
            .unwrap();
        let [asked] = mails(&store, a, [&[T1, ASKS]]).await;
        let later = ("received_at", "'2026-12-08T10:00:00.000Z'");
        mails(&store, b, [&[T1, SOURCE, SENT, later]]).await;
        assert_eq!(found(&store, to_reply()).await, [asked]);
        let day = ("received_at", "'2026-12-01T09:00:00.000Z'");
        let t2 = ("thread_id", "'t2'");
        let [sent] = mails(&store, a, [&[day, t2, SOURCE, SENT, BOB]]).await;
        mails(&store, b, [&[later, t2]]).await;
        assert_eq!(found(&store, waiting()).await, [sent]);
        // Muted in the other account.
        sqlx::query(
            "INSERT INTO muted_threads (account_id, thread_id, created_at) \
             VALUES (?1, 't1', '2026-12-01T09:00:00.000Z'), \
             (?1, 't2', '2026-12-01T09:00:00.000Z')",
        )
        .bind(b)
        .execute(store.write())
        .await
        .unwrap();
        assert_eq!(found(&store, to_reply()).await, [asked]);
        assert_eq!(found(&store, waiting()).await, [sent]);
        // The senders agree with the list.
        for query in [to_reply(), waiting()] {
            sqlx::query("UPDATE mails SET sender = 'someone@example.test'")
                .execute(store.write())
                .await
                .unwrap();
            let senders = store.senders(&query, &window()).await.unwrap();
            assert_eq!(senders.iter().map(|one| one.count).sum::<u64>(), 1);
        }
    }

    #[tokio::test]
    async fn without_a_thread_each_mail_is_to_reply_alone() {
        let (store, _dir, a) = one_account().await;
        let later = ("received_at", "'2026-12-08T10:00:00.000Z'");
        let [one, two, _] = mails(&store, a, [&[ASKS], &[ASKS], &[later, SOURCE, SENT]]).await;
        assert_eq!(found(&store, to_reply()).await, [one, two]);
    }

    #[tokio::test]
    async fn a_sent_mail_waits_until_one_condition_fails() {
        let cases: [StateCase<'_>; 17] = [
            ("plain", &[], true),
            ("archived", &[("location", "'archive'")], true),
            (
                "last day",
                &[("received_at", "'2026-12-05T12:00:00.000Z'")],
                true,
            ),
            (
                "too recent",
                &[("received_at", "'2026-12-05T12:00:00.001Z'")],
                false,
            ),
            (
                "first day",
                &[("received_at", "'2026-10-09T12:00:00.000Z'")],
                true,
            ),
            (
                "too old",
                &[("received_at", "'2026-10-09T11:59:59.999Z'")],
                false,
            ),
            (
                "received",
                &[("source", "'inbox'"), ("location", "'inbox'")],
                false,
            ),
            ("trashed", &[("location", "'trash'")], false),
            ("settled", &[("settled", "1")], false),
            ("muted", &[("thread_id", "'silent'")], false),
            ("no thread", &[("thread_id", "NULL")], false),
            ("nobody known", &[("recipients", "'[]'")], false),
            (
                "to oneself",
                &[("recipients", "'[\"alice@example.test\"]'")],
                false,
            ),
            (
                "to another own account",
                &[("recipients", "'[\"carol@example.test\"]'")],
                false,
            ),
            (
                "to a robot",
                &[("recipients", "'[\"shop-noreply@example.test\"]'")],
                false,
            ),
            (
                "to a robot and a person",
                &[(
                    "recipients",
                    "'[\"no-reply@example.test\", \"bob@example.test\"]'",
                )],
                true,
            ),
            // Not `alice@example.test`, though it contains it.
            (
                "almost oneself",
                &[("recipients", "'[\"malice@example.test\"]'")],
                true,
            ),
        ];
        for (name, change, expected) in cases {
            let (store, _dir, a) = one_account().await;
            account(store.write(), "outlook", "carol@example.test")
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO muted_threads (account_id, thread_id, created_at) \
                 VALUES (?, 'silent', '2026-12-01T09:00:00.000Z')",
            )
            .bind(a)
            .execute(store.write())
            .await
            .unwrap();
            let day = ("received_at", "'2026-12-01T09:00:00.000Z'");
            let mut row = vec![day, T1, SOURCE, SENT, BOB];
            row.retain(|(column, _)| change.iter().all(|(changed, _)| changed != column));
            row.extend_from_slice(change);
            let [id] = mails(&store, a, [&row]).await;
            let expected_ids: &[i64] = if expected { &[id] } else { &[] };
            assert_eq!(found(&store, waiting()).await, expected_ids, "{name}");
            let counts = store.counts(&waiting(), &window()).await.unwrap();
            assert_eq!(counts.total, u64::from(expected), "{name}");
            let shown = store.detail(MailId::new(id), &window()).await.unwrap();
            assert_eq!(shown.unwrap().mail.waiting, expected, "{name}");
        }
    }

    #[tokio::test]
    async fn every_no_reply_address_is_one() {
        let (store, _dir, a) = one_account().await;
        let robots = [
            "unsubscribe",
            "desabonnement",
            "désabonnement",
            "noreply",
            "no-reply",
            "no_reply",
            "donotreply",
            "do-not-reply",
            "ne-pas-repondre",
            "nepasrepondre",
            "ne_pas_repondre",
        ];
        for robot in robots {
            let to = format!("'[\"{robot}@example.test\"]'");
            let day = ("received_at", "'2026-12-01T09:00:00.000Z'");
            mails(&store, a, [&[day, T1, SOURCE, SENT, ("recipients", &to)]]).await;
            assert!(found(&store, waiting()).await.is_empty(), "{robot}");
        }
    }

    #[tokio::test]
    async fn any_later_mail_ends_the_wait() {
        for (name, place) in [
            ("inbox", "'inbox'"),
            ("junk", "'junk'"),
            ("trash", "'trash'"),
        ] {
            let (store, _dir, a) = one_account().await;
            let day = ("received_at", "'2026-12-01T09:00:00.000Z'");
            let [sent] = mails(&store, a, [&[day, T1, SOURCE, SENT, BOB]]).await;
            let earlier = ("received_at", "'2026-11-30T09:00:00.000Z'");
            mails(&store, a, [&[earlier, T1]]).await;
            assert_eq!(found(&store, waiting()).await, [sent], "{name}");
            let later = ("received_at", "'2026-12-02T09:00:00.000Z'");
            mails(&store, a, [&[later, T1, ("location", place)]]).await;
            assert!(found(&store, waiting()).await.is_empty(), "{name}");
        }
        // Written again: the last one waits, once it is old enough.
        let (store, _dir, a) = one_account().await;
        let day = ("received_at", "'2026-12-01T09:00:00.000Z'");
        let next = ("received_at", "'2026-12-02T09:00:00.000Z'");
        let row = |at| [at, T1, SOURCE, SENT, BOB];
        let [_, last] = mails(&store, a, [&row(day), &row(next)]).await;
        assert_eq!(found(&store, waiting()).await, [last]);
    }

    #[tokio::test]
    async fn waiting_keeps_to_the_places_asked() {
        let (store, _dir, a) = one_account().await;
        let day = ("received_at", "'2026-12-01T09:00:00.000Z'");
        let archive = ("location", "'archive'");
        let [sent, filed] = mails(
            &store,
            a,
            [
                &[day, T1, SOURCE, SENT, BOB],
                &[day, ("thread_id", "'t2'"), SOURCE, archive, BOB],
            ],
        )
        .await;
        assert_eq!(found(&store, waiting()).await, [sent, filed]);
        let only = |location| MailListQuery {
            locations: vec![location],
            ..waiting()
        };
        assert_eq!(found(&store, only(Location::Archive)).await, [filed]);
        assert!(found(&store, only(Location::Inbox)).await.is_empty());
        // The sent mails stay out of the other lists.
        assert_eq!(found(&store, all()).await, [filed]);
        let flags: Vec<bool> = page(&store, waiting())
            .await
            .items
            .iter()
            .map(|mail| mail.waiting && !mail.to_reply)
            .collect();
        assert_eq!(flags, [true, true]);
    }

    #[tokio::test]
    async fn one_mail_is_read_without_the_others() {
        let (store, _dir) = test_store().await;
        let sql = detail_query(MailId::new(1), &window());
        let plan: Vec<(i64, i64, i64, String)> =
            sqlx::query_as(&format!("EXPLAIN QUERY PLAN {}", sql.sql()))
                .fetch_all(store.read())
                .await
                .unwrap();
        let reads: Vec<&str> = plan
            .iter()
            .map(|step| step.3.as_str())
            .filter(|step| step.contains(" mails ") || step.contains(" asking "))
            .collect();
        assert_eq!(reads.len(), 3, "{plan:?}");
        let by_id = |step: &&str| step.contains("USING INTEGER PRIMARY KEY (rowid=?)");
        assert!(reads.iter().all(by_id), "{plan:?}");
    }

    #[tokio::test]
    async fn the_user_in_copy_of_their_own_mail_changes_nothing() {
        let (store, _dir, a) = one_account().await;
        let me = ("sender", "'alice@example.test'");
        // Gmail keeps one mail, in the inbox: it still answers.
        let asked = ("received_at", "'2026-12-01T09:00:00.000Z'");
        let answered = ("received_at", "'2026-12-01T10:00:00.000Z'");
        mails(&store, a, [&[asked, T1, ASKS], &[answered, T1, me]]).await;
        assert!(found(&store, to_reply()).await.is_empty());
        // Answered from another account of the user.
        account(store.write(), "outlook", "carol@example.test")
            .await
            .unwrap();
        let (t3, carol) = (("thread_id", "'t3'"), ("sender", "'carol@example.test'"));
        mails(&store, a, [&[asked, t3, ASKS], &[answered, t3, carol]]).await;
        assert!(found(&store, to_reply()).await.is_empty());
        // Outlook keeps two: the copy received is no reply, another mail is.
        let t2 = ("thread_id", "'t2'");
        let copied = ("received_at", "'2026-12-01T10:00:02.000Z'");
        let [sent, _] = mails(
            &store,
            a,
            [&[answered, t2, SOURCE, SENT, BOB, me], &[copied, t2, me]],
        )
        .await;
        assert_eq!(found(&store, waiting()).await, [sent]);
        let bob = ("sender", "'bob@example.test'");
        let later = ("received_at", "'2026-12-02T09:00:00.000Z'");
        mails(&store, a, [&[later, t2, bob]]).await;
        assert!(found(&store, waiting()).await.is_empty());
    }
}
