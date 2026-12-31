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

/// The characters of the subject that are read.
const SUBJECT_MAX_CHARS: usize = 500;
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
/// Shops say these too: only a number is a code then, and nothing may stand
/// between the two.
const VAGUE_PHRASES: &[&str] = &["your code", "votre code"];

/// The number after one of these names something else.
const OTHER_NUMBERS: &[&str] = &[
    "account",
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
    "number",
    "no",
    "nr",
    "n",
    "id",
    "ending",
    "compte",
    "commande",
    "facture",
    "dossier",
    "reduction",
    "barre",
    "numero",
    "identifiant",
    "terminant",
    "finissant",
];
/// Read through, between such a word and its number.
const FILLERS: &[&str] = &["is", "est", "in", "with", "par"];
/// Between a phrase and the code it leads straight to.
const LINKS: &[&str] = &["is", "est", "the", "following", "le", "suivant"];
/// The code of the sentence follows one of these.
const VERBS: &[&str] = &["is", "est"];
/// What follows a code that comes before its phrase.
const LINKS_AFTER: &[&str] = &["is", "est", "as", "comme"];
/// What makes a number an amount, a duration or a size.
const UNITS: &[&str] = &[
    "€", "$", "£", "₹", "%", "eur", "euro", "euros", "usd", "dollars", "gbp", "pounds", "chf",
    "cad", "inr", "rs", "seconds", "minutes", "hours", "days", "secondes", "heures", "jours",
    "points",
];
/// What the text made from HTML may still hold.
const ENTITIES: &[(&str, &str)] = &[
    ("&eacute;", "é"),
    ("&egrave;", "è"),
    ("&agrave;", "à"),
    ("&rsquo;", "'"),
    ("&#39;", "'"),
    ("&#224;", "à"),
    ("&#232;", "è"),
    ("&#233;", "é"),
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
        let body = match body.char_indices().nth(TEXT_MAX_CHARS) {
            // Without the word that the limit may have cut.
            Some((end, _)) => body[..end].trim_end_matches(|c: char| !c.is_whitespace()),
            None => body,
        };
        let subject: String = subject.chars().take(SUBJECT_MAX_CHARS).collect();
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
        // `**** 4821`: the end of a hidden number.
        let hides = |text: &str| {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| matches!(c, '*' | '•' | '·' | 'x' | '#'))
        };
        let goes_on = |text: &str| is_number(text) || hides(text) || UNITS.contains(&text);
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

    /// Whether the words before `start`, on its line, name another number.
    fn names_another(&self, start: usize) -> bool {
        let before = self.words.partition_point(|word| word.end <= start);
        let mut next = start;
        for word in self.words[..before].iter().rev().take(4) {
            let name = word.folded.as_str();
            let between = &self.chars[word.end..next];
            let abbreviated = matches!(name, "no" | "nr" | "ref");
            let stops = |c: &char| match c {
                '\n' | ',' | '!' | '?' => true,
                '.' => !abbreviated,
                _ => false,
            };
            if between.iter().any(stops) {
                return false;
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
        let sure = |candidate: &Candidate| Some((candidate.code.clone(), true));
        let next = all.partition_point(|candidate| candidate.start < phrase.end);
        let after: Vec<&Candidate> = all[next..]
            .iter()
            .take_while(|candidate| candidate.start - phrase.end <= AFTER_MAX)
            .filter(fits)
            .collect();
        // "Your verification code is 123456"
        if let Some(first) = after.first()
            && self.leads_straight(phrase.end, first.start)
        {
            return sure(first);
        }
        // "123456 is your verification code"
        if let Some(last) = all[..next].last().filter(fits)
            && last.end <= phrase.start
            && !is_year(&last.code)
            && self.is_said_of(last.end, phrase.start)
        {
            return sure(last);
        }
        let mut likely = None;
        for candidate in after.iter().filter(|candidate| !is_year(&candidate.code)) {
            // "Your verification code for Example is 123456"
            let introduced = !phrase.vague && self.introduces(phrase.end, candidate.start);
            if introduced || candidate.alone {
                return sure(candidate);
            }
            if likely.is_none() && candidate.digits && candidate.code.0.len() >= 6 {
                likely = self
                    .is_a_sentence(candidate)
                    .then(|| (candidate.code.clone(), false));
            }
        }
        likely
    }

    /// The words that stand whole between two places.
    fn words_between(&self, from: usize, to: usize) -> &[Word] {
        let first = self.words.partition_point(|word| word.start < from);
        let last = self.words.partition_point(|word| word.end <= to);
        &self.words[first..last.max(first)]
    }

    fn leads_straight(&self, from: usize, to: usize) -> bool {
        let stops = |c: &char| matches!(c, '.' | '!' | '?' | ',' | '(');
        !self.chars[from..to].iter().any(stops)
            && self
                .words_between(from, to)
                .iter()
                .all(|word| LINKS.contains(&word.folded.as_str()))
    }

    /// Whether the code is what the sentence says its phrase is.
    fn introduces(&self, from: usize, to: usize) -> bool {
        if to - from > SENTENCE_MAX || self.stops(from, to) {
            return false;
        }
        let last = self.chars[from..to].iter().rfind(|c| !c.is_whitespace());
        let words = self.words_between(from, to).iter().rev();
        last == Some(&':')
            || words
                .take_while(|word| LINKS.contains(&word.folded.as_str()))
                .any(|word| VERBS.contains(&word.folded.as_str()))
    }

    /// Whether what follows a number, up to the phrase, ties the two.
    fn is_said_of(&self, from: usize, to: usize) -> bool {
        to - from <= BEFORE_MAX
            && !self.stops(from, to)
            && !self.chars[from..to].contains(&':')
            && self
                .words_between(from, to)
                .first()
                .is_some_and(|word| LINKS_AFTER.contains(&word.folded.as_str()))
    }

    /// The text made from HTML has few lines: a number between two sentences
    /// was on its own there.
    fn is_a_sentence(&self, candidate: &Candidate) -> bool {
        let before = self.chars[..candidate.start]
            .iter()
            .rfind(|c| !c.is_whitespace());
        let after = self.chars[candidate.end..]
            .iter()
            .find(|c| !c.is_whitespace());
        before.is_some_and(|c| matches!(c, '.' | '!' | '?'))
            && after.is_none_or(|c| c.is_uppercase())
    }

    fn stops(&self, from: usize, to: usize) -> bool {
        self.chars[from..to]
            .iter()
            .any(|c| matches!(c, '.' | '!' | '?' | ',' | '\n'))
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
            // `XXXX4821`: the end of a hidden number.
            && !part.starts_with(&['X', 'X'])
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
        for phrase in [
            "Verification code",
            "Security code",
            "One-time code",
            "One-time passcode",
            "One-time password",
            "Login code",
            "Log-in code",
            "Sign-in code",
            "Confirmation code",
            "Access code",
            "Authentication code",
            "OTP",
            "Your code",
            "Code de vérification",
            "Code de sécurité",
            "Code à usage unique",
            "Mot de passe à usage unique",
            "Code de connexion",
            "Code de confirmation",
            "Code d'accès",
            "Code de validation",
            "Code d'authentification",
            "Votre code",
        ] {
            gives(&format!("{phrase}: 481516"), "481516");
        }
        for body in [
            "Votre code de vérification est 481516.",
            "Votre code de ve\u{301}rification est 481516.",
            "Votre code de v&eacute;rification est 481516.",
            "Code d’accès : 481516",
            "Code d&rsquo;acc&egrave;s &agrave; usage unique : 481516",
            "Code d&#39;accès : 481516",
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
            ("481\u{ad}516", "481516"),
            ("481&zwnj;516", "481516"),
            ("7KQ2MX8RT4", "7KQ2MX8RT4"),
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
            "481\n516",
            "481, 516",
            "g-481516",
            "G-123",
            "AB-7KQ2",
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
        for body in [
            "Your code SUMMER20 gives you 20% off 1500 products.",
            "Votre code NOEL25 : -25 % sur plus de 3000 articles",
            "Your code has 1204 new issues.",
            "Your code passed 4815 tests",
            "Votre code avantage : 481516",
        ] {
            gives_none(body);
        }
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
            "for 4815 %",
            "for 4815%",
            "before 10:30",
            "for 1623 4815",
            "valid 3600 seconds",
            "valable 3600 secondes",
            "before 12/2026",
            "call +33481516234",
            "call 0481 516 234",
            "call 4815 1623 4215",
            "for order 481516",
            "for order no. 481516",
            "for order number 481516",
            "for invoice 481516",
            "for reference 481516",
            "for customer 481516",
            "for discount 481516",
            "pour la facture 481516",
            "référence : 481516",
            "client 481516",
            "réduction 481516",
            "du compte 481516",
            "ending with 4815",
            "finissant par 4815",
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
            gives(&format!("Your security code {other}\n234 215\n"), "234215");
        }
        gives(
            "Your login code\nSign in to your account\n481516\nThanks",
            "481516",
        );
        gives("Dear customer, 481516 is your login code.", "481516");
        gives(
            "Cher client,\n481516 est votre code de connexion.",
            "481516",
        );
        // What a stop separates says nothing of the code.
        gives("Enter this login code for your order. 481516", "481516");
        gives("Your code is 481516. 10 minutes left", "481516");
        gives("Your code is\n481516\n15 minutes", "481516");
        gives_none("Your code, call +44 481516");
    }

    /// Found by a review: each showed the wrong number.
    #[test]
    fn the_sentence_must_say_that_the_number_is_the_code() {
        for (body, code) in [
            ("Reservation 48151623 - your access code is 5937", "5937"),
            ("Appartement 1204, votre code d'accès est 5937.", "5937"),
            (
                "Pour votre achat de 1250,00 € sur la carte 4821, votre code de validation est 481516.",
                "481516",
            ),
            ("For your purchase of 4999 INR use OTP 481516", "481516"),
            ("From Windows 22631, your sign-in code is 481516.", "481516"),
            ("Your OTP for the card XXXX4821 is 593021.", "593021"),
            (
                "Your OTP for the payment of Rs 4999 at Example is 593021.",
                "593021",
            ),
            ("Your access code for OFFICE365 is 481516.", "481516"),
            ("Votre code de connexion Example est le 481516.", "481516"),
            (
                "Your login code: 481516. If you did not ask for this login code, call 3639.",
                "481516",
            ),
        ] {
            gives(body, code);
        }
        for body in [
            "We sent a verification code to your phone ending 4821.",
            "We sent a verification code to •••• 4821.",
            "The verification code is for *** *** 4821",
            "Nous avons envoyé un code de sécurité au 06 ** ** 4821.",
            "Si vous n'avez pas demandé ce code de connexion, appelez le 3639.",
            "The app reads a one-time password (RFC 6238) from the user.",
            "A one-time password (6238) is read",
            "Each one-time password is signed with HMAC SHA-256.",
            "Your access code is XXXX4821",
            "Never share your one-time password. Example Bank, company number 09446231.",
            "Your login code. NMLS ID 1907924 Example",
            "Code de connexion. Identifiant : 48151623",
            "Meeting ID: 481 5162 3421\nPasscode: 593021",
        ] {
            gives_none(body);
        }
    }

    #[test]
    fn a_long_subject_is_cut() {
        let long = format!("{} your code is 481516", "x ".repeat(250));
        assert_eq!(found(&long, ""), None);
    }

    #[test]
    fn a_year_is_a_code_only_when_the_phrase_leads_straight_to_it() {
        gives("Your code is 2026", "2026");
        gives("Votre code est : 1999", "1999");
        gives_none("Your code, sent in January 2026");
        gives_none("Copyright 2026 your code");
        gives_none("Enter this verification code. 2026");
    }

    #[test]
    fn the_code_may_come_before_the_phrase() {
        gives("481516 is your verification code", "481516");
        gives("Use 481516 as your login code.", "481516");
        gives("481516 is your Example verification code", "481516");
        // The one that follows wins.
        gives("4321 is new, your access code is 5937", "5937");
        for body in [
            "Thanks for 481516. Your verification code follows.",
            "Room 481516: your verification code follows.",
            "481516\nEnter your verification code.",
            "481516 people waited for this verification code",
            "Reservation 481516 - your access code",
            "[PROJ-1234] Reject a used one-time code",
        ] {
            gives_none(body);
        }
    }

    #[test]
    fn the_code_may_come_after_the_sentence() {
        gives("Enter this verification code.\n\n4815\n\nThanks", "4815");
        // One line, as made from HTML: long enough not to be a postcode.
        gives("Enter this verification code. 481516 Thanks", "481516");
        gives_none("Enter this verification code. 48151 Main Street");
        gives_none("Enter this verification code. 7KQ2MX Thanks");
        gives_none("Enter this verification code. 481516 people did");
        gives_none("Never share a login code. Example Ltd, registered as 09446231");
        let far = |length: usize| "x".repeat(length);
        gives(
            &format!("Enter this verification code. {}. 481516", far(196)),
            "481516",
        );
        gives_none(&format!(
            "Enter this verification code. {}. 481516",
            far(197)
        ));
        gives(&format!("The verification code {}: 4815", far(77)), "4815");
        gives_none(&format!("The verification code {}: 4815", far(78)));
    }

    #[test]
    fn what_is_sure_wins_over_what_is_likely() {
        gives(
            "Your login code is 4815. Never share a security code. 162342 Thanks",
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
        gives(
            &format!("{}Your code is 481516", " ".repeat(4981)),
            "481516",
        );
        // Its last digit is out: what is left is not the code.
        gives_none(&format!("{}Your code is 481516", " ".repeat(4982)));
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
