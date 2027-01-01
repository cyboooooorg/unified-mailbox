//! The parts of a mail, each under the number of its section (RFC 3501,
//! 6.4.5), as `BODYSTRUCTURE` tells them or as the message itself holds
//! them, and the decoding of what a part holds. Both give the same numbers,
//! names and sizes.
//!
//! Everything here comes from the mail: nothing fails on a strange value,
//! and nothing is logged.

use std::borrow::Cow;
use std::ops::Range;

use async_imap::imap_proto::{BodyParams, BodyStructure, ContentEncoding};
use domain::{DeclaredSize, PartFacts};
use mail_parser::{Encoding, MessageParser, MessagePart, PartFlags};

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
    /// Where the section is in the message, when the parts were read from it.
    pub range: Range<usize>,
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

/// The parts of a mail, in its order, as its structure tells them.
pub(crate) fn parts(body: &BodyStructure<'_>) -> Vec<Part> {
    let mut parts = Vec::new();
    walk(body, "", &mut parts);
    parts
}

/// The number of the child `number` of the section `parent`.
fn child_of(parent: &str, number: usize) -> String {
    match parent {
        "" => format!("{number}"),
        parent => format!("{parent}.{number}"),
    }
}

/// A mail that is one part only has it as section 1.
fn leaf(section: &str) -> String {
    match section {
        "" => "1".into(),
        section => section.into(),
    }
}

fn walk(body: &BodyStructure<'_>, section: &str, parts: &mut Vec<Part>) {
    let (common, other, subject) = match body {
        BodyStructure::Multipart { bodies, .. } => {
            for (number, child) in (1..).zip(bodies) {
                walk(child, &child_of(section, number), parts);
            }
            return;
        }
        BodyStructure::Basic { common, other, .. } | BodyStructure::Text { common, other, .. } => {
            (common, other, None)
        }
        BodyStructure::Message {
            common,
            other,
            envelope,
            ..
        } => (common, other, envelope.subject.as_deref()),
    };
    let disposition = common.disposition.as_ref();
    parts.push(Part {
        section: leaf(section),
        mime: format!("{}/{}", common.ty.ty, common.ty.subtype).to_ascii_lowercase(),
        // An attached mail without a name takes its subject.
        name: name(
            &common.ty.params,
            disposition.and_then(|d| d.params.as_ref()),
        )
        .or_else(|| envelope_subject(subject?)),
        attachment: disposition.is_some_and(|d| d.ty.eq_ignore_ascii_case("attachment")),
        content_id: other
            .id
            .as_deref()
            .and_then(|id| domain::content_id(&unescaped(id))),
        charset: parameter(&common.ty.params, "charset"),
        encoding: encoding(&other.transfer_encoding),
        octets: other.octets,
        range: 0..0,
    });
}

/// The most parts read of a message, those of its attached mails counted.
const PARTS_MAX: usize = 10_000;

/// The parts of a mail, in its order, as the message holds them, and whether
/// they are all its files. The parser does not recurse, and stops at 64
/// levels and [`PARTS_MAX`]: what comes after is no part.
pub(crate) fn of_message(raw: &[u8]) -> (Vec<Part>, bool) {
    // An attached mail is one file: an encoded one need not be decoded.
    let parser = MessageParser::default()
        .max_encoded_nesting(0)
        .max_parts(PARTS_MAX);
    let Some(message) = parser.parse(raw) else {
        return (Vec::new(), true);
    };
    let mut all = message.parts();
    // The limit may be reached inside an attached mail: the files after it
    // are missing all the same.
    let mut complete =
        all.len() < PARTS_MAX || !all.any(|part| part.flags().contains(PartFlags::LIMIT_REACHED));
    let mut parts = Vec::new();
    for leaf in leaves(message.root().root_part()) {
        let limits = PartFlags::LIMIT_REACHED | PartFlags::HEADER_LIMIT;
        let limited = leaf.part.flags().intersects(limits);
        let part = part_of(leaf);
        // A `multipart` left closed, or a part whose type was not read. An
        // attached mail is a file, however deep it goes.
        complete &= !limited || part.is_file();
        parts.push(part);
    }
    (parts, complete)
}

/// A part of a message that holds content, and its section.
pub(crate) struct Leaf<'m> {
    pub section: String,
    /// Directly in a `multipart/digest`.
    in_digest: bool,
    pub part: MessagePart<'m>,
}

/// The parts of a message under `root`, in its order; not what an attached
/// mail holds.
pub(crate) fn leaves(root: MessagePart<'_>) -> Vec<Leaf<'_>> {
    fn walk<'m>(part: MessagePart<'m>, section: &str, in_digest: bool, leaves: &mut Vec<Leaf<'m>>) {
        if !part.is_multipart() {
            leaves.push(Leaf {
                section: leaf(section),
                in_digest,
                part,
            });
            return;
        }
        let digest = part
            .content_type()
            .and_then(|t| t.subtype())
            .is_some_and(|subtype| subtype.eq_ignore_ascii_case("digest"));
        for (number, child) in (1..).zip(part.children()) {
            walk(child, &child_of(section, number), digest, leaves);
        }
    }
    let mut leaves = Vec::new();
    walk(root, "", false, &mut leaves);
    leaves
}

fn part_of(leaf: Leaf<'_>) -> Part {
    let Leaf {
        section,
        in_digest,
        part,
    } = leaf;
    let declared = part.content_type();
    let mime = match declared {
        Some(declared) => format!(
            "{}/{}",
            declared.ctype(),
            declared.subtype().unwrap_or_default()
        )
        .to_ascii_lowercase(),
        // RFC 2046, 5.1.5.
        None if in_digest || part.is_message() => "message/rfc822".into(),
        None => "text/plain".into(),
    };
    // Only an attached mail is decoded to be named.
    let name = part.attachment_name().and_then(printable).or_else(|| {
        (mime == "message/rfc822")
            .then(|| subject(&part.decoded()))
            .flatten()
    });
    let range = part.offset_body() as usize..part.offset_end() as usize;
    Part {
        section,
        name,
        attachment: part
            .content_disposition()
            .is_some_and(|d| d.ctype().eq_ignore_ascii_case("attachment")),
        content_id: part.content_id().and_then(domain::content_id),
        charset: declared
            .and_then(|t| t.attribute("charset"))
            .map(str::to_owned),
        encoding: part.encoding(),
        octets: u32::try_from(range.len()).unwrap_or(u32::MAX),
        range,
        mime,
    }
}

/// A name without control characters; `None` when nothing is left.
fn printable(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    (!name.is_empty()).then_some(name)
}

/// The subject of a message, decoded.
fn subject(message: &[u8]) -> Option<String> {
    let headers = MessageParser::default().parse_headers(message)?;
    printable(headers.subject()?)
}

/// The subject an envelope gives, as the mail writes it: the words of RFC
/// 2047 are still to decode.
fn envelope_subject(subject_of: &[u8]) -> Option<String> {
    let text = unescaped(&String::from_utf8_lossy(subject_of));
    let text = printable(&text)?;
    subject(format!("Subject: {text}\r\n\r\n").as_bytes())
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
    printable(message.root().attachment_name()?)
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
pub(crate) const fn most_encoded(max: usize, encoding: Encoding) -> usize {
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
