//! How the tool's tags and lock are written in the mailbox: labels on
//! Bridge, keywords elsewhere.

use domain::TagKey;

/// What a label or a keyword of the tool stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToolTag {
    /// A tag's key as the mailbox holds it.
    Key(String),
    Lock,
}

const LABEL_PREFIX: &str = "Mailbot: ";
const LOCK_LABEL: &str = "Mailbot: Verrouillé";
const KEYWORD_PREFIX: &str = "Mailbot-";
/// No tag key makes this one: it lacks the prefix's dash.
pub(crate) const LOCK_KEYWORD: &str = "MailbotLocked";

/// Reads a Bridge label, whatever the case. `None` for the user's own.
pub(crate) fn from_label(name: &str) -> Option<ToolTag> {
    if name.to_lowercase() == LOCK_LABEL.to_lowercase() {
        return Some(ToolTag::Lock);
    }
    key_after(name, LABEL_PREFIX)
}

/// Reads a keyword, whatever the case. `None` for anyone else's.
pub(crate) fn from_keyword(name: &str) -> Option<ToolTag> {
    if name.eq_ignore_ascii_case(LOCK_KEYWORD) {
        return Some(ToolTag::Lock);
    }
    key_after(name, KEYWORD_PREFIX)
}

pub(crate) fn keyword_of(key: &TagKey) -> String {
    format!("{KEYWORD_PREFIX}{}", key.as_str())
}

/// The keyword for `tag`.
pub(crate) fn keyword_for(tag: &ToolTag) -> String {
    match tag {
        ToolTag::Key(key) => format!("{KEYWORD_PREFIX}{key}"),
        ToolTag::Lock => LOCK_KEYWORD.to_owned(),
    }
}

/// The name of the label for `tag`.
pub(crate) fn label_of(tag: &ToolTag) -> String {
    match tag {
        ToolTag::Key(key) => format!("{LABEL_PREFIX}{key}"),
        ToolTag::Lock => LOCK_LABEL.to_owned(),
    }
}

impl ToolTag {
    /// Whether both stand for the same thing, whatever the case.
    pub(crate) fn is(&self, other: &ToolTag) -> bool {
        match (self, other) {
            (Self::Lock, Self::Lock) => true,
            (Self::Key(a), Self::Key(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }
}

fn key_after(name: &str, prefix: &str) -> Option<ToolTag> {
    let head = name.get(..prefix.len())?;
    let key = name[prefix.len()..].trim();
    (head.eq_ignore_ascii_case(prefix) && !key.is_empty()).then(|| ToolTag::Key(key.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_keywords_are_read_whatever_the_case() {
        let key = |k: &str| Some(ToolTag::Key(k.into()));
        assert_eq!(from_label("mailbot: work"), key("work"));
        assert_eq!(from_label("MAILBOT: VERROUILLÉ"), Some(ToolTag::Lock));
        assert_eq!(from_label("Mailbot: "), None);
        assert_eq!(from_label("Holidays"), None);
        assert_eq!(from_label("é"), None);
        assert_eq!(from_keyword("mailbot-work"), key("work"));
        assert_eq!(from_keyword("mailbotlocked"), Some(ToolTag::Lock));
        assert_eq!(from_keyword("Mailbot-"), None);
        assert_eq!(from_keyword("$Forwarded"), None);
    }

    #[test]
    fn a_label_reads_back_as_its_tag() {
        for tag in [ToolTag::Key("order-tracking".into()), ToolTag::Lock] {
            assert_eq!(from_label(&label_of(&tag)), Some(tag));
        }
    }

    #[test]
    fn a_keyword_reads_back_as_its_key() {
        let key = TagKey::from_stored("order-tracking").unwrap();
        assert_eq!(
            from_keyword(&keyword_of(&key)),
            Some(ToolTag::Key("order-tracking".into()))
        );
    }
}
