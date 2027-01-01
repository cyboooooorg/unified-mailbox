use std::fmt;

use async_trait::async_trait;
use domain::{AttachmentId, ImageKind};

use crate::MailHtml;

/// A link of a mail: what it shows, and where it really leads.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct MailLink {
    /// Without tags, runs of spaces as one; may be empty.
    pub text: String,
    /// `http:`, `https:` or `mailto:`, the host in its ASCII form.
    pub url: String,
}

/// Sizes only: the content is the mail's.
impl fmt::Debug for MailLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailLink")
            .field("text_bytes", &self.text.len())
            .field("url_bytes", &self.url.len())
            .finish()
    }
}

/// An image of a mail, told apart from its text: the document names it by its
/// number.
#[derive(Clone, PartialEq, Eq)]
pub enum ViewImage {
    /// Held by the mail; `kind` is what its bytes tell.
    Inline { kind: ImageKind, bytes: Vec<u8> },
    /// An `https:` address, as hostile as the mail.
    Remote { url: String },
}

impl ViewImage {
    fn bytes(&self) -> usize {
        match self {
            ViewImage::Inline { bytes, .. } => bytes.len(),
            ViewImage::Remote { url } => url.len(),
        }
    }
}

/// Sizes only: the content is the mail's.
impl fmt::Debug for ViewImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            ViewImage::Inline { .. } => "Inline",
            ViewImage::Remote { .. } => "Remote",
        };
        f.debug_struct(name).field("bytes", &self.bytes()).finish()
    }
}

/// Sanitized HTML, cut where the source of each image goes.
#[derive(Clone, PartialEq, Eq)]
pub struct CleanMail {
    /// `slots.len() + 1` pieces; slot `i` sits between pieces `i` and `i + 1`,
    /// inside an `img` tag, where a whole attribute fits (` src="…"`).
    /// Joined with nothing in the slots, they show no image.
    pub pieces: Vec<String>,
    /// The index in `images` of each slot.
    pub slots: Vec<usize>,
    /// Distinct, 100 inline and 100 remote at most.
    pub images: Vec<ViewImage>,
    /// The files of the mail the text shows as images
    /// ([`InlineImage::file`](crate::InlineImage::file)), 50 at most.
    pub shown_files: Vec<AttachmentId>,
    /// 200 at most.
    pub links: Vec<MailLink>,
    /// The mail was cut.
    pub truncated: bool,
}

impl CleanMail {
    /// About the memory it takes, for the limit of the views kept.
    pub fn bytes(&self) -> usize {
        fn strings<'a>(all: impl Iterator<Item = &'a String>) -> usize {
            all.map(|s| s.len() + size_of::<String>()).sum()
        }
        strings(self.pieces.iter())
            + self
                .images
                .iter()
                .map(|i| i.bytes() + size_of::<ViewImage>())
                .sum::<usize>()
            + self
                .shown_files
                .iter()
                .map(|file| file.as_str().len() + size_of::<AttachmentId>())
                .sum::<usize>()
            + strings(self.links.iter().flat_map(|link| [&link.text, &link.url]))
            + self.slots.len() * size_of::<usize>()
    }
}

/// Sizes only: the content is the mail's.
impl fmt::Debug for CleanMail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CleanMail")
            .field("bytes", &self.bytes())
            .field("slots", &self.slots.len())
            .field("images", &self.images.len())
            .field("links", &self.links.len())
            .field("truncated", &self.truncated)
            .finish()
    }
}

/// Makes the hostile HTML of a mail safe to show.
#[async_trait]
pub trait MailSanitizer: Send + Sync {
    /// `None` when nothing is left to see.
    async fn clean(&self, mail: MailHtml) -> Option<CleanMail>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_sizes_and_never_the_content() {
        let mail = CleanMail {
            pieces: vec!["<p>PRIVATE".into(), "</p>".into()],
            slots: vec![0],
            images: vec![
                ViewImage::Remote {
                    url: "https://PRIVATE.test/".into(),
                },
                ViewImage::Inline {
                    kind: ImageKind::Png,
                    bytes: b"PRIVATE".to_vec(),
                },
            ],
            shown_files: vec![],
            links: vec![MailLink {
                text: "PRIVATE".into(),
                url: "https://PRIVATE.test/".into(),
            }],
            truncated: false,
        };
        for shown in [
            format!("{mail:?}"),
            format!("{:?}", mail.links),
            format!("{:?}", mail.images),
        ] {
            assert!(!shown.contains("PRIVATE"), "{shown}");
            // The bytes of "PRIVATE", as a list.
            assert!(!shown.contains("80, 82"), "{shown}");
        }
    }

    #[test]
    fn bytes_counts_every_part() {
        let empty = CleanMail {
            pieces: vec![],
            slots: vec![],
            images: vec![],
            shown_files: vec![],
            links: vec![],
            truncated: false,
        };
        let text = "x".repeat(1_000);
        let link = MailLink {
            text: text.clone(),
            url: text.clone(),
        };
        assert_eq!(empty.bytes(), 0);
        for (part, least) in [
            (
                CleanMail {
                    pieces: vec![text.clone()],
                    ..empty.clone()
                },
                1_000,
            ),
            (
                CleanMail {
                    images: vec![ViewImage::Remote { url: text }],
                    ..empty.clone()
                },
                1_000,
            ),
            (
                CleanMail {
                    images: vec![ViewImage::Inline {
                        kind: ImageKind::Png,
                        bytes: vec![0; 1_000],
                    }],
                    ..empty.clone()
                },
                1_000,
            ),
            (
                CleanMail {
                    shown_files: vec![AttachmentId::new("x".repeat(1_000)).unwrap()],
                    ..empty.clone()
                },
                1_000,
            ),
            (
                CleanMail {
                    links: vec![link],
                    ..empty.clone()
                },
                2_000,
            ),
            (
                CleanMail {
                    slots: vec![0; 200],
                    ..empty
                },
                200,
            ),
        ] {
            assert!(part.bytes() >= least, "{part:?}");
        }
    }
}
