//! A message as IMAP gives it, as a [`FetchedMail`] or as the HTML it
//! holds.
//!
//! Mail content is untrusted: nothing here fails on a missing or strange
//! field, it reads what it can.

use chrono::{DateTime, Utc};
use domain::{
    AccountId, AttachmentId, EmailAddress, HtmlPart, Location, MailMeta, MessageKey,
    ProviderMailId, ReceivedSource, ThreadId,
};
use mail_parser::{MessageParser, PartKind};
use ports::{FetchedMail, InlineImages, MailHtml};

use crate::headers::{self, Header};
use crate::structure::{self, Leaf};
use crate::{auth_results, tags::ToolTag};

/// The domain of the ids Bridge makes up. It adds one to `References`.
const BRIDGE_IDS: &str = "@protonmail.internalid";

/// What the server says of a message, beside its content.
pub(crate) struct Envelope {
    pub id: ProviderMailId,
    pub location: Location,
    pub internal_date: Option<DateTime<Utc>>,
    pub seen: bool,
    pub tags: Vec<ToolTag>,
}

/// Reads a message, maybe cut: the parts missing are left out.
pub(crate) fn parse(
    account: AccountId,
    envelope: Envelope,
    raw: &[u8],
    authserv_id: Option<&str>,
    now: DateTime<Utc>,
) -> FetchedMail {
    let (received_at, source) = domain::received_at(envelope.internal_date, now);
    if source != ReceivedSource::Provider {
        tracing::info!(
            account = account.get(),
            source = source.code(),
            code = "received_at_fallback",
            "imap: reception date fallback"
        );
    }
    let headers = headers::parse(raw);
    let message = MessageParser::default().parse(raw);

    let from = message.as_ref().and_then(|m| m.from()?.first());
    let sender = from
        .and_then(|from| from.address())
        .and_then(|address| EmailAddress::parse(address).ok());
    let recipients = message
        .as_ref()
        .and_then(|m| m.to())
        .map(|to| {
            to.mailboxes()
                .filter_map(|mailbox| EmailAddress::parse(mailbox.address()?).ok())
                .collect()
        })
        .unwrap_or_default();
    let key = message_key(&headers);

    let meta = MailMeta {
        account,
        provider_id: envelope.id,
        thread: thread(&headers),
        received_at,
        dmarc_passed: auth_results::passed(&headers, authserv_id, sender.as_ref()),
        sender,
        sender_name: from
            .and_then(|from| from.name())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        recipients,
        subject: message
            .as_ref()
            .and_then(|m| m.subject())
            .unwrap_or("")
            .to_owned(),
        is_read: Some(envelope.seen),
        locked: envelope.tags.contains(&ToolTag::Lock),
        location: envelope.location,
    };
    FetchedMail {
        meta,
        message_key: key,
        body: message
            .as_ref()
            .map(|m| m.text_bodies().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
            .trim()
            .to_owned(),
        tag: envelope.tags.into_iter().find_map(|tag| match tag {
            ToolTag::Key(key) => Some(key),
            ToolTag::Lock => None,
        }),
        has_unsubscribe: headers::first(&headers, "list-unsubscribe").is_some(),
    }
}

/// The HTML of a message and the images it refers to; `None` without an HTML
/// part. An attached mail's parts are not the message's. `whole` is `false`
/// for a message that was cut: its last image may be half there, and is left
/// out.
pub(crate) fn html(raw: &[u8], whole: bool) -> Option<MailHtml> {
    let message = MessageParser::default().parse(raw)?;
    let leaves = structure::leaves(message.root().root_part());
    // Walked here: `html_body` misses the HTML beside a text inside a
    // `multipart/alternative`, as Apple Mail sends it.
    let parts = leaves
        .iter()
        .map(|leaf| leaf.part)
        .filter(|part| matches!(part.kind(), PartKind::Html))
        .map(|part| HtmlPart {
            part,
            attachment: part
                .content_disposition()
                .is_some_and(|d| d.is_attachment()),
            named: part.attachment_name().is_some_and(|name| !name.is_empty()),
        });
    let texts: Vec<_> = domain::html_body(parts)
        .into_iter()
        .filter_map(|part| part.text())
        .collect();
    let mut html = texts.join("\n");
    if html.is_empty() {
        return None;
    }
    let complete = ports::cut_html(&mut html) && whole;

    let cids: Vec<String> = leaves
        .iter()
        .filter_map(|leaf| leaf.part.content_id().and_then(domain::content_id))
        .collect();
    let referred = domain::referred_cids(&html, &cids);
    let mut images = InlineImages::new();
    for Leaf { section, part, .. } in &leaves {
        let cid = part.content_id().and_then(domain::content_id);
        let Some(cid) = cid.filter(|cid| referred.contains(cid)) else {
            continue;
        };
        let cut = !whole && part.offset_end() as usize == raw.len();
        if !cut && images.accepts(&cid, part.decoded_len()) {
            let file = AttachmentId::new(section.as_str()).ok();
            images.add(&cid, file, part.decoded().into_owned());
        }
    }
    Some(MailHtml {
        html,
        images: images.into_vec(),
        complete,
    })
}

/// The key of a mail. A listing and a fetch both read it here, so that
/// they agree.
pub(crate) fn message_key(headers: &[Header]) -> Option<MessageKey> {
    headers::first(headers, "message-id").and_then(|key| MessageKey::new(key).ok())
}

/// The first mail of the conversation: IMAP has no thread id.
fn thread(headers: &[Header]) -> Option<ThreadId> {
    ["references", "in-reply-to"]
        .iter()
        .filter_map(|name| headers::first(headers, name))
        .flat_map(headers::ids)
        .find(|id| !id.ends_with(BRIDGE_IDS))
        .or_else(|| headers::ids(headers::first(headers, "message-id")?).next())
        .and_then(|id| ThreadId::new(id).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> FetchedMail {
        let now = DateTime::parse_from_rfc3339("2026-12-23T12:00:00Z").unwrap();
        let envelope = Envelope {
            id: ProviderMailId::new("1:2:INBOX").unwrap(),
            location: Location::Inbox,
            internal_date: Some(now.into()),
            seen: false,
            tags: vec![ToolTag::Lock, ToolTag::Key("work".into())],
        };
        parse(
            AccountId::new(1),
            envelope,
            raw.replace('\n', "\r\n").as_bytes(),
            Some("mx.example.com"),
            now.into(),
        )
    }

    #[test]
    fn reads_the_fields_of_a_mail() {
        let mail = read(
            "Authentication-Results: mx.example.com; dmarc=pass header.from=example.com\n\
             From: =?utf-8?q?Ren=C3=A9e?= <Ann@Example.com>\nTo: bob@example.org, broken, Eve <eve@example.org>\n\
             Subject: =?utf-8?q?caf=C3=A9?=\nMessage-ID: <m1@example.com>\nList-Unsubscribe: <https://example.com/u>\n\n Hello \n",
        );
        assert_eq!(
            mail.meta.sender,
            EmailAddress::parse("ann@example.com").ok()
        );
        assert_eq!(mail.meta.sender_name.as_deref(), Some("Renée"));
        assert_eq!(mail.meta.recipients.len(), 2);
        assert_eq!(mail.meta.subject, "café");
        assert_eq!(mail.message_key.unwrap().as_str(), "<m1@example.com>");
        assert_eq!(mail.body, "Hello");
        assert_eq!(mail.tag.as_deref(), Some("work"));
        assert_eq!(mail.meta.is_read, Some(false));
        assert!(mail.meta.dmarc_passed && mail.meta.locked && mail.has_unsubscribe);
    }

    #[test]
    fn a_mail_with_nothing_is_still_read() {
        let mail = read("");
        assert_eq!((mail.meta.sender, mail.meta.thread), (None, None));
        assert_eq!((mail.message_key, mail.body.as_str()), (None, ""));
        assert!(!mail.meta.dmarc_passed && !mail.has_unsubscribe);
    }

    #[test]
    fn a_thread_is_the_first_mail_of_the_conversation() {
        let thread = |raw: &str| read(raw).meta.thread.map(|t| t.as_str().to_owned());
        let own = "Message-ID: <m3@x>\n";
        assert_eq!(
            thread(&format!(
                "{own}References: <m1@x>\n <m2@x>\nIn-Reply-To: <m2@x>\n\n"
            ))
            .as_deref(),
            Some("m1@x")
        );
        assert_eq!(
            thread(&format!("{own}In-Reply-To: <m2@x>\n\n")).as_deref(),
            Some("m2@x")
        );
        assert_eq!(
            thread(&format!("{own}References: <abc@protonmail.internalid>\n\n")).as_deref(),
            Some("m3@x")
        );
    }

    #[test]
    fn html_is_read_as_text_and_attachments_are_not() {
        let mail = read(
            "Content-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/html\n\n\
             <style>p{}</style><p>Hi <b>you</b></p><script>x()</script>\n--b\n\
             Content-Type: text/plain\nContent-Disposition: attachment; filename=a.txt\n\nattached\n--b--\n",
        );
        assert_eq!(mail.body, "Hi you");
    }

    #[test]
    fn a_cut_mail_keeps_the_text_it_has() {
        let mail = read(
            "Content-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/plain\n\nHello\n--b\n\
             Content-Type: application/pdf\nContent-Transfer-Encoding: base64\n\nJVBERi0x",
        );
        assert_eq!(mail.body, "Hello");
    }
}
