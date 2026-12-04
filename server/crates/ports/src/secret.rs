//! A credential (API key, token) that never shows in logs or `Debug` output.

use std::fmt;

use zeroize::Zeroizing;

/// A credential held in memory.
///
/// `Debug` prints `Secret(***)`, the memory is zeroized on drop, and there
/// is no `Display`, `Serialize` or `PartialEq`: the value leaves only
/// through [`Secret::expose`], at the point where it is used.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    /// The secret value. Never log or store the result.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expose_returns_the_value() {
        assert_eq!(Secret::new("k-test".into()).expose(), "k-test");
    }

    #[test]
    fn debug_hides_the_value() {
        let s = Secret::new("k-test".into());
        let out = format!("{:?}", s);
        assert_eq!(out, "Secret(***)");
        assert!(!out.contains("k-test"));
    }

    #[test]
    fn clone_keeps_the_value() {
        let s = Secret::new("k-test".into());
        assert_eq!(s.clone().expose(), "k-test");
    }
}
