//! An image told by its content: a mail declares whatever type it likes.

/// The kinds of image a mail may show. SVG is not one: it holds markup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Gif,
    Jpeg,
    Webp,
    Bmp,
}

impl ImageKind {
    /// From the first bytes, never from a declared type.
    pub fn of(bytes: &[u8]) -> Option<ImageKind> {
        match bytes {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some(Self::Png),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Self::Gif),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            [b'B', b'M', ..] => Some(Self::Bmp),
            _ => None,
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Bmp => "image/bmp",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_is_told_by_its_signature() {
        let table: [(&[u8], ImageKind, &str); 6] = [
            (b"\x89PNG\r\n\x1a\n...", ImageKind::Png, "image/png"),
            (b"GIF87a...", ImageKind::Gif, "image/gif"),
            (b"GIF89a...", ImageKind::Gif, "image/gif"),
            (b"\xff\xd8\xff\xe0...", ImageKind::Jpeg, "image/jpeg"),
            (b"RIFF\x04\0\0\0WEBPVP8 ", ImageKind::Webp, "image/webp"),
            (b"BM\x3a\0\0\0", ImageKind::Bmp, "image/bmp"),
        ];
        for (bytes, kind, mime) in table {
            assert_eq!(ImageKind::of(bytes), Some(kind), "{mime}");
            assert_eq!(kind.mime(), mime);
        }
    }

    #[test]
    fn anything_else_is_no_image() {
        let others: [&[u8]; 7] = [
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
            b"<?xml version='1.0'?><svg/>",
            b"<!doctype html><p>x</p>",
            b"",
            b"RIFF\x04\0\0\0",
            b"RIFF\x04\0\0\0WAVEfmt ",
            b"\x89PNG",
        ];
        for bytes in others {
            assert_eq!(ImageKind::of(bytes), None, "{bytes:?}");
        }
    }
}
