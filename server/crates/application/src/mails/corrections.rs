//! Correcting what Claude said of a mail: its tag, its phishing flag, and the
//! verdict on a mail of the junk. No correction moves a mail.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use chrono::{DateTime, Utc};
use domain::{
    Actor, AuditAction, AuditEntry, AuditValue, Category, Changes, MailId, Resource, Sorting,
    TagKey,
};
use ports::{CorrectionSubject, MailProviderError, RepositoryError, TagCorrected};

use super::mailbox::{self, MailboxError};
use crate::Deps;
use crate::sync::locate::locate_row;

#[derive(Debug, thiserror::Error)]
pub enum CorrectionError {
    /// Unknown mail, one of an account being removed, or one the mailbox no
    /// longer has.
    #[error("not_found")]
    NotFound,
    /// The user sent the mail: it is never sorted.
    #[error("mail_sent")]
    Sent,
    /// No tag of the user has that key, or none was asked for and the mail,
    /// never corrected, has one.
    #[error("unknown_tag")]
    UnknownTag,
    /// The mailbox cannot be reached, or its account must be reconnected.
    #[error("provider_unavailable")]
    Unavailable,
    /// The mailbox answered, and did not take the tag.
    #[error("provider_refused")]
    Refused,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

impl From<MailboxError> for CorrectionError {
    fn from(error: MailboxError) -> Self {
        match error {
            MailboxError::Gone | MailboxError::Missing => CorrectionError::NotFound,
            MailboxError::Unavailable { .. } => CorrectionError::Unavailable,
            MailboxError::Refused | MailboxError::TooLarge => CorrectionError::Refused,
            MailboxError::Repository(error) => CorrectionError::Repository(error),
        }
    }
}

/// Changes the tag of a mail. The user asked for it, so the dry-run mode
/// does not hold it back (`ActionOrigin::CategoryChange`).
pub struct CorrectTag(Deps);

impl CorrectTag {
    pub fn new(deps: Deps) -> Self {
        CorrectTag(deps)
    }

    /// The mailbox first, then the index: an error leaves the index, and the
    /// action planned for the mail, as they were. The mailbox is written even
    /// when the index already has that tag. Returns the sorting it replaces,
    /// whose tag and flag given back undo the correction. Audited as
    /// `corrected` when something changed; [`Sorting::choose`] has the rules.
    pub async fn execute(
        &self,
        id: MailId,
        tag: Option<&str>,
        is_phishing: Option<bool>,
        actor: &Actor,
    ) -> Result<Sorting, CorrectionError> {
        let deps = &self.0;
        // Held until it is stored: whoever applies the planned action, or
        // writes a tag it read before, is done or reads this one.
        let _held = deps.sync.mail(id).await;
        let mail = received(deps, id).await?;
        let tag = match tag {
            Some(raw) => {
                let key = TagKey::from_stored(raw).map_err(|_| CorrectionError::UnknownTag)?;
                let live = deps.tags.find(&key).await?;
                Some(live.ok_or(CorrectionError::UnknownTag)?.key)
            }
            None => None,
        };
        let asked = mail
            .sorting
            .choose(tag.as_ref(), is_phishing, deps.clock.now());
        if asked.is_none() {
            return Err(CorrectionError::UnknownTag);
        }
        let provider = mailbox::open(deps, mail.account).await?;
        let mut written = provider.set_tag(&mail.provider_id, tag.as_ref()).await;
        if matches!(written, Err(MailProviderError::NotFound)) {
            // Moved since the last pass, under another id: the next pass
            // stores that id.
            let (key, provider) = (mail.message_key.as_ref(), provider.as_ref());
            let located = locate_row(deps, mail.account, provider, &mail.provider_id, key).await?;
            written = match located {
                Ok(located) => provider.set_tag(&located.id, tag.as_ref()).await,
                Err(error) => Err(error),
            };
        }
        if let Err(error) = written {
            return Err(mailbox::refusal(deps, mail.account, error).await?.into());
        }
        // After the mailbox took it: a listing asked for before is older.
        let now = deps.clock.now();
        let entry = entry(now, actor, &mail, AuditAction::Corrected);
        let corrections = &deps.corrections;
        match corrections
            .correct_tag(id, tag.as_ref(), is_phishing, now, entry)
            .await?
        {
            TagCorrected::Over(before) => Ok(before),
            TagCorrected::TagRefused => Err(CorrectionError::UnknownTag),
            TagCorrected::MailGone => Err(CorrectionError::NotFound),
        }
    }
}

/// Flags a mail as phishing, or clears the flag: only the index holds it.
/// Applies in dry-run (`ActionOrigin::ClearPhishing`).
pub struct FlagPhishing(Deps);

impl FlagPhishing {
    pub fn new(deps: Deps) -> Self {
        FlagPhishing(deps)
    }

    /// Audited as `phishing_flagged` or `phishing_cleared` when it changed.
    pub async fn execute(
        &self,
        id: MailId,
        phishing: bool,
        actor: &Actor,
    ) -> Result<(), CorrectionError> {
        let deps = &self.0;
        let _held = deps.sync.mail(id).await;
        let mail = received(deps, id).await?;
        let action = if phishing {
            AuditAction::PhishingFlagged
        } else {
            AuditAction::PhishingCleared
        };
        let entry = entry(deps.clock.now(), actor, &mail, action).changes(Changes::diff([(
            "is_phishing",
            AuditValue::from(!phishing),
            AuditValue::from(phishing),
        )]));
        deps.corrections.flag_phishing(id, phishing, entry).await?;
        Ok(())
    }
}

/// Says that mails of the junk are spam, or takes it back. They stay there.
/// Applies in dry-run (`ActionOrigin::ConfirmSpam`).
pub struct ConfirmSpam(Deps);

impl ConfirmSpam {
    pub fn new(deps: Deps) -> Self {
        ConfirmSpam(deps)
    }

    /// Returns the mails that changed, by id: one outside the junk, sent by
    /// the user, missing from its mailbox, unknown, or already so is left
    /// alone. Audited as `spam_confirmed` or `spam_unconfirmed`, one entry
    /// per mail.
    pub async fn execute(
        &self,
        ids: &[MailId],
        confirmed: bool,
        actor: &Actor,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let deps = &self.0;
        let action = if confirmed {
            AuditAction::SpamConfirmed
        } else {
            AuditAction::SpamUnconfirmed
        };
        let now = deps.clock.now();
        let mut live = HashMap::new();
        let (mut settled, mut pending) = (Vec::new(), Vec::new());
        for mail in deps.corrections.correction_subjects(ids).await? {
            if let Entry::Vacant(unseen) = live.entry(mail.account) {
                // An account being removed is gone for the user.
                let account = deps.accounts.get(mail.account).await?;
                unseen.insert(account.is_some());
            }
            if !live[&mail.account] {
                continue;
            }
            let entry = entry(now, actor, &mail, action);
            let mails = if mail.pending {
                &mut pending
            } else {
                &mut settled
            };
            mails.push((mail.id, entry));
        }
        let corrections = &deps.corrections;
        let mut changed = corrections.confirm_spam(settled, confirmed, now).await?;
        // A pass may be taking them out of the junk.
        for (id, entry) in pending {
            let _held = deps.sync.mail(id).await;
            let one = vec![(id, entry)];
            changed.extend(corrections.confirm_spam(one, confirmed, now).await?);
        }
        changed.sort_by_key(|id| id.get());
        Ok(changed)
    }
}

/// Leaves mails out of the statistics, or counts them again. Nothing changes
/// in their mailbox, so the dry-run mode has nothing to hold back.
pub struct LeaveOut(Deps);

impl LeaveOut {
    pub fn new(deps: Deps) -> Self {
        LeaveOut(deps)
    }

    /// Returns the mails that changed, by id: one of the sent folder,
    /// unknown, or already so is left alone. Audited as `left_out` or `counted_again`,
    /// one entry per mail.
    pub async fn execute(
        &self,
        ids: &[MailId],
        left_out: bool,
        actor: &Actor,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let deps = &self.0;
        let action = if left_out {
            AuditAction::LeftOut
        } else {
            AuditAction::CountedAgain
        };
        let entry = AuditEntry::new(deps.clock.now(), actor, Resource::Mail, action);
        deps.corrections.leave_out(ids, left_out, entry).await
    }
}

/// The mail to correct, one the user received.
async fn received(deps: &Deps, id: MailId) -> Result<CorrectionSubject, CorrectionError> {
    let mail = deps.corrections.correction_subjects(&[id]).await?.pop();
    let mail = mail.ok_or(CorrectionError::NotFound)?;
    // An account being removed is gone for the user.
    if deps.accounts.get(mail.account).await?.is_none() {
        return Err(CorrectionError::NotFound);
    }
    if mail.sent {
        return Err(CorrectionError::Sent);
    }
    Ok(mail)
}

fn entry(
    at: DateTime<Utc>,
    actor: &Actor,
    mail: &CorrectionSubject,
    action: AuditAction,
) -> AuditEntry {
    AuditEntry::new(at, actor, Resource::Mail, action)
        .resource_id(mail.id.to_string())
        .resource_label(mail.subject.clone())
        .account_id(mail.account)
}

/// The tag a mail has for the user.
pub fn tag_of(sorting: &Sorting) -> Option<&TagKey> {
    match &sorting.category {
        Some(Category::Tag(key)) => Some(key),
        Some(Category::Unknown) | None => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use domain::{
        ActionOrigin, ActionStatus, DeviceId, DeviceName, Location, MessageKey, Mode,
        PlannedAction, Review,
    };
    use futures_util::FutureExt;
    use ports::{MailProvider, MailRepository};

    use super::*;
    use crate::sync::account::tests::{
        Fixture, fixture, hours, moves, reconciling, reconnect, row, seed, seed_keyed, seed_with,
        t0, unavailable,
    };
    use crate::testing::RecordingWaker;

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    fn category(raw: &str) -> Option<Category> {
        Some(Category::Tag(TagKey::from_stored(raw).unwrap()))
    }

    /// A mail stored under `tag`, which its mailbox holds too.
    async fn filed(f: &Fixture, id: &str, location: Location, tag: &str) -> MailId {
        let stored = seed(f, id, location, t0() - hours(1)).await;
        f.mails
            .edit(stored, |mail, _| mail.category = category(tag));
        f.provider.add_tag(id, tag);
        stored
    }

    /// As [`filed`], with a move to the archive that failed once.
    async fn planned(f: &Fixture, id: &str, origin: ActionOrigin) -> MailId {
        let pending = Some(ActionStatus::Pending);
        let at = t0() - hours(1);
        let stored = seed_with(f, id, Location::Inbox, at, Some(false), pending).await;
        f.mails.edit(stored, |mail, _| {
            mail.category = category("spam");
            mail.action_origin = origin;
            mail.meta.thread = Some(domain::ThreadId::new("t1").unwrap());
        });
        if origin == ActionOrigin::Mute {
            f.mails.mute(f.id(), "t1", true);
        }
        f.mails.defer_action(stored, 1, t0()).await.unwrap();
        stored
    }

    async fn correct(f: &Fixture, id: MailId, tag: &str) -> Result<Sorting, CorrectionError> {
        let correct = CorrectTag::new(f.deps.clone());
        correct.execute(id, Some(tag), None, &actor()).await
    }

    async fn flag(f: &Fixture, id: MailId, phishing: bool) -> Result<(), CorrectionError> {
        let flag = FlagPhishing::new(f.deps.clone());
        flag.execute(id, phishing, &actor()).await
    }

    async fn confirm(f: &Fixture, ids: &[MailId], confirmed: bool) -> Vec<MailId> {
        let confirm = ConfirmSpam::new(f.deps.clone());
        confirm.execute(ids, confirmed, &actor()).await.unwrap()
    }

    fn actions(f: &Fixture) -> Vec<AuditAction> {
        f.mails.audit().iter().map(|entry| entry.action).collect()
    }

    fn moved(f: &Fixture) -> bool {
        f.calls().iter().any(|call| call.starts_with("move_to"))
    }

    #[tokio::test]
    async fn the_tag_goes_to_the_mailbox_and_the_mail_stays() {
        // Wherever it is, locked, in dry-run.
        for mode in [Mode::Active, Mode::DryRun] {
            for location in [Location::Inbox, Location::Junk, Location::Trash] {
                let f = fixture();
                f.settings.store_mode(mode);
                let id = filed(&f, "m1", location.clone(), "newsletter").await;
                f.mails.set_lock(id, true, true);
                for tag in ["work", "spam"] {
                    correct(&f, id, tag).await.unwrap();
                    assert_eq!(f.provider.tags("m1"), [tag], "{mode:?} {location:?}");
                    assert_eq!(f.mails.sorting(id).category, category(tag));
                }
                assert_eq!(row(&f, id).location, location);
                assert!(!moved(&f));
            }
        }
    }

    #[tokio::test]
    async fn what_it_was_undoes_it() {
        let f = fixture();
        let id = filed(&f, "m1", Location::Inbox, "spam").await;
        flag(&f, id, true).await.unwrap();
        let first = f.mails.sorting(id);
        let before = correct(&f, id, "work").await.unwrap();
        assert_eq!(before, first);
        assert!(!f.mails.sorting(id).is_phishing);

        let undo = CorrectTag::new(f.deps.clone());
        let tag = tag_of(&before).map(TagKey::as_str);
        undo.execute(id, tag, Some(before.is_phishing), &actor())
            .await
            .unwrap();
        assert_eq!(f.mails.sorting(id), first);
        assert_eq!(f.provider.tags("m1"), ["spam"]);
    }

    #[tokio::test]
    async fn a_mail_that_had_no_tag_goes_back_to_none() {
        let f = fixture();
        let untagged = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await;
        let filed = filed(&f, "m2", Location::Inbox, "newsletter").await;
        let none = async |id| {
            let correct = CorrectTag::new(f.deps.clone());
            correct.execute(id, None, Some(false), &actor()).await
        };
        correct(&f, untagged, "work").await.unwrap();
        assert_eq!(
            tag_of(&none(untagged).await.unwrap()).unwrap().as_str(),
            "work"
        );
        assert_eq!(f.mails.sorting(untagged).category, None);
        assert!(f.provider.tags("m1").is_empty());

        let refused = none(filed).await.unwrap_err();
        assert!(matches!(refused, CorrectionError::UnknownTag));
        assert_eq!(f.provider.tags("m2"), ["newsletter"]);
    }

    #[tokio::test]
    async fn a_correction_is_audited_once() {
        let f = fixture();
        let id = filed(&f, "m1", Location::Inbox, "newsletter").await;
        for _ in 0..2 {
            correct(&f, id, "work").await.unwrap();
        }
        assert_eq!(actions(&f), [AuditAction::Corrected]);
        let entry = f.mails.audit().pop().unwrap();
        assert_eq!(entry.actor, actor());
        assert_eq!(entry.resource_id, Some(id.to_string()));
        assert_eq!(entry.resource_label.as_deref(), Some("Invented subject"));
        assert_eq!(entry.account_id, Some(f.id()));
        // The mailbox is asked again all the same: it may differ.
        let writes = f.calls();
        let writes = writes.iter().filter(|call| call.starts_with("set_tag"));
        assert_eq!(writes.count(), 2);
    }

    #[tokio::test]
    async fn only_a_live_tag_is_taken() {
        let f = fixture();
        let id = filed(&f, "m1", Location::Inbox, "newsletter").await;
        for tag in ["unknown", "", "deleted", "Not a key"] {
            let refused = correct(&f, id, tag).await.unwrap_err();
            assert!(matches!(refused, CorrectionError::UnknownTag), "{tag}");
        }
        assert!(f.calls().is_empty());
        // Deleted while the mailbox answers.
        let work = TagKey::from_stored("work").unwrap();
        f.mails.delete_tag_before_correction(work);
        let refused = correct(&f, id, "work").await.unwrap_err();
        assert!(matches!(refused, CorrectionError::UnknownTag));
        assert_eq!(f.mails.sorting(id).category, category("newsletter"));
        assert!(actions(&f).is_empty());
    }

    #[tokio::test]
    async fn sent_gone_unknown_or_without_its_account() {
        let f = fixture();
        let sent = filed(&f, "m1", Location::Sent, "newsletter").await;
        let gone = filed(&f, "m2", Location::Inbox, "newsletter").await;
        f.mails.edit(gone, |_, now| now.gone_since = Some(t0()));
        let left = filed(&f, "m3", Location::Junk, "newsletter").await;
        let refused = correct(&f, sent, "work").await.unwrap_err();
        assert!(matches!(refused, CorrectionError::Sent));
        let refused = flag(&f, sent, true).await.unwrap_err();
        assert!(matches!(refused, CorrectionError::Sent));
        let missing = async |id| {
            let tag = correct(&f, id, "work").await.unwrap_err();
            let phishing = flag(&f, id, true).await.unwrap_err();
            matches!(tag, CorrectionError::NotFound)
                && matches!(phishing, CorrectionError::NotFound)
        };
        assert!(missing(gone).await);
        assert!(missing(MailId::new(404)).await);
        f.accounts.begin_removal_now(f.id());
        assert!(missing(left).await);
        assert!(confirm(&f, &[left], true).await.is_empty());
        assert!(f.calls().is_empty() && actions(&f).is_empty());
    }

    #[tokio::test]
    async fn a_mailbox_that_does_not_take_the_tag_changes_nothing() {
        for (error, refused) in [
            (unavailable(None), false),
            (reconnect(), false),
            (
                MailProviderError::Rejected {
                    detail: "invented".to_owned(),
                },
                true,
            ),
        ] {
            let f = fixture();
            let id = planned(&f, "m1", ActionOrigin::ClaudeDecision).await;
            let before = f.mails.sorting(id);
            f.provider.fail_on("set_tag", error);
            let answer = correct(&f, id, "work").await.unwrap_err();
            assert_eq!(matches!(answer, CorrectionError::Refused), refused);
            assert_eq!(matches!(answer, CorrectionError::Unavailable), !refused);
            assert_eq!(f.mails.sorting(id), before);
            assert!(actions(&f).is_empty());
            let pending = f.mails.pending_mail(id).await.unwrap().unwrap();
            assert_eq!(pending.action, PlannedAction::Archive);
        }
    }

    #[tokio::test]
    async fn a_mail_under_another_id_is_found_by_its_key() {
        let f = fixture();
        let key = MessageKey::new("<m1@example.test>".to_owned()).unwrap();
        let at = t0() - hours(1);
        let id = seed_keyed(&f, "m1", Location::Inbox, at, Some(false), None, Some(key)).await;
        f.provider.change_id("m1", "m9");
        correct(&f, id, "work").await.unwrap();
        assert_eq!(f.provider.tags("m9"), ["work"]);

        f.provider.remove_from_box("m9");
        let missing = correct(&f, id, "spam").await.unwrap_err();
        assert!(matches!(missing, CorrectionError::NotFound));
        assert_eq!(f.mails.sorting(id).category, category("work"));
    }

    #[tokio::test]
    async fn phishing_is_only_in_the_index() {
        let f = fixture();
        let id = filed(&f, "m1", Location::Junk, "spam").await;
        for (phishing, action) in [
            (true, AuditAction::PhishingFlagged),
            (false, AuditAction::PhishingCleared),
        ] {
            for _ in 0..2 {
                flag(&f, id, phishing).await.unwrap();
            }
            let now = f.mails.sorting(id);
            assert_eq!(
                (now.is_phishing, now.category),
                (phishing, category("spam"))
            );
            let entry = f.mails.audit().pop().unwrap();
            assert_eq!(entry.action, action);
            let changes = Changes::diff([(
                "is_phishing",
                AuditValue::from(!phishing),
                AuditValue::from(phishing),
            )]);
            assert_eq!(entry.changes, Some(changes));
        }
        assert_eq!(actions(&f).len(), 2);
        assert!(f.calls().is_empty());
        assert_eq!(row(&f, id).location, Location::Junk);
    }

    #[tokio::test]
    async fn spam_is_confirmed_in_the_junk_only() {
        let f = fixture();
        let one = filed(&f, "m1", Location::Junk, "spam").await;
        let two = filed(&f, "m2", Location::Junk, "newsletter").await;
        let inbox = filed(&f, "m3", Location::Inbox, "spam").await;
        let ids = [two, one, one, inbox, MailId::new(404)];
        assert_eq!(confirm(&f, &ids, true).await, [one, two]);
        let confirmed = |id| (row(&f, id).review, row(&f, id).review_at);
        assert_eq!(confirmed(one), (Some(Review::Confirmed), Some(t0())));
        assert_eq!(confirmed(inbox), (None, None));
        assert_eq!(row(&f, one).location, Location::Junk);
        assert_eq!(f.mails.sorting(two).category, category("newsletter"));

        assert!(confirm(&f, &ids, true).await.is_empty());
        assert_eq!(confirm(&f, &[one], false).await, [one]);
        assert_eq!(confirmed(one), (None, None));
        use AuditAction::{SpamConfirmed, SpamUnconfirmed};
        assert_eq!(actions(&f), [SpamConfirmed, SpamConfirmed, SpamUnconfirmed]);
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn a_mail_left_out_changes_nothing_else() {
        let f = fixture();
        f.settings.store_mode(Mode::DryRun);
        let one = planned(&f, "m1", ActionOrigin::ClaudeDecision).await;
        let two = filed(&f, "m2", Location::Trash, "work").await;
        let sent = filed(&f, "m3", Location::Sent, "work").await;
        let before = (f.mails.sorting(one), row(&f, one));
        let leave = LeaveOut::new(f.deps.clone());
        let ask = async |left_out| {
            let ids = [two, one, sent, MailId::new(404)];
            leave.execute(&ids, left_out, &actor()).await.unwrap()
        };
        assert_eq!(ask(true).await, [one, two]);
        assert!(ask(true).await.is_empty());
        assert_eq!((f.mails.sorting(one), row(&f, one)), before);
        assert_eq!(ask(false).await, [one, two]);
        use AuditAction::{CountedAgain, LeftOut};
        assert_eq!(actions(&f), [LeftOut, LeftOut, CountedAgain, CountedAgain]);
        assert_eq!(f.mails.audit()[0].at, t0());
        assert!(f.calls().is_empty());
    }

    #[tokio::test]
    async fn the_mails_that_changed_come_by_id_whatever_was_waited_for() {
        let f = fixture();
        let one = planned(&f, "m1", ActionOrigin::ClaudeDecision).await;
        f.mails.edit(one, |_, now| now.location = Location::Junk);
        let two = filed(&f, "m2", Location::Junk, "spam").await;
        assert_eq!(confirm(&f, &[two, one], true).await, [one, two]);
    }

    #[tokio::test]
    async fn the_next_pass_leaves_a_corrected_mail_where_it_is() {
        let f = reconciling().await;
        let tag = planned(&f, "m1", ActionOrigin::ClaudeDecision).await;
        let phishing = planned(&f, "m2", ActionOrigin::ClaudeDecision).await;
        let junk = planned(&f, "m3", ActionOrigin::ClaudeDecision).await;
        f.provider.set_box_location("m3", Location::Junk);
        f.mails.edit(junk, |mail, now| {
            mail.action = Some(PlannedAction::Inbox);
            now.location = Location::Junk;
        });
        correct(&f, tag, "work").await.unwrap();
        flag(&f, phishing, true).await.unwrap();
        assert_eq!(confirm(&f, &[junk], true).await, [junk]);

        f.clock.set(t0() + hours(1));
        f.pass().await;
        assert!(!moved(&f), "{:?}", f.calls());
        assert!(moves(&f).is_empty());
        assert_eq!(f.provider.tags("m1"), ["work"]);
        // Their tag was still to be written.
        assert_eq!(f.provider.tags("m2"), ["spam"]);
        assert_eq!(f.provider.tags("m3"), ["spam"]);
        assert_eq!(f.mails.sorting(tag).category, category("work"));
        assert_eq!(row(&f, junk).review, Some(Review::Confirmed));
    }

    #[tokio::test]
    async fn the_archiving_of_a_mute_is_not_given_up() {
        let f = reconciling().await;
        let tag = planned(&f, "m1", ActionOrigin::Mute).await;
        let phishing = planned(&f, "m2", ActionOrigin::Mute).await;
        correct(&f, tag, "work").await.unwrap();
        flag(&f, phishing, true).await.unwrap();
        f.clock.set(t0() + hours(1));
        f.pass().await;
        for id in [tag, phishing] {
            assert_eq!(row(&f, id).location, Location::Archive);
        }
        assert_eq!(f.provider.tags("m1"), ["work"]);
    }

    #[tokio::test]
    async fn a_tag_whose_answer_was_lost_stops_the_planned_move() {
        let f = reconciling().await;
        let id = planned(&f, "m1", ActionOrigin::ClaudeDecision).await;
        f.provider.fail_on("set_tag", unavailable(None));
        correct(&f, id, "work").await.unwrap_err();
        // The mailbox took it all the same.
        let (box_id, work) = (
            row(&f, id).provider_id,
            TagKey::from_stored("work").unwrap(),
        );
        f.provider.set_tag(&box_id, Some(&work)).await.unwrap();
        f.clock.set(t0() + hours(1));
        f.pass().await;
        assert!(!moved(&f), "{:?}", f.calls());
        assert_eq!(f.provider.tags("m1"), ["work"]);
    }

    #[tokio::test]
    async fn a_correction_waits_for_whoever_holds_the_mail() {
        let f = fixture();
        let id = planned(&f, "m1", ActionOrigin::ClaudeDecision).await;
        f.mails.edit(id, |_, now| now.location = Location::Junk);
        let other = filed(&f, "m2", Location::Junk, "spam").await;
        let held = f.deps.sync.mail(id).await;
        let mut tag = Box::pin(correct(&f, id, "work"));
        let mut phishing = Box::pin(flag(&f, id, true));
        let both = [id, other];
        let mut spam = Box::pin(confirm(&f, &both, true));
        assert!((&mut tag).now_or_never().is_none());
        assert!((&mut phishing).now_or_never().is_none());
        assert!((&mut spam).now_or_never().is_none());
        // A mail with nothing pending does not wait for the others.
        assert_eq!(row(&f, other).review, Some(Review::Confirmed));
        assert_eq!(row(&f, id).review, None);
        assert!(f.calls().is_empty());
        // The pass took it out of the junk meanwhile.
        f.mails.edit(id, |_, now| now.location = Location::Inbox);
        drop(held);
        tag.await.unwrap();
        phishing.await.unwrap();
        assert_eq!(spam.await, [other]);
        assert_eq!(f.mails.sorting(id).category, category("work"));
        assert_eq!(row(&f, id).review, None);
    }

    #[tokio::test]
    async fn a_storage_error_is_not_a_missing_mail() {
        let f = fixture();
        let id = filed(&f, "m1", Location::Inbox, "newsletter").await;
        f.mails.fail_next(RepositoryError("invented".into()));
        let failed = correct(&f, id, "work").await.unwrap_err();
        assert!(matches!(failed, CorrectionError::Repository(_)));
    }

    #[tokio::test]
    async fn only_what_changes_a_list_is_announced() {
        let mut f = fixture();
        let id = filed(&f, "m1", Location::Junk, "newsletter").await;
        let waker = Arc::new(RecordingWaker::new());
        let announced = crate::AnnouncedCorrections::new(f.mails.clone(), waker.clone());
        f.deps.corrections = Arc::new(announced);
        correct(&f, id, "work").await.unwrap();
        assert_eq!(waker.wakes(), 1);
        correct(&f, id, "deleted").await.unwrap_err();
        flag(&f, id, false).await.unwrap();
        assert_eq!(waker.wakes(), 1);
        flag(&f, id, true).await.unwrap();
        assert_eq!(waker.wakes(), 2);
        confirm(&f, &[id], true).await;
        assert_eq!(waker.wakes(), 3);
        confirm(&f, &[id], true).await;
        assert_eq!(waker.wakes(), 3);
        // Refused by the index, once the mailbox answered.
        let personal = TagKey::from_stored("personal").unwrap();
        f.mails.delete_tag_before_correction(personal);
        correct(&f, id, "personal").await.unwrap_err();
        assert_eq!(waker.wakes(), 3);
        for wakes in [4, 4] {
            let leave = LeaveOut::new(f.deps.clone());
            leave.execute(&[id], true, &actor()).await.unwrap();
            assert_eq!(waker.wakes(), wakes);
        }
        for wakes in [5, 5] {
            let settle = crate::SettleMails::new(f.deps.clone());
            settle.execute(&[id], true, &actor()).await.unwrap();
            assert_eq!(waker.wakes(), wakes);
        }
    }
}
