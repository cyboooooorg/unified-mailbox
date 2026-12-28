use std::fmt;

use async_trait::async_trait;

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

/// Sanitized HTML, cut where the source of each remote image goes.
#[derive(Clone, PartialEq, Eq)]
pub struct CleanMail {
    /// `slots.len() + 1` pieces; slot `i` sits between pieces `i` and `i + 1`,
    /// inside an `img` tag, where a whole attribute fits (` src="…"`).
    /// Joined with nothing in the slots, they show no remote image.
    pub pieces: Vec<String>,
    /// The index in `remote_images` of each slot.
    pub slots: Vec<usize>,
    /// Distinct `https:` addresses, 100 at most. Each is as hostile as the
    /// mail.
    pub remote_images: Vec<String>,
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
            + strings(self.remote_images.iter())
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
            .field("remote_images", &self.remote_images.len())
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
            remote_images: vec!["https://PRIVATE.test/".into()],
            links: vec![MailLink {
                text: "PRIVATE".into(),
                url: "https://PRIVATE.test/".into(),
            }],
            truncated: false,
        };
        for shown in [format!("{mail:?}"), format!("{:?}", mail.links)] {
            assert!(!shown.contains("PRIVATE"), "{shown}");
        }
    }

    #[test]
    fn bytes_counts_every_part() {
        let empty = CleanMail {
            pieces: vec![],
            slots: vec![],
            remote_images: vec![],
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
                    remote_images: vec![text],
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
