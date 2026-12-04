//! Parsing of the classifier's JSON answer.

use domain::ClassifierAnswer;
use serde::Deserialize;
use thiserror::Error;

/// Why an answer is not a [`ClassifierAnswer`]. Never carries the text:
/// it comes from a mail's classification and may quote the mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error("classifier_answer_invalid_json")]
    InvalidJson,
    #[error("classifier_answer_shape")]
    Shape,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    category: String,
    priority: String,
    needs_reply: bool,
    is_phishing: bool,
    spam_confidence: i64,
    summary: String,
    reason: String,
}

/// Parses the model's text as the seven-field answer: no missing, extra
/// or mistyped field.
pub fn parse_answer(text: &str) -> Result<ClassifierAnswer, ParseError> {
    let raw: Raw = serde_json::from_str(text).map_err(|error| {
        if error.is_syntax() || error.is_eof() {
            ParseError::InvalidJson
        } else {
            ParseError::Shape
        }
    })?;
    Ok(ClassifierAnswer {
        category: raw.category,
        priority: raw.priority,
        needs_reply: raw.needs_reply,
        is_phishing: raw.is_phishing,
        spam_confidence: raw.spam_confidence,
        summary: raw.summary,
        reason: raw.reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"{"category":"work","priority":"high","needs_reply":true,
        "is_phishing":false,"spam_confidence":3,"summary":"A short note.","reason":"known sender"}"#;

    #[test]
    fn parse_valid() {
        let answer = parse_answer(VALID).unwrap();
        assert_eq!(
            answer,
            ClassifierAnswer {
                category: "work".into(),
                priority: "high".into(),
                needs_reply: true,
                is_phishing: false,
                spam_confidence: 3,
                summary: "A short note.".into(),
                reason: "known sender".into(),
            }
        );
    }

    #[test]
    fn parse_missing_field() {
        let text = r#"{"category":"work","priority":"high","needs_reply":true,
            "is_phishing":false,"spam_confidence":3,"summary":"x"}"#;
        assert_eq!(parse_answer(text), Err(ParseError::Shape));
    }

    #[test]
    fn parse_extra_field() {
        let text = VALID.replacen('{', r#"{"action":"delete","#, 1);
        assert_eq!(parse_answer(&text), Err(ParseError::Shape));
    }

    #[test]
    fn parse_wrong_type() {
        let text = VALID.replace(r#""spam_confidence":3"#, r#""spam_confidence":"high""#);
        assert_eq!(parse_answer(&text), Err(ParseError::Shape));
    }

    #[test]
    fn parse_invalid_json() {
        assert_eq!(parse_answer("{"), Err(ParseError::InvalidJson));
        assert_eq!(parse_answer("not json"), Err(ParseError::InvalidJson));
    }

    #[test]
    fn error_messages_are_codes() {
        assert_eq!(
            ParseError::InvalidJson.to_string(),
            "classifier_answer_invalid_json"
        );
        assert_eq!(ParseError::Shape.to_string(), "classifier_answer_shape");
    }
}
