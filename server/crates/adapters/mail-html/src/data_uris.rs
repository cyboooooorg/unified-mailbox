//! The `data:` images of a mail, taken out before it is parsed: they may
//! weigh more than the rest and would count in its length.
//!
//! The HTML is not parsed yet, so what looks like the `src` of an image may
//! be a part of a link or of a text. `rewrite` tells: a placeholder found
//! anywhere else than in the `src` of an image means starting again without
//! taking anything out.

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

/// What a placeholder starts with; the number of the image follows. A mail
/// that writes one itself only names one of its own images.
pub const PLACEHOLDER: &str = "data:um,";

const START: &str = "data:image/";
/// The longest `image/…;base64` read before the comma.
const HEADER_MAX: usize = 100;

const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// The bytes of the images taken out, by number; empty for one that is not
/// valid base64.
pub type DataImages = Vec<Vec<u8>>;

/// Replaces each `data:image/…;base64,…` of `html` written after `src=` with
/// its placeholder.
pub fn take_out(html: &str) -> (String, DataImages) {
    let mut out = String::with_capacity(html.len().min(1024 * 1024));
    let mut images = DataImages::new();
    let mut done = 0;
    // ASCII lowercasing keeps every byte offset.
    let lower = html.to_ascii_lowercase();
    for (at, _) in lower.match_indices(START) {
        if at < done || !follows_src(&lower[..at]) {
            continue;
        }
        let Some(start) = base64_start(&lower.as_bytes()[at..]) else {
            continue;
        };
        let start = at + start;
        // Only a quoted address may hold spaces and line breaks.
        let quoted = html[..at].trim_ascii_end().ends_with(['"', '\'']);
        let length = html.as_bytes()[start..]
            .iter()
            .take_while(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'+' | b'/' | b'=')
                    || (quoted && b.is_ascii_whitespace())
            })
            .count();
        let end = start + length;
        out.push_str(&html[done..at]);
        out.push_str(PLACEHOLDER);
        out.push_str(&images.len().to_string());
        images.push(decoded(&html[start..end]).unwrap_or_default());
        done = end;
    }
    out.push_str(&html[done..]);
    (out, images)
}

/// The bytes of a whole `data:image/…;base64,…` address.
pub fn image_bytes(uri: &str) -> Option<Vec<u8>> {
    let header: Vec<u8> = uri.bytes().take(HEADER_MAX).collect();
    let header = header.to_ascii_lowercase();
    if !header.starts_with(START.as_bytes()) {
        return None;
    }
    decoded(&uri[base64_start(&header)?..])
}

/// Browsers accept spaces in it.
fn decoded(base64: &str) -> Option<Vec<u8>> {
    let mut text = base64.as_bytes().to_vec();
    text.retain(|b| !b.is_ascii_whitespace());
    LENIENT.decode(text).ok()
}

/// Whether `before` ends with `src=`, spaces and a quote allowed.
fn follows_src(before: &str) -> bool {
    let before = before.trim_ascii_end();
    let before = before.strip_suffix(['"', '\'']).unwrap_or(before);
    before
        .trim_ascii_end()
        .strip_suffix('=')
        .is_some_and(|name| name.trim_ascii_end().ends_with("src"))
}

/// Where the base64 of the address at the start of `lower` starts.
fn base64_start(lower: &[u8]) -> Option<usize> {
    let comma = lower.iter().take(HEADER_MAX).position(|&b| b == b',')?;
    let header = lower[..comma].trim_ascii_end();
    let plain = !header
        .iter()
        .any(|b| matches!(b, b'"' | b'\'' | b'<' | b'>'));
    (plain && header.ends_with(b";base64")).then_some(comma + 1)
}

/// The number of the image that `src` is the placeholder of.
pub fn placeholder(src: &str) -> Option<usize> {
    src.strip_prefix(PLACEHOLDER)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_leaves_its_number() {
        for (html, left) in [
            (
                r#"<img src="data:image/png;base64,QUJD" alt=x>"#,
                r#"<img src="data:um,0" alt=x>"#,
            ),
            (
                "<img src=DATA:Image/PNG;Base64,QUJD alt=x>",
                "<img src=data:um,0 alt=x>",
            ),
            (
                "<img SRC = ' data:image/png;base64,QUJD'>",
                "<img SRC = ' data:um,0'>",
            ),
            (
                "<img src='data:image/png;base64,QU\r\n JD'>",
                "<img src='data:um,0'>",
            ),
        ] {
            assert_eq!(take_out(html), (left.to_owned(), vec![b"ABC".to_vec()]));
        }
    }

    #[test]
    fn what_is_not_a_base64_image_stays() {
        for html in [
            "src=data:text/html;base64,QUJD",
            "src=data:image/svg+xml,<svg/>",
            "src=data:image/png;base64",
            "src=data:image/png>;base64,QUJD",
            "data:image/png;base64,QUJD",
            "<p style='background:url(data:image/png;base64,QUJD)'>",
            "<a href='https://a.test/?u=data:image/png;base64,QUJD'>",
        ] {
            assert_eq!(take_out(html), (html.to_owned(), vec![]), "{html}");
        }
    }

    #[test]
    fn broken_base64_is_an_empty_image() {
        assert_eq!(
            take_out("src=data:image/png;base64,Q src=data:image/png;base64,QUJD"),
            (
                "src=data:um,0 src=data:um,1".to_owned(),
                vec![vec![], b"ABC".to_vec()]
            )
        );
    }

    #[test]
    fn a_placeholder_is_read_whole() {
        assert_eq!(placeholder("data:um,12"), Some(12));
        for other in ["", "1x", "x", "99999999999999999999999"] {
            assert_eq!(placeholder(&format!("{PLACEHOLDER}{other}")), None);
        }
        assert_eq!(placeholder("data:x,1"), None);
    }

    #[test]
    fn a_whole_address_gives_its_bytes() {
        assert_eq!(
            image_bytes("Data:image/PNG;x=é;Base64,QU\n JD"),
            Some(b"ABC".to_vec())
        );
        for other in [
            "data:image/png;base64,QUJD/evil?",
            "data:text/html;base64,QUJD",
            "xdata:image/png;base64,QUJD",
            "data:image/png,QUJD",
            "",
        ] {
            assert_eq!(image_bytes(other), None, "{other}");
        }
    }
}
