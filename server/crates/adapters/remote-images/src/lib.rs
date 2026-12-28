//! `ports::RemoteImages` over HTTPS.
//!
//! The address of an image is written by a stranger, and the server sits on
//! the owner's private networks: only the public internet may be reached.
//! `resolver` checks what a name leads to, `fetch` everything else.

mod fetch;
mod resolver;
#[cfg(test)]
mod tests;

pub use fetch::{ClientBuildError, HttpRemoteImages};
