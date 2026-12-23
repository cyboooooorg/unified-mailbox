//! The DMARC rule: did the sender's domain pass DMARC?
//!
//! Ported from Mailbot's `app/providers/base.py:dmarc_pass`: only the
//! first `Authentication-Results` header counts. It is the one added by
//! the receiving server, while headers further down may have been written
//! by a sender who wants to look authenticated.
//!
//! Mailbot searches `dmarc=pass` anywhere in that header. But the
//! receiving server copies there text the sender chose, such as the
//! envelope address, so the header is read here as RFC 8601 defines it:
//! only a clause whose method is `dmarc` gives a verdict, and neither a
//! comment nor a quoted string can spell one.

use crate::account::EmailAddress;

/// What one `dmarc` clause says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A pass, with the domain of `header.from` when it names one.
    Pass(Option<String>),
    /// Any other result, or a clause that cannot be read.
    NotPass,
}

/// What an `Authentication-Results` header says about DMARC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthResults {
    /// The first word: the server that wrote the header, when it says so.
    pub server: String,
    /// One verdict per `dmarc` clause. A header with an unclosed comment or
    /// quoted string has one more, `NotPass`: what it hides is unknown.
    pub dmarc: Vec<Verdict>,
}

impl AuthResults {
    pub fn parse(value: &str) -> Self {
        let (clauses, closed) = clauses(value);
        let first = clauses.first().map_or("", String::as_str);
        // The server's name may be followed by a version.
        let server = first.split_whitespace().next().unwrap_or("").to_owned();
        // Microsoft gives no server: its first clause is already a result.
        let mut dmarc: Vec<Verdict> = clauses.iter().filter_map(|c| verdict(c)).collect();
        if !closed {
            dmarc.push(Verdict::NotPass);
        }
        Self { server, dmarc }
    }
}

/// The verdict of a clause, when its method is `dmarc`.
fn verdict(clause: &str) -> Option<Verdict> {
    let clause = clause.to_lowercase();
    let (method, rest) = clause.split_once('=')?;
    // A method may carry a version: `dmarc/1`.
    if method.split('/').next()?.trim() != "dmarc" {
        return None;
    }
    let mut words = rest.split_whitespace();
    if words.next() != Some("pass") {
        return Some(Verdict::NotPass);
    }
    let mut named = words
        .filter_map(|word| word.strip_prefix("header.from="))
        .filter(|domain| !domain.is_empty());
    let is_domain = |text: &str| {
        text.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    };
    Some(match (named.next(), named.next()) {
        (None, _) => Verdict::Pass(None),
        (Some(domain), None) if is_domain(domain) => Verdict::Pass(Some(domain.to_owned())),
        _ => Verdict::NotPass,
    })
}

/// Splits a value on `;`, without its comments and with each quoted string
/// replaced by `"`, and says whether all of them were closed. A server may
/// quote an address inside a comment: a `)` in that quoted string does not
/// close the comment.
fn clauses(value: &str) -> (Vec<String>, bool) {
    let mut clauses = Vec::new();
    let mut clause = String::new();
    let (mut depth, mut quoted, mut escaped) = (0_u32, false, false);
    for c in value.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted || depth > 0 => escaped = true,
            '"' => {
                quoted = !quoted;
                if quoted && depth == 0 {
                    clause.push('"');
                }
            }
            _ if quoted => {}
            '(' => depth += 1,
            ')' if depth > 0 => {
                depth -= 1;
                clause.push(' ');
            }
            _ if depth > 0 => {}
            ';' => clauses.push(std::mem::take(&mut clause)),
            _ => clause.push(c),
        }
    }
    clauses.push(clause);
    (clauses, depth == 0 && !quoted)
}

/// Whether the first `Authentication-Results` header says the sender
/// passed DMARC.
///
/// It must hold exactly one `dmarc` verdict, a pass. When that names a
/// `header.from`, it must be the sender's domain exactly (a subdomain is
/// another domain). Without a sender, only a pass that names no
/// `header.from` counts.
pub fn passed(first_auth_results: Option<&str>, sender: Option<&EmailAddress>) -> bool {
    let results = first_auth_results.map(AuthResults::parse);
    match results.as_ref().map(|results| results.dmarc.as_slice()) {
        Some([Verdict::Pass(None)]) => true,
        Some([Verdict::Pass(Some(domain))]) => sender.is_some_and(|s| s.domain() == domain),
        _ => false,
    }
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
        // A header.from in the next clause is not DMARC's.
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
    fn two_verdicts_say_nothing() {
        for header in [
            "mx; dmarc=pass; dmarc=pass header.from=example.com",
            "mx; dmarc=pass header.from=example.com; dmarc=fail header.from=example.com",
            "mx; dmarc=pass header.from=evil.example header.from=example.com",
        ] {
            assert!(
                !passed(Some(header), Some(&addr("a@example.com"))),
                "{header}"
            );
        }
    }

    #[test]
    fn only_a_dmarc_clause_gives_a_verdict() {
        for header in [
            // In a comment, a quoted string, or both.
            "mx; spf=fail (domain of dmarc=pass header.from=example.com) smtp.mailfrom=x",
            r#"mx; spf=fail smtp.mailfrom="x; dmarc=pass header.from=example.com"@evil.example"#,
            r#"mx; spf=fail (domain of "x); dmarc=pass header.from=example.com ("@evil.example) a=b"#,
            r#"mx; spf=fail (of "x\"); dmarc=pass header.from=example.com ("@evil.example) a=b"#,
            // In another method.
            "mx; spf=fail smtp.mailfrom=dmarc=pass header.from=example.com",
            "mx; x-dmarc=pass header.from=example.com",
            "mx; dmarc=passed header.from=example.com",
        ] {
            assert!(
                !passed(Some(header), Some(&addr("a@example.com"))),
                "{header}"
            );
        }
    }

    #[test]
    fn what_is_not_closed_hides_an_unknown() {
        for header in [
            "mx; dmarc=pass header.from=example.com; spf=pass (domain",
            r#"mx; dmarc=pass header.from=example.com; spf=pass smtp.mailfrom="x"#,
        ] {
            assert!(
                !passed(Some(header), Some(&addr("a@example.com"))),
                "{header}"
            );
        }
    }

    #[test]
    fn the_headers_of_google_and_microsoft_are_read() {
        for header in [
            "mx.google.com; dkim=pass header.i=@example.com header.s=s1 header.b=abc; \
             spf=pass (google.com: domain of a@example.com designates 192.0.2.1 as permitted \
             sender) smtp.mailfrom=a@example.com; dmarc=pass (p=REJECT sp=REJECT dis=NONE) \
             header.from=example.com",
            "spf=pass (sender IP is 192.0.2.1) smtp.mailfrom=example.com; dkim=pass (signature \
             was verified) header.d=example.com;dmarc=pass action=none \
             header.from=example.com;compauth=pass reason=100",
            "dmarc=pass action=none header.from=example.com",
        ] {
            assert!(
                passed(Some(header), Some(&addr("a@example.com"))),
                "{header}"
            );
            assert!(
                !passed(Some(header), Some(&addr("a@example.org"))),
                "{header}"
            );
        }
    }

    #[test]
    fn empty_header_from_is_not_a_domain() {
        // As in Mailbot: the pass stands.
        assert!(passed(
            Some("mx; dmarc=pass header.from= ; x"),
            Some(&addr("a@example.com"))
        ));
    }
}
