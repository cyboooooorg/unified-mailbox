//! The `data:` images of a mail, taken out before it is parsed: they may
//! weigh more than the rest and would count in its length.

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

/// Replaces each `data:image/…;base64,…` of `html`, wherever it is written,
/// with its placeholder.
pub fn take_out(html: &str) -> (String, DataImages) {
    let mut out = String::with_capacity(html.len().min(1024 * 1024));
    let mut images = DataImages::new();
    let mut done = 0;
    // ASCII lowercasing keeps every byte offset.
    let lower = html.to_ascii_lowercase();
    for (at, _) in lower.match_indices(START) {
        if at < done {
            continue;
        }
        let Some(start) = base64_start(&lower, at) else {
            continue;
        };
        // Only a quoted address may hold spaces and line breaks.
        let quoted = matches!(html.as_bytes()[..at].last(), Some(b'"' | b'\''));
        let length = html.as_bytes()[start..]
            .iter()
            .take_while(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'+' | b'/' | b'=')
                    || (quoted && b.is_ascii_whitespace())
            })
            .count();
        let end = start + length;
        let text: Vec<u8> = html.as_bytes()[start..end]
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        out.push_str(&html[done..at]);
        out.push_str(PLACEHOLDER);
        out.push_str(&images.len().to_string());
        images.push(LENIENT.decode(text).unwrap_or_default());
        done = end;
    }
    out.push_str(&html[done..]);
    (out, images)
}

/// Where the base64 of the address at `at` starts.
fn base64_start(lower: &str, at: usize) -> Option<usize> {
    let header = &lower.as_bytes()[at..];
    let comma = header.iter().take(HEADER_MAX).position(|&b| b == b',')?;
    let header = header[..comma].trim_ascii_end();
    let plain = !header
        .iter()
        .any(|b| matches!(b, b'"' | b'\'' | b'<' | b'>'));
    (plain && header.ends_with(b";base64")).then_some(at + comma + 1)
}

/// The number of the placeholder `text` starts with, and its length.
pub fn placeholder(text: &str) -> Option<(usize, usize)> {
    let digits = text.strip_prefix(PLACEHOLDER)?;
    let length = digits.bytes().take_while(u8::is_ascii_digit).count();
    let number = digits[..length].parse().ok()?;
    Some((number, PLACEHOLDER.len() + length))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_leaves_its_number_wherever_it_is_written() {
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
                "<p style='background:url(data:image/gif;base64,QUJD)'>",
                "<p style='background:url(data:um,0)'>",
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
            "data:text/html;base64,QUJD",
            "data:image/svg+xml,<svg/>",
            "data:image/png;base64",
            "data:image/png>;base64,QUJD",
        ] {
            assert_eq!(take_out(html), (html.to_owned(), vec![]), "{html}");
        }
    }

    #[test]
    fn broken_base64_is_an_empty_image() {
        assert_eq!(
            take_out("data:image/png;base64,Q data:image/png;base64,QUJD"),
            (
                "data:um,0 data:um,1".to_owned(),
                vec![vec![], b"ABC".to_vec()]
            )
        );
    }

    #[test]
    fn a_placeholder_is_read_with_its_length() {
        assert_eq!(placeholder("data:um,12)"), Some((12, 10)));
        assert_eq!(placeholder("data:um,"), None);
        assert_eq!(placeholder("data:um,99999999999999999999999"), None);
        assert_eq!(placeholder("data:x,1"), None);
    }
}
