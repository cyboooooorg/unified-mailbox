//! What a correction by the user changes in what is stored of a mail.

use chrono::{DateTime, Utc};

use crate::audit::{AuditValue, Changes};
use crate::classification::Category;
use crate::tag::{SPAM_KEY, TagKey};

/// The mail does not hold the tag its server chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Correction {
    /// Its category before the first correction; `None` when it had none.
    pub from: Option<Category>,
    /// When it was last corrected.
    pub at: DateTime<Utc>,
}

/// What a mail is sorted into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sorting {
    /// `None` when it was never classified.
    pub category: Option<Category>,
    pub is_phishing: bool,
    pub correction: Option<Correction>,
}

impl Sorting {
    /// The sorting once the user chose `tag`, or no tag at all.
    ///
    /// The first category is remembered through the later corrections, until
    /// it is chosen again. A tag other than spam clears the phishing flag,
    /// unless `is_phishing` says what it becomes.
    ///
    /// No tag at all gives back what the mail had before its correction,
    /// when that was no tag. Otherwise it leaves the mail corrected, with
    /// none: what the deletion of its tag had made of it. `None` when the
    /// user never corrected that mail and it has a tag.
    pub fn choose(
        &self,
        tag: Option<&TagKey>,
        is_phishing: Option<bool>,
        at: DateTime<Utc>,
    ) -> Option<Sorting> {
        let first = match &self.correction {
            Some(correction) => &correction.from,
            None => &self.category,
        };
        let category = match tag {
            Some(tag) => Some(Category::Tag(tag.clone())),
            None if matches!(first, Some(Category::Tag(_))) => {
                self.correction.as_ref()?;
                None
            }
            None => first.clone(),
        };
        let correction = if category == *first {
            None
        } else if category == self.category {
            self.correction.clone()
        } else {
            Some(Correction {
                from: first.clone(),
                at,
            })
        };
        let cleared = tag.is_some_and(|tag| tag.as_str() != SPAM_KEY);
        Some(Sorting {
            category,
            is_phishing: is_phishing.unwrap_or(self.is_phishing && !cleared),
            correction,
        })
    }

    /// What the audit log says of the change to `after`; empty when the user
    /// sees none.
    pub fn changes(&self, after: &Sorting) -> Changes {
        let code = |sorting: &Sorting| match &sorting.category {
            Some(Category::Tag(key)) => AuditValue::from(key.as_str()),
            Some(Category::Unknown) => AuditValue::from(TagKey::RESERVED),
            None => AuditValue::Null,
        };
        Changes::diff([
            ("category", code(self), code(after)),
            (
                "is_phishing",
                AuditValue::from(self.is_phishing),
                AuditValue::from(after.is_phishing),
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, TimeZone};

    use super::*;

    fn at(day: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 8, 0, 0).unwrap() + TimeDelta::days(day)
    }

    fn key(raw: &str) -> TagKey {
        TagKey::from_stored(raw).unwrap()
    }

    fn tag(raw: &str) -> Option<Category> {
        Some(Category::Tag(key(raw)))
    }

    fn sorted(category: Option<Category>, is_phishing: bool) -> Sorting {
        Sorting {
            category,
            is_phishing,
            correction: None,
        }
    }

    fn from(category: Option<Category>, day: i64) -> Option<Correction> {
        Some(Correction {
            from: category,
            at: at(day),
        })
    }

    #[test]
    fn the_first_category_is_remembered_whatever_it_was() {
        for first in [tag("news"), Some(Category::Unknown), None] {
            let once = sorted(first.clone(), false).choose(Some(&key("work")), None, at(1));
            let once = once.unwrap();
            assert_eq!(once.category, tag("work"));
            assert_eq!(once.correction, from(first.clone(), 1));
            let twice = once.choose(Some(&key("bills")), None, at(2)).unwrap();
            assert_eq!(twice.category, tag("bills"));
            assert_eq!(twice.correction, from(first, 2));
        }
    }

    #[test]
    fn choosing_the_first_tag_again_ends_the_correction() {
        let once = sorted(tag("news"), false).choose(Some(&key("work")), None, at(1));
        let back = once.unwrap().choose(Some(&key("news")), None, at(2));
        assert_eq!(back, Some(sorted(tag("news"), false)));
    }

    #[test]
    fn choosing_the_same_tag_changes_nothing() {
        let plain = sorted(tag("news"), false);
        assert_eq!(
            plain.choose(Some(&key("news")), None, at(1)),
            Some(plain.clone())
        );
        let once = plain.choose(Some(&key("work")), None, at(1)).unwrap();
        assert_eq!(
            once.choose(Some(&key("work")), None, at(2)),
            Some(once.clone())
        );
    }

    #[test]
    fn no_tag_is_given_back_to_a_mail_that_had_none() {
        for first in [Some(Category::Unknown), None] {
            let plain = sorted(first, false);
            let once = plain.choose(Some(&key("work")), None, at(1)).unwrap();
            assert_eq!(once.choose(None, None, at(2)), Some(plain.clone()));
            assert_eq!(plain.choose(None, None, at(2)), Some(plain));
        }
        let had_one = sorted(tag("news"), false);
        assert_eq!(had_one.choose(None, None, at(1)), None);
    }

    #[test]
    fn a_corrected_mail_whose_tag_was_deleted_goes_back_to_none() {
        let deleted = Sorting {
            category: None,
            is_phishing: false,
            correction: from(tag("spam"), 1),
        };
        let again = deleted.choose(Some(&key("news")), None, at(2)).unwrap();
        assert_eq!(again.correction, from(tag("spam"), 2));
        let undone = again.choose(None, Some(false), at(3)).unwrap();
        assert_eq!(undone.category, None);
        assert_eq!(undone.correction, from(tag("spam"), 3));
        assert_eq!(undone.choose(None, None, at(4)), Some(undone.clone()));
    }

    #[test]
    fn a_tag_other_than_spam_clears_the_phishing_flag() {
        let flagged = |chosen: &str, given: Option<bool>| {
            let before = sorted(tag("bills"), true);
            before
                .choose(Some(&key(chosen)), given, at(1))
                .unwrap()
                .is_phishing
        };
        assert!(!flagged("work", None));
        assert!(flagged("spam", None));
        // What Undo gives back.
        assert!(flagged("work", Some(true)));
        assert!(!flagged("spam", Some(false)));
        // Never set by a tag alone.
        let clean = sorted(tag("bills"), false);
        let spam = clean.choose(Some(&key("spam")), None, at(1)).unwrap();
        assert!(!spam.is_phishing);
        // Going back to no tag says nothing of the flag.
        let none = sorted(None, true).choose(None, None, at(1)).unwrap();
        assert!(none.is_phishing);
    }

    #[test]
    fn the_changes_name_the_tag_and_the_flag_it_cleared() {
        let before = sorted(tag("spam"), true);
        let after = before.choose(Some(&key("work")), None, at(1)).unwrap();
        assert_eq!(
            before.changes(&after),
            Changes::diff([
                (
                    "category",
                    AuditValue::from("spam"),
                    AuditValue::from("work")
                ),
                (
                    "is_phishing",
                    AuditValue::from(true),
                    AuditValue::from(false)
                ),
            ])
        );
        assert!(before.changes(&before).is_empty());
        let none = sorted(None, false);
        let unknown = sorted(Some(Category::Unknown), false);
        assert!(!none.changes(&unknown).is_empty());
    }
}
