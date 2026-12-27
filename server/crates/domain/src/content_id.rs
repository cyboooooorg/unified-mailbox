//! The ids that tie a mail's HTML to its inline images: the `Content-ID`
//! of a part and the `cid:` address that names it.

use std::collections::BTreeSet;

/// A `Content-ID` without its angle brackets and surrounding spaces; `None`
/// when empty.
pub fn content_id(header: &str) -> Option<String> {
    let id = header.trim();
    let id = id.strip_prefix('<').unwrap_or(id);
    let id = id.strip_suffix('>').unwrap_or(id).trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// The id a `cid:` address names, percent-decoded; `None` for another
/// address.
pub fn cid_of(address: &str) -> Option<String> {
    let address = address.trim();
    let (scheme, id) = address.split_at_checked("cid:".len())?;
    (scheme.eq_ignore_ascii_case("cid:") && !id.is_empty()).then(|| percent_decode(id))
}

/// The ids the HTML refers to, wherever `cid:` is written.
pub fn referred_cids(html: &str) -> BTreeSet<String> {
    // ASCII lowercasing keeps every byte offset.
    let lower = html.to_ascii_lowercase();
    let mut ids = BTreeSet::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("cid:") {
        let start = from + at + "cid:".len();
        let end = start + id_length(&lower[start..]);
        if end > start {
            ids.insert(percent_decode(&html[start..end]));
        }
        // Past the id, so that the whole HTML is read once.
        from = end;
    }
    ids
}

/// The quotes as an attribute may write them, around a CSS `url()`.
const ESCAPED_QUOTES: [&str; 6] = ["&quot;", "&apos;", "&#34;", "&#39;", "&#x22;", "&#x27;"];

/// How far the id that starts `text` (lowercased) goes.
fn id_length(text: &str) -> usize {
    text.char_indices()
        .find(|&(at, c)| {
            matches!(c, '"' | '\'' | '<' | '>' | ')')
                || c.is_whitespace()
                || (c == '&' && ESCAPED_QUOTES.iter().any(|q| text[at..].starts_with(q)))
        })
        .map_or(text.len(), |(at, _)| at)
}

/// `%XX` as its byte; anything else is kept as written.
fn percent_decode(text: &str) -> String {
    let hex = |b: u8| char::from(b).to_digit(16);
    let mut bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    while let Some((&first, rest)) = bytes.split_first() {
        if first == b'%'
            && let [high, low, after @ ..] = rest
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            out.push((high * 16 + low) as u8);
            bytes = after;
        } else {
            out.push(first);
            bytes = rest;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn referred(html: &str) -> Vec<String> {
        referred_cids(html).into_iter().collect()
    }

    #[test]
    fn a_content_id_loses_its_brackets_and_spaces() {
        assert_eq!(content_id("<a@b>").as_deref(), Some("a@b"));
        assert_eq!(content_id(" a@b ").as_deref(), Some("a@b"));
        assert_eq!(content_id(" < a@b > ").as_deref(), Some("a@b"));
        assert_eq!(content_id("<>"), None);
        assert_eq!(content_id("  "), None);
    }

    #[test]
    fn a_cid_address_names_its_id() {
        assert_eq!(cid_of("cid:a@b").as_deref(), Some("a@b"));
        // The scheme ignores case, the id keeps its own.
        assert_eq!(cid_of("CID:Logo%40b").as_deref(), Some("Logo@b"));
        assert_eq!(cid_of(" cid:a@b ").as_deref(), Some("a@b"));
        for other in ["https://example.com/cid:a", "mid:a@b", "cid", "cid:", "é"] {
            assert_eq!(cid_of(other), None, "{other}");
        }
    }

    #[test]
    fn a_bad_percent_escape_is_kept_as_written() {
        assert_eq!(cid_of("cid:a%zz").as_deref(), Some("a%zz"));
        assert_eq!(cid_of("cid:a%4").as_deref(), Some("a%4"));
        assert_eq!(cid_of("cid:a%+1").as_deref(), Some("a%+1"));
        assert_eq!(cid_of("cid:%%41").as_deref(), Some("%A"));
    }

    #[test]
    fn the_html_refers_to_ids_wherever_cid_is_written() {
        let html = r#"<img src="cid:one@x"><div style="background:url(cid:two@x)">
            <img src='CID:Three%40x'> <img src=cid:four@x> cid:five@x<br>
            <img src="cid:one@x"> <a href="https://example.com/é">é cid: </a>"#;
        assert_eq!(
            referred(html),
            ["Three@x", "five@x", "four@x", "one@x", "two@x"]
        );
    }

    #[test]
    fn an_id_ends_at_an_escaped_quote() {
        let html = r#"<div style="background:url(&quot;cid:one@x&quot;)">
            <div style="background:url(&#39;cid:two@x&#39;)">
            <div style="background:url(&#34;cid:a&b@x&#x22;)">"#;
        assert_eq!(referred(html), ["a&b@x", "one@x", "two@x"]);
    }
}
