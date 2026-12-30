//! The files a mail carries: which parts are files, the name each is shown
//! under, and the risk of opening it. Names and types are the mail's,
//! untrusted.

use thiserror::Error;

use crate::image::{INLINE_IMAGE_MAX_BYTES, ImageKind, essence};

/// The largest file a mail can be asked for.
pub const ATTACHMENT_MAX_BYTES: usize = 50_000_000;
/// Longer than any identifier a provider gives.
const ID_MAX_CHARS: usize = 1_024;
/// The most characters of a name, its extension included.
const NAME_MAX_CHARS: usize = 150;
/// A longer text after the last dot is not an extension to keep.
const EXTENSION_MAX_CHARS: usize = 16;

/// What the provider calls one file of a mail. Opaque to the client: 1 to
/// 1,024 characters, no control character. `Debug` may print it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AttachmentId(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("invalid_attachment_id")]
pub struct AttachmentIdError;

impl AttachmentId {
    pub fn new(id: impl Into<String>) -> Result<Self, AttachmentIdError> {
        let id = id.into();
        let length = id.chars().count();
        if length == 0 || length > ID_MAX_CHARS || id.chars().any(char::is_control) {
            return Err(AttachmentIdError);
        }
        Ok(Self(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a mail says of one of its parts.
pub struct PartFacts<'a> {
    pub mime: &'a str,
    pub named: bool,
    /// `Content-Disposition: attachment`.
    pub attachment: bool,
}

/// Whether a part is a file of the mail, not its text nor a container.
/// Images of the text are not told apart here.
pub fn is_file(part: &PartFacts<'_>) -> bool {
    let mime = essence(part.mime);
    if mime.starts_with("multipart/") {
        return false;
    }
    let text = mime.starts_with("text/") && mime != "text/calendar";
    !text || part.named || part.attachment
}

/// Whether the formatted view can show the image, by its declared type and
/// size.
pub fn view_shows(mime: &str, size: Option<u64>) -> bool {
    ImageKind::of_mime(mime).is_some()
        && size.is_none_or(|size| size <= INLINE_IMAGE_MAX_BYTES as u64)
}

/// The name a file is shown and saved under, safe for both: no hidden
/// direction, no path, no ending a system drops. `declared` is the mail's,
/// decoded.
pub fn attachment_name(declared: Option<&str>, mime: &str) -> String {
    let mime = essence(mime);
    let kept: String = declared
        .unwrap_or_default()
        .chars()
        .filter(|&c| !c.is_control() && !is_hidden(c))
        .map(|c| {
            if matches!(c, '/' | '\\' | ':') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let kept = trimmed(&kept);
    if kept.is_empty() {
        return default_name(&mime);
    }
    let mut name = kept.to_owned();
    // The name of an attached mail is its subject.
    if mime == "message/rfc822" && !name.to_ascii_lowercase().ends_with(".eml") {
        name.push_str(".eml");
    }
    cut(&name)
}

/// The characters that change the direction of the text, and those that
/// cannot be seen.
fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{061c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// Windows ignores spaces and dots at the end of a name, so `x.exe.` is a
/// program.
fn trimmed(name: &str) -> &str {
    name.trim_matches(|c: char| c == '.' || c.is_whitespace())
}

fn default_name(mime: &str) -> String {
    let extension = match mime {
        "text/calendar" => return "invite.ics".to_owned(),
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "text/plain" => "txt",
        "text/html" => "html",
        "text/csv" => "csv",
        "application/zip" => "zip",
        "message/rfc822" => "eml",
        _ => return "attachment".to_owned(),
    };
    format!("attachment.{extension}")
}

/// At most [`NAME_MAX_CHARS`], cut before the extension.
fn cut(name: &str) -> String {
    if name.chars().count() <= NAME_MAX_CHARS {
        return name.to_owned();
    }
    let first = |text: &str, chars: usize| text.chars().take(chars).collect::<String>();
    let extension = name
        .rsplit_once('.')
        .map(|(stem, extension)| (stem, extension, extension.chars().count()))
        .filter(|&(_, _, length)| length <= EXTENSION_MAX_CHARS);
    match extension {
        Some((stem, extension, length)) => {
            format!("{}.{extension}", first(stem, NAME_MAX_CHARS - length - 1))
        }
        // The cut may leave a space or a dot at the end.
        None => trimmed(&first(name, NAME_MAX_CHARS)).to_owned(),
    }
}

/// The size a mailbox tells of a file before it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeclaredSize {
    pub bytes: u64,
    /// False when it tells little.
    pub reliable: bool,
}

/// More than 5 % over the limit, for a reliable size only: the size is an
/// estimate, and the content read is what decides.
pub fn surely_too_large(size: Option<DeclaredSize>) -> bool {
    let limit = ATTACHMENT_MAX_BYTES as u64;
    size.is_some_and(|size| size.reliable && size.bytes > limit + limit / 20)
}

/// Why a file is opened only once the user confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentWarning {
    /// The mail may only be shown as text.
    DangerousMail,
    /// A program, or a file that may run code.
    RiskyType,
}

const RISKY_EXTENSIONS: &[&str] = &[
    "exe",
    "scr",
    "com",
    "bat",
    "cmd",
    "pif",
    "msi",
    "msp",
    "jar",
    "js",
    "jse",
    "vbs",
    "vbe",
    "wsf",
    "wsh",
    "ps1",
    "hta",
    "lnk",
    "reg",
    "iso",
    "img",
    "vhd",
    "dll",
    "cpl",
    "docm",
    "xlsm",
    "pptm",
    "html",
    "htm",
    "svg",
    "apk",
    "dmg",
    "app",
    "sh",
    "appx",
    "msix",
    "appinstaller",
    "vhdx",
    "url",
    "scf",
    "inf",
    "chm",
    "xhtml",
    "xht",
    "mht",
    "mhtml",
    "dotm",
    "xlsb",
    "xlam",
    "xltm",
    "ppam",
    "ppsm",
    "potm",
    "one",
    "deb",
    "rpm",
    "run",
    "command",
    "pkg",
    "py",
];

const RISKY_TYPES: &[&str] = &[
    "application/x-msdownload",
    "application/x-msdos-program",
    "application/x-sh",
    "application/java-archive",
    "application/vnd.android.package-archive",
    "application/x-ms-installer",
    "application/hta",
    "text/html",
    "application/xhtml+xml",
    "image/svg+xml",
    "text/javascript",
    "application/javascript",
];

/// `name` is the cleaned one, from [`attachment_name`]; `dangerous`, a mail
/// that may not show formatted.
pub fn attachment_warning(dangerous: bool, name: &str, mime: &str) -> Option<AttachmentWarning> {
    if dangerous {
        return Some(AttachmentWarning::DangerousMail);
    }
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
    let risky = extension.is_some_and(|e| RISKY_EXTENSIONS.contains(&e.as_str()))
        || RISKY_TYPES.contains(&essence(mime).as_str());
    risky.then_some(AttachmentWarning::RiskyType)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identifier_is_1_to_1024_characters_without_control() {
        for raw in ["1", "0.2", "AAMk/+=", "é", &"é".repeat(1_024)] {
            assert_eq!(AttachmentId::new(raw).unwrap().as_str(), raw);
        }
        for raw in ["", "a\nb", "a\0", &"a".repeat(1_025)] {
            assert_eq!(AttachmentId::new(raw), Err(AttachmentIdError), "{raw:?}");
        }
    }

    fn file(mime: &str, named: bool, attachment: bool) -> bool {
        is_file(&PartFacts {
            mime,
            named,
            attachment,
        })
    }

    #[test]
    fn a_container_and_the_text_of_a_mail_are_not_files() {
        assert!(!file("multipart/mixed", false, false));
        assert!(!file("multipart/mixed", true, true));
        assert!(!file("MULTIPART/Related", true, false));
        for mime in [
            "text/plain",
            "text/html",
            "text/x-amp-html",
            "TEXT/PLAIN; charset=utf-8",
        ] {
            assert!(!file(mime, false, false), "{mime}");
            assert!(file(mime, true, false), "{mime}");
            assert!(file(mime, false, true), "{mime}");
        }
    }

    #[test]
    fn the_other_parts_are_files() {
        for mime in [
            "text/calendar",
            "Text/Calendar; method=REQUEST",
            "application/pdf",
            "message/rfc822",
            "image/png",
        ] {
            assert!(file(mime, false, false), "{mime}");
        }
    }

    #[test]
    fn the_view_shows_an_image_of_a_known_kind_within_its_limit() {
        assert!(view_shows("image/png", Some(3_000_000)));
        assert!(!view_shows("image/png", Some(3_000_001)));
        assert!(view_shows("image/png", None));
        for mime in ["image/svg+xml", "image/heic", "application/pdf"] {
            assert!(!view_shows(mime, Some(10)), "{mime}");
        }
    }

    #[test]
    fn a_name_is_cleaned() {
        let cases = [
            (Some("facture.pdf"), "application/pdf", "facture.pdf"),
            (Some("été \u{202e}fdp.exe"), "text/plain", "été fdp.exe"),
            (Some("a\r\nb\0.txt"), "text/plain", "ab.txt"),
            (
                Some("../../etc/x:y\\z.sh"),
                "text/plain",
                "_.._etc_x_y_z.sh",
            ),
            (Some(" x.exe. . "), "text/plain", "x.exe"),
            (None, "application/pdf", "attachment.pdf"),
            (Some(""), "application/pdf", "attachment.pdf"),
            (Some("..."), "application/pdf", "attachment.pdf"),
            (
                Some("\u{202e}\u{200b}"),
                "application/pdf",
                "attachment.pdf",
            ),
            (None, "text/calendar; method=REQUEST", "invite.ics"),
            (None, "Message/RFC822", "attachment.eml"),
            (None, "application/x-unknown", "attachment"),
            (Some("Re: devis"), "message/rfc822", "Re_ devis.eml"),
            (Some("devis.EML"), "message/rfc822", "devis.EML"),
        ];
        for (declared, mime, name) in cases {
            assert_eq!(attachment_name(declared, mime), name, "{declared:?} {mime}");
        }
    }

    #[test]
    fn each_character_that_hides_or_turns_the_text_is_removed() {
        let hidden = [
            '\u{061c}', '\u{200b}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}',
            '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{feff}',
        ];
        for c in hidden {
            let name = attachment_name(Some(&format!("a{c}b.txt")), "text/plain");
            assert_eq!(name, "ab.txt", "{c:?}");
        }
    }

    #[test]
    fn each_usual_type_has_a_default_extension() {
        let cases = [
            ("application/pdf", "pdf"),
            ("image/png", "png"),
            ("image/gif", "gif"),
            ("image/jpeg", "jpg"),
            ("image/webp", "webp"),
            ("image/bmp", "bmp"),
            ("text/plain", "txt"),
            ("text/html", "html"),
            ("text/csv", "csv"),
            ("application/zip", "zip"),
            ("message/rfc822", "eml"),
        ];
        for (mime, extension) in cases {
            let name = attachment_name(None, mime);
            assert_eq!(name, format!("attachment.{extension}"), "{mime}");
        }
    }

    #[test]
    fn a_long_name_is_cut_before_its_extension() {
        let a = |n| "a".repeat(n);
        let name = |declared: String| attachment_name(Some(&declared), "application/pdf");
        assert_eq!(name(a(300) + ".pdf"), a(146) + ".pdf");
        assert_eq!(name(a(300)), a(150));
        assert_eq!(name(a(146) + ".pdf"), a(146) + ".pdf");
        // The extension an attached mail is given is kept too.
        let mail = attachment_name(Some(&a(300)), "message/rfc822");
        assert_eq!(mail, a(146) + ".eml");
        // Characters, not bytes.
        assert_eq!(name("é".repeat(151)), "é".repeat(150));
        // An extension of 16 characters is kept, a longer one is not.
        let kept = "b".repeat(16);
        assert_eq!(name(a(200) + "." + &kept), a(133) + "." + &kept);
        assert_eq!(name(a(200) + "." + &"b".repeat(17)), a(150));
        // Nor a space or a dot left at the end by the cut.
        let long = a(145) + ".exe." + &"b".repeat(20);
        assert_eq!(name(long), a(145) + ".exe");
    }

    #[test]
    fn a_reliable_size_more_than_five_percent_over_is_surely_too_large() {
        let size = |bytes, reliable| Some(DeclaredSize { bytes, reliable });
        assert!(!surely_too_large(size(52_500_000, true)));
        assert!(surely_too_large(size(52_500_001, true)));
        assert!(!surely_too_large(size(200_000_000, false)));
        assert!(!surely_too_large(None));
    }

    /// The two lists of the spec, as written there.
    const SPEC_EXTENSIONS: &str = "exe scr com bat cmd pif msi msp jar js jse vbs vbe wsf wsh ps1
        hta lnk reg iso img vhd dll cpl docm xlsm pptm html htm svg apk dmg app sh
        appx msix appinstaller vhdx url scf inf chm xhtml xht mht mhtml dotm
        xlsb xlam xltm ppam ppsm potm one deb rpm run command pkg py";

    #[test]
    fn each_risky_extension_warns_in_any_case() {
        for extension in SPEC_EXTENSIONS.split_whitespace() {
            for extension in [extension.to_owned(), extension.to_uppercase()] {
                let name = format!("a.{extension}");
                assert_eq!(
                    attachment_warning(false, &name, "application/octet-stream"),
                    Some(AttachmentWarning::RiskyType),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn only_the_last_extension_counts() {
        let warning = |name| attachment_warning(false, name, "application/octet-stream");
        assert_eq!(
            warning("facture.pdf.exe"),
            Some(AttachmentWarning::RiskyType)
        );
        for name in [
            "exe.pdf",
            "photos.zip",
            "a.7z",
            "a.rar",
            "exe",
            "attachment",
        ] {
            assert_eq!(warning(name), None, "{name}");
        }
    }

    #[test]
    fn a_program_html_or_svg_type_warns_whatever_the_name() {
        for mime in [
            "application/x-msdownload",
            "application/x-msdos-program",
            "application/x-sh",
            "application/java-archive",
            "application/vnd.android.package-archive",
            "application/x-ms-installer",
            "application/hta",
            "text/html",
            "application/xhtml+xml",
            "image/svg+xml",
            "text/javascript",
            "application/javascript",
            "Text/HTML; charset=utf-8",
        ] {
            assert_eq!(
                attachment_warning(false, "a.txt", mime),
                Some(AttachmentWarning::RiskyType),
                "{mime}"
            );
        }
        assert_eq!(attachment_warning(false, "a.txt", "text/plain"), None);
    }

    #[test]
    fn a_dangerous_mail_wins_over_a_risky_type() {
        for name in ["a.exe", "a.txt"] {
            assert_eq!(
                attachment_warning(true, name, "text/plain"),
                Some(AttachmentWarning::DangerousMail)
            );
        }
    }
}
