//! A Gmail message as a [`FetchedMail`]: headers, addresses, labels, body.
//!
//! Gmail returns header values already decoded, as Mailbot used them.
//! Mail content is untrusted: nothing here fails on a strange header or
//! body, it reads what it can.

use base64::Engine;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use chrono::DateTime;
use domain::{
    AccountId, EmailAddress, FolderPath, Location, MailMeta, MessageKey, ProviderMailId, ThreadId,
    dmarc,
};
use ports::{FetchedMail, MailProviderError};
use serde_json::Value;

use crate::error::unreadable;
use crate::labels::{Label, is_lock, is_own, tag_key};

/// URL-safe, with or without padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Reads the `messages.get?format=full` answer. `labels` are the known
/// labels among the message's, with their names.
pub(crate) fn parse(
    account: AccountId,
    id: &ProviderMailId,
    message: &Value,
    labels: &[Label],
) -> Result<FetchedMail, MailProviderError> {
    let payload = message.get("payload").ok_or_else(unreadable)?;
    let headers = headers_of(payload);
    let received_at = message
        .get("internalDate")
        .and_then(Value::as_str)
        .and_then(|ms| ms.parse::<i64>().ok())
        .and_then(DateTime::from_timestamp_millis)
        .ok_or_else(unreadable)?;
    let label_ids: Vec<&str> = message
        .get("labelIds")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let (sender, sender_name) = sender_of(header(&headers, "from").unwrap_or(""));
    let recipients = header(&headers, "to")
        .map(|to| {
            split_list(to)
                .iter()
                .filter_map(|item| parse_item(item).1)
                .collect()
        })
        .unwrap_or_default();
    let dmarc_passed = dmarc::passed(header(&headers, "authentication-results"), sender.as_ref());

    let meta = MailMeta {
        account,
        provider_id: id.clone(),
        thread: message
            .get("threadId")
            .and_then(Value::as_str)
            .and_then(|t| ThreadId::new(t).ok()),
        received_at,
        sender,
        sender_name,
        recipients,
        subject: header(&headers, "subject").unwrap_or("").to_owned(),
        dmarc_passed,
        is_read: Some(!label_ids.contains(&"UNREAD")),
        locked: labels.iter().any(|l| is_lock(&l.name)),
        location: location_of(&label_ids, labels),
    };
    let snippet = message.get("snippet").and_then(Value::as_str).unwrap_or("");
    let body = Some(body_text(payload))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| snippet.to_owned());
    Ok(FetchedMail {
        meta,
        message_key: header(&headers, "message-id").and_then(|k| MessageKey::new(k.trim()).ok()),
        body,
        tag: tag_of(labels),
    })
}

/// The first `Mailbot/<key>` label in name order.
fn tag_of(labels: &[Label]) -> Option<String> {
    labels
        .iter()
        .filter_map(|l| tag_key(&l.name).map(|key| (l.name.as_str(), key)))
        .min_by_key(|(name, _)| *name)
        .map(|(_, key)| key.to_owned())
}

/// TRASH, SPAM, INBOX, then the first user label (case-insensitive order,
/// the tool's own labels excluded), SENT, else Archive.
fn location_of(label_ids: &[&str], labels: &[Label]) -> Location {
    for (id, location) in [
        ("TRASH", Location::Trash),
        ("SPAM", Location::Junk),
        ("INBOX", Location::Inbox),
    ] {
        if label_ids.contains(&id) {
            return location;
        }
    }
    let mut folders: Vec<&Label> = labels
        .iter()
        .filter(|l| l.user && !is_own(&l.name))
        .collect();
    folders.sort_by_key(|l| l.name.to_lowercase());
    if let Some(path) = folders.iter().find_map(|l| FolderPath::parse(&l.name).ok()) {
        return Location::Folder(path);
    }
    if label_ids.contains(&"SENT") {
        Location::Sent
    } else {
        Location::Archive
    }
}

fn headers_of(part: &Value) -> Vec<(&str, &str)> {
    part.get("headers")
        .and_then(Value::as_array)
        .map(|headers| {
            headers
                .iter()
                .filter_map(|h| Some((h.get("name")?.as_str()?, h.get("value")?.as_str()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The first header called `name`, whatever the case.
fn header<'a>(headers: &[(&'a str, &'a str)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| *v)
}

// --- addresses -------------------------------------------------------------

/// The first address of a From header and its display name. A From that
/// holds no address still gives its text as the name.
fn sender_of(from: &str) -> (Option<EmailAddress>, Option<String>) {
    match split_list(from).first() {
        Some(first) => {
            let (name, address) = parse_item(first);
            (address, name)
        }
        None => (None, None),
    }
}

/// Splits an address list on the commas outside quotes and angle brackets.
fn split_list(raw: &str) -> Vec<String> {
    let mut items = Vec::new();
    let (mut current, mut quoted, mut escaped, mut angle) = (String::new(), false, false, false);
    for c in raw.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' if !quoted && !angle => {
                items.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    items.push(current);
    items.retain(|item| !item.trim().is_empty());
    items
}

/// One list item: its display name and its address when it parses.
fn parse_item(item: &str) -> (Option<String>, Option<EmailAddress>) {
    let item = item.trim();
    if let Some(open) = item.rfind('<')
        && let Some(len) = item[open..].find('>')
    {
        let address = EmailAddress::parse(&item[open + 1..open + len]).ok();
        return (display_name(&item[..open]), address);
    }
    match EmailAddress::parse(item) {
        Ok(address) => (None, Some(address)),
        Err(_) => (display_name(item), None),
    }
}

fn display_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let unquoted = match raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => raw.to_owned(),
    };
    Some(unquoted.trim().to_owned()).filter(|name| !name.is_empty())
}

// --- body ------------------------------------------------------------------

/// The joined `text/plain` parts; else the HTML parts as text; else empty.
fn body_text(payload: &Value) -> String {
    let (mut plain, mut html) = (Vec::new(), Vec::new());
    collect(payload, &mut plain, &mut html);
    if plain.is_empty() {
        html_to_text(&html.join("\n"))
    } else {
        clean_text(&plain.join("\n"))
    }
}

fn collect(part: &Value, plain: &mut Vec<String>, html: &mut Vec<String>) {
    let mime = part.get("mimeType").and_then(Value::as_str).unwrap_or("");
    let data = part
        .pointer("/body/data")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty());
    if let Some(data) = data {
        let target = if mime.eq_ignore_ascii_case("text/plain") {
            Some(&mut *plain)
        } else if mime.eq_ignore_ascii_case("text/html") {
            Some(&mut *html)
        } else {
            None
        };
        if let Some(target) = target
            && let Some(text) = decode(data, &charset(&headers_of(part)))
        {
            target.push(text);
        }
    }
    if let Some(parts) = part.get("parts").and_then(Value::as_array) {
        for sub in parts {
            collect(sub, plain, html);
        }
    }
}

/// The charset of a part's `Content-Type`, `utf-8` by default.
fn charset(headers: &[(&str, &str)]) -> String {
    let content_type = header(headers, "content-type").unwrap_or("");
    let lower = content_type.to_ascii_lowercase();
    let Some(at) = lower.find("charset=") else {
        return "utf-8".into();
    };
    content_type[at + "charset=".len()..]
        .trim_start_matches('"')
        .split(|c: char| c == '"' || c == ';' || c.is_whitespace())
        .next()
        .unwrap_or("utf-8")
        .to_owned()
}

/// Base64url `data` read in `charset`; an unknown charset reads as UTF-8,
/// invalid bytes as U+FFFD. `None` when `data` is not base64.
fn decode(data: &str, charset: &str) -> Option<String> {
    let bytes = BASE64.decode(data).ok()?;
    let encoding =
        encoding_rs::Encoding::for_label(charset.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    Some(encoding.decode(&bytes).0.into_owned())
}

/// Mailbot's `clean_text`: runs of spaces to one space, blank-line runs to
/// one blank line, trimmed.
fn clean_text(text: &str) -> String {
    let mut spaced = String::with_capacity(text.len());
    let mut in_run = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\r' | '\x0c' | '\x0b') {
            if !in_run {
                spaced.push(' ');
            }
            in_run = true;
        } else {
            spaced.push(c);
            in_run = false;
        }
    }
    let chars: Vec<char> = spaced.chars().collect();
    let mut out = String::with_capacity(spaced.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\n' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // `\n\s*\n+`: from this newline to the last newline of the
        // whitespace run that follows.
        let run_end = chars[i..]
            .iter()
            .position(|c| !c.is_whitespace())
            .map_or(chars.len(), |p| i + p);
        match chars[i + 1..run_end].iter().rposition(|c| *c == '\n') {
            Some(last) => {
                out.push_str("\n\n");
                i += last + 2;
            }
            None => {
                out.push('\n');
                i += 1;
            }
        }
    }
    out.trim().to_owned()
}

/// Mailbot's `html_to_text`: `script` and `style` blocks and tags become
/// spaces, four entities are decoded, in that order.
fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(end) = block_end(after) {
            out.push(' ');
            rest = &after[end..];
        } else {
            match after.find('>') {
                Some(0) | None => {
                    out.push('<');
                    rest = after;
                }
                Some(close) => {
                    out.push(' ');
                    rest = &after[close + 1..];
                }
            }
        }
    }
    out.push_str(rest);
    let text = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    clean_text(&text)
}

/// Where a `<script ...>...</script>` or `<style ...>...</style>` block
/// ends, `after` being the text after its `<`.
fn block_end(after: &str) -> Option<usize> {
    let lower = after.to_ascii_lowercase();
    let name = ["script", "style"]
        .into_iter()
        .find(|name| lower.starts_with(name))?;
    let close = format!("</{name}>");
    let open_end = lower.find('>')? + 1;
    lower[open_end..]
        .find(&close)
        .map(|at| open_end + at + close.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_text_entity_order_is_mailbots() {
        // `&amp;` is decoded before `&lt;`: `&amp;lt;` ends as `<`.
        assert_eq!(html_to_text("a &amp;lt; b"), "a < b");
    }

    #[test]
    fn html_to_text_drops_script_and_style_blocks_in_any_case() {
        assert_eq!(
            html_to_text("x<SCRIPT type=a>alert(1)</script>y<Style>p{}</STYLE>z"),
            "x y z"
        );
    }

    #[test]
    fn html_to_text_keeps_an_unterminated_tag_as_text() {
        assert_eq!(html_to_text("a < b"), "a < b");
        assert_eq!(html_to_text("a <> b"), "a <> b");
        assert_eq!(html_to_text("<script>never closed"), "never closed");
    }

    #[test]
    fn clean_text_collapses_spaces_and_blank_lines() {
        assert_eq!(clean_text("  a \t b \n \n\n c\nd  "), "a b \n\n c\nd");
        assert_eq!(clean_text("a\n \nb"), "a\n\nb");
        assert_eq!(clean_text("a \n b"), "a \n b");
    }

    #[test]
    fn split_list_keeps_quoted_commas() {
        assert_eq!(
            split_list(r#""Doe, Jo" <jo@example.org>, b@example.org"#),
            [r#""Doe, Jo" <jo@example.org>"#, " b@example.org"]
        );
    }

    #[test]
    fn charset_is_read_from_content_type() {
        let ct = |v: &'static str| vec![("Content-Type", v)];
        assert_eq!(
            charset(&ct("text/plain; charset=\"ISO-8859-1\"; x=y")),
            "ISO-8859-1"
        );
        assert_eq!(charset(&ct("text/plain; CHARSET=utf-8")), "utf-8");
        assert_eq!(charset(&ct("text/plain")), "utf-8");
        assert_eq!(charset(&[]), "utf-8");
    }
}
