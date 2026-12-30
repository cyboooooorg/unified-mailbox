//! An image told by its content: a mail declares whatever type it likes.

/// The largest inline image kept.
pub const INLINE_IMAGE_MAX_BYTES: usize = 3_000_000;
/// The most bytes of inline images kept of a mail.
pub const INLINE_IMAGES_MAX_BYTES: usize = 8_000_000;
/// The most inline images kept of a mail.
pub const INLINE_IMAGES_MAX: usize = 50;

/// Whether the formatted view has room for all the images of these sizes,
/// each within [`INLINE_IMAGE_MAX_BYTES`]. Not when one has no known size.
pub fn view_has_room(sizes: impl IntoIterator<Item = Option<u64>>) -> bool {
    let (mut count, mut bytes) = (0, 0u64);
    sizes.into_iter().all(|size| {
        let Some(size) = size else {
            return false;
        };
        count += 1;
        bytes = bytes.saturating_add(size);
        count <= INLINE_IMAGES_MAX && bytes <= INLINE_IMAGES_MAX_BYTES as u64
    })
}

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

    /// From a declared type, to judge a part before it is read; `image/jpg`
    /// is taken too.
    pub fn of_mime(mime: &str) -> Option<ImageKind> {
        match essence(mime).as_str() {
            "image/png" => Some(Self::Png),
            "image/gif" => Some(Self::Gif),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            "image/webp" => Some(Self::Webp),
            "image/bmp" => Some(Self::Bmp),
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

/// A declared type without its parameters, in small letters.
pub(crate) fn essence(mime: &str) -> String {
    let mime = mime.split(';').next().unwrap_or_default();
    mime.trim().to_ascii_lowercase()
}

/// The pixels of one image, and of all those of a mail from the same place: a
/// browser decodes them whole, and a few kilobytes can hold any number.
pub const IMAGE_PIXELS_MAX: u64 = 50_000_000;
pub const IMAGES_PIXELS_MAX: u64 = 100_000_000;

/// The size an image will have once decoded, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

impl ImageSize {
    /// From the headers of an image of any [`ImageKind`], nothing decoded.
    /// `None` when they cannot be read, or tell an empty image.
    pub fn of(bytes: &[u8]) -> Option<ImageSize> {
        let (width, height) = match ImageKind::of(bytes)? {
            ImageKind::Png => png_size(bytes),
            ImageKind::Gif => gif_size(bytes),
            ImageKind::Jpeg => jpeg_size(bytes),
            ImageKind::Webp => webp_size(bytes),
            ImageKind::Bmp => bmp_size(bytes),
        }?;
        (width > 0 && height > 0).then_some(ImageSize { width, height })
    }

    pub fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// `N` bytes of `bytes` from `at`.
fn read<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    read(bytes, at).map(|b| u16::from_le_bytes(b).into())
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    read(bytes, at).map(|b| u16::from_be_bytes(b).into())
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    // Browsers refuse a PNG that starts with another chunk.
    (read(bytes, 12)? == *b"IHDR").then_some(())?;
    let width = u32::from_be_bytes(read(bytes, 16)?);
    Some((width, u32::from_be_bytes(read(bytes, 20)?)))
}

/// The screen, or what its frames cover when it is more: browsers make the
/// screen of a wrong header larger.
fn gif_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let colors = |flags: u8| match flags & 0x80 {
        0 => 0,
        _ => 3 << ((flags & 7) + 1),
    };
    let (mut width, mut height) = (le16(bytes, 6)?, le16(bytes, 8)?);
    let mut at = 13 + colors(*bytes.get(10)?);
    // What is missing at the end is not drawn.
    loop {
        match bytes.get(at) {
            Some(b'!') => at += 2,
            Some(b',') => {
                let Some([x, x2, y, y2, w, w2, h, h2, flags]) = read(bytes, at + 1) else {
                    break;
                };
                let end = |start, size| {
                    u32::from(u16::from_le_bytes(start)) + u32::from(u16::from_le_bytes(size))
                };
                width = width.max(end([x, x2], [w, w2]));
                height = height.max(end([y, y2], [h, h2]));
                // The descriptor, its colors, and a byte before the data.
                at += 10 + colors(flags) + 1;
            }
            _ => break,
        }
        // Blocks of data, up to an empty one.
        while let Some(&length) = bytes.get(at) {
            at += 1 + usize::from(length);
            if length == 0 {
                break;
            }
        }
    }
    Some((width, height))
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        // Decoders skip what comes before a marker, and `ff` may repeat.
        at += bytes.get(at..)?.iter().position(|&b| b == 0xff)?;
        at += bytes[at..].iter().position(|&b| b != 0xff)?;
        let marker = bytes[at];
        at += 1;
        match marker {
            // Without content.
            0x00 | 0x01 | 0xd0..=0xd7 => {}
            // A frame: its length, its precision, its size.
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some((be16(bytes, at + 5)?, be16(bytes, at + 3)?));
            }
            // The picture starts, or ends, before any size.
            0xd8..=0xda => return None,
            _ => at += usize::try_from(be16(bytes, at)?).ok().filter(|&l| l >= 2)?,
        }
    }
}

fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    const LOW_14: u32 = 0x3fff;
    match &read(bytes, 12)? {
        b"VP8 " => {
            (read(bytes, 23)? == [0x9d, 0x01, 0x2a]).then_some(())?;
            Some((le16(bytes, 26)? & LOW_14, le16(bytes, 28)? & LOW_14))
        }
        b"VP8L" => {
            (*bytes.get(20)? == 0x2f).then_some(())?;
            let bits = u32::from_le_bytes(read(bytes, 21)?);
            Some(((bits & LOW_14) + 1, (bits >> 14 & LOW_14) + 1))
        }
        b"VP8X" => {
            let [a, b, c, d, e, f] = read(bytes, 24)?;
            let width = u32::from_le_bytes([a, b, c, 0]) + 1;
            Some((width, u32::from_le_bytes([d, e, f, 0]) + 1))
        }
        _ => None,
    }
}

fn bmp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    match u32::from_le_bytes(read(bytes, 14)?) {
        12 => Some((le16(bytes, 18)?, le16(bytes, 20)?)),
        16.. => {
            let width = i32::from_le_bytes(read(bytes, 18)?);
            // Negative when the rows go from the top.
            let height = i32::from_le_bytes(read(bytes, 22)?);
            Some((width.try_into().ok()?, height.unsigned_abs()))
        }
        _ => None,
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

    /// The headers of each kind, written by hand from its format.
    fn headers() -> Vec<(&'static str, Vec<u8>, (u32, u32))> {
        let gif = b"GIF89a\x20\x03\x58\x02\0\0\0".to_vec();
        let colors = b"GIF89a\x01\0\x01\0\x80\0\0,,,,,,".to_vec();
        let frame = b"!\xf9\x04\0\0\0\0\0,\x0a\0\0\0\x58\x02\x20\x03\0\x02\x01x\0;";
        vec![
            (
                "png",
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\x01\0\0\0\0\x02\x58".to_vec(),
                (65_536, 600),
            ),
            ("gif", gif.clone(), (800, 600)),
            // Its frame is larger than its screen.
            ("gif frame", [&gif[..], frame].concat(), (800, 800)),
            ("gif colors", [&colors[..], frame].concat(), (610, 800)),
            (
                "jpeg",
                b"\xff\xd8\xff\xe0\0\x06\xff\xc0\0\0\xff\xff\xc4\0\x02\xff\xc2\0\x0b\x08\x02\x58\x03\x20"
                    .to_vec(),
                (800, 600),
            ),
            (
                "webp",
                b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x20\x43\x58\x82".to_vec(),
                (800, 600),
            ),
            (
                // 799 | 599 << 14
                "webp lossless",
                b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f\x1f\xc3\x95\0".to_vec(),
                (800, 600),
            ),
            (
                "webp extended",
                b"RIFF\0\0\0\0WEBPVP8X\0\0\0\0\0\0\0\0\xff\xff\xff\x57\x02\0".to_vec(),
                (16_777_216, 600),
            ),
            (
                "bmp",
                b"BM\0\0\0\0\0\0\0\0\0\0\0\0\x28\0\0\0\x20\x03\0\0\xa8\xfd\xff\xff".to_vec(),
                (800, 600),
            ),
            (
                "bmp core",
                b"BM\0\0\0\0\0\0\0\0\0\0\0\0\x0c\0\0\0\x20\x03\x58\x02".to_vec(),
                (800, 600),
            ),
        ]
    }

    #[test]
    fn a_size_is_read_from_the_headers() {
        for (name, bytes, (width, height)) in headers() {
            let size = Some(ImageSize { width, height });
            assert_eq!(ImageSize::of(&bytes), size, "{name}");
        }
    }

    #[test]
    fn the_pixels_of_the_largest_image_are_counted() {
        let bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\xff\xff\xff\xff\xff\xff\xff\xff";
        let pixels = ImageSize::of(bytes).unwrap().pixels();
        assert_eq!(pixels, 18_446_744_065_119_617_025);
    }

    #[test]
    fn a_size_that_is_empty_or_wrong_is_none() {
        let others: [&[u8]; 9] = [
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\0\0\0\0\x01",
            b"\x89PNG\r\n\x1a\n\0\0\0\rtEXt\0\0\0\x01\0\0\0\x01",
            b"GIF89a\0\0\x01\0\0\0\0;",
            // The picture before any size, then a segment shorter than its
            // own length.
            b"\xff\xd8\xff\xda\0\x02\xff\xc0\0\x0b\x08\0\x01\0\x01",
            b"\xff\xd8\xff\xe0\0\x01\xff\xc0\0\x0b\x08\0\x01\0\x01",
            b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\0\0\0\x01\0\x01\0",
            b"RIFF\0\0\0\0WEBPALPH\0\0\0\0\x2f\0\0\0\0",
            b"BM\0\0\0\0\0\0\0\0\0\0\0\0\x28\0\0\0\xff\xff\xff\xff\x01\0\0\0",
            b"BM\0\0\0\0\0\0\0\0\0\0\0\0\x0d\0\0\0\x01\0\0\0\x01\0\0\0",
        ];
        for bytes in others {
            assert!(ImageKind::of(bytes).is_some(), "{bytes:?}");
            assert_eq!(ImageSize::of(bytes), None, "{bytes:?}");
        }
    }

    /// Cut anywhere, or with any byte changed: an answer, never a panic.
    #[test]
    fn a_broken_image_never_panics() {
        for (name, bytes, _) in headers() {
            for cut in 0..bytes.len() {
                let size = ImageSize::of(&bytes[..cut]);
                assert!(size.is_none() || name.starts_with("gif"), "{name} {cut}");
            }
            for at in 0..bytes.len() {
                for value in [0, 1, 0x7f, 0x80, 0xfe, 0xff] {
                    let mut wrong = bytes.clone();
                    wrong[at] = value;
                    ImageSize::of(&wrong);
                }
            }
        }
    }

    #[test]
    fn a_kind_is_told_by_a_declared_type_too() {
        let cases = [
            ("image/png", Some(ImageKind::Png)),
            ("image/gif", Some(ImageKind::Gif)),
            ("image/jpeg", Some(ImageKind::Jpeg)),
            ("IMAGE/JPG", Some(ImageKind::Jpeg)),
            ("image/webp; name=a.webp", Some(ImageKind::Webp)),
            ("Image/Bmp", Some(ImageKind::Bmp)),
            ("image/svg+xml", None),
            ("image/heic", None),
            ("", None),
        ];
        for (mime, kind) in cases {
            assert_eq!(ImageKind::of_mime(mime), kind, "{mime}");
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
