//! The label check of a full resync: what to do about the tag a mail
//! carries in the mailbox, from the tag the server stored for it.

use crate::{Category, Tag, TagKey};

/// The tag a mail carries in the mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoxTag {
    /// The mail carries this live tag.
    Tagged(TagKey),
    /// The listing was complete and the mail carries no live tag.
    Untagged,
    /// The listing was cut: the absence of a tag proves nothing.
    Unknown,
}

/// What the check does about one mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LabelStep {
    Nothing,
    /// No classification, and none is asked for: count it.
    Unclassified,
    /// The mailbox label becomes the stored classification.
    Adopt(TagKey),
    /// The stored tag is applied again in the mailbox.
    Relabel(TagKey),
    /// The mail is classified.
    Classify,
}

/// The step for a mail from its stored `category`, the tag it carries in
/// the mailbox and whether the run classifies.
pub fn label_check_step(
    category: Option<&Category>,
    box_tag: &BoxTag,
    classify: bool,
) -> LabelStep {
    match (box_tag, category) {
        (BoxTag::Unknown, _) => LabelStep::Nothing,
        (BoxTag::Tagged(key), None | Some(Category::Unknown)) => LabelStep::Adopt(key.clone()),
        (BoxTag::Tagged(_), Some(Category::Tag(_))) => LabelStep::Nothing,
        (BoxTag::Untagged, Some(Category::Unknown)) => LabelStep::Nothing,
        (BoxTag::Untagged, Some(Category::Tag(key))) => LabelStep::Relabel(key.clone()),
        (BoxTag::Untagged, None) if classify => LabelStep::Classify,
        (BoxTag::Untagged, None) => LabelStep::Unclassified,
    }
}

/// The tag a mail carries: `carried` (trimmed, case-insensitive) matches
/// a live key. Anything else is untagged when the listing was `complete`,
/// unknown when it was cut.
pub fn box_tag(carried: Option<&str>, live: &[Tag], complete: bool) -> BoxTag {
    let found = carried.map(str::trim).and_then(|carried| {
        live.iter()
            .find(|tag| tag.key.as_str().eq_ignore_ascii_case(carried))
    });
    match found {
        Some(tag) => BoxTag::Tagged(tag.key.clone()),
        None if complete => BoxTag::Untagged,
        None => BoxTag::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Color, TagDescription, TagName};

    fn k(key: &str) -> TagKey {
        TagKey::from_stored(key).unwrap()
    }

    fn tag(key: &str) -> Tag {
        Tag {
            key: k(key),
            name: Some(TagName::parse(key).unwrap()),
            description: Some(TagDescription::parse("A tag").unwrap()),
            color: Color::default_color(),
        }
    }

    fn news() -> Category {
        Category::Tag(k("news"))
    }

    #[test]
    fn tagged_without_category_is_adopted() {
        let t = BoxTag::Tagged(k("news"));
        assert_eq!(
            label_check_step(None, &t, false),
            LabelStep::Adopt(k("news"))
        );
        assert_eq!(
            label_check_step(None, &t, true),
            LabelStep::Adopt(k("news"))
        );
    }

    #[test]
    fn tagged_with_unknown_category_is_adopted() {
        let t = BoxTag::Tagged(k("news"));
        assert_eq!(
            label_check_step(Some(&Category::Unknown), &t, false),
            LabelStep::Adopt(k("news"))
        );
    }

    #[test]
    fn tagged_with_a_category_is_left_alone() {
        let t = BoxTag::Tagged(k("work"));
        assert_eq!(
            label_check_step(Some(&news()), &t, true),
            LabelStep::Nothing
        );
    }

    #[test]
    fn untagged_unknown_category_is_left_alone() {
        assert_eq!(
            label_check_step(Some(&Category::Unknown), &BoxTag::Untagged, true),
            LabelStep::Nothing
        );
    }

    #[test]
    fn untagged_with_a_tag_is_relabelled() {
        let work = Category::Tag(k("work"));
        assert_eq!(
            label_check_step(Some(&work), &BoxTag::Untagged, false),
            LabelStep::Relabel(k("work"))
        );
    }

    #[test]
    fn untagged_unclassified_is_classified_when_asked() {
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, true),
            LabelStep::Classify
        );
    }

    #[test]
    fn untagged_unclassified_is_counted_when_not_asked() {
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, false),
            LabelStep::Unclassified
        );
    }

    #[test]
    fn unknown_box_does_nothing() {
        for category in [None, Some(news()), Some(Category::Unknown)] {
            for classify in [false, true] {
                assert_eq!(
                    label_check_step(category.as_ref(), &BoxTag::Unknown, classify),
                    LabelStep::Nothing
                );
            }
        }
    }

    #[test]
    fn box_tag_matches_case_insensitively() {
        let live = [tag("news")];
        assert_eq!(
            box_tag(Some("NEWS"), &live, true),
            BoxTag::Tagged(k("news"))
        );
    }

    #[test]
    fn box_tag_trims() {
        let live = [tag("news")];
        assert_eq!(
            box_tag(Some(" news "), &live, true),
            BoxTag::Tagged(k("news"))
        );
    }

    #[test]
    fn box_tag_deleted_tag_follows_completeness() {
        let live = [tag("news")];
        assert_eq!(box_tag(Some("old"), &live, true), BoxTag::Untagged);
        assert_eq!(box_tag(Some("old"), &live, false), BoxTag::Unknown);
    }

    #[test]
    fn box_tag_none_follows_completeness() {
        let live = [tag("news")];
        assert_eq!(box_tag(None, &live, true), BoxTag::Untagged);
        assert_eq!(box_tag(None, &live, false), BoxTag::Unknown);
    }

    #[test]
    fn box_tag_live_tag_wins_in_a_cut_listing() {
        let live = [tag("news")];
        assert_eq!(
            box_tag(Some("news"), &live, false),
            BoxTag::Tagged(k("news"))
        );
    }
}
