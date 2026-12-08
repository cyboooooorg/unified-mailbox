//! The DMARC rule: did the sender's domain pass DMARC?
//!
//! Ported from Mailbot's `app/providers/base.py:dmarc_pass`. Only the
//! first `Authentication-Results` header counts: it is the one added by
//! the receiving server, while headers further down may have been written
//! by a sender who wants to look authenticated.
//!
//! The rule is the regex `dmarc=pass[^;]*header\.from=([a-z0-9.-]+)` on
//! the lowercased header, written by hand: the `regex` crate is not a
//! dependency of `domain`.

use crate::account::EmailAddress;

const PASS: &str = "dmarc=pass";
const HEADER_FROM: &str = "header.from=";

fn is_domain_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-'
}

/// The domain a `dmarc=pass` clause names, when it names one: the last
/// `header.from=` of the clause (the regex's `[^;]*` is greedy) that is
/// followed by at least one domain character.
fn header_from(clause: &str) -> Option<&str> {
    let mut found = None;
    for (start, _) in clause.match_indices(HEADER_FROM) {
        let rest = &clause[start + HEADER_FROM.len()..];
        let len = rest
            .find(|c: char| !is_domain_char(c))
            .unwrap_or(rest.len());
        if len > 0 {
            found = Some(&rest[..len]);
        }
    }
    found
}

/// Whether the first `Authentication-Results` header says the sender
/// passed DMARC.
///
/// `dmarc=pass` is required. When the clause also names a `header.from`,
/// it must be the sender's domain exactly (a subdomain is another
/// domain). Without a sender the domain is `""`, so only a pass that
/// names no `header.from` counts.
pub fn passed(first_auth_results: Option<&str>, sender: Option<&EmailAddress>) -> bool {
    let Some(header) = first_auth_results else {
        return false;
    };
    let header = header.to_lowercase();
    let domain = sender.map_or("", EmailAddress::domain);
    let mut found = false;
    for (start, _) in header.match_indices(PASS) {
        found = true;
        let after = &header[start + PASS.len()..];
        let clause = after.split(';').next().unwrap_or("");
        if let Some(named) = header_from(clause) {
            return named == domain;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> EmailAddress {
        EmailAddress::parse(s).unwrap()
    }

    #[test]
    fn no_header_fails() {
        assert!(!passed(None, Some(&addr("a@example.com"))));
    }

    #[test]
    fn pass_with_matching_from() {
        assert!(passed(
            Some("mx.example.net; dmarc=pass (p=none) header.from=example.com; spf=pass"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn uppercase_is_read() {
        assert!(passed(
            Some("mx; DMARC=PASS header.from=Example.com"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn pass_without_header_from_passes() {
        assert!(passed(Some("mx; dmarc=pass"), Some(&addr("a@example.com"))));
    }

    #[test]
    fn other_domain_fails() {
        assert!(!passed(
            Some("mx; dmarc=pass header.from=evil.example"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn subdomain_is_not_the_domain() {
        assert!(!passed(
            Some("mx; dmarc=pass header.from=mail.example.com"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn header_from_after_semicolon_is_another_clause() {
        // `[^;]*`: a header.from in the next clause is not DMARC's.
        assert!(passed(
            Some("mx; dmarc=pass; spf=pass header.from=evil.example"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn fail_fails() {
        assert!(!passed(
            Some("mx; dmarc=fail header.from=example.com"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn no_sender_passes_only_without_header_from() {
        assert!(passed(Some("mx; dmarc=pass"), None));
        assert!(!passed(
            Some("mx; dmarc=pass header.from=example.com"),
            None
        ));
    }

    #[test]
    fn second_pass_clause_can_name_the_header_from() {
        // The first occurrence names none, the second decides.
        assert!(!passed(
            Some("mx; dmarc=pass; dmarc=pass header.from=evil.example"),
            Some(&addr("a@example.com"))
        ));
        assert!(passed(
            Some("mx; dmarc=pass; dmarc=pass header.from=example.com"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn last_header_from_of_the_clause_wins() {
        // Greedy `[^;]*`: the regex captures the last one.
        assert!(!passed(
            Some("mx; dmarc=pass header.from=example.com header.from=evil.example"),
            Some(&addr("a@example.com"))
        ));
    }

    #[test]
    fn empty_header_from_is_not_a_domain() {
        // `header.from=` with no domain character does not match the
        // regex: the pass stands.
        assert!(passed(
            Some("mx; dmarc=pass header.from= ; x"),
            Some(&addr("a@example.com"))
        ));
    }
}
