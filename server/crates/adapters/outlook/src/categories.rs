//! The categories the tool writes on a mail: one per tag, and the lock.
//! Every other category is the user's.
//!
//! The `Mailbot: ` prefix, space included, and the lock are matched
//! whatever the case: Outlook treats category names that differ only by
//! case as one.

use domain::TagKey;

/// The category that locks a mail.
pub(crate) const LOCK_CATEGORY: &str = "Mailbot: Verrouillé";

const OWN_PREFIX: &str = "Mailbot: ";

/// The category of the tag `key`.
pub(crate) fn category_of(key: &TagKey) -> String {
    format!("{OWN_PREFIX}{}", key.as_str())
}

/// The tag key of a `Mailbot: <key>` category; `None` for any other
/// category and for the lock.
pub(crate) fn tag_key(category: &str) -> Option<&str> {
    let (head, key) = category.split_at_checked(OWN_PREFIX.len())?;
    Some(key).filter(|key| {
        !key.is_empty() && head.eq_ignore_ascii_case(OWN_PREFIX) && !is_lock(category)
    })
}

pub(crate) fn is_lock(category: &str) -> bool {
    category.to_lowercase() == LOCK_CATEGORY.to_lowercase()
}

#[cfg(test)]
mod tests {
    use domain::TagKey;

    use super::*;

    #[test]
    fn tag_key_reads_only_tool_tags() {
        assert_eq!(tag_key("Mailbot: invoices"), Some("invoices"));
        assert_eq!(tag_key("mailbot: Invoices"), Some("Invoices"));
        for category in [
            LOCK_CATEGORY,
            "mailbot: verrouillé",
            "Red",
            "Mailbot:",
            "Mailbot: ",
            "Claude: x",
            "Mailbotté: x",
        ] {
            assert_eq!(tag_key(category), None, "{category}");
        }
    }

    #[test]
    fn category_of_reads_back() {
        let key = TagKey::derive("Invoices", &|_| false);

        assert_eq!(category_of(&key), "Mailbot: invoices");
        assert_eq!(tag_key(&category_of(&key)), Some("invoices"));
    }
}
