//! The label check of a full resync: what to do about the tag a mail
//! carries in the mailbox, from the tag the server stored for it.

use chrono::{DateTime, TimeDelta, Utc};

use crate::{AiOutcome, Category, Tag, TagKey};

/// The tag a mail carries in the mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoxTag {
    /// The mail carries this live tag.
    Tagged(TagKey),
    /// The mail carries several live tags, sorted by key, without
    /// duplicates (case-insensitive).
    Several(Vec<TagKey>),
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
    /// The box carries a live tag other than the stored one (label sync):
    /// the stored tag replaces it.
    Replace(TagKey),
    /// The stored tag is applied again in the mailbox.
    Relabel(TagKey),
    /// The mail is classified.
    Classify,
}

/// Whether the classifier's last answer about a mail is remembered: it
/// rejected the classification or gave up (`Rejected`, `Failed`) less than
/// `retry` before `now`. Any other outcome, or no date, is forgotten.
pub fn rejection_remembered(
    outcome: Option<AiOutcome>,
    tried_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    retry: TimeDelta,
) -> bool {
    matches!(outcome, Some(AiOutcome::Rejected | AiOutcome::Failed))
        && tried_at.is_some_and(|at| now - at < retry)
}

/// What a run does beyond reading the labels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LabelScope {
    /// Classify the unclassified mails.
    pub classify: bool,
    /// Label sync: the stored tag wins over a disagreeing live tag.
    pub sync: bool,
    /// The mail is inside the window the run covers; outside it, an
    /// unclassified mail is neither classified nor counted.
    pub in_window: bool,
}

impl LabelScope {
    /// The plain check: no sync, every mail in the window.
    pub const fn check(classify: bool) -> LabelScope {
        LabelScope {
            classify,
            sync: false,
            in_window: true,
        }
    }
}

/// The step for a mail from its stored `category`, the tag it carries in
/// the mailbox, the run's `scope` and whether the classifier's rejection
/// of the mail is `remembered` (see [`rejection_remembered`]): an
/// untagged, unclassified mail that is remembered is not asked again.
/// With `scope.sync`, a live tag that disagrees with the stored one is
/// replaced; a mail carrying several live tags gets its stored tag
/// written, even when that tag is among them (without the sync it is left
/// alone). An unclassified mail with several tags follows the untagged
/// rules with the sync; an untagged, unclassified mail outside the window
/// is left alone.
pub fn label_check_step(
    category: Option<&Category>,
    box_tag: &BoxTag,
    scope: LabelScope,
    remembered: bool,
) -> LabelStep {
    match (box_tag, category) {
        (BoxTag::Unknown, _) => LabelStep::Nothing,
        (BoxTag::Tagged(other), Some(Category::Tag(key)))
            if scope.sync && !other.as_str().eq_ignore_ascii_case(key.as_str()) =>
        {
            LabelStep::Replace(key.clone())
        }
        (BoxTag::Several(_), Some(Category::Tag(key))) if scope.sync => {
            LabelStep::Replace(key.clone())
        }
        (BoxTag::Several(_), None) if scope.sync => untagged_unclassified(scope, remembered),
        (BoxTag::Several(_), _) => LabelStep::Nothing,
        (BoxTag::Tagged(key), None | Some(Category::Unknown)) => LabelStep::Adopt(key.clone()),
        (BoxTag::Tagged(_), Some(Category::Tag(_))) => LabelStep::Nothing,
        (BoxTag::Untagged, Some(Category::Unknown)) => LabelStep::Nothing,
        (BoxTag::Untagged, Some(Category::Tag(key))) => LabelStep::Relabel(key.clone()),
        (BoxTag::Untagged, None) => untagged_unclassified(scope, remembered),
    }
}

/// The step for an unclassified mail that carries no tag the check keeps.
fn untagged_unclassified(scope: LabelScope, remembered: bool) -> LabelStep {
    if !scope.in_window {
        LabelStep::Nothing
    } else if scope.classify && !remembered {
        LabelStep::Classify
    } else {
        LabelStep::Unclassified
    }
}

/// The tag a mail carries: each `carried` key (trimmed, case-insensitive)
/// that matches a live key, sorted and without duplicates. One match is
/// `Tagged`, two or more are `Several` (complete listing or not). None is
/// untagged when the listing was `complete`, unknown when it was cut.
pub fn box_tag(carried: &[String], live: &[Tag], complete: bool) -> BoxTag {
    let mut found: Vec<TagKey> = carried
        .iter()
        .map(|key| key.trim())
        .filter_map(|key| {
            live.iter()
                .find(|tag| tag.key.as_str().eq_ignore_ascii_case(key))
                .map(|tag| tag.key.clone())
        })
        .collect();
    found.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    found.dedup();
    match found.len() {
        0 if complete => BoxTag::Untagged,
        0 => BoxTag::Unknown,
        1 => BoxTag::Tagged(found.remove(0)),
        _ => BoxTag::Several(found),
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
            label_check_step(None, &t, LabelScope::check(false), false),
            LabelStep::Adopt(k("news"))
        );
        assert_eq!(
            label_check_step(None, &t, LabelScope::check(true), false),
            LabelStep::Adopt(k("news"))
        );
    }

    #[test]
    fn tagged_with_unknown_category_is_adopted() {
        let t = BoxTag::Tagged(k("news"));
        assert_eq!(
            label_check_step(
                Some(&Category::Unknown),
                &t,
                LabelScope::check(false),
                false
            ),
            LabelStep::Adopt(k("news"))
        );
    }

    #[test]
    fn tagged_with_a_category_is_left_alone() {
        let t = BoxTag::Tagged(k("work"));
        assert_eq!(
            label_check_step(Some(&news()), &t, LabelScope::check(true), false),
            LabelStep::Nothing
        );
    }

    #[test]
    fn untagged_unknown_category_is_left_alone() {
        assert_eq!(
            label_check_step(
                Some(&Category::Unknown),
                &BoxTag::Untagged,
                LabelScope::check(true),
                false
            ),
            LabelStep::Nothing
        );
    }

    #[test]
    fn untagged_with_a_tag_is_relabelled() {
        let work = Category::Tag(k("work"));
        assert_eq!(
            label_check_step(
                Some(&work),
                &BoxTag::Untagged,
                LabelScope::check(false),
                false
            ),
            LabelStep::Relabel(k("work"))
        );
    }

    #[test]
    fn untagged_unclassified_is_classified_when_asked() {
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, LabelScope::check(true), false),
            LabelStep::Classify
        );
    }

    #[test]
    fn untagged_unclassified_is_counted_when_not_asked() {
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, LabelScope::check(false), false),
            LabelStep::Unclassified
        );
    }

    #[test]
    fn unknown_box_does_nothing() {
        for category in [None, Some(news()), Some(Category::Unknown)] {
            for classify in [false, true] {
                assert_eq!(
                    label_check_step(
                        category.as_ref(),
                        &BoxTag::Unknown,
                        LabelScope::check(classify),
                        false
                    ),
                    LabelStep::Nothing
                );
            }
        }
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-03-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn rejection_remembered_within_the_delay() {
        let retry = TimeDelta::days(30);
        for outcome in [AiOutcome::Rejected, AiOutcome::Failed] {
            assert!(rejection_remembered(
                Some(outcome),
                Some(now() - TimeDelta::days(29)),
                now(),
                retry
            ));
        }
    }

    #[test]
    fn rejection_forgotten_at_the_delay() {
        let retry = TimeDelta::days(30);
        for days in [30, 31] {
            assert!(!rejection_remembered(
                Some(AiOutcome::Rejected),
                Some(now() - TimeDelta::days(days)),
                now(),
                retry
            ));
        }
    }

    #[test]
    fn rejection_needs_a_date() {
        assert!(!rejection_remembered(
            Some(AiOutcome::Rejected),
            None,
            now(),
            TimeDelta::days(30)
        ));
    }

    #[test]
    fn other_outcomes_are_not_remembered() {
        let recent = Some(now() - TimeDelta::days(1));
        for outcome in [
            Some(AiOutcome::NotAsked),
            Some(AiOutcome::OverBudget),
            Some(AiOutcome::Classified),
            Some(AiOutcome::Refused),
            Some(AiOutcome::Truncated),
            Some(AiOutcome::Adopted),
            None,
        ] {
            assert!(
                !rejection_remembered(outcome, recent, now(), TimeDelta::days(30)),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn remembered_untagged_mail_is_unclassified() {
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, LabelScope::check(true), true),
            LabelStep::Unclassified
        );
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, LabelScope::check(true), false),
            LabelStep::Classify
        );
    }

    #[test]
    fn remembered_ignored_elsewhere() {
        assert_eq!(
            label_check_step(
                None,
                &BoxTag::Tagged(k("news")),
                LabelScope::check(true),
                true
            ),
            LabelStep::Adopt(k("news"))
        );
        assert_eq!(
            label_check_step(
                Some(&news()),
                &BoxTag::Untagged,
                LabelScope::check(true),
                true
            ),
            LabelStep::Relabel(k("news"))
        );
        assert_eq!(
            label_check_step(
                Some(&Category::Unknown),
                &BoxTag::Untagged,
                LabelScope::check(true),
                true
            ),
            LabelStep::Nothing
        );
        assert_eq!(
            label_check_step(None, &BoxTag::Unknown, LabelScope::check(true), true),
            LabelStep::Nothing
        );
    }

    fn sync() -> LabelScope {
        LabelScope {
            classify: false,
            sync: true,
            in_window: true,
        }
    }

    #[test]
    fn sync_replaces_a_disagreeing_label() {
        let t = BoxTag::Tagged(k("work"));
        assert_eq!(
            label_check_step(Some(&news()), &t, sync(), false),
            LabelStep::Replace(k("news"))
        );
    }

    #[test]
    fn sync_leaves_a_matching_label() {
        let t = BoxTag::Tagged(k("news"));
        assert_eq!(
            label_check_step(Some(&news()), &t, sync(), false),
            LabelStep::Nothing
        );
    }

    #[test]
    fn check_still_leaves_a_disagreeing_label() {
        let t = BoxTag::Tagged(k("work"));
        assert_eq!(
            label_check_step(Some(&news()), &t, LabelScope::check(false), false),
            LabelStep::Nothing
        );
    }

    #[test]
    fn outside_the_window_an_unclassified_mail_is_not_counted() {
        let old = LabelScope {
            classify: true,
            sync: true,
            in_window: false,
        };
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, old, false),
            LabelStep::Nothing
        );
    }

    #[test]
    fn sync_keeps_the_other_rules() {
        assert_eq!(
            label_check_step(None, &BoxTag::Tagged(k("news")), sync(), false),
            LabelStep::Adopt(k("news"))
        );
        assert_eq!(
            label_check_step(Some(&news()), &BoxTag::Untagged, sync(), false),
            LabelStep::Relabel(k("news"))
        );
        let ask = LabelScope {
            classify: true,
            sync: true,
            in_window: true,
        };
        assert_eq!(
            label_check_step(None, &BoxTag::Untagged, ask, false),
            LabelStep::Classify
        );
        assert_eq!(
            label_check_step(Some(&news()), &BoxTag::Unknown, sync(), false),
            LabelStep::Nothing
        );
        assert_eq!(
            label_check_step(Some(&Category::Unknown), &BoxTag::Untagged, sync(), false),
            LabelStep::Nothing
        );
    }

    fn owned(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    fn several() -> BoxTag {
        BoxTag::Several(vec![k("news"), k("work")])
    }

    fn sync_scope() -> LabelScope {
        LabelScope {
            classify: true,
            sync: true,
            in_window: true,
        }
    }

    #[test]
    fn box_tag_matches_case_insensitively() {
        let live = [tag("news")];
        assert_eq!(
            box_tag(&owned(&["NEWS"]), &live, true),
            BoxTag::Tagged(k("news"))
        );
    }

    #[test]
    fn box_tag_trims() {
        let live = [tag("news")];
        assert_eq!(
            box_tag(&owned(&[" news "]), &live, true),
            BoxTag::Tagged(k("news"))
        );
    }

    #[test]
    fn box_tag_deleted_tag_follows_completeness() {
        let live = [tag("news")];
        assert_eq!(box_tag(&owned(&["old"]), &live, true), BoxTag::Untagged);
        assert_eq!(box_tag(&owned(&["old"]), &live, false), BoxTag::Unknown);
    }

    #[test]
    fn box_tag_none_follows_completeness() {
        let live = [tag("news")];
        assert_eq!(box_tag(&[], &live, true), BoxTag::Untagged);
        assert_eq!(box_tag(&[], &live, false), BoxTag::Unknown);
    }

    #[test]
    fn box_tag_live_tag_wins_in_a_cut_listing() {
        let live = [tag("news")];
        assert_eq!(
            box_tag(&owned(&["news"]), &live, false),
            BoxTag::Tagged(k("news"))
        );
    }

    #[test]
    fn box_tag_two_live_tags_are_several_sorted() {
        let live = [tag("news"), tag("work")];
        for carried in [["work", "news"], ["news", "work"]] {
            assert_eq!(
                box_tag(&owned(&carried), &live, true),
                BoxTag::Several(vec![k("news"), k("work")])
            );
        }
    }

    #[test]
    fn box_tag_live_and_deleted_tag_is_tagged() {
        assert_eq!(
            box_tag(&owned(&["archive-old", "news"]), &[tag("news")], true),
            BoxTag::Tagged(k("news"))
        );
    }

    #[test]
    fn box_tag_same_key_in_two_cases_is_one_tag() {
        assert_eq!(
            box_tag(&owned(&["News", "news"]), &[tag("news")], true),
            BoxTag::Tagged(k("news"))
        );
    }

    #[test]
    fn box_tag_several_stays_several_on_a_cut_listing() {
        assert_eq!(
            box_tag(
                &owned(&["news", "work"]),
                &[tag("news"), tag("work")],
                false
            ),
            BoxTag::Several(vec![k("news"), k("work")])
        );
    }

    #[test]
    fn several_with_sync_replaces_even_when_the_category_is_among_them() {
        assert_eq!(
            label_check_step(Some(&news()), &several(), sync_scope(), false),
            LabelStep::Replace(k("news"))
        );
        assert_eq!(
            label_check_step(
                Some(&Category::Tag(k("perso"))),
                &several(),
                sync_scope(),
                false
            ),
            LabelStep::Replace(k("perso"))
        );
    }

    #[test]
    fn several_without_sync_does_nothing() {
        let scope = LabelScope::check(true);
        for category in [Some(news()), None, Some(Category::Unknown)] {
            assert_eq!(
                label_check_step(category.as_ref(), &several(), scope, false),
                LabelStep::Nothing
            );
        }
    }

    #[test]
    fn several_unclassified_with_sync_follows_untagged() {
        let step = |scope, remembered| label_check_step(None, &several(), scope, remembered);
        assert_eq!(step(sync_scope(), false), LabelStep::Classify);
        assert_eq!(step(sync_scope(), true), LabelStep::Unclassified);
        let no_classify = LabelScope {
            classify: false,
            ..sync_scope()
        };
        assert_eq!(step(no_classify, false), LabelStep::Unclassified);
        let outside = LabelScope {
            in_window: false,
            ..sync_scope()
        };
        assert_eq!(step(outside, false), LabelStep::Nothing);
    }

    #[test]
    fn several_with_unknown_category_does_nothing_with_sync() {
        assert_eq!(
            label_check_step(Some(&Category::Unknown), &several(), sync_scope(), false),
            LabelStep::Nothing
        );
    }
}
