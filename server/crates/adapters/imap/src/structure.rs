//! The structure of a mail, as `BODYSTRUCTURE` tells it: its parts, each
//! under the number of its section (RFC 3501, 6.4.5), and the decoding of
//! what a section holds.
//!
//! Everything here comes from the mail: nothing fails on a strange value,
//! and nothing is logged.

use std::borrow::Cow;

use async_imap::imap_proto::{BodyParams, BodyStructure, ContentEncoding};
use domain::{DeclaredSize, PartFacts};
use mail_parser::{Encoding, MessageParser};

use crate::connection::unescaped;

/// A part of a mail that holds content: not a `multipart`, and not what an
/// attached mail holds.
#[derive(Debug)]
pub(crate) struct Part {
    pub section: String,
    /// `type/subtype`, in lower case.
    pub mime: String,
    pub name: Option<String>,
    /// `Content-Disposition: attachment`.
    pub attachment: bool,
    pub content_id: Option<String>,
    charset: Option<String>,
    pub encoding: Encoding,
    /// The size of the section, encoded.
    octets: u32,
}

impl Part {
    pub(crate) fn is_file(&self) -> bool {
        domain::is_file(&PartFacts {
            mime: &self.mime,
            named: self.name.is_some(),
            attachment: self.attachment,
        })
    }

    /// The size of the content. Quoted-printable may take from one to three
    /// bytes for one: its size tells little.
    pub(crate) fn size(&self) -> DeclaredSize {
        let octets = u64::from(self.octets);
        DeclaredSize {
            bytes: match self.encoding {
                Encoding::Base64 => octets * 3 / 4,
                _ => octets,
            },
            reliable: self.encoding != Encoding::QuotedPrintable,
        }
    }

    /// The text of the part, from its section, in its charset.
    pub(crate) fn text(&self, section: &[u8]) -> Option<String> {
        let charset = self
            .charset
            .as_deref()
            .filter(|charset| charset.bytes().all(is_token))
            .map(|charset| format!("; charset={charset}"))
            .unwrap_or_default();
        let encoding = match self.encoding {
            Encoding::Base64 => "base64",
            Encoding::QuotedPrintable => "quoted-printable",
            Encoding::None => "8bit",
        };
        let mut message = format!(
            "Content-Type: text/html{charset}\r\nContent-Transfer-Encoding: {encoding}\r\n\r\n"
        )
        .into_bytes();
        message.extend_from_slice(section);
        let message = MessageParser::default().parse(&message)?;
        message.root().root_part().text().map(Cow::into_owned)
    }
}

/// The parts of a mail, in its order.
pub(crate) fn parts(body: &BodyStructure<'_>) -> Vec<Part> {
    let mut parts = Vec::new();
    walk(body, "", &mut parts);
    parts
}

fn walk(body: &BodyStructure<'_>, section: &str, parts: &mut Vec<Part>) {
    let (common, other) = match body {
        BodyStructure::Multipart { bodies, .. } => {
            for (number, child) in (1..).zip(bodies) {
                let section = match section {
                    "" => format!("{number}"),
                    parent => format!("{parent}.{number}"),
                };
                walk(child, &section, parts);
            }
            return;
        }
        BodyStructure::Basic { common, other, .. }
        | BodyStructure::Text { common, other, .. }
        | BodyStructure::Message { common, other, .. } => (common, other),
    };
    let disposition = common.disposition.as_ref();
    parts.push(Part {
        // A mail that is one part only has it as section 1.
        section: match section {
            "" => "1".into(),
            section => section.into(),
        },
        mime: format!("{}/{}", common.ty.ty, common.ty.subtype).to_ascii_lowercase(),
        name: name(
            &common.ty.params,
            disposition.and_then(|d| d.params.as_ref()),
        ),
        attachment: disposition.is_some_and(|d| d.ty.eq_ignore_ascii_case("attachment")),
        content_id: other
            .id
            .as_deref()
            .and_then(|id| domain::content_id(&unescaped(id))),
        charset: parameter(&common.ty.params, "charset"),
        encoding: encoding(&other.transfer_encoding),
        octets: other.octets,
    });
}

fn encoding(declared: &ContentEncoding<'_>) -> Encoding {
    match declared {
        ContentEncoding::Base64 => Encoding::Base64,
        ContentEncoding::QuotedPrintable => Encoding::QuotedPrintable,
        ContentEncoding::Other(other) if other.trim().eq_ignore_ascii_case("base64") => {
            Encoding::Base64
        }
        ContentEncoding::Other(other) if other.trim().eq_ignore_ascii_case("quoted-printable") => {
            Encoding::QuotedPrintable
        }
        _ => Encoding::None,
    }
}

fn parameter(params: &BodyParams<'_>, wanted: &str) -> Option<String> {
    let mut params = params.iter().flatten();
    let found = params.find(|(key, _)| key.eq_ignore_ascii_case(wanted));
    found.map(|(_, value)| unescaped(value))
}

/// The `filename` of the disposition, else the `name` of the type. The
/// server gives the parameters as the mail writes them: the headers are
/// made again, so that the pieces and charsets of RFC 2231 and the words of
/// RFC 2047 are decoded as in a mail.
fn name(
    of_type: &BodyParams<'_>,
    of_disposition: Option<&Vec<(Text<'_>, Text<'_>)>>,
) -> Option<String> {
    let mut headers = String::from("Content-Type: application/octet-stream");
    push_parameters(&mut headers, of_type.as_ref());
    headers.push_str("\r\nContent-Disposition: attachment");
    push_parameters(&mut headers, of_disposition);
    headers.push_str("\r\n\r\n");
    let message = MessageParser::default().parse(headers.as_bytes())?;
    let name: String = message
        .root()
        .attachment_name()?
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    (!name.is_empty()).then_some(name)
}

type Text<'a> = Cow<'a, str>;

fn push_parameters(header: &mut String, params: Option<&Vec<(Text<'_>, Text<'_>)>>) {
    for (key, value) in params.into_iter().flatten() {
        if key.is_empty() || !key.bytes().all(is_token) {
            continue;
        }
        // A line break in a value would start another header.
        let value: String = unescaped(value)
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        header.push_str("; ");
        header.push_str(key);
        header.push('=');
        // An extended value (RFC 2231) is written without quotes.
        if key.ends_with('*') && !value.is_empty() && value.bytes().all(is_token) {
            header.push_str(&value);
        } else {
            header.push('"');
            header.push_str(&value.replace('\\', "\\\\").replace('"', "\\\""));
            header.push('"');
        }
    }
}

/// Whether the byte may be in a token of a header (RFC 2045, 5.1).
fn is_token(byte: u8) -> bool {
    byte.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(&byte)
}

/// The most bytes a section may take for `max` bytes of content.
pub(crate) fn most_encoded(max: usize, encoding: Encoding) -> usize {
    match encoding {
        Encoding::None => max,
        // Lines of 60 characters at least, each with its break.
        Encoding::Base64 => {
            let text = max.div_ceil(3).saturating_mul(4);
            text.saturating_add(text / 60 * 2 + 2)
        }
        // Every byte escaped, and a soft break every 72 characters or more.
        Encoding::QuotedPrintable => {
            let text = max.saturating_mul(3);
            text.saturating_add(text / 72 * 3 + 3)
        }
    }
}
