//! The random tokens that open what is kept in memory for a device, without
//! any other authentication: 32 random bytes in base64url without padding.
//! Their `Debug` never prints them.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ports::SecretGenerator;
use sha2::{Digest, Sha256};

/// Random bytes in a token: 256 bits.
const TOKEN_BYTES: usize = 32;

macro_rules! token {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name(String);

        impl $name {
            pub(crate) fn generate(secrets: &dyn SecretGenerator) -> $name {
                $name(random(secrets))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    };
}

token!(
    /// Opens one view.
    ViewToken
);
token!(
    /// Downloads one file of a mail.
    LinkToken
);

fn random(secrets: &dyn SecretGenerator) -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    secrets.fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// What a store keeps of a token: the time a lookup takes tells nothing of
/// it.
pub(crate) fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}
