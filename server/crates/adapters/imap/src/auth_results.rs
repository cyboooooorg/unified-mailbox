//! Did the sender pass DMARC, according to the server the account trusts?
//!
//! A sender can write any `Authentication-Results` header. Only those of
//! the trusted server count, read from the top, where a receiving server
//! adds its own, up to the first of another server.

use domain::{EmailAddress, dmarc};

use crate::headers::Header;

/// Whether the trusted server says the sender passed DMARC: exactly one
/// `dmarc` result, a pass, naming the sender's domain.
pub(crate) fn passed(
    headers: &[Header],
    trusted: Option<&str>,
    sender: Option<&EmailAddress>,
) -> bool {
    let Some(trusted) = trusted else { return false };
    let mut results = Vec::new();
    for (_, value) in headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("authentication-results"))
    {
        let mut clauses = clauses(value).into_iter();
        let server = clauses.next().unwrap_or_default();
        // The server's name may be followed by a version.
        let server = server.split_whitespace().next().unwrap_or("");
        if !server.eq_ignore_ascii_case(trusted) {
            break;
        }
        results.extend(clauses.filter_map(|clause| dmarc_result(&clause)));
    }
    let [(result, Some(domain))] = results.as_slice() else {
        return false;
    };
    if result != "pass" {
        return false;
    }
    // The rule itself stays in `domain`, fed with the parts already read.
    let clean = format!("{trusted}; dmarc=pass header.from={domain}");
    dmarc::passed(Some(&clean), sender)
}

/// The result and the `header.from` of a clause, when it is a `dmarc` one.
fn dmarc_result(clause: &str) -> Option<(String, Option<String>)> {
    let clause = clause.to_lowercase();
    let (method, rest) = clause.split_once('=')?;
    // A method may carry a version: `dmarc/1`.
    if method.split('/').next()?.trim() != "dmarc" {
        return None;
    }
    let mut words = rest.split_whitespace();
    let result = words.next().unwrap_or("").to_owned();
    let domain = words
        .find_map(|word| word.strip_prefix("header.from="))
        .filter(|domain| {
            !domain.is_empty()
                && domain
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        })
        .map(str::to_owned);
    Some((result, domain))
}

/// Splits a value on `;`, without its comments and with each quoted string
/// replaced by `"`, so that neither can spell a result.
fn clauses(value: &str) -> Vec<String> {
    let mut clauses = vec![String::new()];
    let (mut depth, mut quoted, mut escaped) = (0_u32, false, false);
    for c in value.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted || depth > 0 => escaped = true,
            '"' if depth == 0 => {
                quoted = !quoted;
                if quoted {
                    clauses.last_mut().expect("never empty").push('"');
                }
            }
            _ if quoted => {}
            '(' => depth += 1,
            ')' if depth > 0 => {
                depth -= 1;
                clauses.last_mut().expect("never empty").push(' ');
            }
            _ if depth > 0 => {}
            ';' => clauses.push(String::new()),
            _ => clauses.last_mut().expect("never empty").push(c),
        }
    }
    clauses
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUSTED: &str = "mail.protonmail.ch";
    const PASS: &str = "mail.protonmail.ch; dmarc=pass (p=none dis=none) header.from=example.com";

    fn check(values: &[&str]) -> bool {
        let headers: Vec<Header> = values
            .iter()
            .map(|v| ("Authentication-Results".into(), (*v).into()))
            .collect();
        let sender = EmailAddress::parse("ann@example.com").unwrap();
        passed(&headers, Some(TRUSTED), Some(&sender))
    }

    #[test]
    fn one_header_per_method_is_read_whole() {
        assert!(check(&[
            "mail.protonmail.ch; dkim=pass header.d=example.com",
            PASS,
            "mail.protonmail.ch; spf=pass smtp.mailfrom=example.com",
        ]));
        assert!(check(&[
            "Mail.ProtonMail.ch 1; spf=pass; DMARC=Pass header.from=Example.com"
        ]));
        assert!(check(&[
            "mail.protonmail.ch; dmarc/1 = pass header.from=example.com"
        ]));
    }

    #[test]
    fn another_server_is_not_believed() {
        assert!(!check(&[
            "mx.evil.example; dmarc=pass header.from=example.com"
        ]));
        assert!(!check(&[
            "mx.evil.example; dmarc=pass header.from=example.com",
            PASS
        ]));
        assert!(!check(&[]));
        let headers = [("Authentication-Results".to_owned(), PASS.to_owned())];
        let sender = EmailAddress::parse("ann@example.com").unwrap();
        assert!(!passed(&headers, None, Some(&sender)));
        assert!(!passed(&headers, Some(TRUSTED), None));
    }

    #[test]
    fn a_second_verdict_makes_it_doubtful() {
        assert!(!check(&[
            "mail.protonmail.ch; dmarc=fail header.from=example.com",
            PASS
        ]));
        assert!(!check(&[PASS, PASS]));
    }

    #[test]
    fn only_a_pass_for_the_sender_counts() {
        assert!(!check(&[
            "mail.protonmail.ch; dmarc=fail header.from=example.com"
        ]));
        assert!(!check(&[
            "mail.protonmail.ch; dmarc=passed header.from=example.com"
        ]));
        assert!(!check(&[
            "mail.protonmail.ch; dmarc=pass header.from=evil.example"
        ]));
        assert!(!check(&[
            "mail.protonmail.ch; dmarc=pass header.from=example.com/x"
        ]));
        assert!(!check(&["mail.protonmail.ch; dmarc=pass"]));
    }

    #[test]
    fn text_written_by_the_sender_cannot_spell_a_result() {
        for forged in [
            "mail.protonmail.ch; spf=pass smtp.mailfrom=\"; dmarc=pass header.from=example.com\"",
            "mail.protonmail.ch; spf=pass (; dmarc=pass header.from=example.com)",
            "mail.protonmail.ch; spf=pass (a (b) ; dmarc=pass header.from=example.com ;)",
            "mail.protonmail.ch; spf=pass (\\) ; dmarc=pass header.from=example.com ;)",
            "mail.protonmail.ch; spf=pass smtp.mailfrom=\"\\\"; dmarc=pass header.from=example.com\"",
            "mail.protonmail.ch; spf=pass smtp.mailfrom=dmarc=pass header.from=example.com",
        ] {
            assert!(!check(&[forged]), "{forged}");
        }
    }

    #[test]
    fn a_verdict_below_another_server_changes_nothing() {
        assert!(check(&[
            PASS,
            "mx.example.net; dmarc=fail header.from=example.com"
        ]));
    }
}
