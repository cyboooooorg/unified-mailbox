//! The ids that tie a mail's HTML to its inline images: the `Content-ID`
//! of a part and the `cid:` address that names it. Both are the mail's,
//! untrusted.

use std::collections::BTreeSet;

/// A `Content-ID` without its angle brackets and surrounding spaces; `None`
/// when empty.
pub fn content_id(header: &str) -> Option<String> {
    let id = header.trim();
    let id = id.strip_prefix('<').unwrap_or(id);
    let id = id.strip_suffix('>').unwrap_or(id).trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// The most `Content-ID`s of one mail the HTML is searched for.
pub const CONTENT_IDS_MAX: usize = 200;
/// The most `cid:` of one HTML looked at.
pub const CID_OCCURRENCES_MAX: usize = 10_000;

/// Whether the HTML writes `cid:` at all.
pub fn holds_cid(html: &str) -> bool {
    html.as_bytes()
        .windows("cid:".len())
        .any(|w| w.eq_ignore_ascii_case(b"cid:"))
}

/// Whether a `cid:` address names `content_id`, as written or once
/// percent-decoded.
pub fn cid_names(address: &str, content_id: &str) -> bool {
    let Some((scheme, id)) = address.trim().split_at_checked("cid:".len()) else {
        return false;
    };
    scheme.eq_ignore_ascii_case("cid:")
        && !content_id.is_empty()
        && (id == content_id || decoded_length(id, content_id) == Some(id.len()))
}

/// Those of the mail's `content_ids` (the first [`CONTENT_IDS_MAX`]) that
/// the HTML names, wherever `cid:` is written.
///
/// The ids of the mail are looked for, not those of the HTML: an id may
/// hold anything, and the HTML may name any number. The work is bounded by
/// [`CID_OCCURRENCES_MAX`] times [`CONTENT_IDS_MAX`] comparisons.
pub fn referred_cids(html: &str, content_ids: &[String]) -> BTreeSet<String> {
    // Each id as written, and as an attribute writes its `&`.
    let mut wanted: Vec<(&str, String)> = content_ids
        .iter()
        .take(CONTENT_IDS_MAX)
        .filter(|id| !id.is_empty())
        .map(|id| (id.as_str(), id.replace('&', "&amp;")))
        .collect();
    let mut named = BTreeSet::new();
    // ASCII lowercasing keeps every byte offset.
    let lower = html.to_ascii_lowercase();
    for (at, scheme) in lower.match_indices("cid:").take(CID_OCCURRENCES_MAX) {
        let start = at + scheme.len();
        let (text, after) = (&html[start..], &lower[start..]);
        wanted.retain(|(id, escaped)| {
            let lengths = [
                text.starts_with(id).then_some(id.len()),
                text.starts_with(escaped.as_str()).then_some(escaped.len()),
                decoded_length(text, id),
            ];
            let found = lengths
                .into_iter()
                .flatten()
                .any(|length| ends_an_id(&after.as_bytes()[length..]));
            if found {
                named.insert((*id).to_owned());
            }
            !found
        });
    }
    named
}

/// The quotes as an attribute may write them, around a CSS `url()`.
const ESCAPED_QUOTES: [&[u8]; 6] = [
    b"&quot;", b"&apos;", b"&#34;", b"&#39;", b"&#x22;", b"&#x27;",
];

/// Whether `after` (lowercased), what follows an id, ends it.
fn ends_an_id(after: &[u8]) -> bool {
    match after.first() {
        None => true,
        Some(b'"' | b'\'' | b'<' | b'>' | b')') => true,
        Some(c) if c.is_ascii_whitespace() => true,
        _ => ESCAPED_QUOTES.iter().any(|q| after.starts_with(q)),
    }
}

/// How many bytes at the start of `text` percent-decode to `id`.
fn decoded_length(text: &str, id: &str) -> Option<usize> {
    let hex = |b: u8| char::from(b).to_digit(16);
    let text = text.as_bytes();
    let mut at = 0;
    for &wanted in id.as_bytes() {
        let (byte, length) = match text.get(at..)? {
            [b'%', high, low, ..] if let (Some(high), Some(low)) = (hex(*high), hex(*low)) => {
                ((high * 16 + low) as u8, 3)
            }
            [byte, ..] => (*byte, 1),
            [] => return None,
        };
        if byte != wanted {
            return None;
        }
        at += length;
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn referred(html: &str, ids: &[&str]) -> Vec<String> {
        let ids: Vec<String> = ids.iter().map(|&id| id.to_owned()).collect();
        referred_cids(html, &ids).into_iter().collect()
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
    fn a_cid_address_names_an_id_as_written_or_percent_decoded() {
        for (address, id) in [
            ("cid:a@b", "a@b"),
            // The scheme ignores case, the id keeps its own.
            ("CID:Logo%40b", "Logo@b"),
            (" cid:a@b ", "a@b"),
            ("cid:a%40x", "a%40x"),
            ("cid:a%2540x", "a%40x"),
            ("cid:image(1).png", "image(1).png"),
            ("cid:a%zz", "a%zz"),
            ("cid:a%4", "a%4"),
            ("cid:%%41", "%A"),
        ] {
            assert!(cid_names(address, id), "{address} {id}");
        }
        for (address, id) in [
            ("cid:logo@b", "Logo@b"),
            ("cid:a@bc", "a@b"),
            ("cid:a@", "a@b"),
            ("cid:a%+1", "a\u{1}"),
            ("https://example.com/cid:a", "a"),
            ("mid:a@b", "a@b"),
            ("cid:", ""),
            ("é", "a"),
        ] {
            assert!(!cid_names(address, id), "{address} {id}");
        }
    }

    #[test]
    fn the_html_names_ids_wherever_cid_is_written() {
        let html = r#"<img src="cid:one@x"><div style="background:url(cid:two@x)">
            <img src='CID:Three%40x'> <img src=cid:four@x> cid:five@x<br>
            <img src="cid:one@x"> <a href="https://example.com/é">é cid: </a> cid:last@x"#;
        let ids = [
            "one@x", "two@x", "Three@x", "four@x", "five@x", "last@x", "unused@x", "three@x",
        ];
        assert_eq!(
            referred(html, &ids),
            ["Three@x", "five@x", "four@x", "last@x", "one@x", "two@x"]
        );
    }

    #[test]
    fn an_id_may_hold_what_would_end_another() {
        let html = r#"<img src="cid:image(1).png"><img src="cid:a&amp;b@x">
            <img src="cid:c&d@x"><img src="cid:a%40x"><img src="cid:sp ace">"#;
        let ids = ["image(1).png", "a&b@x", "c&d@x", "a%40x", "sp ace"];
        assert_eq!(
            referred(html, &ids),
            ["a%40x", "a&b@x", "c&d@x", "image(1).png", "sp ace"]
        );
    }

    #[test]
    fn an_id_that_starts_another_is_not_named_by_it() {
        assert_eq!(referred("<img src=cid:ab>", &["a", "ab", "abc"]), ["ab"]);
    }

    #[test]
    fn an_id_ends_at_an_escaped_quote() {
        for quote in [
            "&quot;", "&apos;", "&#34;", "&#39;", "&#x22;", "&#x27;", "&QUOT;",
        ] {
            let html = format!("<div style=\"background:url({quote}cid:one@x{quote})\">");
            assert_eq!(referred(&html, &["one@x"]), ["one@x"], "{quote}");
        }
    }

    #[test]
    fn only_the_first_ids_of_a_mail_are_searched_for() {
        let mut ids: Vec<String> = (0..CONTENT_IDS_MAX).map(|i| format!("{i}@x")).collect();
        ids.push("late@x".into());
        let html = "cid:199@x cid:late@x";
        assert_eq!(
            referred_cids(html, &ids).into_iter().collect::<Vec<_>>(),
            ["199@x"]
        );
    }

    #[test]
    fn only_the_first_cids_of_the_html_are_looked_at() {
        let before = "cid:x ".repeat(CID_OCCURRENCES_MAX - 1);
        let html = format!("{before}cid:last@x cid:late@x");
        assert_eq!(referred(&html, &["last@x", "late@x"]), ["last@x"]);
        // 16 MiB of them end at the same place.
        let huge = "cid:x ".repeat(16 * 1024 * 1024 / 6) + "cid:late@x";
        assert!(referred(&huge, &["late@x"]).is_empty());
    }

    #[test]
    fn a_html_may_write_no_cid() {
        assert!(holds_cid("<img src=CID:a>"));
        assert!(!holds_cid("<p>acid test, cid a</p>"));
    }
}
