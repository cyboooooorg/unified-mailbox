//! A Graph message as a [`FetchedMail`].
//!
//! Mail content is untrusted: nothing here fails on a missing or strange
//! field, it reads what it can. The folder is resolved by the caller.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, AttachmentId, DeclaredSize, EmailAddress, Location, MailMeta, MessageKey,
    ProviderMailId, ReceivedSource, ThreadId, dmarc,
};
use ports::{FetchedMail, ListedAttachment, MailProviderError};
use serde_json::Value;

use crate::categories::{is_lock, tag_key};
use crate::error::unreadable;

/// Reads the `GET me/messages/{id}` answer.
pub(crate) fn parse(
    account: AccountId,
    id: &ProviderMailId,
    message: &Value,
    location: Location,
    now: DateTime<Utc>,
) -> FetchedMail {
    let provider = message["receivedDateTime"]
        .as_str()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc));
    let (received_at, source) = domain::received_at(provider, now);
    if source != ReceivedSource::Provider {
        tracing::info!(
            account = account.get(),
            source = source.code(),
            code = "received_at_fallback",
            "outlook: reception date fallback"
        );
    }

    let from = &message["from"]["emailAddress"];
    let sender = address_of(from);
    let categories: Vec<&str> = list(&message["categories"])
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let headers = list(&message["internetMessageHeaders"]);
    let dmarc_passed = dmarc::passed(header(headers, "authentication-results"), sender.as_ref());

    let meta = MailMeta {
        account,
        provider_id: id.clone(),
        thread: message["conversationId"]
            .as_str()
            .and_then(|t| ThreadId::new(t).ok()),
        received_at,
        sender,
        sender_name: from["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        recipients: list(&message["toRecipients"])
            .iter()
            .filter_map(|to| address_of(&to["emailAddress"]))
            .collect(),
        subject: message["subject"].as_str().unwrap_or("").to_owned(),
        dmarc_passed,
        is_read: message["isRead"].as_bool(),
        locked: categories.iter().any(|c| is_lock(c)),
        location,
    };
    FetchedMail {
        meta,
        message_key: message_key(message),
        body: message["body"]["content"].as_str().unwrap_or("").to_owned(),
        tag: categories
            .iter()
            .find_map(|c| tag_key(c))
            .map(str::to_owned),
        has_unsubscribe: header(headers, "list-unsubscribe").is_some(),
    }
}

/// Takes the HTML out of the `$select=body` answer; `None` when Graph says
/// the body is text, or it is empty.
pub(crate) fn take_html(message: &mut Value) -> Option<String> {
    let body = message.get_mut("body")?;
    if !body["contentType"].as_str()?.eq_ignore_ascii_case("html") {
        return None;
    }
    match body.get_mut("content")?.take() {
        Value::String(html) if !html.is_empty() => Some(html),
        _ => None,
    }
}

/// One entry of the attachments of a mail; `in_html` is the caller's.
pub(crate) fn listed(attachment: &Value) -> Result<ListedAttachment, MailProviderError> {
    let id = attachment["id"]
        .as_str()
        .and_then(|id| AttachmentId::new(id).ok())
        .ok_or_else(unreadable)?;
    let kind = attachment["@odata.type"].as_str().unwrap_or("");
    // An attached mail, event or contact: `/$value` gives its MIME.
    let mime = if kind == "#microsoft.graph.itemAttachment" {
        "message/rfc822"
    } else {
        attachment["contentType"]
            .as_str()
            .filter(|mime| !mime.is_empty())
            .unwrap_or("application/octet-stream")
    };
    Ok(ListedAttachment {
        id,
        name: attachment["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        mime: mime.to_owned(),
        size: attachment["size"].as_u64().map(|bytes| DeclaredSize {
            bytes,
            reliable: true,
        }),
        in_html: false,
        // A link to a file kept elsewhere: Graph gives no content.
        cloud_link: kind == "#microsoft.graph.referenceAttachment",
    })
}

/// The bytes of a file attachment.
pub(crate) fn content_of(attachment: &Value) -> Option<Vec<u8>> {
    STANDARD.decode(attachment["contentBytes"].as_str()?).ok()
}

/// The key of a message, as Graph gives it: a listing and a fetch must
/// agree for the reconciliation to match them. A blank one is none; any
/// other is kept untrimmed.
pub(crate) fn message_key(message: &Value) -> Option<MessageKey> {
    message["internetMessageId"]
        .as_str()
        .filter(|k| !k.trim().is_empty())
        .and_then(|k| MessageKey::new(k).ok())
}

/// The items of a JSON array; none for anything else.
fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The address of an `emailAddress` object, when it parses.
fn address_of(email_address: &Value) -> Option<EmailAddress> {
    EmailAddress::parse(email_address["address"].as_str()?).ok()
}

/// The first header called `name`, whatever the case.
fn header<'a>(headers: &'a [Value], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|h| {
            h["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .and_then(|h| h["value"].as_str())
}
