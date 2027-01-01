//! Trusted-sender patterns: an address or a whole domain the user (or the
//! configuration) trusts, and the rules to match a sender against them.

use std::collections::BTreeMap;
use std::fmt;

use thiserror::Error;

use crate::account::EmailAddress;

/// Mailbox providers anyone can register on. Trusting one of them as a
/// domain would trust every stranger on it, so only addresses on them
/// are accepted (Mailbot `app/worker.py:85-89`).
pub const PUBLIC_DOMAINS: [&str; 22] = [
    "gmail.com",
    "googlemail.com",
    "hotmail.com",
    "hotmail.fr",
    "outlook.com",
    "outlook.fr",
    "live.com",
    "live.fr",
    "msn.com",
    "yahoo.com",
    "yahoo.fr",
    "icloud.com",
    "me.com",
    "orange.fr",
    "free.fr",
    "sfr.fr",
    "laposte.net",
    "wanadoo.fr",
    "proton.me",
    "protonmail.com",
    "gmx.fr",
    "gmx.com",
];

/// The number of other legitimate mails (DMARC passed, a category other
/// than spam or unknown, not phishing, not in junk) that makes a sender
/// known. One rescued mail is enough on its own.
pub const KNOWN_MIN_MAILS: u32 = 2;

/// A lowercase domain name: at least two non-empty labels of ASCII
/// letters, digits and `-`. Built only through [`TrustedPattern`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DomainName(String);

impl DomainName {
    fn parse(domain: &str) -> Result<Self, TrustedPatternError> {
        let labels: Vec<&str> = domain.split('.').collect();
        let valid = labels.len() >= 2
            && labels.iter().all(|label| {
                !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            });
        if valid {
            Ok(Self(domain.to_owned()))
        } else {
            Err(TrustedPatternError::InvalidDomain)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a pattern designates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternKind {
    Address,
    Domain,
}

/// An address, or a domain with its subdomains.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TrustedPattern {
    Address(EmailAddress),
    Domain(DomainName),
}

impl TrustedPattern {
    /// Parses a user-written pattern: trimmed, lowercased, one leading `@`
    /// dropped when the rest holds no `@`.
    pub fn parse(raw: &str) -> Result<Self, TrustedPatternError> {
        let lowered = raw.trim().to_lowercase();
        let rest = match lowered.strip_prefix('@') {
            Some(rest) if !rest.contains('@') => rest,
            _ => lowered.as_str(),
        };
        if rest.is_empty() {
            return Err(TrustedPatternError::Empty);
        }
        if rest.contains('@') {
            return EmailAddress::parse(rest)
                .map(Self::Address)
                .map_err(|_| TrustedPatternError::InvalidAddress);
        }
        let domain = DomainName::parse(rest)?;
        if PUBLIC_DOMAINS.contains(&domain.as_str()) {
            return Err(TrustedPatternError::PublicDomain);
        }
        Ok(Self::Domain(domain))
    }

    /// The stored form: the address, or the domain without `@`.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Address(address) => address.as_str(),
            Self::Domain(domain) => domain.as_str(),
        }
    }

    pub fn kind(&self) -> PatternKind {
        match self {
            Self::Address(_) => PatternKind::Address,
            Self::Domain(_) => PatternKind::Domain,
        }
    }

    pub fn matches(&self, sender: &EmailAddress) -> bool {
        match self {
            Self::Address(address) => address == sender,
            Self::Domain(domain) => within(sender.domain(), domain),
        }
    }

    /// Whether every sender `other` matches is matched by this pattern too.
    pub fn covers(&self, other: &TrustedPattern) -> bool {
        match (self, other) {
            (_, Self::Address(address)) => self.matches(address),
            (Self::Domain(domain), Self::Domain(other)) => within(other.as_str(), domain),
            (Self::Address(_), Self::Domain(_)) => false,
        }
    }

    /// The pattern to trust a sender: its domain, or its address when the
    /// domain is public or not a valid pattern domain.
    pub fn for_sender(sender: &EmailAddress) -> Self {
        match Self::parse(sender.domain()) {
            Ok(pattern) => pattern,
            Err(_) => Self::Address(sender.clone()),
        }
    }
}

/// Whether `name` is `domain` or one of its subdomains.
fn within(name: &str, domain: &DomainName) -> bool {
    name == domain.as_str()
        || name
            .strip_suffix(domain.as_str())
            .is_some_and(|prefix| prefix.ends_with('.'))
}

impl fmt::Display for TrustedPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a pattern was refused. Variants are codes: the client translates
/// them.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TrustedPatternError {
    #[error("pattern_empty")]
    Empty,
    #[error("pattern_invalid_address")]
    InvalidAddress,
    #[error("pattern_invalid_domain")]
    InvalidDomain,
    #[error("public_domain")]
    PublicDomain,
}

/// Where a trusted pattern comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternSource {
    Config,
    User,
}

/// The configured patterns and the stored ones, together.
#[derive(Clone, Debug, Default)]
pub struct TrustedSet {
    patterns: BTreeMap<TrustedPattern, PatternSource>,
}

impl TrustedSet {
    pub fn new(
        config: impl IntoIterator<Item = TrustedPattern>,
        stored: impl IntoIterator<Item = TrustedPattern>,
    ) -> Self {
        let mut patterns = BTreeMap::new();
        for pattern in stored {
            patterns.insert(pattern, PatternSource::User);
        }
        for pattern in config {
            patterns.insert(pattern, PatternSource::Config);
        }
        Self { patterns }
    }

    pub fn matches(&self, sender: &EmailAddress) -> bool {
        self.patterns.keys().any(|pattern| pattern.matches(sender))
    }

    /// Whether trusting `pattern` would change nothing.
    pub fn covers(&self, pattern: &TrustedPattern) -> bool {
        self.patterns.keys().any(|held| held.covers(pattern))
    }

    /// `Config` wins when both hold the pattern.
    pub fn source(&self, pattern: &TrustedPattern) -> Option<PatternSource> {
        self.patterns.get(pattern).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(raw: &str) -> EmailAddress {
        EmailAddress::parse(raw).unwrap()
    }

    fn pat(raw: &str) -> TrustedPattern {
        TrustedPattern::parse(raw).unwrap()
    }

    #[test]
    fn parses_an_address() {
        let pattern = pat(" Friend@Example.COM ");
        assert_eq!(pattern.kind(), PatternKind::Address);
        assert_eq!(pattern.as_str(), "friend@example.com");
        assert_eq!(pattern.to_string(), "friend@example.com");
    }

    #[test]
    fn parses_a_domain() {
        for raw in ["Example.com", "@example.com"] {
            let pattern = pat(raw);
            assert_eq!(pattern.kind(), PatternKind::Domain);
            assert_eq!(pattern.as_str(), "example.com");
        }
        assert_eq!(pat("sub.example.co.uk").as_str(), "sub.example.co.uk");
    }

    #[test]
    fn refuses_bad_patterns() {
        for raw in ["", "  ", "@"] {
            assert_eq!(TrustedPattern::parse(raw), Err(TrustedPatternError::Empty));
        }
        for raw in ["a@b@c.test", "@a@b.test", "a @b.test"] {
            assert_eq!(
                TrustedPattern::parse(raw),
                Err(TrustedPatternError::InvalidAddress),
                "{raw}"
            );
        }
        for raw in [
            "com",
            ".example.com",
            "example..com",
            "example.com.",
            "*.example.com",
            "exa mple.com",
            "exämple.com",
        ] {
            assert_eq!(
                TrustedPattern::parse(raw),
                Err(TrustedPatternError::InvalidDomain),
                "{raw}"
            );
        }
    }

    #[test]
    fn refuses_public_domains() {
        for raw in ["gmail.com", "GMAIL.com", "@gmail.com", " outlook.fr "] {
            assert_eq!(
                TrustedPattern::parse(raw),
                Err(TrustedPatternError::PublicDomain),
                "{raw}"
            );
        }
        const MAILBOT: [&str; 22] = [
            "gmail.com",
            "googlemail.com",
            "hotmail.com",
            "hotmail.fr",
            "outlook.com",
            "outlook.fr",
            "live.com",
            "live.fr",
            "msn.com",
            "yahoo.com",
            "yahoo.fr",
            "icloud.com",
            "me.com",
            "orange.fr",
            "free.fr",
            "sfr.fr",
            "laposte.net",
            "wanadoo.fr",
            "proton.me",
            "protonmail.com",
            "gmx.fr",
            "gmx.com",
        ];
        assert_eq!(PUBLIC_DOMAINS.len(), 22);
        for domain in MAILBOT {
            assert!(PUBLIC_DOMAINS.contains(&domain), "{domain}");
            assert_eq!(
                TrustedPattern::parse(domain),
                Err(TrustedPatternError::PublicDomain),
                "{domain}"
            );
        }
    }

    #[test]
    fn error_messages_are_the_codes() {
        assert_eq!(TrustedPatternError::Empty.to_string(), "pattern_empty");
        assert_eq!(
            TrustedPatternError::InvalidAddress.to_string(),
            "pattern_invalid_address"
        );
        assert_eq!(
            TrustedPatternError::InvalidDomain.to_string(),
            "pattern_invalid_domain"
        );
        assert_eq!(
            TrustedPatternError::PublicDomain.to_string(),
            "public_domain"
        );
    }

    #[test]
    fn accepts_an_address_on_a_public_domain() {
        assert_eq!(pat("friend@gmail.com").kind(), PatternKind::Address);
    }

    #[test]
    fn address_matches_only_itself() {
        let pattern = pat("a@example.com");
        assert!(pattern.matches(&addr("a@example.com")));
        assert!(!pattern.matches(&addr("b@example.com")));
        assert!(!pattern.matches(&addr("a+x@example.com")));
    }

    #[test]
    fn domain_matches_itself_and_subdomains() {
        let pattern = pat("example.com");
        assert!(pattern.matches(&addr("a@example.com")));
        assert!(pattern.matches(&addr("a@mail.example.com")));
        assert!(!pattern.matches(&addr("a@evil-example.com")));
        assert!(!pattern.matches(&addr("a@notexample.com")));
        assert!(!pattern.matches(&addr("a@example.com.evil.test")));
    }

    #[test]
    fn a_pattern_covers_what_it_matches_and_no_more() {
        let domain = pat("example.com");
        for covered in ["example.com", "mail.example.com", "a@mail.example.com"] {
            assert!(domain.covers(&pat(covered)), "{covered}");
        }
        assert!(!domain.covers(&pat("notexample.com")));
        assert!(!pat("mail.example.com").covers(&domain));
        let address = pat("a@example.com");
        assert!(address.covers(&address));
        assert!(!address.covers(&pat("b@example.com")));
        assert!(!address.covers(&domain));

        let set = TrustedSet::new([pat("example.org")], [domain]);
        assert!(set.covers(&pat("shop.example.org")));
        assert!(set.covers(&pat("shop.example.com")));
        assert!(!set.covers(&pat("example.net")));
    }

    #[test]
    fn for_sender_keeps_the_address_on_public_domains() {
        assert_eq!(
            TrustedPattern::for_sender(&addr("friend@gmail.com")),
            pat("friend@gmail.com")
        );
        assert_eq!(
            TrustedPattern::for_sender(&addr("news@shop.example.com")),
            pat("shop.example.com")
        );
        assert_eq!(
            TrustedPattern::for_sender(&addr("a@localhost")),
            pat("a@localhost")
        );
    }

    #[test]
    fn set_matches_both_sources_and_prefers_config() {
        let set = TrustedSet::new(
            [pat("example.com")],
            [pat("friend@example.org"), pat("example.com")],
        );
        assert!(set.matches(&addr("x@example.com")));
        assert!(set.matches(&addr("friend@example.org")));
        assert!(!set.matches(&addr("other@example.org")));
        assert_eq!(set.source(&pat("example.com")), Some(PatternSource::Config));
        assert_eq!(
            set.source(&pat("friend@example.org")),
            Some(PatternSource::User)
        );
        assert_eq!(set.source(&pat("example.net")), None);
    }
}
