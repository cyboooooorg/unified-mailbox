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

/// The categories with `tag` as the only tool tag; the user's and the
/// lock stay, in order.
pub(crate) fn with_tag(categories: &[String], tag: Option<&TagKey>) -> Vec<String> {
    let wanted = tag.map(category_of);
    with_one(categories, |c| tag_key(c).is_some(), wanted.as_deref())
}

/// The categories with the lock or without it; the others stay, in order.
pub(crate) fn with_lock(categories: &[String], locked: bool) -> Vec<String> {
    with_one(categories, is_lock, locked.then_some(LOCK_CATEGORY))
}

/// `categories` where `wanted` is the only one of those `own` picks. A
/// copy already written in that exact form keeps its place, so that
/// nothing changes; else `wanted` goes last.
fn with_one(
    categories: &[String],
    own: impl Fn(&str) -> bool,
    wanted: Option<&str>,
) -> Vec<String> {
    let mut placed = false;
    let mut kept: Vec<String> = categories
        .iter()
        .filter(|category| {
            if !own(category) {
                return true;
            }
            let keep = !placed && wanted == Some(category.as_str());
            placed |= keep;
            keep
        })
        .cloned()
        .collect();
    if let Some(wanted) = wanted.filter(|_| !placed) {
        kept.push(wanted.to_owned());
    }
    kept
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
