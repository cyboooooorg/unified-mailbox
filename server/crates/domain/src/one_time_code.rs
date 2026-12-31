//! [`one_time_code`]: the sign-in or verification code a mail carries.
//!
//! Better nothing than a wrong number: the mail is in the inbox all the
//! same. The text is a stranger's, so the code is only ever shown as text.

use std::collections::BTreeSet;
use std::fmt;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::classification::Category;
use crate::mail::Location;
use crate::tag::SPAM_KEY;

/// The characters of the text that are read, after the subject.
const TEXT_MAX_CHARS: usize = 5_000;
/// How far after a phrase the code may be.
const AFTER_MAX: usize = 200;
/// How far after a phrase, in its own sentence.
const SENTENCE_MAX: usize = 80;
/// How far before a phrase the code may end.
const BEFORE_MAX: usize = 40;

/// What says that a mail carries a code: folded, a space standing for a
/// hyphen or an apostrophe too.
const PHRASES: &[&str] = &[
    "verification code",
    "security code",
    "one time code",
    "one time passcode",
    "one time password",
    "login code",
    "log in code",
    "sign in code",
    "confirmation code",
    "access code",
    "authentication code",
    "passcode",
    "otp",
    "code de verification",
    "code de securite",
    "code a usage unique",
    "mot de passe a usage unique",
    "code de connexion",
    "code de confirmation",
    "code d acces",
    "code de validation",
    "code d authentification",
];
/// Shops say these too: only a number follows them.
const VAGUE_PHRASES: &[&str] = &["your code", "votre code"];

/// The number after one of these names something else.
const OTHER_NUMBERS: &[&str] = &[
    "order",
    "invoice",
    "reference",
    "ref",
    "customer",
    "client",
    "ticket",
    "case",
    "postal",
    "zip",
    "promo",
    "discount",
    "coupon",
    "voucher",
    "commande",
    "facture",
    "dossier",
    "reduction",
    "barre",
    "barres",
];
/// Read through, between such a word and its number.
const FILLERS: &[&str] = &["number", "no", "nr", "n", "numero", "id", "is", "est"];
/// Between a phrase and the code it leads straight to.
const LINKS: &[&str] = &["is", "est", "the", "following", "le", "suivant"];
/// What makes a number an amount, a duration or a size.
const UNITS: &[&str] = &[
    "€", "$", "£", "%", "eur", "euro", "euros", "usd", "dollars", "gbp", "pounds", "chf",
    "seconds", "minutes", "hours", "days", "secondes", "heures", "jours", "points",
];
/// The end of a card or account number follows.
const ENDINGS: &[&str] = &["ending in", "ending with", "terminant par", "finissant par"];
/// What the text made from HTML may still hold.
const ENTITIES: &[(&str, &str)] = &[
    ("&eacute;", "é"),
    ("&egrave;", "è"),
    ("&agrave;", "à"),
    ("&rsquo;", "'"),
    ("&#39;", "'"),
    ("&zwnj;", ""),
];

/// A code found in a mail: letters, digits, and the hyphen of a code that
/// has letters.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OneTimeCode(String);

impl OneTimeCode {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Hidden: a code opens an account.
impl fmt::Debug for OneTimeCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OneTimeCode(..)")
    }
}

/// The one-time code of a mail, from its subject and the start of its text.
/// `None` when no phrase says that there is one, or when the mail leads to
/// several.
pub fn one_time_code(subject: &str, body: &str) -> Option<OneTimeCode> {
    let text = Text::new(subject, body);
    let phrases = text.phrases();
    if phrases.is_empty() {
        return None;
    }
    let candidates = text.candidates();
    let mut sure = BTreeSet::new();
    let mut likely = BTreeSet::new();
    for phrase in &phrases {
        match text.code_of(phrase, &candidates) {
            Some((code, true)) => sure.insert(code),
            Some((code, false)) => likely.insert(code),
            None => false,
        };
    }
    let mut found = if sure.is_empty() { likely } else { sure };
    match found.len() {
        1 => found.pop_first(),
        _ => None,
    }
}

/// Whether the code of a stored mail may show: not when the mail is taken
/// for spam or phishing, nor in the junk or the trash.
pub fn shows_code(location: &Location, is_phishing: bool, category: Option<&Category>) -> bool {
    !is_phishing
        && !matches!(location, Location::Junk | Location::Trash)
        && !category.is_some_and(|c| c.is_tag(SPAM_KEY))
}

/// A run of letters and digits, folded.
struct Word {
    start: usize,
    end: usize,
    folded: String,
}

/// What stands between two blanks.
struct Chunk {
    start: usize,
    end: usize,
    line: usize,
}

struct Phrase {
    start: usize,
    end: usize,
    vague: bool,
}

struct Candidate {
    start: usize,
    end: usize,
    code: OneTimeCode,
    digits: bool,
    /// Nothing else is on its line.
    alone: bool,
}

struct Text {
    chars: Vec<char>,
    words: Vec<Word>,
    chunks: Vec<Chunk>,
}

impl Text {
    fn new(subject: &str, body: &str) -> Text {
        let body: String = body.chars().take(TEXT_MAX_CHARS).collect();
        let mut raw = format!("{subject}\n{body}");
        for (entity, plain) in ENTITIES {
            raw = raw.replace(entity, plain);
        }
        let chars: Vec<char> = raw.nfc().filter(|c| !is_invisible(*c)).collect();
        let words = runs(&chars, |c| c.is_alphanumeric())
            .map(|(start, end)| Word {
                start,
                end,
                folded: fold(&chars[start..end]),
            })
            .collect();
        let mut line = 0;
        let mut seen = 0;
        let chunks = runs(&chars, |c| !c.is_whitespace())
            .map(|(start, end)| {
                line += chars[seen..start].iter().filter(|c| **c == '\n').count();
                seen = start;
                Chunk { start, end, line }
            })
            .collect();
        Text {
            chars,
            words,
            chunks,
        }
    }

    fn phrases(&self) -> Vec<Phrase> {
        let mut found = Vec::new();
        for at in 0..self.words.len() {
            for (all, vague) in [(PHRASES, false), (VAGUE_PHRASES, true)] {
                for phrase in all {
                    if let Some(end) = self.phrase_at(at, phrase) {
                        let start = self.words[at].start;
                        found.push(Phrase { start, end, vague });
                    }
                }
            }
        }
        found
    }

    /// Where `phrase` ends when it starts at the word `at`.
    fn phrase_at(&self, at: usize, phrase: &str) -> Option<usize> {
        let mut end = None;
        for (offset, wanted) in phrase.split(' ').enumerate() {
            let word = self.words.get(at + offset)?;
            let joined = end.is_none_or(|end: usize| {
                let between = &self.chars[end..word.start];
                between
                    .iter()
                    .all(|c| c.is_whitespace() || matches!(c, '-' | '\'' | '’'))
            });
            if word.folded != wanted || !joined {
                return None;
            }
            end = Some(word.end);
        }
        end
    }

    fn candidates(&self) -> Vec<Candidate> {
        let mut found = Vec::new();
        let mut at = 0;
        while at < self.chunks.len() {
            let (last, candidate) = match self.pair(at) {
                Some(pair) => (at + 1, Some(pair)),
                None => (at, self.single(at)),
            };
            if let Some((start, end, code)) = candidate
                && !self.is_other_number(at, last, start, end)
            {
                let line = self.chunks[at].line;
                let shares = |other: Option<&Chunk>| other.is_some_and(|o| o.line == line);
                found.push(Candidate {
                    start,
                    end,
                    digits: code.bytes().all(|b| b.is_ascii_digit()),
                    alone: !shares(at.checked_sub(1).and_then(|at| self.chunks.get(at)))
                        && !shares(self.chunks.get(last + 1)),
                    code: OneTimeCode(code),
                });
            }
            at = last + 1;
        }
        found
    }

    /// A chunk without what surrounds a word: quotes, brackets, a stop, a
    /// name and its colon.
    fn core(&self, at: usize) -> (usize, usize) {
        let Chunk { start, end, .. } = self.chunks[at];
        let (mut start, mut end) = (start, end);
        if let Some(colon) = self.chars[start..end].iter().position(|c| *c == ':')
            && self.chars[start..start + colon]
                .iter()
                .all(|c| c.is_alphabetic())
        {
            start += colon + 1;
        }
        while start < end && matches!(self.chars[start], '(' | '[' | '"' | '«' | '“' | '*' | '\'')
        {
            start += 1;
        }
        while start < end
            && matches!(
                self.chars[end - 1],
                ')' | ']' | '"' | '»' | '”' | '*' | '\'' | '.' | ',' | ';' | ':' | '!' | '?'
            )
        {
            end -= 1;
        }
        (start, end)
    }

    /// `123 456`: two chunks of as many digits.
    fn pair(&self, at: usize) -> Option<(usize, usize, String)> {
        let next = self.chunks.get(at + 1)?;
        if next.line != self.chunks[at].line {
            return None;
        }
        let (start, middle) = self.core(at);
        let (second, end) = self.core(at + 1);
        // Nothing but blanks between the two groups.
        if middle != self.chunks[at].end || second != next.start {
            return None;
        }
        let (a, b) = (&self.chars[start..middle], &self.chars[second..end]);
        (is_half(a) && is_half(b) && a.len() == b.len())
            .then(|| (start, end, a.iter().chain(b).collect()))
    }

    fn single(&self, at: usize) -> Option<(usize, usize, String)> {
        let (start, end) = self.core(at);
        Some((start, end, code_in(&self.chars[start..end])?))
    }

    /// An amount, a phone number, an order…: `at..=last` are its chunks.
    fn is_other_number(&self, at: usize, last: usize, start: usize, end: usize) -> bool {
        let line = self.chunks[at].line;
        let text = |at: usize| {
            let (start, end) = self.core(at);
            fold(&self.chars[start..end])
        };
        let is_number = |text: &str| {
            let digits = text.strip_prefix('+').unwrap_or(text);
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        };
        let goes_on = |text: &str| is_number(text) || UNITS.contains(&text);
        // The stop of a sentence, or a bracket, separates two numbers.
        if end == self.chunks[last].end
            && self.chunks.get(last + 1).is_some_and(|c| c.line == line)
            && goes_on(&text(last + 1))
        {
            return true;
        }
        if at > 0
            && self.chunks[at - 1].line == line
            && self.core(at - 1).1 == self.chunks[at - 1].end
            && start == self.chunks[at].start
            && goes_on(&text(at - 1))
        {
            return true;
        }
        self.names_another(start)
    }

    /// Whether the words before `start` name another number.
    fn names_another(&self, start: usize) -> bool {
        let before = self.words.partition_point(|word| word.end <= start);
        let near = &self.words[before.saturating_sub(4)..before];
        let last_two: Vec<&str> = near.iter().rev().take(2).map(|w| &*w.folded).collect();
        if let [last, first] = last_two[..]
            && ENDINGS.contains(&format!("{first} {last}").as_str())
        {
            return true;
        }
        let mut next = start;
        for (back, word) in near.iter().rev().enumerate() {
            let name = word.folded.as_str();
            let between = &self.chars[word.end..next];
            let abbreviated = matches!(name, "no" | "nr" | "ref");
            if !abbreviated && between.iter().any(|c| matches!(c, '.' | '!' | '?')) {
                return false;
            }
            // "for your account 1234", but "sign in to your account: 1234".
            if back == 0 && matches!(name, "account" | "compte") && !between.contains(&':') {
                return true;
            }
            if OTHER_NUMBERS.contains(&name) {
                return true;
            }
            if !FILLERS.contains(&name) {
                return false;
            }
            next = word.start;
        }
        false
    }

    /// The code a phrase leads to, and whether the wording leaves no doubt.
    fn code_of(&self, phrase: &Phrase, all: &[Candidate]) -> Option<(OneTimeCode, bool)> {
        let fits = |candidate: &&Candidate| candidate.digits || !phrase.vague;
        let after = all.partition_point(|candidate| candidate.start < phrase.end);
        // "123456 is your verification code"
        let before = all[..after].iter().rev().find(fits).filter(|candidate| {
            candidate.end <= phrase.start
                && phrase.start - candidate.end <= BEFORE_MAX
                && !is_year(&candidate.code)
                && !self.breaks(candidate.end, phrase.start)
        });
        if let Some(candidate) = before {
            return Some((candidate.code.clone(), true));
        }
        let mut likely = None;
        for candidate in all[after..].iter().filter(fits) {
            let distance = candidate.start - phrase.end;
            if distance > AFTER_MAX {
                break;
            }
            let direct = self.leads_straight(phrase.end, candidate.start);
            if is_year(&candidate.code) && !direct {
                continue;
            }
            let same_sentence =
                distance <= SENTENCE_MAX && !self.ends_sentence(phrase.end, candidate.start);
            if direct || same_sentence || candidate.alone {
                return Some((candidate.code.clone(), true));
            }
            // The text made from HTML has few lines: a long number is told
            // from a postcode.
            if likely.is_none() && candidate.digits && candidate.code.0.len() >= 6 {
                likely = Some((candidate.code.clone(), false));
            }
        }
        likely
    }

    fn leads_straight(&self, from: usize, to: usize) -> bool {
        if self.chars[from..to]
            .iter()
            .any(|c| matches!(c, '.' | '!' | '?'))
        {
            return false;
        }
        let first = self.words.partition_point(|word| word.start < from);
        self.words[first..]
            .iter()
            .take_while(|word| word.end <= to)
            .all(|word| LINKS.contains(&word.folded.as_str()))
    }

    fn ends_sentence(&self, from: usize, to: usize) -> bool {
        self.chars[from..to]
            .iter()
            .any(|c| matches!(c, '.' | '!' | '?' | '\n'))
    }

    /// As [`ends_sentence`](Self::ends_sentence); what a colon introduces
    /// is not told by what precedes it either.
    fn breaks(&self, from: usize, to: usize) -> bool {
        self.ends_sentence(from, to) || self.chars[from..to].contains(&':')
    }
}

/// The code a word is, if it has the form of one.
fn code_in(word: &[char]) -> Option<String> {
    let all_digits = |part: &[char]| part.iter().all(char::is_ascii_digit);
    let is_code = |part: &[char]| {
        part.iter()
            .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
            && part.iter().any(char::is_ascii_digit)
            && part.iter().any(char::is_ascii_uppercase)
    };
    let parts: Vec<&[char]> = word.split(|c| *c == '-').collect();
    match parts[..] {
        [one] if all_digits(one) => (4..=8).contains(&one.len()).then(|| word.iter().collect()),
        [one] => ((6..=10).contains(&one.len()) && is_code(one)).then(|| word.iter().collect()),
        // `G-123456`
        [[letter], digits] if letter.is_ascii_uppercase() => {
            ((4..=8).contains(&digits.len()) && all_digits(digits)).then(|| digits.iter().collect())
        }
        [a, b] if is_half(a) && is_half(b) && a.len() == b.len() => {
            Some(a.iter().chain(b).collect())
        }
        [a, b] => {
            let sized = |part: &[char]| (3..=5).contains(&part.len());
            (sized(a) && sized(b) && is_code(&[a, b].concat())).then(|| word.iter().collect())
        }
        _ => None,
    }
}

/// Half of a code cut in two.
fn is_half(part: &[char]) -> bool {
    matches!(part.len(), 3 | 4) && part.iter().all(char::is_ascii_digit)
}

fn is_year(code: &OneTimeCode) -> bool {
    code.0.len() == 4 && matches!(&code.0[..2], "19" | "20")
}

/// Spreads a code, or pads the start of a mail, without being seen.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{34f}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}'
    )
}

/// Lowercase, without accents.
fn fold(chars: &[char]) -> String {
    chars
        .iter()
        .flat_map(|c| c.to_lowercase())
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}

/// The longest runs of characters that are `inside`.
fn runs(chars: &[char], inside: impl Fn(char) -> bool) -> impl Iterator<Item = (usize, usize)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + chars[at..].iter().position(|c| inside(*c))?;
        let length = chars[start..].iter().position(|c| !inside(*c));
        at = length.map_or(chars.len(), |length| start + length);
        Some((start, at))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(subject: &str, body: &str) -> Option<String> {
        one_time_code(subject, body).map(|code| code.0)
    }

    #[track_caller]
    fn gives(body: &str, code: &str) {
        assert_eq!(found("Hello", body).as_deref(), Some(code), "{body:?}");
    }

    #[track_caller]
    fn gives_none(body: &str) {
        assert_eq!(found("Hello", body), None, "{body:?}");
    }

    #[test]
    fn every_phrase_leads_to_its_code() {
        for phrase in PHRASES.iter().chain(VAGUE_PHRASES) {
            gives(&format!("{phrase}: 481516"), "481516");
        }
        for body in [
            "Votre code de vérification est 481516.",
            "Votre code de ve\u{301}rification est 481516.",
            "Votre code de v&eacute;rification est 481516.",
            "Code d’accès : 481516",
            "Code d'accès : 481516",
            "Code à usage unique : 481516",
            "Your ONE-TIME password is 481516",
            "Your verification\ncode is 481516",
        ] {
            gives(body, "481516");
        }
    }

    #[test]
    fn without_a_phrase_there_is_no_code() {
        for body in [
            "481516",
            "The number is 481516.",
            "Read the code of conduct: 481516",
            "The verification. Code 481516",
            "Encode: 481516",
        ] {
            gives_none(body);
        }
    }

    #[test]
    fn the_forms_of_a_code() {
        for (written, code) in [
            ("4815", "4815"),
            ("48151623", "48151623"),
            ("481 516", "481516"),
            ("481\u{a0}516", "481516"),
            ("481-516", "481516"),
            ("4815 1623", "48151623"),
            ("G-481516", "481516"),
            ("7KQ2MX", "7KQ2MX"),
            ("7KQ-2MX", "7KQ-2MX"),
            ("(481516)", "481516"),
            ("**481516**", "481516"),
            ("«481516»", "481516"),
            ("481\u{200b}516", "481516"),
        ] {
            gives(&format!("Your verification code is {written}."), code);
        }
        gives("Verification code:481516", "481516");
        for written in [
            "481",
            "481516234",
            "4815162342",
            "7kq2mx",
            "ABCDEF",
            "7KQ2M",
            "7KQ2MX7KQ2M",
            "ABC-DEF",
            "481 5162",
            "48 15",
        ] {
            gives_none(&format!("Your verification code is {written}."));
        }
    }

    #[test]
    fn a_vague_phrase_leads_to_digits_only() {
        gives("Your code: 481516", "481516");
        gives_none("Use your code SAVE2026 before Sunday.");
        gives_none("Votre code : NOEL25");
        gives("Your access code: SAVE2026", "SAVE2026");
    }

    #[test]
    fn other_numbers_are_left_out() {
        for other in [
            "at https://example.test/481516",
            "from 481516@example.test",
            "for 4815€",
            "for 4815 €",
            "for EUR 4815",
            "for 4815.16",
            "valid 3600 seconds",
            "valable 3600 secondes",
            "before 12/2026",
            "call +33481516234",
            "call 0481 516 234",
            "call 4815 1623 4215",
            "for order 481516",
            "for order no. 481516",
            "for order number 481516",
            "pour la commande n° 481516",
            "postal 75001",
            "promo 481516",
            "for account 481516",
            "for the card ending in 4815",
            "de la carte se terminant par 4815",
            "#481516",
            "in 2026",
        ] {
            gives_none(&format!("Your security code {other}"));
            // The code itself is still found after it.
            gives(
                &format!("Your security code {other}\n481516\n").replace("481516\n", "234 215\n"),
                "234215",
            );
        }
        gives("Your code to sign in to your account: 481516", "481516");
        gives("Votre facture. Code de connexion : 481516", "481516");
    }

    #[test]
    fn a_year_is_a_code_only_when_the_phrase_leads_straight_to_it() {
        gives("Your code is 2026", "2026");
        gives("Votre code est : 1999", "1999");
        gives_none("Your code, sent in January 2026");
        gives_none("Copyright 2026 your code");
    }

    #[test]
    fn the_code_may_come_before_the_phrase() {
        gives("481516 is your verification code", "481516");
        gives("Use 481516 as your login code.", "481516");
        // It wins over a number that follows.
        gives(
            "481516 is your verification code, do not share it, 2342 people did",
            "481516",
        );
        for body in [
            "Thanks for 481516. Your verification code follows.",
            "Room 481516: your verification code follows.",
            "481516\nEnter your verification code.",
            "481516 people of the whole company waited for this verification code",
        ] {
            gives_none(body);
        }
    }

    #[test]
    fn the_code_may_come_after_the_sentence() {
        gives("Enter this verification code.\n\n4815\n\nThanks", "4815");
        // One line, as made from HTML: long enough not to be a postcode.
        gives("Enter this verification code. 481516 Thanks", "481516");
        gives_none("Enter this verification code. 4815 Main Street");
        gives_none("Enter this verification code. 7KQ2MX Thanks");
        let far = "x".repeat(AFTER_MAX);
        gives_none(&format!("Enter this verification code. {far} 481516"));
        let far = "x".repeat(SENTENCE_MAX);
        gives_none(&format!("Enter this verification code {far} 4815"));
    }

    #[test]
    fn what_is_sure_wins_over_what_is_likely() {
        gives(
            "Your login code is 4815. Never share a security code. 162342 people did.",
            "4815",
        );
    }

    #[test]
    fn two_codes_are_none() {
        gives_none("Your login code is 4815. Your access code is 1623.");
        gives(
            "Your login code is 4815. Again, the access code: 4815",
            "4815",
        );
    }

    #[test]
    fn the_subject_is_read_too() {
        assert_eq!(
            found("481516 is your verification code", "").as_deref(),
            Some("481516")
        );
        assert_eq!(
            found("Your verification code", "481516").as_deref(),
            Some("481516")
        );
        assert_eq!(found("", ""), None);
    }

    #[test]
    fn only_the_start_of_the_text_is_read() {
        let code = "Your code is 481516";
        let room = TEXT_MAX_CHARS - code.len();
        gives(&format!("{}{code}", " ".repeat(room)), "481516");
        gives_none(&format!("{}{code}", " ".repeat(room + 13)));
    }

    #[test]
    fn a_hostile_text_is_read_quickly() {
        let start = std::time::Instant::now();
        for body in [
            "your code ".repeat(500),
            "4815 ".repeat(1000),
            "otp 4815 ".repeat(600),
        ] {
            let _ = found("", &body);
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn a_dangerous_or_discarded_mail_shows_no_code() {
        let tag = |key| Category::Tag(crate::tag::TagKey::from_stored(key).unwrap());
        let (work, spam) = (tag("work"), tag("spam"));
        for location in [Location::Inbox, Location::Archive] {
            assert!(shows_code(&location, false, None));
            assert!(shows_code(&location, false, Some(&work)));
            assert!(!shows_code(&location, true, Some(&work)));
            assert!(!shows_code(&location, false, Some(&spam)));
        }
        for location in [Location::Junk, Location::Trash] {
            assert!(!shows_code(&location, false, None));
        }
    }

    #[test]
    fn debug_hides_the_code() {
        let code = one_time_code("Your code is 481516", "").unwrap();
        assert_eq!(format!("{code:?}"), "OneTimeCode(..)");
        assert_eq!(code.as_str(), "481516");
    }
}
