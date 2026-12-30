//! What the user searches the mails for.

use thiserror::Error;

/// A text to search, checked: it has a word, and a bounded length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchText(Vec<String>);

impl SearchText {
    /// The longest text accepted, in characters, spaces around it left out.
    pub const MAX_CHARS: usize = 200;

    pub fn parse(raw: &str) -> Result<Self, SearchError> {
        if raw.trim().chars().count() > Self::MAX_CHARS {
            return Err(SearchError::TooLong);
        }
        let words: Vec<String> = raw
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|word| word.chars().any(char::is_alphanumeric))
            .map(str::to_owned)
            .collect();
        if words.is_empty() {
            return Err(SearchError::NoWord);
        }
        Ok(Self(words))
    }

    /// The words, as typed: each may hold punctuation (`d'août`), and has a
    /// letter or a digit.
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

/// Why a text cannot be searched. Variants are codes: the client translates
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum SearchError {
    #[error("search_too_long")]
    TooLong,
    /// Not a letter nor a digit: it would find nothing.
    #[error("search_no_word")]
    NoWord,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(raw: &str) -> Vec<String> {
        let text = SearchText::parse(raw).unwrap();
        text.words().map(str::to_owned).collect()
    }

    #[test]
    fn words_are_cut_at_spaces_and_control_characters() {
        assert_eq!(
            words("  facture\u{a0}EDF\t2026 "),
            ["facture", "EDF", "2026"]
        );
        assert_eq!(words("one\0two\u{7}three"), ["one", "two", "three"]);
    }

    #[test]
    fn punctuation_stays_in_a_word_and_is_dropped_alone() {
        assert_eq!(words("relevé d'août"), ["relevé", "d'août"]);
        assert_eq!(words("EDF & GDF -"), ["EDF", "GDF"]);
        assert_eq!(words("a\"b OR *"), ["a\"b", "OR"]);
    }

    #[test]
    fn a_text_without_a_letter_or_a_digit_is_refused() {
        for raw in ["", "  ", "&", "\"\" - *", "🎉", "\0"] {
            assert_eq!(SearchText::parse(raw), Err(SearchError::NoWord), "{raw:?}");
        }
    }

    #[test]
    fn a_text_holds_at_most_200_characters() {
        let longest = "é".repeat(SearchText::MAX_CHARS);
        assert_eq!(words(&format!(" {longest} ")), [longest.as_str()]);
        assert_eq!(
            SearchText::parse(&format!("{longest}é")),
            Err(SearchError::TooLong)
        );
    }
}
