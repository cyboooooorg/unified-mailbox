//! A limit on how deep the parentheses of an answer nest. The crate parses
//! `BODYSTRUCTURE` by recursion, and a mail decides how deep it is: a few
//! hundred levels overflow the stack, which ends the whole process. Past the
//! limit the stream fails before the parser is given the answer, and the
//! connection is dropped as for any answer that cannot be read.

use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::connection::Stream;

/// Real mails stay far under it. Each level costs the parser some 40 kB of
/// stack in a debug build, of the 2 MiB of a thread.
const MAX_DEPTH: usize = 32;

/// Where the stream is in an answer, as far as parentheses go: those of a
/// string or of a literal do not nest.
#[derive(Debug, Default)]
struct Nesting {
    depth: usize,
    quoted: bool,
    escaped: bool,
    /// The bytes of a literal still to come.
    literal: usize,
    /// The size being read between braces.
    brace: Option<usize>,
    /// A literal announced by what the line holds last.
    announced: Option<usize>,
}

impl Nesting {
    /// Reads what comes next. `false` past the limit.
    fn check(&mut self, mut bytes: &[u8]) -> bool {
        while let Some((&byte, rest)) = bytes.split_first() {
            if self.literal > 0 {
                let skipped = self.literal.min(bytes.len());
                self.literal -= skipped;
                bytes = &bytes[skipped..];
                continue;
            }
            bytes = rest;
            match byte {
                b'\r' => {}
                // A line ends what it opened, unless a literal goes on.
                b'\n' => {
                    match self.announced.take() {
                        Some(size) => self.literal = size,
                        None => self.depth = 0,
                    }
                    (self.quoted, self.escaped, self.brace) = (false, false, None);
                }
                _ if self.quoted => {
                    self.quoted = self.escaped || byte != b'"';
                    self.escaped = !self.escaped && byte == b'\\';
                }
                _ => {
                    self.announced = None;
                    let brace = self.brace.take();
                    match byte {
                        b'"' => self.quoted = true,
                        b'(' if self.depth == MAX_DEPTH => return false,
                        b'(' => self.depth += 1,
                        b')' => self.depth = self.depth.saturating_sub(1),
                        b'{' => self.brace = Some(0),
                        b'0'..=b'9' => {
                            let digit = usize::from(byte - b'0');
                            self.brace =
                                brace.map(|size| size.saturating_mul(10).saturating_add(digit));
                        }
                        b'+' => self.brace = brace,
                        b'}' => self.announced = brace,
                        _ => {}
                    }
                }
            }
        }
        true
    }
}

/// A stream whose answers are checked as they are read.
#[derive(Debug)]
pub(crate) struct Shallow {
    inner: Box<dyn Stream>,
    nesting: Nesting,
}

impl Shallow {
    pub(crate) fn new(inner: Box<dyn Stream>) -> Self {
        Self {
            inner,
            nesting: Nesting::default(),
        }
    }
}

impl AsyncRead for Shallow {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        let start = buf.filled().len();
        let read = Pin::new(&mut this.inner).poll_read(cx, buf);
        if matches!(read, Poll::Ready(Ok(()))) && !this.nesting.check(&buf.filled()[start..]) {
            // The parser is given none of it.
            buf.set_filled(start);
            return Poll::Ready(Err(std::io::ErrorKind::InvalidData.into()));
        }
        read
    }
}

impl AsyncWrite for Shallow {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether an answer that comes in `pieces` is let through.
    fn passes(pieces: &[&str]) -> bool {
        let mut nesting = Nesting::default();
        pieces.iter().all(|piece| nesting.check(piece.as_bytes()))
    }

    fn open(count: usize) -> String {
        "(".repeat(count)
    }

    #[test]
    fn parentheses_nest_up_to_the_limit() {
        assert!(passes(&[&open(MAX_DEPTH)]));
        assert!(!passes(&[&open(MAX_DEPTH + 1)]));
        assert!(!passes(&[&open(MAX_DEPTH), "("]));
        // Closed ones no longer count.
        assert!(passes(&[&"()".repeat(1_000)]));
    }

    #[test]
    fn a_string_holds_parentheses_without_nesting() {
        let text = open(100);
        assert!(passes(&[&format!("(\"{text}\")\r\n")]));
        assert!(passes(&[&format!("(\"a\\\" {text}\")\r\n")]));
        assert!(passes(&[&format!("({{100}}\r\n{text})\r\n")]));
        assert!(passes(&["({10", "0+}\r", "\n", &text[..40], &text[40..]]));
        // Past the string, they count again.
        assert!(!passes(&[&format!("(\"a\\\\\" {text}")]));
        assert!(!passes(&[&format!("({{1}}\r\n\"{text}")]));
    }

    #[test]
    fn a_literal_keeps_the_depth_and_a_line_ends_it() {
        let half = open(MAX_DEPTH / 2 + 1);
        assert!(!passes(&[&format!("{half}{{2}}\r\nab{half}")]));
        assert!(passes(&[&format!("{half}\r\n{half}\r\n")]));
        // A brace that does not end the line announces nothing.
        assert!(passes(&[&format!("{half}{{2}} x\r\n{half}")]));
        // Nor does text left open on a line.
        assert!(!passes(&["* OK \"{9}\r\n", &open(100)]));
    }
}
