//! What the classifier says about a mail.
//!
//! The classification is data: the code decides every action from it
//! (see `decision`), the model never triggers one.

use thiserror::Error;

use crate::tag::{Tag, TagKey};

/// The category stored for a mail: the tag of its classification, or
/// `Unknown` when the classifier gave none (refused, or answered too
/// long and was cut: see [`NoAnswer`]). A
/// [`Classification`] always names a tag.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Tag(TagKey),
    Unknown,
}

impl Category {
    pub fn is_tag(&self, key: &str) -> bool {
        matches!(self, Self::Tag(tag) if tag.as_str() == key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Priority {
    High,
    Normal,
    Low,
}

impl Priority {
    /// Stable code, used in storage and in the API.
    pub fn as_code(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "high" => Some(Self::High),
            "normal" => Some(Self::Normal),
            "low" => Some(Self::Low),
            _ => None,
        }
    }
}

/// How sure the classifier is that a mail is spam, from 0 to 100.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpamConfidence(u8);

impl SpamConfidence {
    pub const MAX: u8 = 100;

    /// Brings any integer into 0..=100: the model may answer outside it.
    pub fn clamped(value: i64) -> Self {
        // The clamp keeps the value within u8.
        Self(value.clamp(0, i64::from(Self::MAX)) as u8)
    }

    pub fn new(value: u8) -> Option<Self> {
        (value <= Self::MAX).then_some(Self(value))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

/// The classifier's verdict on one mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classification {
    pub category: TagKey,
    pub priority: Priority,
    pub needs_reply: bool,
    pub is_phishing: bool,
    pub spam_confidence: SpamConfidence,
    /// One line, written by the classifier in the user's language.
    pub summary: String,
    /// Why the classifier chose the category, in the user's language.
    pub reason: String,
}

impl Classification {
    /// Longest `summary` or `reason` kept, in characters: the model is
    /// asked for much less, but its answer is not trusted.
    pub const TEXT_MAX_CHARS: usize = 300;

    /// Checks a classifier's answer against the live tags.
    ///
    /// The category must be the exact key of one of `tags` (so never the
    /// reserved `unknown`) and the priority a known code; the spam
    /// confidence is clamped to 0..=100; `summary` and `reason` are made
    /// plain text (markup tags and trailing symbols removed, whitespace
    /// collapsed) and cut to [`Self::TEXT_MAX_CHARS`]
    /// characters.
    pub fn from_answer(answer: ClassifierAnswer, tags: &[Tag]) -> Result<Self, AnswerError> {
        let category = tags
            .iter()
            .find(|tag| tag.key.as_str() == answer.category)
            .map(|tag| tag.key.clone())
            .ok_or(AnswerError::UnknownCategory)?;
        let priority = Priority::from_code(&answer.priority).ok_or(AnswerError::UnknownPriority)?;
        Ok(Self {
            category,
            priority,
            needs_reply: answer.needs_reply,
            is_phishing: answer.is_phishing,
            spam_confidence: SpamConfidence::clamped(answer.spam_confidence),
            summary: bounded_text(&answer.summary),
            reason: bounded_text(&answer.reason),
        })
    }
}

/// Plain text: each markup tag (`<`, an optional `/`, an ASCII letter, up
/// to the next `>`) becomes a space, whitespace runs collapse to one
/// space, and trailing symbols ([`TRAILING_JUNK`], and closing braces
/// left unbalanced) are dropped. A model at low effort sometimes ends a
/// summary with `</br>`, `}`, `*` or `} {`.
fn plain_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let name = after.strip_prefix('/').unwrap_or(after);
        let is_tag = name.starts_with(|c: char| c.is_ascii_alphabetic());
        match after.find('>').filter(|_| is_tag) {
            Some(end) => {
                out.push(' ');
                rest = &after[end + 1..];
            }
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    let mut text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    while let Some(last) = text.chars().last() {
        let junk = TRAILING_JUNK.contains(last)
            || (last == '}' && text.matches('}').count() > text.matches('{').count());
        if !junk {
            break;
        }
        text.pop();
        text.truncate(text.trim_end().len());
    }
    text
}

/// Symbols a sentence never ends with, dropped from the end of a text.
/// Closing quotes, parentheses and brackets are kept; `}` is dropped only
/// when unbalanced.
const TRAILING_JUNK: &str = "{*#_|`~^=+/\\<>";

/// Plain text ([`plain_text`]), cut to [`Classification::TEXT_MAX_CHARS`]
/// characters, and trimmed again so the cut leaves no trailing space.
fn bounded_text(raw: &str) -> String {
    let cut: String = plain_text(raw)
        .chars()
        .take(Classification::TEXT_MAX_CHARS)
        .collect();
    cut.trim_end().to_owned()
}

/// A classifier's answer for one mail, as parsed by an adapter from the
/// model's output. Untrusted: [`Classification::from_answer`] checks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifierAnswer {
    pub category: String,
    pub priority: String,
    pub needs_reply: bool,
    pub is_phishing: bool,
    pub spam_confidence: i64,
    pub summary: String,
    pub reason: String,
}

/// Why a classifier's answer cannot become a [`Classification`]: an error
/// for that mail. Variants are codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum AnswerError {
    /// The category is not the key of a live tag.
    #[error("classifier_unknown_category")]
    UnknownCategory,
    /// The priority is not a known code.
    #[error("classifier_unknown_priority")]
    UnknownPriority,
}

/// The classifier gave no classification for a mail. The use case stores
/// the mail as [`Category::Unknown`], with a reason telling the two apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoAnswer {
    /// The model refused to classify the mail.
    Refused,
    /// The answer was cut before it was complete.
    Truncated,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag::{Color, TagDescription, TagName};

    #[test]
    fn confidence_is_clamped() {
        assert_eq!(SpamConfidence::clamped(-5).get(), 0);
        assert_eq!(SpamConfidence::clamped(250).get(), 100);
        assert_eq!(SpamConfidence::clamped(42).get(), 42);
        assert_eq!(SpamConfidence::new(101), None);
        assert_eq!(SpamConfidence::new(100).map(SpamConfidence::get), Some(100));
    }

    #[test]
    fn priority_codes_round_trip() {
        for p in [Priority::High, Priority::Normal, Priority::Low] {
            assert_eq!(Priority::from_code(p.as_code()), Some(p));
        }
        assert_eq!(Priority::from_code("haute"), None);
    }

    #[test]
    fn category_matches_tag_key() {
        let c = Category::Tag(TagKey::from_stored("spam").unwrap());
        assert!(c.is_tag("spam") && !c.is_tag("work"));
        assert!(!Category::Unknown.is_tag("spam"));
    }

    fn tag(key: &str) -> Tag {
        Tag {
            key: TagKey::from_stored(key).unwrap(),
            name: Some(TagName::parse(key).unwrap()),
            description: Some(TagDescription::parse("Invented description.").unwrap()),
            color: Color::default_color(),
        }
    }

    fn tags() -> Vec<Tag> {
        vec![tag("spam"), tag("work")]
    }

    fn answer() -> ClassifierAnswer {
        ClassifierAnswer {
            category: "work".to_owned(),
            priority: "normal".to_owned(),
            needs_reply: true,
            is_phishing: false,
            spam_confidence: 10,
            summary: "A meeting request.".to_owned(),
            reason: "Asks for a slot.".to_owned(),
        }
    }

    fn with_category(category: &str) -> ClassifierAnswer {
        ClassifierAnswer {
            category: category.to_owned(),
            ..answer()
        }
    }

    #[test]
    fn valid_answer_becomes_a_classification() {
        let c = Classification::from_answer(answer(), &tags()).unwrap();
        assert_eq!(c.category.as_str(), "work");
        assert_eq!(c.priority, Priority::Normal);
        assert!(c.needs_reply);
        assert!(!c.is_phishing);
        assert_eq!(c.spam_confidence.get(), 10);
        assert_eq!(c.summary, "A meeting request.");
        assert_eq!(c.reason, "Asks for a slot.");
    }

    #[test]
    fn flags_and_priorities_are_carried_over() {
        let a = ClassifierAnswer {
            needs_reply: false,
            is_phishing: true,
            ..answer()
        };
        let c = Classification::from_answer(a, &tags()).unwrap();
        assert!(!c.needs_reply);
        assert!(c.is_phishing);
        for p in [Priority::High, Priority::Normal, Priority::Low] {
            let a = ClassifierAnswer {
                priority: p.as_code().to_owned(),
                ..answer()
            };
            assert_eq!(Classification::from_answer(a, &tags()).unwrap().priority, p);
        }
    }

    #[test]
    fn category_outside_the_tags_is_rejected() {
        assert_eq!(
            Classification::from_answer(with_category("news"), &tags()),
            Err(AnswerError::UnknownCategory)
        );
    }

    #[test]
    fn reserved_key_is_rejected() {
        assert_eq!(
            Classification::from_answer(with_category("unknown"), &tags()),
            Err(AnswerError::UnknownCategory)
        );
    }

    #[test]
    fn category_case_must_match() {
        assert_eq!(
            Classification::from_answer(with_category("Spam"), &tags()),
            Err(AnswerError::UnknownCategory)
        );
    }

    #[test]
    fn no_tags_rejects_every_category() {
        assert_eq!(
            Classification::from_answer(answer(), &[]),
            Err(AnswerError::UnknownCategory)
        );
    }

    #[test]
    fn unknown_priority_is_rejected() {
        // Mailbot's French code.
        let a = ClassifierAnswer {
            priority: "haute".to_owned(),
            ..answer()
        };
        assert_eq!(
            Classification::from_answer(a, &tags()),
            Err(AnswerError::UnknownPriority)
        );
    }

    #[test]
    fn confidence_from_the_model_is_clamped() {
        for (raw, expected) in [(-5, 0), (250, 100)] {
            let a = ClassifierAnswer {
                spam_confidence: raw,
                ..answer()
            };
            let c = Classification::from_answer(a, &tags()).unwrap();
            assert_eq!(c.spam_confidence.get(), expected);
        }
    }

    #[test]
    fn texts_are_trimmed() {
        let a = ClassifierAnswer {
            summary: "   ".to_owned(),
            reason: "  A meeting.\n".to_owned(),
            ..answer()
        };
        let c = Classification::from_answer(a, &tags()).unwrap();
        assert_eq!(c.summary, "");
        assert_eq!(c.reason, "A meeting.");
    }

    #[test]
    fn long_texts_are_cut_on_a_character_boundary() {
        let a = ClassifierAnswer {
            summary: format!(" {}", "é".repeat(301)),
            reason: format!("{} b", "a".repeat(299)),
            ..answer()
        };
        let c = Classification::from_answer(a, &tags()).unwrap();
        assert_eq!(c.summary, "é".repeat(Classification::TEXT_MAX_CHARS));
        assert_eq!(c.reason, "a".repeat(299));
    }

    fn texts(summary: &str) -> String {
        let a = ClassifierAnswer {
            summary: summary.to_owned(),
            ..answer()
        };
        Classification::from_answer(a, &tags()).unwrap().summary
    }

    #[test]
    fn markup_tags_are_removed() {
        // Seen from Haiku 5.5 at effort low on a real call.
        assert_eq!(
            texts("Jardinage : rosiers et bulbes avant le gel.</br>"),
            "Jardinage : rosiers et bulbes avant le gel."
        );
        assert_eq!(texts("<b>Invoice</b> due<br/>soon"), "Invoice due soon");
        assert_eq!(texts("A < B and C > D"), "A < B and C > D");
        assert_eq!(texts("Unclosed <b tag"), "Unclosed <b tag");
    }

    #[test]
    fn whitespace_runs_collapse() {
        assert_eq!(texts("One\n\ntwo \t three"), "One two three");
    }

    #[test]
    fn unbalanced_trailing_braces_are_dropped() {
        // Seen from Haiku 5.5 at effort low on a real call.
        assert_eq!(texts("Ne pas suivre le lien.}"), "Ne pas suivre le lien.");
        assert_eq!(texts("Code {x}"), "Code {x}");
        assert_eq!(texts("Two }}"), "Two");
    }

    #[test]
    fn trailing_symbols_are_dropped() {
        // Both seen from Haiku 5.5 at effort low on a real call.
        assert_eq!(texts("Avant le gel.*"), "Avant le gel.");
        assert_eq!(texts("Menace de suspension.} {"), "Menace de suspension.");
        assert_eq!(texts("Mixed junk. #|~^=+/\\<>_`"), "Mixed junk.");
        assert_eq!(
            texts("Il a dit « oui » (enfin)."),
            "Il a dit « oui » (enfin)."
        );
        assert_eq!(texts("Liste [a, b]"), "Liste [a, b]");
    }

    #[test]
    fn reason_is_cleaned_too() {
        let a = ClassifierAnswer {
            reason: "<i>Phishing</i> attempt}".to_owned(),
            ..answer()
        };
        let c = Classification::from_answer(a, &tags()).unwrap();
        assert_eq!(c.reason, "Phishing attempt");
    }
}
