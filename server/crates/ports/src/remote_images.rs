//! [`RemoteImages`]: fetches the images a mail points to on the internet.

use std::fmt;

use async_trait::async_trait;
use domain::ImageKind;
use thiserror::Error;

/// An image of the internet. Untrusted data.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteImage {
    /// Told by the bytes.
    pub kind: ImageKind,
    pub bytes: Vec<u8>,
}

/// Sizes only: the content is the sender's.
impl fmt::Debug for RemoteImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteImage")
            .field("kind", &self.kind)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// Why an image could not be had: a code, never its address, which often
/// identifies the recipient.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct RemoteImageError(pub &'static str);

/// Fetches one image. The address was written by a stranger: the
/// implementation refuses any that leads elsewhere than the public internet.
#[async_trait]
pub trait RemoteImages: Send + Sync {
    async fn fetch(&self, url: &str) -> Result<RemoteImage, RemoteImageError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_content() {
        let image = RemoteImage {
            kind: ImageKind::Gif,
            bytes: b"GIF89a".to_vec(),
        };
        assert_eq!(format!("{image:?}"), "RemoteImage { kind: Gif, bytes: 6 }");
    }
}
