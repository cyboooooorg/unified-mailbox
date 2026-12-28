//! Whether a mail may be shown as HTML.

use crate::classification::Category;
use crate::mail::Location;
use crate::processing::Review;
use crate::tag::SPAM_KEY;

/// What the rule reads of a stored mail.
pub struct FormattedFacts<'a> {
    pub location: &'a Location,
    pub is_phishing: bool,
    pub review: Option<Review>,
    /// First seen in the junk folder (`source = 'junk'`).
    pub seen_in_junk: bool,
    pub category: Option<&'a Category>,
}

/// Whether the mail may be shown as HTML, its images included. A rescue
/// outweighs what junk said of the mail, but not a phishing flag nor being
/// in junk now.
pub fn may_show_formatted(facts: &FormattedFacts<'_>) -> bool {
    if *facts.location == Location::Junk || facts.is_phishing {
        return false;
    }
    if facts.review == Some(Review::Rescued) {
        return true;
    }
    !(facts.seen_in_junk || facts.category.is_some_and(|c| c.is_tag(SPAM_KEY)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag::TagKey;

    #[test]
    fn formatted_follows_the_junk_history_and_the_rescue() {
        use Location::{Inbox, Junk, Sent, Trash};
        let tag = |key| Category::Tag(TagKey::from_stored(key).unwrap());
        let spam = tag("spam");
        let work = tag("work");
        let unknown = Category::Unknown;
        let filed = Location::Folder(crate::mail::FolderPath::parse("Clients").unwrap());
        let rescued = Some(Review::Rescued);
        let confirmed = Some(Review::Confirmed);

        // (name, location, phishing, review, seen in junk, category, shown)
        #[rustfmt::skip]
        let cases = [
            ("seen in junk and in junk", &Junk, false, None, true, Some(&spam), false),
            ("seen in junk, in the trash, spam", &Trash, false, None, true, Some(&spam), false),
            ("seen in junk, in the trash, no category", &Trash, false, None, true, None, false),
            ("inbox and spam", &Inbox, false, None, false, Some(&spam), false),
            ("seen in the inbox, moved to junk", &Junk, false, None, false, Some(&work), false),
            ("phishing in the inbox", &Inbox, true, None, false, Some(&work), false),
            ("rescued to the inbox", &Inbox, false, rescued, true, None, true),
            ("rescued, in a user folder, spam", &filed, false, rescued, true, Some(&spam), true),
            ("rescued but phishing", &Inbox, true, rescued, true, Some(&work), false),
            ("ordinary inbox", &Inbox, false, None, false, Some(&work), true),
            ("rescued but back in junk", &Junk, false, rescued, true, None, false),
            ("confirmed, seen in junk", &Trash, false, confirmed, true, None, false),
            ("unknown category in the inbox", &Inbox, false, None, false, Some(&unknown), true),
            ("never sorted", &Inbox, false, None, false, None, true),
            ("sent", &Sent, false, None, false, None, true),
        ];
        for (name, location, is_phishing, review, seen_in_junk, category, shown) in cases {
            let facts = FormattedFacts {
                location,
                is_phishing,
                review,
                seen_in_junk,
                category,
            };
            assert_eq!(may_show_formatted(&facts), shown, "{name}");
        }
    }
}
