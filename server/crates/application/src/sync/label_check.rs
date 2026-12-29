//! `LabelCheck`: the mailbox labels of the window follow the stored
//! classifications (the second phase of a full resync).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    AbandonCause, Account, ActionOrigin, Actor, AiOutcome, AuditAction, AuditEntry, AuditValue,
    BLOCKED_PASSES, BlockedMail, Category, Changes, LabelAbandon, LabelCheckpoint, LabelScope,
    LabelStep, Location, MailId, ProviderMailId, Resource, SyncFolder, TagKey, box_tag,
    label_check_step, rejection_remembered,
};
use ports::{
    LabelRow, LabelTarget, MailProvider, MailProviderError, RepositoryError, StopSignal,
    StoredClassification, Tagged,
};
use tracing::{info, warn};

use crate::Deps;
use crate::classifier::Pause;
use crate::mails::BODY_MAX_CHARS;
use crate::mails::DeferReason;
use crate::mails::judge::{Judged, classified_entry, classify_request, judge, stored_usage};
use crate::settings::{EffectiveLanguage, EffectiveMode};

/// Most labels applied again per pass and account: written ones only, a
/// failed or skipped write does not count.
pub(crate) const RELABEL_PER_PASS: usize = 5_000;

/// Stored rows read and checked at a time.
pub(crate) const PAGE: usize = 1_000;

/// Most labels written in one grouped write
/// ([`MailProvider::set_tag_many`]): the Gmail `batchModify` limit. A
/// tag's buffer is written as soon as it holds that many rows.
const GROUP: usize = 1_000;

/// What one label check did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LabelCounts {
    /// Labels applied again, or written after a classification.
    pub labeled: u64,
    /// Labels replaced because they disagreed with the stored category
    /// (a label sync).
    pub relabeled: u64,
    /// Mailbox labels taken as the stored category.
    pub adopted: u64,
    /// Mails classified by Claude, refusals included.
    pub classified: u64,
    /// Mails left without a classification: none asked for, or the
    /// budget spent.
    pub unclassified: u64,
    /// Labels dry-run did not write.
    pub simulated: u64,
    /// Listings, fetches, classifications or label writes that failed. A
    /// mail's failed label write counts once per run: a later pass that
    /// replays the mail does not write it again (see [`LabelCheck`]).
    pub label_failed: u64,
    /// The tag listing of this pass was cut: mails absent from it were
    /// left. A run can take several passes, each listing again.
    pub label_listing_cut: bool,
}

impl LabelCounts {
    pub fn is_zero(&self) -> bool {
        *self == LabelCounts::default()
    }
}

/// How the label check ended. The cursor where the next pass resumes
/// (the last mail handled) is not part of it: the check stores it
/// itself (see [`LabelCheck`]).
#[derive(Debug)]
pub(crate) enum LabelOutcome {
    /// Every mail of the window was handled: the run can end.
    Done(LabelCounts),
    /// A cap was reached, or the classifier is paused, unavailable or
    /// failing on a mail with tries left: the phase resumes next cycle,
    /// after `after`. A classifier blocked past
    /// [`SyncPolicy::label_stall`](domain::SyncPolicy::label_stall), or
    /// refusing for good, is not waited for: the check gives up asking
    /// it ([`LabelStall::abandon`]) and goes on.
    Continue(LabelCounts),
    /// The provider ended the pass (`Reconnect` or `Unavailable`).
    Ended(MailProviderError, LabelCounts),
    /// The stop was raised before the check was done.
    Cut(LabelCounts),
}

impl LabelOutcome {
    pub(crate) fn counts(&self) -> &LabelCounts {
        match self {
            LabelOutcome::Done(counts)
            | LabelOutcome::Continue(counts)
            | LabelOutcome::Ended(_, counts)
            | LabelOutcome::Cut(counts) => counts,
        }
    }
}

/// Where a run's label check stands with a classifier that cannot
/// answer: what the full pass reads from the run state and stores back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LabelStall {
    /// Since when the check waits for a paused or unavailable
    /// classifier; `None` while it does not.
    pub(crate) since: Option<DateTime<Utc>>,
    /// The check gave up asking the classifier for the rest of the run.
    pub(crate) abandon: Option<LabelAbandon>,
}

/// What became of one mail.
enum Step {
    /// Handled: the walk moves past it.
    Next,
    /// Not handled, and none after it this pass: a cap reached or the
    /// classifier unable to answer now.
    Stop,
    Ended(MailProviderError),
    /// Not handled: the server is stopping. The walk ends as `Cut`.
    Cut,
}

/// Checks the mailbox labels of an account's mails received in the
/// window (the larger of the inbox and junk ones; with `sync`, the whole
/// index), from one listing of
/// the live tags' labels ([`MailProvider::tagged`]) and the stored rows
/// ([`ports::MailRepository::label_rows`]) after the run's cursor, with
/// [`label_check_step`]:
///
/// - a live label on a mail without a category, or with `Unknown`, is
///   adopted (an `Unknown` one audited by the `mailbox` actor); without
///   `sync`, a mail without a category that carries several live labels
///   is left: not adopted, not classified, not counted;
/// - a stored category whose label is missing is applied again, unless
///   dry-run ([`ActionOrigin::LabelCheck`]), at most
///   [`RELABEL_PER_PASS`] (5,000) written per pass; no audit entry, the
///   database does not change. These labels are written in groups, one
///   per tag ([`MailProvider::set_tag_many`], at most [`GROUP`] mails a
///   call): each row waits in its tag's buffer, which spans pages, and
///   is written when the buffer is full, at the cap, and at the end of a
///   walk `Done` or stopped (`Continue`). A group that fails is retried
///   one mail at a time;
/// - with `sync` (a label sync, requested for the run), the stored
///   category wins over a live label that differs: the label is replaced
///   ([`LabelStep::Replace`], counted `relabeled`), and the labels
///   written are never simulated, dry-run or not
///   ([`ActionOrigin::LabelSync`]); both kinds of write count toward
///   [`RELABEL_PER_PASS`]. Outside the window, a mail without a category
///   is only adopted when labelled, never classified;
/// - a mail without a category, when `classify`, is fetched and
///   classified through the gate, at most `index_per_cycle` classifier
///   calls per pass, one sync slot held per mail; the classification is
///   stored in dry-run too, its label written only when
///   [`ActionOrigin::Reclassify`] applies and the mail is not in the
///   trash. A spent budget counts the rest `unclassified`; a rejected
///   mail, or one the classifier gave up on, counts `label_failed` and is
///   remembered ([`ports::MailRepository::remember_rejection`]): the
///   next runs count it `unclassified` without asking, until
///   [`SyncPolicy::label_retry`](domain::SyncPolicy::label_retry) has
///   passed.
///
/// The walk stops at a cap, or when the classifier cannot answer now
/// (paused, unavailable, its spend unreadable, or failing on a mail with
/// tries left), and returns the last mail handled: the next pass resumes
/// after it, so each mail is handled once per run, and counted once
/// unless its pass failed. A pass that ends with labels unwritten rewinds
/// to the settled cursor (below) and stores how far it walked (the walked
/// mark, [`domain::ResyncState::label_walked`]): the next pass replays
/// the rows up to the mark, doing only their relabel (buffered and
/// counted as usual, `simulated` when the mode now refuses it: the
/// earlier pass buffered it and counted nothing), with no adoption,
/// classification or other count, since the earlier pass did those. A
/// label write that fails without ending the pass is counted
/// `label_failed` once and the mail marked (the failure mark,
/// [`domain::ResyncState::label_failed`]): a replayed row carrying the
/// mark is not written again in the run, the next run retries it.
/// A classifier paused when a classifying check
/// starts skips the pass without listing the labels, unless the check
/// gives up on it.
///
/// The check stores its progress itself, in one checkpoint
/// ([`ports::ResyncRepository::label_checkpoint`]: cursor, stall and
/// abandon together) after each mail it asked the classifier about, after
/// each full page and at the end of every pass not `Done`: a pass that
/// fails, is killed or is dropped loses at most the mail in flight. The
/// cursor stored is the settled one ([`Run::cursor`]): it never passes a
/// row whose label waits in the buffer. A pass `Cut` or `Ended` drops the
/// buffer unwritten, and the next pass walks those rows again (a label
/// written meanwhile then reads as present), replaying them. The walked
/// mark is written with the checkpoints when it changes, and cleared once
/// the stored cursor reaches it; the failure mark with it, keeping only
/// the mails past the cursor.
///
/// A stop because of the classifier (paused at the start, or deferring
/// as paused or unavailable) is a blocked stop; one on its spend or on a
/// mail with tries left is not. At a blocked stop the check gives up
/// asking the classifier when its pause is permanent, or when it has
/// waited [`SyncPolicy::label_stall`](domain::SyncPolicy::label_stall)
/// since [`LabelStall::since`] without classifying a mail this pass.
/// Given up, the walk goes on as after a spent budget: adoptions and
/// relabels apply, every mail that needs the classifier counts
/// `unclassified`, and later passes of the run do the same. Blocked at
/// the start, the walk does not ask the classifier and gives up only at
/// the first mail that needs it: a window with none ends `Done` with
/// nothing given up.
///
/// The check runs beside the account's incremental passes, outside the
/// account lock. It walks only the mails stored when it started (an id
/// ceiling read before the listing: a mail stored afterwards was labelled
/// when stored, maybe after the listing was taken, and waits for the next
/// pass), and reads each row again right before writing its label (at
/// the flush of its group for a relabel, see [`writable`]): the current
/// provider id is written to, and a row gone, in the trash, with an
/// action pending, recategorized or touched since the listing meanwhile
/// is left to whoever changed it.
///
/// A mail the provider refuses for now (`Unavailable` without a
/// `retry_at`) ends the pass, and the next one resumes before it. Once
/// [`BLOCKED_PASSES`] passes in a row stopped there, it counts
/// `label_failed` and the walk goes on ([`Run::gives_up`]).
///
/// Nothing is ever moved. Writes are compare-and-set on the stored
/// category: a change made meanwhile wins. A cut listing concludes
/// nothing for a mail it does not list. Logs carry codes and counters,
/// never a mail id, a subject or an address.
pub(crate) struct LabelCheck(Deps);

impl LabelCheck {
    pub(crate) fn new(deps: Deps) -> Self {
        LabelCheck(deps)
    }

    /// Checks the mails after `after` (`None`: from the first one), with
    /// the run's cursor, walked mark (`walked`), failure mark (`failed`)
    /// and `stall` as stored; returns, with the outcome, the stall as it
    /// stands after the pass (`stall` itself when
    /// `classify` is false). Stores the run's progress itself, as it goes
    /// (see [`LabelCheck`]), the stall of a pass skipped because the
    /// classifier is paused included; a pass `Done` writes nothing, and
    /// ending the run (`done`) is left to the caller. A checkpoint that
    /// fails fails the pass, the previous one standing.
    ///
    /// When `classify` is set and no abandon is stored or pending, the
    /// classifier's budget is read before the walk: a spent budget counts
    /// the mails that need the classifier `unclassified`, with no fetch;
    /// a read error is logged and the walk goes on.
    #[allow(clippy::too_many_arguments)] // the run's flags and cursor, as stored
    pub(crate) async fn execute(
        &self,
        account: &Account,
        provider: &dyn MailProvider,
        classify: bool,
        sync: bool,
        after: Option<MailId>,
        walked: Option<MailId>,
        failed: &[MailId],
        blocked_mail: Option<BlockedMail>,
        mut stall: LabelStall,
        stop: &dyn StopSignal,
    ) -> Result<(LabelOutcome, LabelStall), RepositoryError> {
        let deps = &self.0;
        let mut pending = None;
        if classify
            && stall.abandon.is_none()
            && let Some(pause) = deps.classifier.pause()
        {
            match give_up(deps, Some(pause), stall.since, 0) {
                // Walked without the classifier; given up only once a
                // mail needs it.
                Some(abandon) => pending = Some(abandon),
                None => {
                    // Nothing past the first mail to classify could be
                    // done: not even the listing is worth its cost.
                    let read = stall.since;
                    stall.since = Some(read.unwrap_or_else(|| deps.clock.now()));
                    if stall.since != read {
                        let checkpoint = LabelCheckpoint {
                            stalled_since: Some(stall.since),
                            ..LabelCheckpoint::default()
                        };
                        deps.resync
                            .label_checkpoint(account.id, &checkpoint)
                            .await?;
                    }
                    return Ok((LabelOutcome::Continue(LabelCounts::default()), stall));
                }
            }
        }
        let mut run = Run::start(
            deps,
            account,
            provider,
            classify,
            sync,
            after,
            walked,
            failed,
            blocked_mail,
            stall,
            pending,
        )
        .await?;
        // With the budget spent, no mail is fetched for the classifier.
        if classify && run.stall.abandon.is_none() && run.pending.is_none() {
            match deps.classifier.budget_spent().await {
                Ok(spent) => run.spent = spent,
                Err(err) => warn!(%err, "classifier budget not read"),
            }
        }
        let (outcome, stall) = run.finish(stop).await?;
        let counts = outcome.counts();
        if !counts.is_zero() {
            info!(
                account = account.id.get(),
                labeled = counts.labeled,
                relabeled = counts.relabeled,
                sync,
                adopted = counts.adopted,
                classified = counts.classified,
                unclassified = counts.unclassified,
                simulated = counts.simulated,
                label_failed = counts.label_failed,
                label_listing_cut = counts.label_listing_cut,
                "sync: labels checked"
            );
        }
        Ok((outcome, stall))
    }
}

/// Whether a check blocked by the classifier (paused at the start, or
/// deferring as paused or unavailable) gives up asking it: at once when
/// `pause` is permanent, or once it has waited the whole
/// [`SyncPolicy::label_stall`](domain::SyncPolicy::label_stall) since
/// `since` without classifying a mail this pass. A pause already over
/// counts as transient, without detail.
///
/// `since` is the stall read at the start of the pass: the walk re-reads
/// the stored one before taking a `Stalled` abandon ([`Run::confirm`]),
/// so a lift of the sync pause meanwhile restarts the wait.
fn give_up(
    deps: &Deps,
    pause: Option<Pause>,
    since: Option<DateTime<Utc>>,
    classified: u64,
) -> Option<LabelAbandon> {
    let (permanent, detail) = pause.map_or((false, None), |p| (p.permanent, p.detail));
    let bound = TimeDelta::from_std(deps.sync_policy.label_stall).unwrap_or(TimeDelta::MAX);
    let cause = if permanent {
        AbandonCause::Permanent
    } else if classified == 0 && since.is_some_and(|since| deps.clock.now() - since >= bound) {
        AbandonCause::Stalled
    } else {
        return None;
    };
    Some(LabelAbandon { cause, detail })
}

/// Whether the label of `key` may be written on a row, read again right
/// before the write. The check runs beside the account's incremental
/// passes, so the row may have changed since its page was read: the write
/// is skipped when the row is gone, in the trash, has an action pending,
/// or no longer has the category `key` (whoever changed it owns the
/// label).
///
/// A relabel passes `listed`, when the label listing was asked for: a row
/// the server acted on at or after it (`touched_at`) was labelled by that
/// writer after the listing, which cannot show it, and is skipped too,
/// however long it waited in the buffer. The label of a mail the check
/// just classified passes `None`: the check stored that category itself.
fn writable(target: &LabelTarget, key: &TagKey, listed: Option<DateTime<Utc>>) -> bool {
    let touched_since =
        listed.is_some_and(|listed| target.touched_at.is_some_and(|touched| touched >= listed));
    !(target.gone
        || target.pending
        || target.location == Location::Trash
        || target.category.as_ref() != Some(&Category::Tag(key.clone()))
        || touched_since)
}

/// A row whose label waits in the buffer for its grouped write.
struct Buffered {
    id: MailId,
    /// It replaces another label: counted `relabeled`, else `labeled`.
    replace: bool,
    /// The cursor just before the row when it was buffered: where the
    /// next pass resumes while the row's write is not settled.
    before: Option<MailId>,
}

/// One label check in progress.
struct Run<'a> {
    deps: &'a Deps,
    account: &'a Account,
    provider: &'a dyn MailProvider,
    classify: bool,
    /// A label sync: the whole index is walked and the labels that
    /// disagree are replaced.
    sync: bool,
    mode: domain::Mode,
    tags: Vec<domain::Tag>,
    language: domain::Language,
    counts: LabelCounts,
    relabels: usize,
    classifications: usize,
    /// The budget is spent: the mails left are counted `unclassified`.
    spent: bool,
    /// The run's stall: once `abandon` is set, the mails left are
    /// counted `unclassified` too.
    stall: LabelStall,
    /// Blocked at the start past the wait: the walk does not ask the
    /// classifier, and gives up (moves this into `stall.abandon`) at the
    /// first mail that needs it.
    pending: Option<LabelAbandon>,
    /// The walk stopped because of the classifier.
    blocked: bool,
    /// The last mail handled (passed by the walk), buffered or not: see
    /// [`Run::cursor`] for the one stored.
    after: Option<MailId>,
    /// Relabels waiting for their grouped write, per tag, in walk order;
    /// written in tag key order.
    buffer: BTreeMap<TagKey, Vec<Buffered>>,
    /// The cursor the run state holds: the one given, then the last one
    /// written.
    stored_after: Option<MailId>,
    /// The last row an earlier pass of the run walked, past the cursor
    /// given: the rows up to it are replayed ([`Run::walk`]).
    walked: Option<MailId>,
    /// The furthest row walked so far, this pass or an earlier one.
    reach: Option<MailId>,
    /// The walked mark the run state holds: the one given, then the last
    /// one written.
    stored_walked: Option<MailId>,
    /// The mails whose label write failed in this run (non-ending
    /// errors), counted `label_failed` once: a replayed row among them
    /// is not written again.
    failed: BTreeSet<MailId>,
    /// The failure mark the run state holds: the one given, then the
    /// last one written.
    stored_failed: BTreeSet<MailId>,
    /// The mail the last blocked pass stopped at, this one included.
    blocked_mail: Option<BlockedMail>,
    /// The one the run state holds.
    stored_blocked_mail: Option<BlockedMail>,
    /// The stall the run state held when the pass started.
    read_since: Option<DateTime<Utc>>,
    /// The stall last written this pass, if any.
    written_since: Option<Option<DateTime<Utc>>>,
    /// The run state holds an abandon: given with the stall, or written
    /// this pass.
    abandon_stored: bool,
    /// The largest mail id of the account when the check started, read
    /// before the listing: the walk stops there. `None`: no mail.
    up_to: Option<MailId>,
    /// When the listing was asked for: a row the server acted on at or
    /// after it may carry a label the listing does not show.
    listed_at: DateTime<Utc>,
    /// Set when the listing was read; `None` when it failed.
    carried: Option<Tagged>,
    ended: Option<MailProviderError>,
}

impl<'a> Run<'a> {
    #[allow(clippy::too_many_arguments)] // the run's flags and cursor, as stored
    async fn start(
        deps: &'a Deps,
        account: &'a Account,
        provider: &'a dyn MailProvider,
        classify: bool,
        sync: bool,
        after: Option<MailId>,
        walked: Option<MailId>,
        failed: &[MailId],
        blocked_mail: Option<BlockedMail>,
        stall: LabelStall,
        pending: Option<LabelAbandon>,
    ) -> Result<Run<'a>, RepositoryError> {
        let mode = EffectiveMode::new(deps.clone()).execute().await?;
        let tags = deps.tags.list().await?;
        let language = EffectiveLanguage::new(deps.clone()).execute().await?;
        let read_since = stall.since;
        let abandon_stored = stall.abandon.is_some();
        let mut run = Run {
            deps,
            account,
            provider,
            classify,
            sync,
            mode,
            tags,
            language,
            counts: LabelCounts::default(),
            relabels: 0,
            classifications: 0,
            spent: false,
            stall,
            pending,
            blocked: false,
            after,
            buffer: BTreeMap::new(),
            stored_after: after,
            walked,
            reach: walked,
            stored_walked: walked,
            failed: failed.iter().copied().collect(),
            stored_failed: failed.iter().copied().collect(),
            blocked_mail,
            stored_blocked_mail: blocked_mail,
            read_since,
            written_since: None,
            abandon_stored,
            up_to: None,
            listed_at: deps.clock.now(),
            carried: None,
            ended: None,
        };
        // Read before the listing: a mail stored afterwards by an
        // incremental pass is labelled by it, and the listing may predate
        // that label. Left to the next pass, whose listing follows it.
        run.up_to = deps.mails.last_id(account.id).await?;
        run.listed_at = deps.clock.now();
        let keys: Vec<TagKey> = run.tags.iter().map(|tag| tag.key.clone()).collect();
        match provider.tagged(&keys).await {
            Ok(tagged) => {
                run.counts.label_listing_cut = !tagged.complete;
                run.carried = Some(tagged);
            }
            Err(
                error @ (MailProviderError::Reconnect { .. }
                | MailProviderError::Unavailable { .. }),
            ) => run.ended = Some(error),
            Err(_) => {
                warn!(
                    account = account.id.get(),
                    code = "label_listing_failed",
                    "sync: label listing failed"
                );
                run.counts.label_failed = 1;
            }
        }
        Ok(run)
    }

    /// Walks the window, then settles the stall: a blocked stop starts
    /// the wait (`now`, or again from `now` after a mail classified),
    /// any other end clears it after a mail classified. A pass not
    /// `Done` then stores its checkpoint; a `Done` one leaves the run
    /// state to the caller, which ends the run.
    async fn finish(
        mut self,
        stop: &dyn StopSignal,
    ) -> Result<(LabelOutcome, LabelStall), RepositoryError> {
        let outcome = self.walk(stop).await?;
        let outcome = self.settle(outcome, stop).await?;
        if self.classify && self.stall.abandon.is_none() {
            let progressed = self.counts.classified > 0;
            if self.blocked {
                if progressed || self.stall.since.is_none() {
                    self.stall.since = Some(self.deps.clock.now());
                }
            } else if progressed {
                self.stall.since = None;
            }
        }
        if !matches!(outcome, LabelOutcome::Done(_)) {
            self.save(self.stall.since).await?;
        }
        Ok((outcome, self.stall))
    }

    /// Settles the buffer once the walk returned. A walk `Done`, or
    /// stopped (`Continue`), writes it: a write that ends the pass turns
    /// the outcome into `Ended`, a stop during a per-mail retry into
    /// `Cut`, the tags written before staying counted. A walk `Cut` or
    /// `Ended` writes nothing. Either way, what is left in the buffer is
    /// dropped and the cursor brought back before it, so the end-of-pass
    /// checkpoint stores the settled cursor and the next pass walks those
    /// rows again.
    async fn settle(
        &mut self,
        outcome: LabelOutcome,
        stop: &dyn StopSignal,
    ) -> Result<LabelOutcome, RepositoryError> {
        let outcome = match outcome {
            LabelOutcome::Done(_) | LabelOutcome::Continue(_) => match self.flush(stop).await? {
                Step::Next | Step::Stop => match outcome {
                    LabelOutcome::Done(_) => LabelOutcome::Done(self.counts),
                    _ => LabelOutcome::Continue(self.counts),
                },
                Step::Ended(error) => LabelOutcome::Ended(error, self.counts),
                Step::Cut => LabelOutcome::Cut(self.counts),
            },
            LabelOutcome::Ended(error, _) => LabelOutcome::Ended(error, self.counts),
            LabelOutcome::Cut(_) => LabelOutcome::Cut(self.counts),
        };
        self.after = self.cursor();
        self.buffer.clear();
        Ok(outcome)
    }

    /// The settled cursor: just before the earliest row still in any
    /// tag's buffer (rows are walked in ascending id), or the last row
    /// handled when the buffer is empty. Every checkpoint stores it, so a
    /// stored cursor never passes a row whose write is not settled.
    fn cursor(&self) -> Option<MailId> {
        self.buffer
            .values()
            .filter_map(|rows| rows.first())
            .min_by_key(|row| row.id.get())
            .map_or(self.after, |row| row.before)
    }

    /// How far the run's walk went, when the settled cursor is behind it:
    /// the next pass replays the rows up to it. `None` once the cursor
    /// reaches it.
    fn walked_mark(&self) -> Option<MailId> {
        let reach = self.reach?;
        match self.cursor() {
            Some(cursor) if cursor.get() >= reach.get() => None,
            _ => Some(reach),
        }
    }

    /// The stall a checkpoint during the walk carries: cleared once this
    /// pass classified a mail (both ends of the pass then leave it at
    /// `None` or `now`, written by the end-of-pass checkpoint), else the
    /// one read at the start, which [`Run::save`] does not send.
    fn walk_since(&self) -> Option<DateTime<Utc>> {
        if self.classify && self.stall.abandon.is_none() && self.counts.classified > 0 {
            None
        } else {
            self.read_since
        }
    }

    /// Stores the run's progress in one checkpoint: the cursor when it
    /// moved, the stall `since` when it differs from the one read at the
    /// start and from the last one written (so a `clear_label_stalls`
    /// made meanwhile, when the user lifts the sync pause, is not
    /// undone), the abandon once taken and not yet stored. Every mail
    /// skipped for an abandon is behind a checkpoint that carries it. An
    /// abandon decided but not taken (`pending`) is not written: no mail
    /// was skipped for it. The walked mark ([`Run::walked_mark`]) is
    /// written when it changes, and the failure mark when it changes too:
    /// the failed mails past the settled cursor, none once the walked mark
    /// is cleared (rows at or before the cursor are not walked again in
    /// the run). No upper bound is needed: a mail is marked only once
    /// walked, so every marked mail is at or below `reach`, which the
    /// walked mark equals when there is one. Nothing is written when
    /// nothing changed.
    async fn save(&mut self, since: Option<DateTime<Utc>>) -> Result<(), RepositoryError> {
        let walked = self.walked_mark();
        let cursor = self.cursor();
        // The failures the next pass may replay: past the settled cursor.
        let kept: BTreeSet<MailId> = match walked {
            Some(_) => self
                .failed
                .iter()
                .copied()
                .filter(|id| cursor.is_none_or(|cursor| *id > cursor))
                .collect(),
            None => BTreeSet::new(),
        };
        let checkpoint = LabelCheckpoint {
            walked: (walked != self.stored_walked).then_some(walked),
            failed: (kept != self.stored_failed).then(|| kept.iter().copied().collect()),
            blocked: self
                .blocked_mail
                .filter(|_| self.blocked_mail != self.stored_blocked_mail),
            after: cursor.filter(|&after| Some(after) != self.stored_after),
            stalled_since: (since != self.read_since && self.written_since != Some(since))
                .then_some(since),
            abandon: if self.abandon_stored {
                None
            } else {
                self.stall.abandon.clone()
            },
        };
        if checkpoint.is_empty() {
            return Ok(());
        }
        self.deps
            .resync
            .label_checkpoint(self.account.id, &checkpoint)
            .await?;
        if let Some(walked) = checkpoint.walked {
            self.stored_walked = walked;
        }
        self.stored_failed = kept;
        self.stored_blocked_mail = self.blocked_mail;
        if checkpoint.after.is_some() {
            self.stored_after = checkpoint.after;
        }
        if checkpoint.stalled_since.is_some() {
            self.written_since = checkpoint.stalled_since;
        }
        self.abandon_stored |= checkpoint.abandon.is_some();
        Ok(())
    }

    /// Confirms an abandon about to be taken. A `Permanent` one stands.
    /// A `Stalled` one was decided from the stall read at the start of
    /// the pass, which `SetSyncPaused` clears when the user lifts the
    /// sync pause: the stored stall is read again, becomes the pass's own
    /// (both `stall.since` and `read_since`, so [`Run::finish`] restarts
    /// the wait from `now` and [`Run::save`] writes it), and decides
    /// whether the abandon is still due. `None`: it is not. Still due,
    /// the abandon given is kept, with the detail of the pause it was
    /// decided on (that pause may have ended since).
    ///
    /// The pass never wrote the stall itself before a `Stalled` abandon
    /// (`give_up` returns one only when it classified nothing), so the
    /// stored value differs from the one read only after a lift.
    async fn confirm(
        &mut self,
        abandon: LabelAbandon,
        pause: Option<Pause>,
    ) -> Result<Option<LabelAbandon>, RepositoryError> {
        if abandon.cause != AbandonCause::Stalled {
            return Ok(Some(abandon));
        }
        let since = self
            .deps
            .resync
            .get(self.account.id)
            .await?
            .label_stalled_since;
        self.stall.since = since;
        self.read_since = since;
        Ok(
            match give_up(self.deps, pause, since, self.counts.classified) {
                Some(again) if again.cause == AbandonCause::Stalled => Some(abandon),
                other => other,
            },
        )
    }

    /// Walks the rows after the cursor, a page at a time, and stores a
    /// checkpoint after each row that cost a classifier call and after
    /// each full page: a pass that fails or is killed loses at most the
    /// row in flight, for every row that cost one. A row stopped or
    /// ended on is not passed. The checkpoints store the settled cursor
    /// ([`Run::cursor`]), never past a buffered relabel; the buffer left
    /// when the walk returns is settled by [`Run::settle`].
    ///
    /// The stop is read before each page and before each row (and by
    /// [`Run::classify`] before it asks the classifier, and by
    /// [`Run::flush_tag`] before each mail of a per-mail retry): a stop
    /// ends the walk `Cut` within one row, the buffer dropped and the
    /// cursor brought back to the settled one.
    async fn walk(&mut self, stop: &dyn StopSignal) -> Result<LabelOutcome, RepositoryError> {
        if let Some(error) = self.ended.take() {
            return Ok(LabelOutcome::Ended(error, self.counts));
        }
        let Some(listing) = self.carried.take() else {
            return Ok(LabelOutcome::Done(self.counts));
        };
        let Some(up_to) = self.up_to else {
            return Ok(LabelOutcome::Done(self.counts));
        };
        let policy = &self.deps.sync_policy;
        let window = policy
            .window(SyncFolder::Inbox)
            .max(policy.window(SyncFolder::Junk));
        let since = self.deps.clock.now() - window;
        loop {
            if stop.stopped() {
                return Ok(LabelOutcome::Cut(self.counts));
            }
            let rows = self
                .deps
                .mails
                .label_rows(
                    self.account.id,
                    (!self.sync).then_some(since),
                    self.after,
                    up_to,
                    PAGE,
                )
                .await?;
            for row in &rows {
                if stop.stopped() {
                    return Ok(LabelOutcome::Cut(self.counts));
                }
                // The keys of every label the mail is under: none or one
                // almost always.
                let keys: Vec<String> = listing
                    .keys
                    .iter()
                    .filter(|(_, ids)| ids.contains(&row.provider_id))
                    .map(|(key, _)| key.clone())
                    .collect();
                let found = box_tag(&keys, &self.tags, listing.complete);
                let remembered = rejection_remembered(
                    row.ai_outcome,
                    row.ai_tried_at,
                    self.deps.clock.now(),
                    TimeDelta::from_std(self.deps.sync_policy.label_retry)
                        .unwrap_or(TimeDelta::MAX),
                );
                let step = label_check_step(
                    row.category.as_ref(),
                    &found,
                    LabelScope {
                        classify: self.classify,
                        sync: self.sync,
                        in_window: row.received_at >= since,
                    },
                    remembered,
                );
                // Walked by an earlier pass of the run, which counted it:
                // only its relabel, maybe dropped with that pass's
                // buffer, is done again.
                let replaying = self
                    .walked
                    .is_some_and(|walked| row.id.get() <= walked.get());
                let step = match step {
                    // Its write failed earlier in the run, counted then.
                    _ if replaying && self.failed.contains(&row.id) => LabelStep::Nothing,
                    LabelStep::Relabel(_) | LabelStep::Replace(_) => step,
                    _ if replaying => LabelStep::Nothing,
                    _ => step,
                };
                let calls = self.classifications;
                match self.step(row, step, stop).await? {
                    Step::Next => {
                        self.after = Some(row.id);
                        if self.reach.is_none_or(|reach| reach.get() < row.id.get()) {
                            self.reach = Some(row.id);
                        }
                        if self.classifications > calls {
                            self.save(self.walk_since()).await?;
                        }
                    }
                    Step::Stop => return Ok(LabelOutcome::Continue(self.counts)),
                    Step::Ended(error) => {
                        return Ok(LabelOutcome::Ended(error, self.counts));
                    }
                    Step::Cut => return Ok(LabelOutcome::Cut(self.counts)),
                }
            }
            if rows.len() < PAGE {
                break;
            }
            self.save(self.walk_since()).await?;
        }
        Ok(LabelOutcome::Done(self.counts))
    }

    async fn step(
        &mut self,
        row: &LabelRow,
        step: LabelStep,
        stop: &dyn StopSignal,
    ) -> Result<Step, RepositoryError> {
        match step {
            LabelStep::Nothing => Ok(Step::Next),
            // Its mails skip Claude: their missing tag is no gap. The few it
            // was asked for (locked, junk) wait for the end of the mute.
            LabelStep::Unclassified | LabelStep::Classify if row.muted => Ok(Step::Next),
            LabelStep::Unclassified => {
                self.counts.unclassified += 1;
                Ok(Step::Next)
            }
            LabelStep::Adopt(key) => {
                self.adopt(row, key).await?;
                Ok(Step::Next)
            }
            LabelStep::Replace(key) => self.relabel(row, &key, true, stop).await,
            LabelStep::Relabel(key) => self.relabel(row, &key, false, stop).await,
            LabelStep::Classify => self.classify(row, stop).await,
        }
    }

    /// Takes the tag of the mailbox, unless the user acted on the mail since
    /// the listing: it may be the one just taken back.
    async fn adopt(&mut self, row: &LabelRow, key: TagKey) -> Result<(), RepositoryError> {
        let _held = self.deps.sync.mail(row.id).await;
        let target = self.deps.mails.label_target(row.id).await?;
        let touched = target.and_then(|target| target.touched_at);
        if touched.is_some_and(|at| at >= self.listed_at) {
            return Ok(());
        }
        let entry = (row.category == Some(Category::Unknown)).then(|| {
            AuditEntry::new(
                self.deps.clock.now(),
                &Actor::mailbox(self.account.id, &self.account.email),
                Resource::Mail,
                AuditAction::Classified,
            )
            .resource_id(row.id.to_string())
            .resource_label(row.subject.clone())
            .account_id(self.account.id)
            .changes(Changes::diff([(
                "category",
                AuditValue::from(TagKey::RESERVED),
                AuditValue::from(key.as_str()),
            )]))
        });
        if self
            .deps
            .mails
            .adopt_category(row.id, row.category.clone(), key, entry)
            .await?
        {
            self.counts.adopted += 1;
        }
        Ok(())
    }

    /// Buffers the label of `key` for `row`, to be written with the rest
    /// of the tag's group ([`Run::flush_tag`]), unless the tag is no
    /// longer live or the mode simulates it. At the cap (written labels
    /// and buffered rows together), the buffer is written first; when
    /// the written labels still reach it, the row is not passed
    /// (`Step::Stop`). A tag whose buffer reaches [`GROUP`] rows is
    /// written at once.
    async fn relabel(
        &mut self,
        row: &LabelRow,
        key: &TagKey,
        replace: bool,
        stop: &dyn StopSignal,
    ) -> Result<Step, RepositoryError> {
        if !self.tags.iter().any(|tag| &tag.key == key) {
            return Ok(Step::Next);
        }
        let origin = if self.sync {
            ActionOrigin::LabelSync
        } else {
            ActionOrigin::LabelCheck
        };
        if !self.mode.applies(origin) {
            self.counts.simulated += 1;
            return Ok(Step::Next);
        }
        let buffered: usize = self.buffer.values().map(Vec::len).sum();
        if self.relabels + buffered >= RELABEL_PER_PASS {
            // Only a written label counts toward the cap: failed or
            // skipped writes free room for more rows.
            match self.flush(stop).await? {
                Step::Next => {}
                other => return Ok(other),
            }
            if self.relabels >= RELABEL_PER_PASS {
                return Ok(Step::Stop);
            }
        }
        let rows = self.buffer.entry(key.clone()).or_default();
        rows.push(Buffered {
            id: row.id,
            replace,
            before: self.after,
        });
        if rows.len() >= GROUP {
            return self.flush_tag(key, stop).await;
        }
        Ok(Step::Next)
    }

    /// Writes every tag's buffer, in tag key order: `Step::Next` once all
    /// are written, else the first `Step::Ended` or `Step::Cut`, the tags
    /// after it left in the buffer.
    async fn flush(&mut self, stop: &dyn StopSignal) -> Result<Step, RepositoryError> {
        let keys: Vec<TagKey> = self.buffer.keys().cloned().collect();
        for key in keys {
            match self.flush_tag(&key, stop).await? {
                Step::Next => {}
                other => return Ok(other),
            }
        }
        Ok(Step::Next)
    }

    /// Writes the buffer of `key` in one grouped write. Each row is read
    /// again first and dropped, counting nothing, when [`writable`] says
    /// so; the rest are written with their current provider ids. The stop
    /// is read before the call: a stop ends the walk `Cut`, the group
    /// left in the buffer. Written,
    /// each counts `labeled` or `relabeled`, and toward the cap.
    ///
    /// A `Reconnect` or `Unavailable` ends the pass, nothing counted for
    /// the group. A group does not say which mail was refused: its first
    /// one stands for it, and the next refused group that holds the blocked
    /// mail is written one mail at a time ([`Run::gives_up`]). Any other error retries each mail alone with
    /// [`MailProvider::set_tag`], each row read again and checked by
    /// [`writable`] first (a row now skipped counts nothing), with its
    /// current provider id, the stop read before each: a stop ends
    /// the walk `Cut`, `Reconnect` or `Unavailable` the pass, any other
    /// error counts `label_failed` and marks the mail
    /// ([`Run::write_failed`]). The tag's rows leave the buffer only
    /// when the group is settled (`Step::Next`): otherwise they stay, and
    /// [`Run::cursor`] still points before them.
    async fn flush_tag(
        &mut self,
        key: &TagKey,
        stop: &dyn StopSignal,
    ) -> Result<Step, RepositoryError> {
        let Some(rows) = self.buffer.get(key) else {
            return Ok(Step::Next);
        };
        let ids: Vec<(MailId, bool)> = rows.iter().map(|row| (row.id, row.replace)).collect();
        let mut group = Vec::with_capacity(ids.len());
        for (id, replace) in ids {
            if let Some(target) = self.deps.mails.label_target(id).await?
                && writable(&target, key, Some(self.listed_at))
            {
                group.push((id, target.provider_id, replace));
            }
        }
        if !group.is_empty() {
            if stop.stopped() {
                return Ok(Step::Cut);
            }
            let provider_ids: Vec<ProviderMailId> =
                group.iter().map(|(_, id, _)| id.clone()).collect();
            let written = self.provider.set_tag_many(&provider_ids, key).await;
            // Even after an error: part of the group may be written.
            for (id, _, _) in &group {
                self.follow_correction(*id, key).await?;
            }
            match written {
                Ok(()) => {
                    for (_, _, replace) in &group {
                        self.count_written(*replace);
                    }
                    group.clear();
                }
                // One mail: the refused one. Or a group that holds the mail
                // the last pass was blocked at: written mail by mail.
                Err(error @ MailProviderError::Unavailable { retry_at: None, .. })
                    if group.len() == 1 || group.iter().any(|(id, _, _)| self.blocked_at(*id)) =>
                {
                    if let [(id, _, _)] = group[..] {
                        if !self.gives_up(id, &error) {
                            return Ok(Step::Ended(error));
                        }
                        self.write_failed(id);
                        group.clear();
                    }
                }
                Err(
                    error @ (MailProviderError::Reconnect { .. }
                    | MailProviderError::Unavailable { .. }),
                ) => {
                    self.gives_up(group[0].0, &error);
                    return Ok(Step::Ended(error));
                }
                Err(_) => {}
            }
            for (id, _, replace) in &group {
                if stop.stopped() {
                    return Ok(Step::Cut);
                }
                // The retry can last minutes: read the row again.
                let _held = self.deps.sync.mail(*id).await;
                let Some(target) = self.deps.mails.label_target(*id).await? else {
                    continue;
                };
                if !writable(&target, key, Some(self.listed_at)) {
                    continue;
                }
                match self.provider.set_tag(&target.provider_id, Some(key)).await {
                    Ok(()) => self.count_written(*replace),
                    Err(error) if self.gives_up(*id, &error) => self.write_failed(*id),
                    Err(
                        error @ (MailProviderError::Reconnect { .. }
                        | MailProviderError::Unavailable { .. }),
                    ) => return Ok(Step::Ended(error)),
                    Err(_) => self.write_failed(*id),
                }
            }
        }
        self.buffer.remove(key);
        Ok(Step::Next)
    }

    /// Writes the tag of the mail `id` again when the user corrected it while
    /// its group took the label of `key`: the mailbox may have written `key`
    /// last. The locks of the whole group are not held during that call,
    /// which can last minutes: the user would wait. A failure is left to the
    /// next synchronisation of the labels.
    async fn follow_correction(&self, id: MailId, key: &TagKey) -> Result<(), RepositoryError> {
        let _held = self.deps.sync.mail(id).await;
        let Some(target) = self.deps.mails.label_target(id).await? else {
            return Ok(());
        };
        let tag = match &target.category {
            Some(Category::Tag(tag)) => Some(tag),
            Some(Category::Unknown) | None => None,
        };
        let touched = target.touched_at.is_some_and(|at| at >= self.listed_at);
        if target.gone || !touched || tag == Some(key) {
            return Ok(());
        }
        if let Err(error) = self.provider.set_tag(&target.provider_id, tag).await {
            warn!(mail = %id, %error, "sync: a corrected tag was not written again");
        }
        Ok(())
    }

    /// Whether the last blocked pass stopped at the mail `id`.
    fn blocked_at(&self, id: MailId) -> bool {
        self.blocked_mail.is_some_and(|blocked| blocked.mail == id)
    }

    /// Whether the walk goes on without the mail `id` after `error`: the
    /// provider refused it for now, for the [`BLOCKED_PASSES`]th pass in a
    /// row. Before that, notes the pass, which ends. A provider that says
    /// when to come back refuses nothing, and is not counted.
    fn gives_up(&mut self, id: MailId, error: &MailProviderError) -> bool {
        if !matches!(error, MailProviderError::Unavailable { retry_at: None, .. }) {
            return false;
        }
        let before = self.blocked_mail.filter(|_| self.blocked_at(id));
        let passes = before.map_or(0, |blocked| blocked.passes).saturating_add(1);
        self.blocked_mail = Some(BlockedMail { mail: id, passes });
        if passes < BLOCKED_PASSES {
            return false;
        }
        warn!(
            account = self.account.id.get(),
            code = "label_check_gave_up",
            "sync: a mail refused at every pass is left"
        );
        true
    }

    /// Counts a label write on `id` that failed without ending the pass,
    /// and marks the mail: a replay in a later pass of the run does not
    /// write it again, so it counts once per run.
    fn write_failed(&mut self, id: MailId) {
        self.counts.label_failed += 1;
        self.failed.insert(id);
    }

    /// Counts a label the flush wrote, toward the cap too.
    fn count_written(&mut self, replace: bool) {
        if replace {
            self.counts.relabeled += 1;
        } else {
            self.counts.labeled += 1;
        }
        self.relabels += 1;
    }

    /// Writes the label of `key` on the mail `id` the check just
    /// classified, with a single write: counted `labeled`, or
    /// `label_failed` with the mail marked ([`Run::write_failed`]). The
    /// row is read again first, and the write skipped when [`writable`]
    /// says so; the check stored the category itself, so no listing bound
    /// applies.
    async fn label(&mut self, id: MailId, key: &TagKey) -> Result<Step, RepositoryError> {
        let _held = self.deps.sync.mail(id).await;
        let Some(target) = self.deps.mails.label_target(id).await? else {
            return Ok(Step::Next);
        };
        if !writable(&target, key, None) {
            return Ok(Step::Next);
        }
        match self.provider.set_tag(&target.provider_id, Some(key)).await {
            Ok(()) => self.counts.labeled += 1,
            Err(error) if self.gives_up(id, &error) => self.write_failed(id),
            Err(
                error @ (MailProviderError::Reconnect { .. }
                | MailProviderError::Unavailable { .. }),
            ) => return Ok(Step::Ended(error)),
            Err(_) => self.write_failed(id),
        }
        Ok(Step::Next)
    }

    /// Fetches the mail of `row`, asks the classifier about it through the
    /// gate, stores the classification and writes its label (see
    /// [`LabelCheck`]). The stop is read once more after the fetch and
    /// before asking the classifier: a stop then returns [`Step::Cut`],
    /// the fetched mail dropped and nothing counted.
    ///
    /// A `Rejected` or `Failed` answer is remembered on the mail, with the
    /// tokens it billed, through `remember_rejection` (see
    /// [`ports::MailRepository::remember_rejection`]); a failure of that write
    /// fails the pass.
    ///
    /// A `Stalled` abandon, decided at the start of the pass (`pending`)
    /// or on a classifier deferring as paused or unavailable, is taken
    /// only once the stored stall, read again, still reaches the bound
    /// ([`Run::confirm`]): a lift of the sync pause during the walk
    /// restarts the wait. A dropped `pending` abandon lets the mail go on
    /// to the classifier; a dropped one on a deferral is a blocked stop.
    async fn classify(
        &mut self,
        row: &LabelRow,
        stop: &dyn StopSignal,
    ) -> Result<Step, RepositoryError> {
        if let Some(abandon) = self.pending.take() {
            let pause = self.deps.classifier.pause();
            self.stall.abandon = self.confirm(abandon, pause).await?;
        }
        if self.spent || self.stall.abandon.is_some() {
            self.counts.unclassified += 1;
            return Ok(Step::Next);
        }
        if self.classifications >= self.deps.sync_policy.index_per_cycle {
            return Ok(Step::Stop);
        }
        // Read again, as before a label write: the row may have moved,
        // left, got an action pending or been classified by another
        // writer since its page was read.
        let Some(target) = self.deps.mails.label_target(row.id).await? else {
            return Ok(Step::Next);
        };
        if target.gone
            || target.pending
            || target.muted
            || target.location == Location::Trash
            || target.category.is_some()
        {
            return Ok(Step::Next);
        }
        // One sync slot per mail, as indexing takes, from the fetch to
        // the label.
        let _slot = self.deps.sync.slots.acquire().await;
        let fetched = match self.provider.fetch(&target.provider_id).await {
            Ok(fetched) => fetched,
            Err(MailProviderError::NotFound) => return Ok(Step::Next),
            Err(error) if self.gives_up(row.id, &error) => {
                self.counts.label_failed += 1;
                return Ok(Step::Next);
            }
            Err(
                error @ (MailProviderError::Reconnect { .. }
                | MailProviderError::Unavailable { .. }),
            ) => return Ok(Step::Ended(error)),
            Err(_) => {
                self.counts.label_failed += 1;
                return Ok(Step::Next);
            }
        };
        // Fetching may have taken a while: a classifier call started now
        // could outlast the shutdown grace.
        if stop.stopped() {
            return Ok(Step::Cut);
        }
        let body: String = fetched.body.chars().take(BODY_MAX_CHARS).collect();
        let request = classify_request(&fetched, body, self.tags.clone(), self.language);
        let judgment = match judge(
            self.deps,
            (self.account.id, target.provider_id.clone()),
            &request,
        )
        .await
        {
            Judged::Done(judgment) => judgment,
            // Paused or unavailable: this mail and the rest wait for the
            // next pass, unless the wait is over.
            Judged::Defer(DeferReason::Paused { .. } | DeferReason::Unavailable) => {
                let pause = self.deps.classifier.pause();
                let abandon = match give_up(
                    self.deps,
                    pause.clone(),
                    self.stall.since,
                    self.counts.classified,
                ) {
                    Some(abandon) => self.confirm(abandon, pause).await?,
                    None => None,
                };
                return Ok(match abandon {
                    Some(abandon) => {
                        self.stall.abandon = Some(abandon);
                        self.counts.unclassified += 1;
                        Step::Next
                    }
                    None => {
                        self.blocked = true;
                        Step::Stop
                    }
                });
            }
            // Spend unreadable, or failing with tries left: this mail and
            // the rest wait for the next pass, with no wait counted.
            Judged::Defer(DeferReason::Storage | DeferReason::FailedRetry) => {
                return Ok(Step::Stop);
            }
        };
        let category = match (judgment.outcome, &judgment.category) {
            (AiOutcome::Classified | AiOutcome::Refused | AiOutcome::Truncated, Some(category)) => {
                self.classifications += 1;
                category.clone()
            }
            (AiOutcome::OverBudget, _) => {
                self.spent = true;
                self.counts.unclassified += 1;
                return Ok(Step::Next);
            }
            (outcome, _) => {
                // Rejected, or given up on: asked, counted, remembered
                // for `label_retry`, not again this run.
                if matches!(outcome, AiOutcome::Rejected | AiOutcome::Failed) {
                    self.classifications += 1;
                    let usage = judgment
                        .usage
                        .as_ref()
                        .map(|usage| stored_usage(&self.deps.classifier_identity, usage));
                    self.deps
                        .mails
                        .remember_rejection(row.id, outcome, self.deps.clock.now(), usage)
                        .await?;
                }
                self.counts.label_failed += 1;
                return Ok(Step::Next);
            }
        };

        let now = self.deps.clock.now();
        let served_model = judgment
            .usage
            .as_ref()
            .and_then(|usage| usage.served_model.clone());
        let actor = Actor::claude(&self.deps.classifier_identity, served_model.as_deref());
        let entry = classified_entry(now, &actor, &fetched.meta, &category, &judgment)
            .resource_id(row.id.to_string())
            .account_id(self.account.id);
        let answer = StoredClassification {
            category: category.clone(),
            classification: judgment.classification.clone(),
            classified_at: now,
            usage: judgment
                .usage
                .as_ref()
                .map(|usage| stored_usage(&self.deps.classifier_identity, usage)),
            ai_outcome: judgment.outcome,
        };
        if !self
            .deps
            .mails
            .store_classification(row.id, answer, Some(entry))
            .await?
        {
            return Ok(Step::Next);
        }
        self.counts.classified += 1;
        match category {
            Category::Tag(key)
                if fetched.meta.location != Location::Trash
                    && self.mode.applies(ActionOrigin::Reclassify) =>
            {
                self.label(row.id, &key).await
            }
            _ => Ok(Step::Next),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, TimeDelta, Utc};
    use domain::{
        AbandonCause, ActorKind, AiOutcome, AuditAction, AuditValue, Budget, Changes,
        Classification, Color, Cost, Location, MailId, Mode, Month, NoAnswer, Priority,
        SpamConfidence, Tag, TagKey,
    };
    use ports::{
        Billing, ClassifierError, ClassifierOutcome, MailRepository, MonthSpend, ResyncRepository,
        TagRepository, Usage,
    };

    use super::*;
    use crate::ClassifierGate;
    use crate::sync::account::tests::{
        Fixture, LOGS, capture_warnings, fixture, mail, t0, unavailable,
    };
    use crate::testing::{InMemoryClassifierSpend, InMemoryMails, InMemoryTags, StopFlag};

    fn key(raw: &str) -> TagKey {
        TagKey::from_stored(raw).unwrap()
    }

    pub(crate) fn tagged(raw: &str) -> Option<Category> {
        Some(Category::Tag(key(raw)))
    }

    fn received() -> DateTime<Utc> {
        t0() - TimeDelta::days(1)
    }

    /// A fixture whose live tags are `news`, `work` and `perso`.
    pub(crate) async fn checking() -> Fixture {
        let mut f = fixture();
        let tags = Arc::new(InMemoryTags::new());
        let live: Vec<Tag> = ["news", "work", "perso"]
            .into_iter()
            .map(|k| Tag {
                key: key(k),
                name: None,
                description: None,
                color: Color::default_color(),
            })
            .collect();
        tags.seed_if_empty(&live, t0()).await.unwrap();
        f.deps.tags = tags;
        f
    }

    /// Stores `id` with `category`, and puts it in the box carrying
    /// `label`.
    pub(crate) async fn stored(
        f: &Fixture,
        id: &str,
        category: Option<Category>,
        label: Option<&str>,
    ) -> MailId {
        stored_at(f, id, category, label, received()).await
    }

    async fn stored_at(
        f: &Fixture,
        id: &str,
        category: Option<Category>,
        label: Option<&str>,
        received_at: DateTime<Utc>,
    ) -> MailId {
        let mut fetched = mail(id, Location::Inbox, received_at);
        fetched.meta.account = f.id();
        fetched.tag = label.map(str::to_owned);
        f.provider.insert(fetched.clone());
        let new = ports::NewMail {
            meta: fetched.meta,
            message_key: None,
            body: fetched.body,
            source: Location::Inbox,
            category,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::NotAsked,
            ai_tried_at: None,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        };
        let ports::Inserted::Stored(id) = f.mails.insert(new, None).await.unwrap() else {
            panic!("not stored");
        };
        id
    }

    pub(crate) fn category(f: &Fixture, id: MailId) -> Option<Category> {
        f.mails
            .rows()
            .into_iter()
            .find(|(row, _, _)| *row == id)
            .map(|(_, mail, _)| mail.category)
            .expect("stored")
    }

    /// The label writes attempted, one line per mail: each grouped
    /// `set_tag_many <tag> a,b` line is listed as `set_tag a Some("<tag>")`,
    /// `set_tag b Some("<tag>")`. Failed writes are listed too (a failed
    /// group and its per-mail retries both appear): written mails are
    /// asserted through the counters and the fake's tags.
    pub(crate) fn set_tags(f: &Fixture) -> Vec<String> {
        f.calls()
            .into_iter()
            .flat_map(|c| match c.strip_prefix("set_tag_many ") {
                Some(rest) => {
                    let (tag, ids) = rest.split_once(' ').expect("a tag and ids");
                    ids.split(',')
                        .map(|id| format!("set_tag {id} Some({tag:?})"))
                        .collect()
                }
                None if c.starts_with("set_tag ") => vec![c],
                None => Vec::new(),
            })
            .collect()
    }

    /// The grouped label writes, as the fake records them.
    pub(crate) fn batches(f: &Fixture) -> Vec<String> {
        f.calls()
            .into_iter()
            .filter(|c| c.starts_with("set_tag_many "))
            .collect()
    }

    /// The single label writes (`set_tag`), as the fake records them.
    fn singles(f: &Fixture) -> Vec<String> {
        f.calls()
            .into_iter()
            .filter(|c| c.starts_with("set_tag "))
            .collect()
    }

    /// The box label the fake holds for `id`.
    fn box_label(f: &Fixture, id: &str) -> Option<String> {
        f.provider.mail(id).expect("in the box").tag
    }

    pub(crate) fn answer(tag: &str) -> Result<ClassifierOutcome, ClassifierError> {
        Ok(ClassifierOutcome::Classified {
            classification: Classification {
                category: key(tag),
                priority: Priority::Low,
                needs_reply: false,
                is_phishing: false,
                spam_confidence: SpamConfidence::clamped(0),
                summary: "Invented summary.".to_owned(),
                reason: "Invented reason.".to_owned(),
            },
            usage: usage(),
        })
    }

    fn usage() -> Usage {
        Usage {
            input_tokens: 10,
            output_tokens: 5,
            served_model: None,
            billing: Billing::Api,
            cost: None,
        }
    }

    fn failed() -> MailProviderError {
        MailProviderError::Failed {
            detail: "boom".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_listing_is_asked_for_the_live_keys() {
        let mut f = checking().await;
        let tags = Arc::new(InMemoryTags::new());
        let live: Vec<Tag> = ["personal", "invoices"]
            .into_iter()
            .map(|k| Tag {
                key: key(k),
                name: None,
                description: None,
                color: Color::default_color(),
            })
            .collect();
        tags.seed_if_empty(&live, t0()).await.unwrap();
        f.deps.tags = tags;
        done(&f, false).await;
        let calls = f.provider.calls();
        let listing = calls
            .iter()
            .find_map(|c| c.strip_prefix("tagged "))
            .expect("the box is listed");
        let mut keys: Vec<&str> = listing.split(',').collect();
        keys.sort_unstable();
        assert_eq!(keys, ["invoices", "personal"]);
    }

    async fn run(f: &Fixture, classify: bool) -> LabelOutcome {
        run_with(f, classify, &StopFlag::new()).await
    }

    async fn run_with(f: &Fixture, classify: bool, stop: &StopFlag) -> LabelOutcome {
        run_after(f, classify, None, stop).await
    }

    async fn run_after(
        f: &Fixture,
        classify: bool,
        after: Option<MailId>,
        stop: &StopFlag,
    ) -> LabelOutcome {
        run_stalled_with(f, classify, after, LabelStall::default(), stop)
            .await
            .0
    }

    async fn run_stalled(
        f: &Fixture,
        classify: bool,
        after: Option<MailId>,
        stall: LabelStall,
    ) -> (LabelOutcome, LabelStall) {
        run_stalled_with(f, classify, after, stall, &StopFlag::new()).await
    }

    async fn run_stalled_with(
        f: &Fixture,
        classify: bool,
        after: Option<MailId>,
        stall: LabelStall,
        stop: &StopFlag,
    ) -> (LabelOutcome, LabelStall) {
        run_sync_stalled_with(f, classify, false, after, stall, stop).await
    }

    async fn run_sync_stalled_with(
        f: &Fixture,
        classify: bool,
        sync: bool,
        after: Option<MailId>,
        stall: LabelStall,
        stop: &StopFlag,
    ) -> (LabelOutcome, LabelStall) {
        // The run state holds the stall given, as the full pass
        // guarantees (it reads the state just before the check): a
        // stalled abandon re-reads it.
        started(f).await;
        let mut state = f.resync.state(f.id());
        state.label_stalled_since = stall.since;
        state.label_abandoned = stall.abandon.clone();
        let walked = state.label_walked;
        let failed = state.label_failed.clone();
        let blocked = state.label_blocked;
        f.resync.set(f.id(), state);
        LabelCheck::new(f.deps.clone())
            .execute(
                &f.account,
                f.hooked.as_ref(),
                classify,
                sync,
                after,
                walked,
                &failed,
                blocked,
                stall,
                stop,
            )
            .await
            .unwrap()
    }

    async fn done(f: &Fixture, classify: bool) -> LabelCounts {
        match run(f, classify).await {
            LabelOutcome::Done(counts) => counts,
            other => panic!("not done: {other:?}"),
        }
    }

    async fn run_sync(f: &Fixture, classify: bool) -> LabelOutcome {
        run_sync_stalled_with(
            f,
            classify,
            true,
            None,
            LabelStall::default(),
            &StopFlag::new(),
        )
        .await
        .0
    }

    async fn done_sync(f: &Fixture, classify: bool) -> LabelCounts {
        match run_sync(f, classify).await {
            LabelOutcome::Done(counts) => counts,
            other => panic!("not done: {other:?}"),
        }
    }

    /// Well outside every window.
    fn old() -> DateTime<Utc> {
        t0() - TimeDelta::days(3_650)
    }

    fn logs() -> String {
        LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap())
    }

    // Adoption (Mailbot `test_audit_worker.py:226-236`).

    #[tokio::test]
    async fn adopts_an_unknown_category_with_a_mailbox_entry() {
        let f = checking().await;
        let id = stored(&f, "m1", Some(Category::Unknown), Some("news")).await;
        let counts = done(&f, false).await;
        assert_eq!(category(&f, id), tagged("news"));
        assert_eq!(
            counts,
            LabelCounts {
                adopted: 1,
                ..LabelCounts::default()
            }
        );
        let entries = f.mails.audit();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Classified);
        assert_eq!(entries[0].actor.kind, ActorKind::Mailbox);
        assert_eq!(entries[0].resource_id, Some(id.to_string()));
        assert_eq!(
            entries[0].resource_label.as_deref(),
            Some("Invented subject")
        );
        assert_eq!(
            entries[0].changes,
            Some(Changes::diff([(
                "category",
                AuditValue::from("unknown"),
                AuditValue::from("news"),
            )]))
        );
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn adopts_without_entry_when_uncategorised() {
        let f = checking().await;
        let id = stored(&f, "m1", None, Some("news")).await;
        let counts = done(&f, false).await;
        assert_eq!(category(&f, id), tagged("news"));
        assert_eq!(counts.adopted, 1);
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn adopts_the_live_key_whatever_the_case() {
        let f = checking().await;
        f.provider.list_every_tag();
        let id = stored(&f, "m1", None, Some("NEWS")).await;
        let counts = done(&f, false).await;
        assert_eq!(category(&f, id), tagged("news"));
        assert_eq!(counts.adopted, 1);
    }

    // Labels applied again.

    #[tokio::test]
    async fn relabels_in_active_mode() {
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), None).await;
        let counts = done(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(category(&f, id), tagged("work"));
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn simulates_in_dry_run() {
        let f = checking().await;
        f.settings.store_mode(Mode::DryRun);
        stored(&f, "m1", tagged("work"), None).await;
        let counts = done(&f, false).await;
        assert!(set_tags(&f).is_empty());
        assert_eq!(
            counts,
            LabelCounts {
                simulated: 1,
                ..LabelCounts::default()
            }
        );
    }

    // The label sync: the whole index, the stored category wins.

    #[tokio::test]
    async fn sync_replaces_an_old_disagreeing_label() {
        let f = checking().await;
        let id = stored_at(&f, "m1", tagged("news"), Some("work"), old()).await;
        let counts = done_sync(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"news\")"]);
        assert_eq!(
            counts,
            LabelCounts {
                relabeled: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(category(&f, id), tagged("news"));
        assert!(f.mails.audit().is_empty());
    }

    #[tokio::test]
    async fn sync_labels_an_old_unlabelled_mail() {
        let f = checking().await;
        stored_at(&f, "m1", tagged("work"), None, old()).await;
        let counts = done_sync(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn sync_adopts_an_old_label() {
        let f = checking().await;
        let id = stored_at(&f, "m1", None, Some("work"), old()).await;
        let counts = done_sync(&f, false).await;
        assert_eq!(
            counts,
            LabelCounts {
                adopted: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(category(&f, id), tagged("work"));
    }

    #[tokio::test]
    async fn sync_writes_in_dry_run() {
        let f = checking().await;
        f.settings.store_mode(Mode::DryRun);
        stored_at(&f, "m1", tagged("news"), Some("work"), old()).await;
        stored_at(&f, "m2", tagged("work"), None, old()).await;
        let counts = done_sync(&f, false).await;
        assert_eq!(set_tags(&f).len(), 2);
        assert_eq!(
            counts,
            LabelCounts {
                relabeled: 1,
                labeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn sync_leaves_an_old_unclassified_mail() {
        let f = checking().await;
        stored_at(&f, "m1", None, None, old()).await;
        let counts = done_sync(&f, true).await;
        assert!(f.classifier.requests().is_empty());
        assert_eq!(counts, LabelCounts::default());
    }

    #[tokio::test]
    async fn sync_classifies_inside_the_window() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        f.classifier.push(answer("work"));
        let counts = done_sync(&f, true).await;
        assert_eq!(counts.classified, 1);
    }

    #[tokio::test]
    async fn sync_cap_counts_both_kinds() {
        let f = checking().await;
        for i in 0..3_000 {
            stored_at(&f, &format!("r{i}"), tagged("news"), Some("work"), old()).await;
        }
        for i in 0..2_001 {
            stored_at(&f, &format!("l{i}"), tagged("work"), None, old()).await;
        }
        let outcome = run_sync(&f, false).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(counts.relabeled, 3_000);
        assert_eq!(counts.labeled, 2_000);
        assert_eq!(set_tags(&f).len(), RELABEL_PER_PASS);
        assert_eq!(
            f.resync.state(f.id()).label_after,
            Some(MailId::new(RELABEL_PER_PASS as i64))
        );
        let counts = done_sync_after(&f, MailId::new(RELABEL_PER_PASS as i64)).await;
        assert_eq!(counts.labeled, 1);
        assert_eq!(set_tags(&f).len(), RELABEL_PER_PASS + 1);
    }

    async fn done_sync_after(f: &Fixture, after: MailId) -> LabelCounts {
        match run_sync_stalled_with(
            f,
            false,
            true,
            Some(after),
            LabelStall::default(),
            &StopFlag::new(),
        )
        .await
        .0
        {
            LabelOutcome::Done(counts) => counts,
            other => panic!("not done: {other:?}"),
        }
    }

    #[tokio::test]
    async fn sync_replace_failure_goes_on() {
        let f = checking().await;
        stored_at(&f, "m1", tagged("news"), Some("work"), old()).await;
        stored_at(&f, "m2", tagged("work"), Some("news"), old()).await;
        // The `news` group fails, then m1 alone in the per-mail retry.
        f.provider.fail_on("set_tag_many news", failed());
        f.provider.fail_on("set_tag m1", failed());
        let counts = done_sync(&f, false).await;
        assert_eq!(
            counts,
            LabelCounts {
                label_failed: 1,
                relabeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn sync_replace_skips_a_row_changed_since_listing() {
        let f = checking().await;
        let id = stored_at(&f, "m1", tagged("news"), Some("work"), old()).await;
        f.mails.after_label_rows(move |mails| {
            mails.edit(id, |mail, _| mail.category = tagged("work"));
        });
        let counts = done_sync(&f, false).await;
        assert!(set_tags(&f).is_empty());
        assert_eq!(counts, LabelCounts::default());
    }

    // Several tags on one mail: the label sync rewrites them to the
    // category's label; the plain check leaves them.

    /// Stores an old `m1` with category `category`, box `main`
    /// and the extra tag `extra`.
    async fn stored_with_two_tags(f: &Fixture, category: &str, main: &str, extra: &str) -> MailId {
        let id = stored_at(f, "m1", tagged(category), Some(main), old()).await;
        f.provider.add_tag("m1", extra);
        id
    }

    fn relabeled_once() -> LabelCounts {
        LabelCounts {
            relabeled: 1,
            ..LabelCounts::default()
        }
    }

    #[tokio::test]
    async fn sync_cleans_a_mail_carrying_its_tag_and_another() {
        for (main, extra) in [("news", "work"), ("work", "news")] {
            let f = checking().await;
            stored_with_two_tags(&f, "news", main, extra).await;
            let counts = done_sync(&f, false).await;
            assert!(f.calls().contains(&"set_tag_many news m1".to_owned()));
            assert_eq!(f.provider.tags("m1"), ["news"]);
            assert_eq!(counts, relabeled_once());
        }
    }

    #[tokio::test]
    async fn sync_replaces_two_other_tags() {
        let f = checking().await;
        stored_with_two_tags(&f, "news", "work", "perso").await;
        let counts = done_sync(&f, false).await;
        assert_eq!(f.provider.tags("m1"), ["news"]);
        assert_eq!(counts, relabeled_once());
    }

    #[tokio::test]
    async fn check_without_sync_leaves_several_tags() {
        for (main, extra) in [("news", "work"), ("work", "news")] {
            let f = checking().await;
            // In the plain check's window, so the row is walked.
            stored_at(&f, "m1", tagged("news"), Some(main), received()).await;
            f.provider.add_tag("m1", extra);
            let counts = done(&f, true).await;
            assert!(set_tags(&f).is_empty());
            assert_eq!(counts, LabelCounts::default());
            assert_eq!(f.provider.tags("m1"), ["news", "work"]);
        }
    }

    #[tokio::test]
    async fn sync_classifies_an_unclassified_mail_with_several_tags() {
        let f = checking().await;
        let id = stored(&f, "m1", None, Some("news")).await;
        f.provider.add_tag("m1", "work");
        f.classifier.push(answer("perso"));
        let counts = done_sync(&f, true).await;
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"perso\")"]);
        assert_eq!(f.provider.tags("m1"), ["perso"]);
        assert_eq!(category(&f, id), tagged("perso"));
        assert_eq!(counts.classified, 1);
        assert_eq!(counts.adopted, 0);
    }

    #[tokio::test]
    async fn keys_differing_in_case_read_as_one_tag() {
        // Two labels, `news` and `News`, are two sets of the listing: the
        // walk passes both keys and they fold into one tag.
        let f = checking().await;
        f.provider.list_every_tag();
        let id = stored(&f, "m1", None, Some("news")).await;
        f.provider.add_tag("m1", "News");
        let counts = done(&f, false).await;
        assert_eq!(category(&f, id), tagged("news"));
        assert_eq!(counts.adopted, 1);
    }

    #[tokio::test]
    async fn several_tags_are_never_adopted() {
        // Outside the window with the sync: nothing asks Claude.
        let f = checking().await;
        let id = stored_at(&f, "m1", None, Some("news"), old()).await;
        f.provider.add_tag("m1", "work");
        let counts = done_sync(&f, true).await;
        assert_eq!(category(&f, id), None);
        assert!(f.calls().iter().all(|c| !c.starts_with("set_tag")));
        assert!(f.classifier.requests().is_empty());
        assert_eq!(counts.adopted, 0);
        // In the window without the sync: nothing is adopted either.
        let f = checking().await;
        let id = stored(&f, "m1", None, Some("news")).await;
        f.provider.add_tag("m1", "work");
        let counts = done(&f, false).await;
        assert_eq!(category(&f, id), None);
        assert!(f.calls().iter().all(|c| !c.starts_with("set_tag")));
        assert!(f.classifier.requests().is_empty());
        assert_eq!(counts.adopted, 0);
    }

    #[tokio::test]
    async fn sync_leaves_several_tags_with_an_unknown_category() {
        let f = checking().await;
        let id = stored_at(&f, "m1", Some(Category::Unknown), Some("news"), old()).await;
        f.provider.add_tag("m1", "work");
        let counts = done_sync(&f, false).await;
        assert_eq!(category(&f, id), Some(Category::Unknown));
        assert!(f.calls().iter().all(|c| !c.starts_with("set_tag")));
        assert_eq!(counts, LabelCounts::default());
        assert_eq!(f.provider.tags("m1"), ["news", "work"]);
    }

    #[tokio::test]
    async fn dry_run_sync_still_cleans_several_tags() {
        let f = checking().await;
        f.settings.store_mode(Mode::DryRun);
        stored_with_two_tags(&f, "news", "news", "work").await;
        let counts = done_sync(&f, false).await;
        assert_eq!(f.provider.tags("m1"), ["news"]);
        assert_eq!(counts, relabeled_once());
    }

    #[tokio::test]
    async fn sync_skips_several_tags_changed_since_the_listing() {
        let f = checking().await;
        let id = stored_with_two_tags(&f, "news", "news", "work").await;
        f.mails.after_label_rows(move |mails| {
            mails.edit(id, |mail, _| mail.category = tagged("perso"));
        });
        let counts = done_sync(&f, false).await;
        assert!(set_tags(&f).is_empty());
        assert_eq!(counts, LabelCounts::default());
        assert_eq!(f.provider.tags("m1"), ["news", "work"]);
    }

    #[tokio::test]
    async fn replayed_several_tags_keep_their_replace() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("news"), Some("news")).await;
        f.provider.add_tag("m1", "work");
        let failing = stored(&f, "m2", None, Some("news")).await;
        f.provider.add_tag("m2", "work");
        f.provider.fail_on("fetch", failed());
        f.provider.fail_on("set_tag_many", unavailable(None));
        let (outcome, _) = resume_mode(&f, true, true, &StopFlag::new()).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        // m1's buffer was dropped: counted nowhere.
        assert_eq!(
            first,
            LabelCounts {
                label_failed: 1,
                ..LabelCounts::default()
            }
        );

        let (outcome, _) = resume_mode(&f, true, true, &StopFlag::new()).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(second, relabeled_once());
        assert_eq!(f.provider.tags("m1"), ["news"]);
        assert!(f.classifier.requests().is_empty());
        assert_eq!(category(&f, failing), None);
        assert_eq!(f.provider.tags("m2"), ["news", "work"]);
    }

    #[tokio::test]
    async fn sync_dead_label() {
        let f = checking().await;
        f.provider.list_every_tag();
        stored_at(&f, "m1", tagged("work"), Some("old"), old()).await;
        stored_at(&f, "m2", None, Some("old"), old()).await;
        let counts = done_sync(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn relabels_over_a_deleted_tag_label() {
        let f = checking().await;
        f.provider.list_every_tag();
        stored(&f, "m1", tagged("work"), Some("old")).await;
        let counts = done(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(counts.labeled, 1);
    }

    #[tokio::test]
    async fn never_relabels_a_deleted_category() {
        let f = checking().await;
        stored(&f, "m1", tagged("old"), None).await;
        let counts = done(&f, false).await;
        assert!(set_tags(&f).is_empty());
        assert_eq!(counts, LabelCounts::default());
    }

    #[tokio::test]
    async fn leaves_a_tagged_mail_with_another_category() {
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), Some("news")).await;
        let counts = done(&f, true).await;
        assert!(set_tags(&f).is_empty());
        assert_eq!(counts, LabelCounts::default());
        assert_eq!(category(&f, id), tagged("work"));
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn never_relabels_unknown() {
        let f = checking().await;
        let id = stored(&f, "m1", Some(Category::Unknown), None).await;
        let counts = done(&f, true).await;
        assert!(set_tags(&f).is_empty());
        assert_eq!(counts, LabelCounts::default());
        assert_eq!(category(&f, id), Some(Category::Unknown));
        assert!(f.classifier.requests().is_empty());
    }

    // Classification.

    #[tokio::test]
    async fn classifies_only_on_request() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        let counts = done(&f, false).await;
        assert_eq!(
            counts,
            LabelCounts {
                unclassified: 1,
                ..LabelCounts::default()
            }
        );
        assert!(f.classifier.requests().is_empty());
        assert_eq!(category(&f, id), None);

        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(
            counts,
            LabelCounts {
                classified: 1,
                labeled: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, id), tagged("work"));
        let row = f.mails.rows().into_iter().next().unwrap().1;
        assert_eq!(row.ai_outcome, AiOutcome::Classified);
        assert_eq!(row.classified_at, Some(t0()));
        assert!(row.classification.is_some());
        assert_eq!(
            row.usage,
            Some(ports::StoredUsage {
                // The configured model: the answer named none.
                model: Some(crate::testing::classifier_identity().model),
                input_tokens: 10,
                output_tokens: 5,
                billing: Billing::Api,
            })
        );
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        let entries = f.mails.audit();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, AuditAction::Classified);
        assert_eq!(entries[0].actor.kind, ActorKind::Claude);
        assert_eq!(entries[0].resource_id, Some(id.to_string()));
    }

    #[tokio::test]
    async fn classifies_in_dry_run_without_label() {
        let f = checking().await;
        f.settings.store_mode(Mode::DryRun);
        let id = stored(&f, "m1", None, None).await;
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(category(&f, id), tagged("work"));
        assert_eq!(counts.classified, 1);
        assert_eq!(counts.labeled, 0);
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn trashed_mail_is_classified_without_label() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        // Trashed in the mailbox since the inventory.
        f.provider.set_box_location("m1", Location::Trash);
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(category(&f, id), tagged("work"));
        assert_eq!(counts.classified, 1);
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn refusal_stores_unknown() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.classifier.push(Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Refused,
            usage: usage(),
        }));
        let counts = done(&f, true).await;
        assert_eq!(category(&f, id), Some(Category::Unknown));
        let row = f.mails.rows().into_iter().next().unwrap().1;
        assert_eq!(row.ai_outcome, AiOutcome::Refused);
        assert_eq!(row.classification, None);
        assert_eq!(counts.classified, 1);
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn rejected_counts_label_failed() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.classifier.push(Err(ClassifierError::Rejected {
            detail: "bad".to_owned(),
            usage: None,
        }));
        let counts = done(&f, true).await;
        assert_eq!(category(&f, id), None);
        assert_eq!(
            counts,
            LabelCounts {
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
    }

    // Rejections remembered between runs (#127).

    fn fetches(f: &Fixture) -> usize {
        f.calls().iter().filter(|c| c.starts_with("fetch")).count()
    }

    fn unclassified_only(n: u64) -> LabelCounts {
        LabelCounts {
            unclassified: n,
            ..LabelCounts::default()
        }
    }

    #[tokio::test]
    async fn rejected_mail_is_not_asked_next_run() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.classifier.push(rejected());
        let counts = done(&f, true).await;
        assert_eq!(counts.label_failed, 1);
        assert_eq!(
            f.mails.ai_memory(id),
            Some((AiOutcome::Rejected, Some(t0())))
        );
        let (requests, fetched) = (f.classifier.requests().len(), fetches(&f));
        assert_eq!(done(&f, true).await, unclassified_only(1));
        assert_eq!(f.classifier.requests().len(), requests);
        assert_eq!(fetches(&f), fetched);
    }

    #[tokio::test]
    async fn given_up_mail_is_not_asked_next_run() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        // Two tries failed already: the third gives up.
        for _ in 0..2 {
            f.deps
                .mail_failures
                .record((f.id(), ProviderMailId::new("m1").unwrap()));
        }
        f.classifier.push(Err(ClassifierError::Failed {
            detail: "boom".to_owned(),
        }));
        let counts = done(&f, true).await;
        assert_eq!(counts.label_failed, 1);
        assert_eq!(f.mails.ai_memory(id), Some((AiOutcome::Failed, Some(t0()))));
        // The failure paused the classifier: let the pause pass.
        f.clock.set(t0() + TimeDelta::days(1));
        let (requests, fetched) = (f.classifier.requests().len(), fetches(&f));
        assert_eq!(done(&f, true).await, unclassified_only(1));
        assert_eq!(f.classifier.requests().len(), requests);
        assert_eq!(fetches(&f), fetched);
    }

    #[tokio::test]
    async fn rejected_mail_is_asked_after_the_delay() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        f.classifier.push(rejected());
        done(&f, true).await;
        f.clock.set(t0() + TimeDelta::days(30));
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(counts.classified, 1);
        assert_eq!(f.classifier.requests().len(), 2);
    }

    #[tokio::test]
    async fn remembered_mail_with_a_label_is_adopted() {
        let f = checking().await;
        let id = stored(&f, "m1", None, Some("news")).await;
        f.mails.set_ai_memory(id, AiOutcome::Rejected, Some(t0()));
        let counts = done(&f, true).await;
        assert_eq!(counts.adopted, 1);
        assert_eq!(category(&f, id), tagged("news"));
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn rejected_without_date_is_asked_once() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.mails.set_ai_memory(id, AiOutcome::Rejected, None);
        f.classifier.push(rejected());
        done(&f, true).await;
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(
            f.mails.ai_memory(id),
            Some((AiOutcome::Rejected, Some(t0())))
        );
        assert_eq!(done(&f, true).await, unclassified_only(1));
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn over_budget_and_not_asked_rows_are_asked() {
        let f = checking().await;
        let over = stored(&f, "m1", None, None).await;
        let never = stored(&f, "m2", None, None).await;
        f.mails
            .set_ai_memory(over, AiOutcome::OverBudget, Some(t0()));
        f.mails
            .set_ai_memory(never, AiOutcome::NotAsked, Some(t0()));
        f.classifier.push(answer("work"));
        f.classifier.push(answer("news"));
        let counts = done(&f, true).await;
        assert_eq!(counts.classified, 2);
        assert_eq!(f.classifier.requests().len(), 2);
    }

    #[tokio::test]
    async fn failing_remember_rejection_fails_the_pass() {
        let f = checking().await;
        let first = stored(&f, "m1", None, Some("news")).await;
        stored(&f, "m2", None, None).await;
        started(&f).await;
        stored_checkpoint(
            &f,
            domain::LabelCheckpoint {
                after: Some(first),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
        f.classifier.push(rejected());
        f.mails.fail_next_remember(RepositoryError("boom".into()));
        assert!(resume(&f, true).await.is_err());
        // The checkpoint stays where it was: the failing mail is asked
        // again, never skipped.
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
    }

    #[tokio::test]
    async fn rejected_answer_usage_is_stored_on_the_mail() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        assert!(f.mails.rows()[0].1.usage.is_none());
        f.classifier.push(Err(ClassifierError::Rejected {
            detail: "bad".to_owned(),
            usage: Some(Usage {
                input_tokens: 123,
                output_tokens: 45,
                ..usage()
            }),
        }));
        done(&f, true).await;
        let stored = f.mails.rows()[0].1.usage.clone().unwrap();
        assert_eq!((stored.input_tokens, stored.output_tokens), (123, 45));
    }

    /// A gate whose month is already spent; returns its spend store.
    fn spent_gate(f: &mut Fixture) -> Arc<InMemoryClassifierSpend> {
        let spend = Arc::new(InMemoryClassifierSpend::new());
        spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(1_000_000_000),
                ..MonthSpend::default()
            },
        );
        f.deps.classifier = Arc::new(ClassifierGate::new(
            f.classifier.clone(),
            f.clock.clone(),
            spend.clone(),
            f.bus.clone(),
            Budget::from_dollars(1).unwrap(),
        ));
        spend
    }

    #[tokio::test]
    async fn budget_is_not_read_when_the_pass_does_not_classify() {
        let mut f = checking().await;
        let spend = spent_gate(&mut f);
        stored(&f, "m1", None, None).await;
        done(&f, false).await;
        assert_eq!(spend.calls(), 0);
    }

    #[tokio::test]
    async fn budget_is_not_read_when_an_abandon_is_stored() {
        let mut f = checking().await;
        let spend = spent_gate(&mut f);
        stored(&f, "m1", None, None).await;
        let stall = LabelStall {
            since: None,
            abandon: Some(LabelAbandon {
                cause: AbandonCause::Permanent,
                detail: None,
            }),
        };
        run_stalled(&f, true, None, stall).await;
        assert_eq!(spend.calls(), 0);
    }

    #[tokio::test]
    async fn budget_is_not_read_when_the_classifier_is_permanently_paused() {
        let mut f = checking().await;
        let spend = spent_gate(&mut f);
        stored(&f, "m1", None, None).await;
        // A spent budget refuses before the call: pause with a fresh month,
        // then spend it.
        let month = Month::of(t0());
        let spent = spend.get(month);
        spend.set(month, MonthSpend::default());
        f.classifier.push(refused_for_good());
        f.pause_classifier().await;
        spend.set(month, spent);
        let before = spend.calls();
        run_stalled(&f, true, None, LabelStall::default()).await;
        assert_eq!(spend.calls(), before);
    }

    #[tokio::test]
    async fn over_budget_counts_unclassified_and_ends() {
        let mut f = checking().await;
        let spend = Arc::new(InMemoryClassifierSpend::new());
        spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(1_000_000_000),
                ..MonthSpend::default()
            },
        );
        f.deps.classifier = Arc::new(ClassifierGate::new(
            f.classifier.clone(),
            f.clock.clone(),
            spend,
            f.bus.clone(),
            Budget::from_dollars(1).unwrap(),
        ));
        let one = stored(&f, "m1", None, None).await;
        let two = stored(&f, "m2", None, None).await;
        let counts = done(&f, true).await;
        assert_eq!(
            counts,
            LabelCounts {
                unclassified: 2,
                ..LabelCounts::default()
            }
        );
        assert!(f.classifier.requests().is_empty());
        assert_eq!((category(&f, one), category(&f, two)), (None, None));
        // The budget is read before the walk: no mail is fetched.
        assert_eq!(
            f.calls().iter().filter(|c| c.starts_with("fetch")).count(),
            0
        );
    }

    #[tokio::test]
    async fn budget_read_error_walks_as_before() {
        let mut f = checking().await;
        let spend = Arc::new(InMemoryClassifierSpend::new());
        spend.set(
            Month::of(t0()),
            MonthSpend {
                spent: Cost::from_nanodollars(1_000_000_000),
                ..MonthSpend::default()
            },
        );
        spend.fail_next_read();
        f.deps.classifier = Arc::new(ClassifierGate::new(
            f.classifier.clone(),
            f.clock.clone(),
            spend,
            f.bus.clone(),
            Budget::from_dollars(1).unwrap(),
        ));
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        let counts = done(&f, true).await;
        assert_eq!(
            counts,
            LabelCounts {
                unclassified: 2,
                ..LabelCounts::default()
            }
        );
        assert_eq!(
            f.calls().iter().filter(|c| c.starts_with("fetch")).count(),
            1
        );
    }

    #[tokio::test]
    async fn paused_classifier_continues_next_cycle() {
        let f = checking().await;
        let first = stored(&f, "m1", None, Some("news")).await;
        let id = stored(&f, "m2", None, None).await;
        f.pause_classifier().await;
        started(&f).await;
        stored_checkpoint(
            &f,
            domain::LabelCheckpoint {
                after: Some(first),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
        let before = f.classifier.requests().len();
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(
            matches!(&outcome, LabelOutcome::Continue(counts) if *counts == LabelCounts::default()),
            "{outcome:?}"
        );
        // The next pass resumes where this one found the cursor.
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
        assert_eq!(category(&f, id), None);
        assert_eq!(f.classifier.requests().len(), before);
        // Nothing could progress: the labels are not even listed.
        assert!(f.calls().iter().all(|c| !c.starts_with("tagged")));
    }

    #[tokio::test]
    async fn paused_classifier_does_not_stop_a_check_without_classification() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        f.pause_classifier().await;
        let counts = done(&f, false).await;
        assert_eq!(counts.labeled, 1);
    }

    #[tokio::test]
    async fn unavailable_classifier_continues_next_cycle() {
        let f = checking().await;
        let one = stored(&f, "m1", None, None).await;
        let two = stored(&f, "m2", None, None).await;
        f.classifier.push(Err(ClassifierError::Unavailable {
            detail: "overloaded".to_owned(),
            retry_at: None,
            permanent: false,
        }));
        let outcome = run(&f, true).await;
        assert!(
            matches!(outcome, LabelOutcome::Continue(counts) if counts == LabelCounts::default()),
            "{outcome:?}"
        );
        assert_eq!((category(&f, one), category(&f, two)), (None, None));
        // No more classifier calls once it is unavailable.
        assert_eq!(f.classifier.requests().len(), 1);
    }

    // A classifier that stays blocked (#128). The bound,
    // `SyncPolicy::label_stall`, is 6 hours in the fixture.

    fn waiting_since(hours: i64) -> LabelStall {
        LabelStall {
            since: Some(t0() - TimeDelta::hours(hours)),
            abandon: None,
        }
    }

    fn transient() -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Unavailable {
            detail: "claude_api_unreachable".to_owned(),
            retry_at: None,
            permanent: false,
        })
    }

    fn refused_for_good() -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Unavailable {
            detail: "anthropic_api_key_missing".to_owned(),
            retry_at: None,
            permanent: true,
        })
    }

    fn given_up(cause: AbandonCause) -> impl Fn(&LabelStall) -> bool {
        move |stall| stall.abandon.as_ref().is_some_and(|a| a.cause == cause)
    }

    #[tokio::test]
    async fn blocked_at_start_starts_the_wait() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        f.pause_classifier().await;
        let (outcome, stall) = run_stalled(&f, true, None, LabelStall::default()).await;
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(
            stall,
            LabelStall {
                since: Some(t0()),
                abandon: None,
            }
        );
        assert_eq!(tagged_calls(&f), 0);
    }

    #[tokio::test]
    async fn blocked_below_the_bound_keeps_waiting() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        f.pause_classifier().await;
        let (outcome, stall) = run_stalled(&f, true, None, waiting_since(5)).await;
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(stall, waiting_since(5));
        assert_eq!(tagged_calls(&f), 0);
    }

    #[tokio::test]
    async fn blocked_at_the_bound_walks_without_the_classifier() {
        let f = checking().await;
        let adopted = stored(&f, "m1", None, Some("news")).await;
        stored(&f, "m2", tagged("work"), None).await;
        let one = stored(&f, "m3", None, None).await;
        let two = stored(&f, "m4", None, None).await;
        f.pause_classifier().await;
        let detail = f.deps.classifier.pause().unwrap().detail;
        assert!(detail.is_some());
        let before = f.classifier.requests().len();
        let (outcome, stall) = run_stalled(&f, true, None, waiting_since(6)).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                adopted: 1,
                labeled: 1,
                unclassified: 2,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.classifier.requests().len(), before);
        assert_eq!(
            stall.abandon,
            Some(LabelAbandon {
                cause: AbandonCause::Stalled,
                detail,
            })
        );
        assert_eq!(category(&f, adopted), tagged("news"));
        assert_eq!((category(&f, one), category(&f, two)), (None, None));
        // Given up, the mails to classify are not even fetched.
        assert!(f.calls().iter().all(|c| !c.starts_with("fetch")));
    }

    #[tokio::test]
    async fn unavailable_mid_walk_at_the_bound_counts_the_rest() {
        let f = checking().await;
        let one = stored(&f, "m1", None, None).await;
        let two = stored(&f, "m2", None, None).await;
        f.classifier.push(transient());
        f.classifier.push(answer("work"));
        let (outcome, stall) = run_stalled(&f, true, None, waiting_since(7)).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                unclassified: 2,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.classifier.requests().len(), 1);
        assert!(given_up(AbandonCause::Stalled)(&stall), "{stall:?}");
        assert_eq!((category(&f, one), category(&f, two)), (None, None));
    }

    #[tokio::test]
    async fn permanent_error_gives_up_at_once() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(refused_for_good());
        let (outcome, stall) = run_stalled(&f, true, None, LabelStall::default()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(counts.unclassified, 2);
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(
            stall.abandon,
            Some(LabelAbandon {
                cause: AbandonCause::Permanent,
                detail: Some("anthropic_api_key_missing".to_owned()),
            })
        );
        assert_eq!(stall.since, None);
    }

    #[tokio::test]
    async fn permanent_pause_at_start_gives_up() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.classifier.push(refused_for_good());
        f.pause_classifier().await;
        let before = f.classifier.requests().len();
        let (outcome, stall) = run_stalled(&f, true, None, LabelStall::default()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                unclassified: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.classifier.requests().len(), before);
        assert!(given_up(AbandonCause::Permanent)(&stall), "{stall:?}");
    }

    #[tokio::test]
    async fn blocked_at_start_without_mail_to_classify_does_not_give_up() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("news"), Some("news")).await;
        f.classifier.push(refused_for_good());
        f.pause_classifier().await;
        let before = f.classifier.requests().len();
        for given in [LabelStall::default(), waiting_since(7)] {
            let (outcome, stall) = run_stalled(&f, true, None, given.clone()).await;
            assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
            assert_eq!(stall, given);
        }
        assert_eq!(f.classifier.requests().len(), before);
    }

    #[tokio::test]
    async fn progress_resets_the_wait() {
        let f = checking().await;
        let one = stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        f.classifier.push(transient());
        started(&f).await;
        let (outcome, stall) = run_stalled(&f, true, None, waiting_since(7)).await;
        assert!(
            matches!(&outcome, LabelOutcome::Continue(counts) if counts.classified == 1),
            "{outcome:?}"
        );
        assert_eq!(f.resync.state(f.id()).label_after, Some(one));
        assert_eq!(
            stall,
            LabelStall {
                since: Some(t0()),
                abandon: None,
            }
        );
    }

    #[tokio::test]
    async fn a_pass_without_blocked_stop_clears_the_wait_after_progress() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        // Stopped at the classify cap: not a blocked stop.
        let (outcome, stall) = run_stalled(&f, true, None, waiting_since(7)).await;
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(stall, LabelStall::default());
    }

    #[tokio::test]
    async fn failed_retry_does_not_count() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        // The first failure on a mail: it has tries left.
        f.classifier.push(Err(ClassifierError::Failed {
            detail: "boom".to_owned(),
        }));
        let (outcome, stall) = run_stalled(&f, true, None, waiting_since(7)).await;
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(stall, waiting_since(7));
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn spend_storage_error_does_not_count() {
        let mut f = checking().await;
        let spend = Arc::new(InMemoryClassifierSpend::new());
        spend.fail_reads();
        f.deps.classifier = Arc::new(ClassifierGate::new(
            f.classifier.clone(),
            f.clock.clone(),
            spend,
            f.bus.clone(),
            Budget::from_dollars(1).unwrap(),
        ));
        stored(&f, "m1", None, None).await;
        let (outcome, stall) = run_stalled(&f, true, None, waiting_since(7)).await;
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(stall, waiting_since(7));
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn given_up_run_never_calls_the_classifier() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        f.classifier.push(answer("work"));
        let abandon = LabelAbandon {
            cause: AbandonCause::Stalled,
            detail: None,
        };
        let given = LabelStall {
            since: None,
            abandon: Some(abandon),
        };
        let (outcome, stall) = run_stalled(&f, true, None, given.clone()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                unclassified: 2,
                ..LabelCounts::default()
            }
        );
        assert!(f.classifier.requests().is_empty());
        assert_eq!(stall, given);
    }

    #[tokio::test]
    async fn given_up_run_walks_while_the_classifier_is_paused() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.pause_classifier().await;
        let before = f.classifier.requests().len();
        let given = LabelStall {
            since: None,
            abandon: Some(LabelAbandon {
                cause: AbandonCause::Permanent,
                detail: None,
            }),
        };
        let (outcome, stall) = run_stalled(&f, true, None, given.clone()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                unclassified: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.classifier.requests().len(), before);
        assert_eq!(stall, given);
    }

    #[tokio::test]
    async fn given_up_pass_stopped_at_the_relabel_cap_resumes_given_up() {
        let f = checking().await;
        stored(&f, "m0", None, None).await;
        for i in 1..=RELABEL_PER_PASS + 1 {
            stored(&f, &format!("m{i}"), tagged("work"), None).await;
        }
        let last = stored(&f, "last", None, None).await;
        f.classifier.push(refused_for_good());
        started(&f).await;
        let (outcome, stall) = run_stalled(&f, true, None, LabelStall::default()).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        let after = f.resync.state(f.id()).label_after;
        assert!(after.is_some());
        assert_eq!(counts.labeled, RELABEL_PER_PASS as u64);
        assert_eq!(counts.unclassified, 1);
        assert!(given_up(AbandonCause::Permanent)(&stall), "{stall:?}");
        assert_eq!(f.classifier.requests().len(), 1);

        // The classifier is back: the next pass still does not ask it.
        f.clock.set(t0() + TimeDelta::hours(1));
        assert!(f.deps.classifier.pause().is_none());
        f.classifier.push(answer("work"));
        let (outcome, next) = run_stalled(&f, true, after, stall.clone()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                unclassified: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, last), None);
        assert_eq!(next, stall);
    }

    #[tokio::test]
    async fn daily_check_ignores_the_stall() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.pause_classifier().await;
        let (outcome, stall) = run_stalled(&f, false, None, waiting_since(7)).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                unclassified: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(stall, waiting_since(7));
    }

    fn tagged_calls(f: &Fixture) -> usize {
        f.calls().iter().filter(|c| c.starts_with("tagged")).count()
    }

    // Listing.

    #[tokio::test]
    async fn cut_tag_listing_touches_no_untagged_mail() {
        let f = checking().await;
        let absent = stored(&f, "m1", tagged("work"), None).await;
        let seen = stored(&f, "m2", None, Some("news")).await;
        let unclassified = stored(&f, "m3", None, None).await;
        f.provider.cut_tagged();
        let counts = done(&f, true).await;
        assert!(set_tags(&f).is_empty());
        assert!(f.classifier.requests().is_empty());
        assert_eq!(category(&f, absent), tagged("work"));
        assert_eq!(category(&f, unclassified), None);
        assert_eq!(category(&f, seen), tagged("news"));
        assert_eq!(
            counts,
            LabelCounts {
                adopted: 1,
                label_listing_cut: true,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn complete_tag_listing_is_not_cut() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        let counts = done(&f, false).await;
        assert!(!counts.label_listing_cut);
    }

    #[tokio::test]
    async fn tag_listing_failure_counts_label_failed_and_ends() {
        capture_warnings();
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        f.provider.fail_on("tagged", failed());
        let counts = done(&f, false).await;
        assert_eq!(
            counts,
            LabelCounts {
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        assert!(set_tags(&f).is_empty());
        assert!(logs().contains("label_listing_failed"), "{}", logs());
        assert!(!logs().contains("m1"), "no mail id in the log: {}", logs());
    }

    #[tokio::test]
    async fn tag_listing_unavailable_ends_the_pass() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        f.provider.fail_on("tagged", unavailable(None));
        let outcome = run(&f, false).await;
        assert!(
            matches!(
                outcome,
                LabelOutcome::Ended(MailProviderError::Unavailable { .. }, _)
            ),
            "{outcome:?}"
        );
        assert!(set_tags(&f).is_empty());
    }

    // Failures.

    #[tokio::test]
    async fn failed_set_tag_counts_and_goes_on() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("news"), None).await;
        // The `work` group fails, then m1 alone in the per-mail retry.
        f.provider.fail_on("set_tag_many work", failed());
        f.provider.fail_on("set_tag m1", failed());
        let counts = done(&f, false).await;
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        // m2's group, m1's group, m1's retry.
        assert_eq!(set_tags(&f).len(), 3);
        assert_eq!(box_label(&f, "m2").as_deref(), Some("news"));
        assert_eq!(box_label(&f, "m1"), None);
    }

    #[tokio::test]
    async fn set_tag_unavailable_ends_the_pass() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("news"), None).await;
        f.provider.fail_on("set_tag_many", unavailable(None));
        let outcome = run(&f, false).await;
        assert!(
            matches!(
                outcome,
                LabelOutcome::Ended(MailProviderError::Unavailable { .. }, _)
            ),
            "{outcome:?}"
        );
        assert_eq!(set_tags(&f).len(), 1);
    }

    #[tokio::test]
    async fn failed_label_after_a_classification_counts_label_failed() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.classifier.push(answer("work"));
        f.provider.fail_on("set_tag ", failed());
        let counts = done(&f, true).await;
        assert_eq!(category(&f, id), tagged("work"));
        assert_eq!(
            counts,
            LabelCounts {
                classified: 1,
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn failed_fetch_counts_label_failed_and_goes_on() {
        let f = checking().await;
        let one = stored(&f, "m1", None, None).await;
        let two = stored(&f, "m2", None, None).await;
        f.provider.fail_on("fetch", failed());
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(category(&f, one), None);
        assert_eq!(category(&f, two), tagged("work"));
        assert_eq!(counts.label_failed, 1);
        assert_eq!(counts.classified, 1);
    }

    #[tokio::test]
    async fn mail_gone_from_the_box_is_skipped() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.provider.fail_on("fetch", MailProviderError::NotFound);
        let counts = done(&f, true).await;
        assert_eq!(category(&f, id), None);
        assert_eq!(counts, LabelCounts::default());
        assert!(f.classifier.requests().is_empty());
    }

    #[tokio::test]
    async fn fetch_reconnect_ends_the_pass() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        f.provider.fail_on(
            "fetch",
            MailProviderError::Reconnect {
                detail: "token_expired".to_owned(),
                refused: None,
            },
        );
        let outcome = run(&f, true).await;
        assert!(
            matches!(
                outcome,
                LabelOutcome::Ended(MailProviderError::Reconnect { .. }, _)
            ),
            "{outcome:?}"
        );
        assert!(f.classifier.requests().is_empty());
    }

    // Caps.

    #[tokio::test]
    async fn relabel_cap_continues() {
        let f = checking().await;
        for i in 0..=RELABEL_PER_PASS {
            stored(&f, &format!("m{i}"), tagged("work"), None).await;
        }
        started(&f).await;
        let outcome = run(&f, false).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(counts.labeled, RELABEL_PER_PASS as u64);
        assert_eq!(set_tags(&f).len(), RELABEL_PER_PASS);
        // Full groups only.
        assert_eq!(batches(&f).len(), RELABEL_PER_PASS / GROUP);
        assert!(singles(&f).is_empty());
        // The last mail labelled: the next pass resumes after it.
        assert_eq!(
            f.resync.state(f.id()).label_after,
            Some(MailId::new(RELABEL_PER_PASS as i64))
        );
    }

    #[tokio::test]
    async fn resumes_after_the_cursor() {
        let f = checking().await;
        let done_before = stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        let outcome = run_after(&f, false, Some(done_before), &StopFlag::new()).await;
        assert!(matches!(outcome, LabelOutcome::Done(counts) if counts.labeled == 1));
        assert_eq!(set_tags(&f), ["set_tag m2 Some(\"work\")"]);
    }

    #[tokio::test]
    async fn stop_at_a_cap_leaves_the_rest_unvisited() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        let classified = stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        // After the mail the cap stops at: not adopted in this pass.
        let later = stored(&f, "m3", None, Some("news")).await;
        f.classifier.push(answer("work"));
        started(&f).await;
        let outcome = run(&f, true).await;
        assert!(matches!(outcome, LabelOutcome::Continue(_)), "{outcome:?}");
        assert_eq!(f.resync.state(f.id()).label_after, Some(classified));
        assert_eq!(category(&f, later), None);
    }

    #[tokio::test]
    async fn dry_run_simulates_past_the_relabel_cap() {
        let f = checking().await;
        f.settings.store_mode(Mode::DryRun);
        for i in 0..=RELABEL_PER_PASS {
            stored(&f, &format!("m{i}"), tagged("work"), None).await;
        }
        let counts = done(&f, false).await;
        assert_eq!(counts.simulated, RELABEL_PER_PASS as u64 + 1);
    }

    #[tokio::test]
    async fn failed_labels_stay_out_of_the_relabel_cap() {
        let f = checking().await;
        // Three rows past the cap; the first group fails, then the first
        // two writes of its per-mail retry.
        for i in 0..RELABEL_PER_PASS + 3 {
            stored(&f, &format!("m{i}"), tagged("work"), None).await;
        }
        f.provider.fail_on("set_tag_many", failed());
        f.provider.fail_on("set_tag ", failed());
        f.provider.fail_on("set_tag ", failed());
        let outcome = run(&f, false).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        // A cap spent by the failures would stop at 4,998 labels.
        assert_eq!(counts.labeled, RELABEL_PER_PASS as u64);
        assert_eq!(counts.label_failed, 2);
        assert_eq!(box_label(&f, "m0"), None);
        assert_eq!(box_label(&f, "m1"), None);
        assert_eq!(
            box_label(&f, &format!("m{}", RELABEL_PER_PASS + 1)).as_deref(),
            Some("work")
        );
        assert_eq!(
            f.provider
                .mail(&format!("m{}", RELABEL_PER_PASS + 2))
                .unwrap()
                .tag,
            None
        );
    }

    #[tokio::test]
    async fn failed_fetches_stay_out_of_the_classify_cap() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        let failing = stored(&f, "m1", None, None).await;
        let gone = stored(&f, "m2", None, None).await;
        let classified = stored(&f, "m3", None, None).await;
        let left = stored(&f, "m4", None, None).await;
        f.provider.fail_on("fetch", failed());
        f.provider.fail_on("fetch", MailProviderError::NotFound);
        f.classifier.push(answer("work"));
        let outcome = run(&f, true).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                classified: 1,
                labeled: 1,
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(category(&f, failing), None);
        assert_eq!(category(&f, gone), None);
        assert_eq!(category(&f, classified), tagged("work"));
        assert_eq!(category(&f, left), None);
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn rejected_or_given_up_counts_toward_the_classify_cap() {
        for given_up in [false, true] {
            let mut f = checking().await;
            f.deps.sync_policy.index_per_cycle = 1;
            stored(&f, "m1", None, None).await;
            let left = stored(&f, "m2", None, None).await;
            if given_up {
                // Two tries failed already: the third gives up.
                for _ in 0..2 {
                    f.deps
                        .mail_failures
                        .record((f.id(), ProviderMailId::new("m1").unwrap()));
                }
                f.classifier.push(Err(ClassifierError::Failed {
                    detail: "boom".to_owned(),
                }));
            } else {
                f.classifier.push(Err(ClassifierError::Rejected {
                    detail: "bad".to_owned(),
                    usage: None,
                }));
            }
            f.classifier.push(answer("work"));
            // The failure pauses the classifier: a second fetch, which
            // the cap must prevent, would find the pause over.
            let clock = f.clock.clone();
            let fetches = std::sync::atomic::AtomicUsize::new(0);
            *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
                if fetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                    clock.set(t0() + TimeDelta::days(1));
                }
            }));
            let outcome = run(&f, true).await;
            assert!(
                matches!(outcome, LabelOutcome::Continue(counts) if counts.label_failed == 1),
                "given up {given_up}: {outcome:?}"
            );
            assert_eq!(category(&f, left), None, "given up {given_up}");
            assert_eq!(f.classifier.requests().len(), 1, "given up {given_up}");
        }
    }

    #[tokio::test]
    async fn truncated_answer_stores_unknown_and_counts_toward_the_cap() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        let id = stored(&f, "m1", None, None).await;
        let left = stored(&f, "m2", None, None).await;
        f.classifier.push(Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Truncated,
            usage: usage(),
        }));
        let outcome = run(&f, true).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                classified: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(category(&f, id), Some(Category::Unknown));
        let row = f.mails.rows().into_iter().next().unwrap().1;
        assert_eq!(row.ai_outcome, AiOutcome::Truncated);
        assert_eq!(row.classification, None);
        assert_eq!(category(&f, left), None);
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn long_body_is_cut_in_the_request() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        let mut long = f.provider.mail("m1").unwrap();
        long.body = "a".repeat(BODY_MAX_CHARS + 10);
        f.provider.remove_from_box("m1");
        f.provider.insert(long);
        f.classifier.push(answer("work"));
        done(&f, true).await;
        let requests = f.classifier.requests();
        assert_eq!(requests[0].mail.body.chars().count(), BODY_MAX_CHARS);
    }

    #[tokio::test]
    async fn classify_cap_continues() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        let one = stored(&f, "m1", None, None).await;
        let two = stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        let outcome = run(&f, true).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(counts.classified, 1);
        assert_eq!(category(&f, one), tagged("work"));
        assert_eq!(category(&f, two), None);
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn rows_are_walked_in_pages() {
        let f = checking().await;
        let n = 1_005;
        for i in 0..n {
            stored(&f, &format!("m{i}"), None, None).await;
        }
        let counts = done(&f, false).await;
        assert_eq!(counts.unclassified, n);
    }

    // Races and stops.

    #[tokio::test]
    async fn user_change_wins() {
        let f = checking().await;
        // Classified by the check, adopted by the check: both rows are
        // categorised by the user while the first one is fetched.
        let classified = stored(&f, "m1", None, None).await;
        let adopted = stored(&f, "m2", None, Some("news")).await;
        let mails = f.mails.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            for id in [classified, adopted] {
                let changed = futures_util::FutureExt::now_or_never(mails.adopt_category(
                    id,
                    None,
                    key("work"),
                    None,
                ))
                .expect("the in-memory repository answers at once")
                .unwrap();
                assert!(changed);
            }
        }));
        f.classifier.push(answer("news"));
        let counts = done(&f, true).await;
        assert_eq!(counts, LabelCounts::default());
        assert_eq!(category(&f, classified), tagged("work"));
        assert_eq!(category(&f, adopted), tagged("work"));
        assert!(f.mails.audit().is_empty());
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn stop_cuts() {
        let f = checking().await;
        let id = stored(&f, "m1", None, Some("news")).await;
        let stop = StopFlag::new();
        stop.stop();
        let outcome = run_with(&f, false, &stop).await;
        assert!(matches!(outcome, LabelOutcome::Cut(..)), "{outcome:?}");
        assert_eq!(category(&f, id), None);
    }

    #[tokio::test]
    async fn old_mails_are_left_out() {
        let f = checking().await;
        // Past the inbox window (90 days), the larger of the two.
        stored_at(&f, "m1", tagged("work"), None, t0() - TimeDelta::days(91)).await;
        stored_at(&f, "m2", tagged("work"), None, t0() - TimeDelta::days(89)).await;
        let counts = done(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m2 Some(\"work\")"]);
        assert_eq!(counts.labeled, 1);
    }

    // Grouped writes (#122): relabels wait in a buffer per tag, written
    // with one `set_tag_many` per group.

    #[tokio::test]
    async fn relabels_of_one_tag_make_one_group() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        let counts = done(&f, false).await;
        assert_eq!(batches(&f), ["set_tag_many work m1,m2"]);
        assert!(singles(&f).is_empty(), "{:?}", singles(&f));
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 2,
                ..LabelCounts::default()
            }
        );
        assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));
        assert_eq!(box_label(&f, "m2").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn two_tags_make_two_groups() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("news"), None).await;
        stored(&f, "m3", tagged("work"), None).await;
        let counts = done(&f, false).await;
        assert_eq!(
            batches(&f),
            ["set_tag_many news m2", "set_tag_many work m1,m3"]
        );
        assert!(singles(&f).is_empty(), "{:?}", singles(&f));
        assert_eq!(counts.labeled, 3);
    }

    #[tokio::test]
    async fn buffer_spans_pages() {
        let f = checking().await;
        stored(&f, "m0", tagged("work"), None).await;
        for i in 1..PAGE {
            stored(&f, &format!("m{i}"), tagged("work"), Some("work")).await;
        }
        stored(&f, &format!("m{PAGE}"), tagged("work"), None).await;
        let counts = done(&f, false).await;
        assert_eq!(batches(&f), [format!("set_tag_many work m0,m{PAGE}")]);
        assert_eq!(counts.labeled, 2);
    }

    #[tokio::test]
    async fn full_group_is_flushed_before_the_end() {
        let f = checking().await;
        for i in 0..=GROUP {
            stored(&f, &format!("m{i}"), tagged("work"), None).await;
        }
        let counts = done(&f, false).await;
        let lines = batches(&f);
        assert_eq!(lines.len(), 2, "{} lines", lines.len());
        let full = lines[0].strip_prefix("set_tag_many work ").unwrap();
        assert_eq!(full.split(',').count(), GROUP);
        assert_eq!(lines[1], format!("set_tag_many work m{GROUP}"));
        assert_eq!(counts.labeled, GROUP as u64 + 1);
    }

    #[tokio::test]
    async fn full_group_is_written_during_the_walk() {
        let f = checking().await;
        started(&f).await;
        let mut ids = Vec::new();
        for i in 0..=GROUP {
            ids.push(stored(&f, &format!("m{i}"), tagged("work"), None).await);
        }
        // The server stops once a group is written: seen before the next
        // row, so the group was written while the walk went on.
        let provider = f.provider.clone();
        let stop = StopWhen(Box::new(move || {
            provider
                .calls()
                .iter()
                .any(|c| c.starts_with("set_tag_many"))
        }));
        let (outcome, _) = resume_with(&f, false, &stop).await.unwrap();
        let LabelOutcome::Cut(counts) = outcome else {
            panic!("not cut: {outcome:?}");
        };
        assert_eq!(counts.labeled, GROUP as u64);
        assert_eq!(batches(&f).len(), 1);
        assert_eq!(box_label(&f, &format!("m{GROUP}")), None);
        assert_eq!(f.resync.state(f.id()).label_after, Some(ids[GROUP - 1]));
    }

    #[tokio::test]
    async fn mixed_group_counts_each_kind() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), Some("news")).await;
        let counts = done_sync(&f, false).await;
        assert_eq!(batches(&f), ["set_tag_many work m1,m2"]);
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                relabeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    const PERSO: Option<&str> = Some("perso");

    /// The user files the mail `id` under `tag`: what became of it, `None`
    /// when it waits for the lock of the mail.
    fn correct(deps: &crate::Deps, id: MailId, tag: Option<&str>) -> Option<bool> {
        use futures_util::FutureExt;
        let correct = crate::CorrectTag::new(deps.clone());
        let actor = Actor::system(domain::SystemTask::Cli);
        let asked = correct.execute(id, tag, None, &actor);
        asked.now_or_never().map(|answer| answer.is_ok())
    }

    #[tokio::test]
    async fn a_tag_corrected_while_its_group_is_written_stays() {
        // Before the mailbox writes the group, then after; the group
        // refused, too.
        for (before, refused) in [(true, false), (false, false), (true, true), (false, true)] {
            let f = checking().await;
            let one = stored(&f, "m1", tagged("work"), None).await;
            stored(&f, "m2", tagged("work"), None).await;
            if refused {
                f.provider.fail_on("set_tag_many", failed());
            }
            let deps = f.deps.clone();
            let hook = Box::new(move || assert_eq!(correct(&deps, one, PERSO), Some(true)));
            if before {
                *f.hooked.before_tag_many.lock().unwrap() = Some(hook);
            } else {
                *f.hooked.after_tag_many.lock().unwrap() = Some(hook);
            }
            done(&f, false).await;
            let case = format!("before {before}, refused {refused}");
            assert_eq!(category(&f, one), tagged("perso"), "{case}");
            assert_eq!(box_label(&f, "m1").as_deref(), Some("perso"), "{case}");
            assert_eq!(box_label(&f, "m2").as_deref(), Some("work"), "{case}");
        }
    }

    /// Runs `hook` right before the next group is written.
    fn before_group(f: &Fixture, hook: impl FnOnce() + Send + 'static) {
        *f.hooked.before_tag_many.lock().unwrap() = Some(Box::new(hook));
    }

    #[tokio::test]
    async fn a_group_refused_once_partly_written_leaves_the_corrected_tag() {
        use futures_util::FutureExt;
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", failed());
        let (deps, provider) = (f.deps.clone(), f.provider.clone());
        *f.hooked.after_tag_many.lock().unwrap() = Some(Box::new(move || {
            assert_eq!(correct(&deps, id, PERSO), Some(true));
            // What the mailbox wrote before it refused the rest.
            let (box_id, work) = (ProviderMailId::new("m1").unwrap(), key("work"));
            let written = provider.set_tag(&box_id, Some(&work)).now_or_never();
            written.unwrap().unwrap();
        }));
        done(&f, false).await;
        assert_eq!(box_label(&f, "m1").as_deref(), Some("perso"));
    }

    #[tokio::test]
    async fn a_corrected_tag_is_written_again_under_the_lock_of_the_mail() {
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), None).await;
        let (deps, hooked) = (f.deps.clone(), f.hooked.clone());
        before_group(&f, move || {
            assert_eq!(correct(&deps, id, PERSO), Some(true));
            *hooked.before_tag.lock().unwrap() = Some(Box::new(move || {
                assert_eq!(correct(&deps, id, PERSO), None)
            }));
        });
        done(&f, false).await;
        assert!(f.hooked.before_tag.lock().unwrap().is_none());
        assert_eq!(box_label(&f, "m1").as_deref(), Some("perso"));
    }

    #[tokio::test]
    async fn a_correction_undone_while_its_group_is_written_leaves_no_tag() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        assert_eq!(correct(&f.deps, id, PERSO), Some(true));
        // Taken off in the webmail: the next listing is to write it again.
        let box_id = ProviderMailId::new("m1").unwrap();
        f.provider.set_tag(&box_id, None).await.unwrap();
        f.clock.advance(TimeDelta::hours(1));
        let deps = f.deps.clone();
        before_group(&f, move || {
            assert_eq!(correct(&deps, id, None), Some(true));
        });
        done(&f, false).await;
        assert_eq!(batches(&f), ["set_tag_many perso m1"]);
        assert_eq!(category(&f, id), None);
        assert_eq!(box_label(&f, "m1"), None);
    }

    #[tokio::test]
    async fn only_a_correction_to_another_tag_is_written_again() {
        // The user chose the tag of the group: written by the correction.
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), None).await;
        let deps = f.deps.clone();
        before_group(&f, move || {
            assert_eq!(correct(&deps, id, Some("work")), Some(true));
        });
        done(&f, false).await;
        assert_eq!(singles(&f), ["set_tag m1 Some(\"work\")"]);

        // A tag changed by something else than the user.
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), None).await;
        let mails = f.mails.clone();
        before_group(&f, move || {
            mails.edit(id, |mail, _| mail.category = tagged("perso"));
        });
        done(&f, false).await;
        assert!(singles(&f).is_empty());
    }

    #[tokio::test]
    async fn a_corrected_tag_not_written_again_does_not_end_the_pass() {
        // The groups are written in the order of their tags.
        let f = checking().await;
        let one = stored(&f, "m1", tagged("news"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        let (deps, provider) = (f.deps.clone(), f.provider.clone());
        before_group(&f, move || {
            assert_eq!(correct(&deps, one, PERSO), Some(true));
            provider.fail_on("set_tag m1", unavailable(None));
        });
        done(&f, false).await;
        assert_eq!(category(&f, one), tagged("perso"));
        assert_eq!(box_label(&f, "m2").as_deref(), Some("work"));
        assert_eq!(singles(&f).len(), 2);
    }

    #[tokio::test]
    async fn a_correction_waits_for_the_tag_of_its_mail_alone() {
        // In the retry of a refused group, and after a classification.
        for classified in [false, true] {
            let f = checking().await;
            let sorted = if classified { None } else { tagged("work") };
            let id = stored(&f, "m1", sorted, None).await;
            if classified {
                f.classifier.push(answer("work"));
            } else {
                f.provider.fail_on("set_tag_many", failed());
            }
            let deps = f.deps.clone();
            *f.hooked.before_tag.lock().unwrap() = Some(Box::new(move || {
                assert_eq!(correct(&deps, id, PERSO), None)
            }));
            done(&f, classified).await;
            assert!(f.hooked.before_tag.lock().unwrap().is_none());
            assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));
            assert_eq!(correct(&f.deps, id, PERSO), Some(true));
            assert_eq!(box_label(&f, "m1").as_deref(), Some("perso"));
        }
    }

    #[tokio::test]
    async fn a_listing_older_than_the_correction_does_not_replace_its_tag() {
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), Some("news")).await;
        let deps = f.deps.clone();
        *f.hooked.after_tagged.lock().unwrap() = Some(Box::new(move || {
            assert_eq!(correct(&deps, id, PERSO), Some(true))
        }));
        done_sync(&f, false).await;
        assert_eq!(category(&f, id), tagged("perso"));
        assert_eq!(box_label(&f, "m1").as_deref(), Some("perso"));
    }

    #[tokio::test]
    async fn a_listing_older_than_an_undo_does_not_bring_the_tag_back() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        assert_eq!(correct(&f.deps, id, PERSO), Some(true));
        f.clock.advance(TimeDelta::hours(1));
        let deps = f.deps.clone();
        *f.hooked.after_tagged.lock().unwrap() = Some(Box::new(move || {
            assert_eq!(correct(&deps, id, None), Some(true));
        }));
        done_sync(&f, false).await;
        assert!(f.hooked.after_tagged.lock().unwrap().is_none());
        assert_eq!(category(&f, id), None);
        assert_eq!(box_label(&f, "m1"), None);
    }

    #[tokio::test]
    async fn failed_group_retries_each_mail() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        stored(&f, "m3", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", failed());
        f.provider.fail_on("set_tag m2", failed());
        let counts = done(&f, false).await;
        assert_eq!(batches(&f), ["set_tag_many work m1,m2,m3"]);
        assert_eq!(
            singles(&f),
            [
                "set_tag m1 Some(\"work\")",
                "set_tag m2 Some(\"work\")",
                "set_tag m3 Some(\"work\")",
            ]
        );
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 2,
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));
        assert_eq!(box_label(&f, "m2"), None);
        assert_eq!(box_label(&f, "m3").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn rejected_group_retries_each_mail() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on(
            "set_tag_many",
            MailProviderError::Rejected {
                detail: "invented".to_owned(),
            },
        );
        let counts = done(&f, false).await;
        assert_eq!(singles(&f).len(), 2);
        assert_eq!(counts.labeled, 2);
        assert_eq!(counts.label_failed, 0);
    }

    #[tokio::test]
    async fn unavailable_group_ends_and_keeps_the_rows() {
        let f = checking().await;
        let first = stored(&f, "m0", tagged("work"), Some("work")).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", unavailable(None));
        let outcome = run(&f, false).await;
        let LabelOutcome::Ended(MailProviderError::Unavailable { .. }, counts) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(counts.labeled, 0);
        let after = f.resync.state(f.id()).label_after;
        assert_eq!(after, Some(first));
        assert_eq!(box_label(&f, "m1"), None);

        // The next pass, from the stored cursor, writes them.
        let outcome = run_after(&f, false, after, &StopFlag::new()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(counts.labeled, 2);
        assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));
        assert_eq!(box_label(&f, "m2").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn reconnect_on_a_group_ends_the_pass() {
        let f = checking().await;
        let first = stored(&f, "m0", tagged("work"), Some("work")).await;
        stored(&f, "m1", tagged("work"), None).await;
        f.provider.fail_on(
            "set_tag_many",
            MailProviderError::Reconnect {
                detail: "token_expired".to_owned(),
                refused: None,
            },
        );
        let outcome = run(&f, false).await;
        let LabelOutcome::Ended(MailProviderError::Reconnect { .. }, counts) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(counts.labeled, 0);
        assert!(singles(&f).is_empty(), "{:?}", singles(&f));
        let after = f.resync.state(f.id()).label_after;
        assert_eq!(after, Some(first));
        assert_eq!(box_label(&f, "m1"), None);

        // The next pass, from the stored cursor, writes it.
        let outcome = run_after(&f, false, after, &StopFlag::new()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(counts.labeled, 1);
        assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn retry_hitting_unavailable_ends_the_pass() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", failed());
        f.provider.fail_on("set_tag m1", unavailable(None));
        let outcome = run(&f, false).await;
        assert!(
            matches!(
                outcome,
                LabelOutcome::Ended(MailProviderError::Unavailable { .. }, _)
            ),
            "{outcome:?}"
        );
        assert_eq!(batches(&f), ["set_tag_many work m1,m2"]);
        assert_eq!(singles(&f), ["set_tag m1 Some(\"work\")"]);
    }

    #[tokio::test]
    async fn end_flush_unavailable_on_second_tag_keeps_the_first() {
        let f = checking().await;
        let first = stored(&f, "m1", tagged("news"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        // Flushed in tag order: `news`, then `work`.
        f.provider.fail_on("set_tag_many work", unavailable(None));
        let outcome = run(&f, false).await;
        let LabelOutcome::Ended(MailProviderError::Unavailable { .. }, counts) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(counts.labeled, 1);
        assert_eq!(box_label(&f, "m1").as_deref(), Some("news"));
        assert_eq!(box_label(&f, "m2"), None);
        // Before the `work` group's earliest row.
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
    }

    #[tokio::test]
    async fn index_cap_flushes_before_continue() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", None, None).await;
        stored(&f, "m3", None, None).await;
        f.classifier.push(answer("news"));
        let outcome = run(&f, true).await;
        assert!(matches!(outcome, LabelOutcome::Continue(_)), "{outcome:?}");
        assert_eq!(batches(&f), ["set_tag_many work m1"]);
        assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn deferring_classifier_flushes_before_continue() {
        let f = checking().await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(transient());
        let outcome = run(&f, true).await;
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(counts.labeled, 1);
        assert_eq!(batches(&f), ["set_tag_many work m1"]);
    }

    #[tokio::test]
    async fn classify_path_still_writes_one_label() {
        let f = checking().await;
        stored(&f, "m1", None, None).await;
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(singles(&f), ["set_tag m1 Some(\"work\")"]);
        assert!(batches(&f).is_empty(), "{:?}", batches(&f));
        assert_eq!(counts.labeled, 1);
    }

    #[tokio::test]
    async fn dry_run_buffers_nothing() {
        let f = checking().await;
        f.settings.store_mode(Mode::DryRun);
        stored(&f, "m1", tagged("work"), None).await;
        let counts = done(&f, false).await;
        assert_eq!(counts.simulated, 1);
        assert!(set_tags(&f).is_empty(), "{:?}", set_tags(&f));
    }

    /// Stores `m0` needing a relabel, then a page of rows needing
    /// nothing, and changes `m0` with `edit` once the second page is
    /// read, after `m0` was buffered: the guards run again at the flush.
    async fn not_labelled_when_buffered(
        edit: impl FnOnce(&InMemoryMails, MailId) + Send + 'static,
    ) {
        let f = checking().await;
        let id = stored(&f, "m0", tagged("work"), None).await;
        for i in 1..=PAGE {
            stored(&f, &format!("m{i}"), tagged("news"), Some("news")).await;
        }
        f.mails.after_label_rows(move |mails| {
            mails.after_label_rows(move |mails| edit(mails, id));
        });
        let counts = done(&f, false).await;
        assert!(set_tags(&f).is_empty(), "{:?}", set_tags(&f));
        assert_eq!(counts, LabelCounts::default());
    }

    #[tokio::test]
    async fn flush_skips_a_row_moved_to_the_trash_since() {
        not_labelled_when_buffered(|mails, id| {
            mails.edit(id, |_, now| now.location = Location::Trash)
        })
        .await;
    }

    #[tokio::test]
    async fn flush_skips_a_row_gone_since() {
        not_labelled_when_buffered(|mails, id| {
            mails.edit(id, |_, now| now.gone_since = Some(t0()))
        })
        .await;
    }

    #[tokio::test]
    async fn flush_skips_a_row_deleted_since() {
        not_labelled_when_buffered(|mails, id| mails.remove(id)).await;
    }

    #[tokio::test]
    async fn flush_skips_a_row_pending_since() {
        not_labelled_when_buffered(|mails, id| {
            mails.edit(id, |mail, _| {
                mail.action_status = Some(domain::ActionStatus::Pending);
            });
        })
        .await;
    }

    #[tokio::test]
    async fn flush_skips_a_row_reclassified_since() {
        not_labelled_when_buffered(|mails, id| {
            mails.edit(id, |mail, _| mail.category = tagged("news"))
        })
        .await;
    }

    #[tokio::test]
    async fn flush_skips_a_row_touched_since_listing() {
        not_labelled_when_buffered(|mails, id| {
            mails.edit(id, |_, now| now.touched_at = Some(t0()))
        })
        .await;
    }

    // The check runs beside the account's incremental passes: it re-reads
    // a row before writing its label, and walks no row stored after it
    // started.

    #[tokio::test]
    async fn relabel_uses_the_current_provider_id() {
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), None).await;
        let provider = f.provider.clone();
        f.mails.after_label_rows(move |mails| {
            // Moved by an incremental pass: a new provider id.
            provider.insert(mail("m1-new", Location::Inbox, received()));
            mails.edit(id, |_, now| {
                now.provider_id = ProviderMailId::new("m1-new").unwrap()
            });
        });
        let counts = done(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m1-new Some(\"work\")"]);
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn relabel_of_a_row_touched_before_the_listing() {
        let f = checking().await;
        let id = stored(&f, "m1", tagged("work"), None).await;
        f.mails.edit(id, |_, now| {
            now.touched_at = Some(t0() - TimeDelta::seconds(1));
        });
        let counts = done(&f, false).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(counts.labeled, 1);
    }

    #[tokio::test]
    async fn classified_mail_touched_since_the_listing_is_labelled() {
        // The touched rule is the relabel's: a mail the check classified
        // itself gets its label whatever its `touched_at`.
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.mails.edit(id, |_, now| now.touched_at = Some(t0()));
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(set_tags(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(
            counts,
            LabelCounts {
                classified: 1,
                labeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn classification_fetches_the_current_provider_id() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        let provider = f.provider.clone();
        f.mails.after_label_rows(move |mails| {
            // Moved by an incremental pass: a new provider id.
            provider.insert(mail("m1-new", Location::Inbox, received()));
            mails.edit(id, |_, now| {
                now.provider_id = ProviderMailId::new("m1-new").unwrap()
            });
        });
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        let fetches: Vec<String> = f
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("fetch"))
            .collect();
        assert_eq!(fetches, ["fetch m1-new"]);
        assert_eq!(set_tags(&f), ["set_tag m1-new Some(\"work\")"]);
        assert_eq!(counts.classified, 1);
        assert_eq!(counts.labeled, 1);
    }

    /// Stores `m0` unclassified, changes it with `edit` once its page was
    /// read, and checks it is neither fetched nor classified, and nothing
    /// counted.
    async fn not_classified_when(edit: impl FnOnce(&InMemoryMails, MailId) + Send + 'static) {
        let f = checking().await;
        let id = stored(&f, "m0", None, None).await;
        f.mails.after_label_rows(move |mails| edit(mails, id));
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert!(
            !f.calls().iter().any(|c| c.starts_with("fetch")),
            "{:?}",
            f.calls()
        );
        assert!(f.classifier.requests().is_empty());
        assert_eq!(counts, LabelCounts::default());
    }

    #[tokio::test]
    async fn no_classification_of_a_row_gone_since() {
        not_classified_when(|mails, id| mails.edit(id, |_, now| now.gone_since = Some(t0()))).await;
    }

    #[tokio::test]
    async fn no_classification_of_a_row_deleted_since() {
        not_classified_when(|mails, id| mails.remove(id)).await;
    }

    #[tokio::test]
    async fn no_classification_of_a_row_moved_to_the_trash_since() {
        not_classified_when(|mails, id| mails.edit(id, |_, now| now.location = Location::Trash))
            .await;
    }

    #[tokio::test]
    async fn no_classification_of_a_row_categorised_since() {
        // Another writer classified it: a Claude call would be paid for
        // nothing.
        not_classified_when(|mails, id| mails.edit(id, |mail, _| mail.category = tagged("news")))
            .await;
    }

    #[tokio::test]
    async fn no_classification_of_a_row_pending_since() {
        not_classified_when(|mails, id| {
            mails.edit(id, |mail, _| {
                mail.action_status = Some(domain::ActionStatus::Pending);
            });
        })
        .await;
    }

    #[tokio::test]
    async fn a_muted_mail_is_neither_asked_about_nor_counted() {
        // Muted before the page was read, or since.
        for before in [true, false] {
            let f = checking().await;
            let id = stored(&f, "m1", None, None).await;
            f.mails.edit(id, |mail, _| {
                mail.meta.thread = Some(domain::ThreadId::new("t1").unwrap());
            });
            let account = f.id();
            if before {
                f.mails.mute(account, "t1", true);
            } else {
                f.mails
                    .after_label_rows(move |mails| mails.mute(account, "t1", true));
            }
            assert_eq!(done(&f, true).await, LabelCounts::default());
            assert!(f.classifier.requests().is_empty());

            f.mails.mute(account, "t1", false);
            f.classifier.push(answer("work"));
            assert_eq!(done(&f, true).await.classified, 1);
        }
    }

    #[tokio::test]
    async fn without_a_classification_a_muted_mail_is_not_counted_either() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        f.mails.edit(id, |mail, _| {
            mail.meta.thread = Some(domain::ThreadId::new("t1").unwrap());
        });
        assert_eq!(done(&f, false).await.unclassified, 1);
        f.mails.mute(f.id(), "t1", true);
        assert_eq!(done(&f, false).await.unclassified, 0);
    }

    #[tokio::test]
    async fn a_skipped_label_leaves_the_relabel_cap_untouched() {
        let f = checking().await;
        let skipped = stored(&f, "m0", tagged("work"), None).await;
        for i in 1..=RELABEL_PER_PASS {
            stored(&f, &format!("m{i}"), tagged("work"), None).await;
        }
        f.mails.after_label_rows(move |mails| {
            mails.edit(skipped, |_, now| now.location = Location::Trash);
        });
        let counts = done(&f, false).await;
        assert_eq!(counts.labeled, RELABEL_PER_PASS as u64);
        assert_eq!(counts.label_failed, 0);
        assert!(!set_tags(&f).contains(&"set_tag m0 Some(\"work\")".to_owned()));
    }

    #[tokio::test]
    async fn classified_mail_moved_to_the_trash_meanwhile_is_counted_but_not_labelled() {
        let f = checking().await;
        let id = stored(&f, "m1", None, None).await;
        let mails = f.mails.clone();
        // Trashed in the database (an incremental pass) while the check
        // classifies it; the mailbox copy it fetched is still in the inbox.
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            mails.edit(id, |_, now| now.location = Location::Trash);
        }));
        f.classifier.push(answer("work"));
        let counts = done(&f, true).await;
        assert_eq!(category(&f, id), tagged("work"));
        assert_eq!(
            counts,
            LabelCounts {
                classified: 1,
                ..LabelCounts::default()
            }
        );
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn rows_inserted_after_the_ceiling_wait_for_the_next_pass() {
        let f = checking().await;
        let first = stored(&f, "m1", tagged("work"), Some("work")).await;
        let mails = f.mails.clone();
        let provider = f.provider.clone();
        let account = f.id();
        // Stored, and labelled, by an incremental pass once the listing
        // was taken: `m2` labelled by `ProcessMail`, `m3` labelled in the
        // mailbox only.
        *f.hooked.after_tagged.lock().unwrap() = Some(Box::new(move || {
            for (id, category, label) in [("m2", tagged("work"), "work"), ("m3", None, "news")] {
                let mut fetched = mail(id, Location::Inbox, received());
                fetched.meta.account = account;
                fetched.tag = Some(label.to_owned());
                provider.insert(fetched.clone());
                let new = ports::NewMail {
                    meta: fetched.meta,
                    message_key: None,
                    body: fetched.body,
                    source: Location::Inbox,
                    category,
                    classification: None,
                    classified_at: None,
                    usage: None,
                    ai_outcome: AiOutcome::NotAsked,
                    ai_tried_at: None,
                    action: None,
                    action_status: None,
                    action_origin: domain::ActionOrigin::ClaudeDecision,
                };
                futures_util::FutureExt::now_or_never(mails.insert(new, None))
                    .expect("the in-memory repository answers at once")
                    .unwrap();
            }
        }));
        let counts = done(&f, false).await;
        assert_eq!(counts, LabelCounts::default());
        assert!(set_tags(&f).is_empty());

        // The next pass lists their labels: `m2` needs nothing, `m3`'s is
        // adopted.
        let outcome = run_after(&f, false, Some(first), &StopFlag::new()).await;
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                adopted: 1,
                ..LabelCounts::default()
            }
        );
        assert!(set_tags(&f).is_empty());
    }

    #[tokio::test]
    async fn account_without_mail_ends_done() {
        let f = checking().await;
        let read = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = read.clone();
        f.mails.after_label_rows(move |_| {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let counts = done(&f, false).await;
        assert_eq!(counts, LabelCounts::default());
        assert!(!read.load(std::sync::atomic::Ordering::SeqCst));
        assert!(f.calls().iter().any(|c| c.starts_with("tagged")));
    }

    // Checkpoints (#129): the check stores its progress during the pass.

    fn boom() -> RepositoryError {
        RepositoryError("invented storage failure".into())
    }

    fn rejected() -> Result<ClassifierOutcome, ClassifierError> {
        Err(ClassifierError::Rejected {
            detail: "bad".to_owned(),
            usage: None,
        })
    }

    /// Starts the account's resync run: checkpoints land only in one.
    async fn started(f: &Fixture) {
        f.resync
            .start(f.id(), t0() - TimeDelta::hours(1))
            .await
            .unwrap();
    }

    /// Writes `checkpoint` before the pass, as an earlier pass would.
    async fn stored_checkpoint(f: &Fixture, checkpoint: domain::LabelCheckpoint) {
        f.resync
            .label_checkpoint(f.id(), &checkpoint)
            .await
            .unwrap();
    }

    /// Runs a pass from the run state as stored, as the full pass does.
    async fn resume(
        f: &Fixture,
        classify: bool,
    ) -> Result<(LabelOutcome, LabelStall), RepositoryError> {
        resume_with(f, classify, &StopFlag::new()).await
    }

    /// [`resume`] with the stop signal `stop`.
    async fn resume_with(
        f: &Fixture,
        classify: bool,
        stop: &dyn StopSignal,
    ) -> Result<(LabelOutcome, LabelStall), RepositoryError> {
        resume_mode(f, classify, false, stop).await
    }

    /// [`resume`] as the label sync (`sync`) or the plain check.
    async fn resume_mode(
        f: &Fixture,
        classify: bool,
        sync: bool,
        stop: &dyn StopSignal,
    ) -> Result<(LabelOutcome, LabelStall), RepositoryError> {
        let state = f.resync.state(f.id());
        let stall = LabelStall {
            since: state.label_stalled_since,
            abandon: state.label_abandoned,
        };
        LabelCheck::new(f.deps.clone())
            .execute(
                &f.account,
                f.hooked.as_ref(),
                classify,
                sync,
                state.label_after,
                state.label_walked,
                &state.label_failed,
                state.label_blocked,
                stall,
                stop,
            )
            .await
    }

    /// Makes the next mail repository call fail once the `n`th fetch
    /// (from 1) starts.
    fn fail_after_fetch(f: &Fixture, n: usize) {
        let mails = f.mails.clone();
        let fetches = std::sync::atomic::AtomicUsize::new(0);
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            if fetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == n {
                mails.fail_next(boom());
            }
        }));
    }

    /// Makes the first mail repository call after the second page is
    /// read fail.
    fn fail_in_the_second_page(f: &Fixture) {
        f.mails.after_label_rows(|mails| {
            mails.after_label_rows(|mails| mails.fail_next(boom()));
        });
    }

    #[tokio::test]
    async fn failure_mid_page_resumes_after_the_last_classifier_call() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", None, None).await;
        let second = stored(&f, "m2", None, None).await;
        let third = stored(&f, "m3", None, None).await;
        f.classifier.push(rejected());
        f.classifier.push(rejected());
        f.classifier.push(answer("work"));
        // Storing m3's classification fails.
        fail_after_fetch(&f, 3);
        assert!(resume(&f, true).await.is_err());
        assert_eq!(f.resync.state(f.id()).label_after, Some(second));
        assert_eq!(f.classifier.requests().len(), 3);

        *f.hooked.on_fetch.lock().unwrap() = None;
        f.classifier.push(answer("work"));
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        // Only m3 asked again: m1 and m2 were rejected in the lost pass.
        assert_eq!(f.classifier.requests().len(), 4);
        assert_eq!(category(&f, third), tagged("work"));
    }

    #[tokio::test]
    async fn page_end_stores_the_cursor() {
        let f = checking().await;
        started(&f).await;
        let mut ids = Vec::new();
        for i in 0..PAGE + 1 {
            ids.push(stored(&f, &format!("m{i}"), None, Some("news")).await);
        }
        fail_in_the_second_page(&f);
        assert!(resume(&f, false).await.is_err());
        assert_eq!(f.resync.state(f.id()).label_after, Some(ids[PAGE - 1]));
    }

    #[tokio::test]
    async fn abandon_is_stored_with_a_cursor_past_it() {
        let f = checking().await;
        started(&f).await;
        let mut ids = Vec::new();
        // The first mail gives up on the classifier; the rest of the page
        // is skipped for it.
        for i in 0..PAGE {
            ids.push(stored(&f, &format!("m{i}"), None, None).await);
        }
        let adopted = stored(&f, "last", None, Some("news")).await;
        f.classifier.push(refused_for_good());
        fail_in_the_second_page(&f);
        assert!(resume(&f, true).await.is_err());
        let state = f.resync.state(f.id());
        let abandon = LabelAbandon {
            cause: AbandonCause::Permanent,
            detail: Some("anthropic_api_key_missing".to_owned()),
        };
        assert_eq!(state.label_abandoned, Some(abandon.clone()));
        assert_eq!(state.label_after, Some(ids[PAGE - 1]));

        let (outcome, stall) = resume(&f, true).await.unwrap();
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                adopted: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(stall.abandon, Some(abandon));
        assert_eq!(category(&f, adopted), tagged("news"));
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn failure_before_a_checkpoint_stores_neither() {
        let f = checking().await;
        started(&f).await;
        let classified = stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        stored(&f, "m3", None, None).await;
        stored(&f, "m4", None, Some("news")).await;
        f.classifier.push(answer("work"));
        // m2 gives up on the classifier, m3 is skipped for it, m4's
        // adoption fails: all in the page, before any checkpoint of it.
        f.classifier.push(refused_for_good());
        fail_after_fetch(&f, 2);
        assert!(resume(&f, true).await.is_err());
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(classified));
        assert_eq!(state.label_abandoned, None);
    }

    #[tokio::test]
    async fn progress_clears_a_stale_stall() {
        let f = checking().await;
        started(&f).await;
        stored_checkpoint(
            &f,
            domain::LabelCheckpoint {
                stalled_since: Some(Some(t0() - TimeDelta::hours(7))),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        f.classifier.push(answer("work"));
        fail_after_fetch(&f, 2);
        assert!(resume(&f, true).await.is_err());
        assert_eq!(f.resync.state(f.id()).label_stalled_since, None);

        *f.hooked.on_fetch.lock().unwrap() = None;
        f.pause_classifier().await;
        let (outcome, stall) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(stall.abandon, None);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_stalled_since, Some(t0()));
        assert_eq!(state.label_abandoned, None);
    }

    #[tokio::test]
    async fn paused_start_stores_the_stall() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", tagged("work"), Some("work")).await;
        stored(&f, "m2", None, None).await;
        stored_checkpoint(
            &f,
            domain::LabelCheckpoint {
                after: Some(first),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
        f.pause_classifier().await;
        let before = f.resync.checkpoints();
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        let state = f.resync.state(f.id());
        assert_eq!(state.label_stalled_since, Some(t0()));
        assert_eq!(state.label_after, Some(first));
        assert_eq!(f.resync.checkpoints(), before + 1);

        // Still paused: the stall is already stored, nothing to write.
        resume(&f, true).await.unwrap();
        assert_eq!(f.resync.checkpoints(), before + 1);
    }

    #[tokio::test]
    async fn cleared_stall_survives_the_walk() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 2;
        started(&f).await;
        stored_checkpoint(
            &f,
            domain::LabelCheckpoint {
                stalled_since: Some(Some(t0() - TimeDelta::hours(1))),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
        stored(&f, "m1", None, None).await;
        let second = stored(&f, "m2", None, None).await;
        stored(&f, "m3", None, None).await;
        f.classifier.push(rejected());
        f.classifier.push(rejected());
        // The user lifts the sync pause while the check walks.
        let resync = f.resync.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            futures_util::FutureExt::now_or_never(resync.clear_label_stalls())
                .expect("the in-memory repository answers at once")
                .unwrap();
        }));
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        let state = f.resync.state(f.id());
        // Checkpoints were written, none of them undid the clear.
        assert_eq!(state.label_after, Some(second));
        assert_eq!(state.label_stalled_since, None);
    }

    #[tokio::test]
    async fn nothing_to_classify_writes_no_checkpoint() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), Some("work")).await;
        stored(&f, "m2", tagged("news"), Some("news")).await;
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        assert_eq!(f.resync.checkpoints(), 0);
    }

    #[tokio::test]
    async fn checkpoints_are_bounded() {
        let f = checking().await;
        started(&f).await;
        // Three classifier calls, over two pages.
        let calls = 3;
        for i in 0..calls {
            stored(&f, &format!("c{i}"), None, None).await;
            f.classifier.push(answer("work"));
        }
        for i in calls..PAGE + 5 {
            stored(&f, &format!("m{i}"), tagged("work"), Some("work")).await;
        }
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        let written = f.resync.checkpoints();
        assert!(written > 0);
        assert!(written <= calls + 2 + 1, "{written} checkpoints");
    }

    #[tokio::test]
    async fn a_classifier_call_ending_a_full_page_is_stored_once() {
        let f = checking().await;
        started(&f).await;
        // The last row of the full page is itself a classifier call.
        for i in 0..PAGE - 1 {
            stored(&f, &format!("m{i}"), tagged("work"), Some("work")).await;
        }
        let last = stored(&f, "last", None, None).await;
        stored(&f, "after", tagged("work"), Some("work")).await;
        f.classifier.push(answer("work"));
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        // The row's checkpoint is the only one: the page end repeats its
        // cursor and writes nothing.
        assert_eq!(
            f.resync.written_checkpoints(),
            [domain::LabelCheckpoint {
                after: Some(last),
                ..domain::LabelCheckpoint::default()
            }]
        );
    }

    #[tokio::test]
    async fn an_unchanged_stall_is_written_once() {
        let f = checking().await;
        started(&f).await;
        stored_checkpoint(
            &f,
            domain::LabelCheckpoint {
                stalled_since: Some(Some(t0() - TimeDelta::hours(7))),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
        let before = f.resync.checkpoints();
        let ids = [
            stored(&f, "m1", None, None).await,
            stored(&f, "m2", None, None).await,
            stored(&f, "m3", None, None).await,
        ];
        for _ in 0..3 {
            f.classifier.push(answer("work"));
        }
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        // The first classified mail clears the stale stall; the next
        // checkpoints leave it alone.
        let written = f.resync.written_checkpoints();
        assert_eq!(written.len(), before + 3, "{written:?}");
        let cleared = domain::LabelCheckpoint {
            blocked: None,
            walked: None,
            failed: None,
            after: Some(ids[0]),
            stalled_since: Some(None),
            abandon: None,
        };
        assert_eq!(written[before], cleared);
        for (checkpoint, id) in written[before + 1..].iter().zip(&ids[1..]) {
            assert_eq!(
                checkpoint,
                &domain::LabelCheckpoint {
                    after: Some(*id),
                    ..domain::LabelCheckpoint::default()
                }
            );
        }
    }

    #[tokio::test]
    async fn failing_checkpoint_fails_the_pass() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        f.classifier.push(answer("work"));
        let resync = f.resync.clone();
        let fetches = std::sync::atomic::AtomicUsize::new(0);
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            if fetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                resync.fail_next_checkpoint(boom());
            }
        }));
        assert!(resume(&f, true).await.is_err());
        assert_eq!(f.resync.checkpoints(), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(first));
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
    }

    // Stop (#147): the check reads the stop before each row and before
    // asking the classifier, so a shutdown ends it within the grace.

    /// Raised once its closure answers true.
    struct StopWhen(Box<dyn Fn() -> bool + Send + Sync>);

    impl StopSignal for StopWhen {
        fn stopped(&self) -> bool {
            (self.0)()
        }
    }

    #[tokio::test]
    async fn stop_before_the_classifier_call() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", None, None).await;
        let second = stored(&f, "m2", None, None).await;
        f.classifier.push(answer("work"));
        f.classifier.push(answer("work"));
        // The server stops while the second mail is fetched.
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        let fetches = std::sync::atomic::AtomicUsize::new(0);
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            if fetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                raised.stop();
            }
        }));
        let (outcome, _) = resume_with(&f, true, stop.as_ref()).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Cut(..)), "{outcome:?}");
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
        assert_eq!(category(&f, second), None);
    }

    #[tokio::test]
    async fn stop_at_the_top_of_a_row() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", None, None).await;
        stored(&f, "m2", tagged("work"), None).await;
        stored(&f, "m3", None, None).await;
        f.classifier.push(answer("work"));
        f.classifier.push(answer("work"));
        // The server stops once the classifier answered about m1.
        let classifier = f.classifier.clone();
        let stop = StopWhen(Box::new(move || !classifier.requests().is_empty()));
        let (outcome, _) = resume_with(&f, true, &stop).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Cut(..)), "{outcome:?}");
        assert_eq!(f.classifier.requests().len(), 1);
        let calls = f.calls();
        assert!(
            calls.iter().all(|c| !c.starts_with("set_tag m2")),
            "{calls:?}"
        );
        assert!(
            calls.iter().all(|c| !c.starts_with("fetch m3")),
            "{calls:?}"
        );
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
    }

    #[tokio::test]
    async fn stop_at_the_end_of_a_page_reads_no_next_page() {
        let f = checking().await;
        started(&f).await;
        for i in 0..PAGE - 1 {
            stored(&f, &format!("m{i}"), tagged("work"), Some("work")).await;
        }
        // The last row of the page is the only label written: classified,
        // its label written right away (a relabel waits in the buffer).
        let last = stored(&f, "last", None, None).await;
        stored(&f, "next", tagged("news"), None).await;
        f.classifier.push(answer("work"));
        let provider = f.provider.clone();
        let stop = StopWhen(Box::new(move || {
            provider.calls().iter().any(|c| c.starts_with("set_tag"))
        }));
        let next_page = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let read = next_page.clone();
        f.mails.after_label_rows(move |mails| {
            mails.after_label_rows(move |_| read.store(true, std::sync::atomic::Ordering::SeqCst));
        });
        let (outcome, _) = resume_with(&f, true, &stop).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Cut(..)), "{outcome:?}");
        // Seen at the top of the next page, before reading it.
        assert!(!next_page.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(set_tags(&f), ["set_tag last Some(\"work\")"]);
        assert_eq!(f.resync.state(f.id()).label_after, Some(last));
    }

    /// Raised from the `n`th read (from 1): the walk reads the stop
    /// before each page and before each row.
    fn stop_at_read(n: usize) -> StopWhen {
        let reads = std::sync::atomic::AtomicUsize::new(0);
        StopWhen(Box::new(move || {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 >= n
        }))
    }

    #[tokio::test]
    async fn cut_with_a_buffer_writes_nothing() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m0", tagged("work"), Some("work")).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("news"), None).await;
        stored(&f, "m3", tagged("work"), None).await;
        // Reads: the page, m0, m1, m2, then m3.
        let (outcome, _) = resume_with(&f, false, &stop_at_read(5)).await.unwrap();
        let LabelOutcome::Cut(counts) = outcome else {
            panic!("not cut: {outcome:?}");
        };
        assert_eq!(counts, LabelCounts::default());
        assert!(set_tags(&f).is_empty(), "{:?}", set_tags(&f));
        // Before the first buffered row: the next pass walks m1 and m2
        // again.
        assert_eq!(f.resync.state(f.id()).label_after, Some(first));
    }

    #[tokio::test]
    async fn cut_with_first_row_buffered_keeps_no_cursor() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        // Reads: the page, m1, then m2.
        let (outcome, _) = resume_with(&f, false, &stop_at_read(3)).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Cut(..)), "{outcome:?}");
        assert!(set_tags(&f).is_empty(), "{:?}", set_tags(&f));
        // No cursor; only the walked mark, m1, which the next pass
        // replays.
        assert_eq!(
            f.resync.written_checkpoints(),
            [domain::LabelCheckpoint {
                walked: Some(Some(first)),
                ..domain::LabelCheckpoint::default()
            }]
        );
        assert_eq!(f.resync.state(f.id()).label_after, None);
    }

    #[tokio::test]
    async fn stop_during_retry_is_cut() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", failed());
        // The server stops once m1 is written by the retry.
        let provider = f.provider.clone();
        let stop = StopWhen(Box::new(move || {
            provider.calls().iter().any(|c| c.starts_with("set_tag m1"))
        }));
        let (outcome, _) = resume_with(&f, false, &stop).await.unwrap();
        let LabelOutcome::Cut(counts) = outcome else {
            panic!("not cut: {outcome:?}");
        };
        assert_eq!(counts.labeled, 1);
        assert_eq!(batches(&f), ["set_tag_many work m1,m2"]);
        assert_eq!(singles(&f), ["set_tag m1 Some(\"work\")"]);
        assert_eq!(box_label(&f, "m2"), None);
    }

    #[tokio::test]
    async fn retry_reads_each_row_again() {
        let f = checking().await;
        started(&f).await;
        let one = stored(&f, "m1", tagged("work"), None).await;
        let two = stored(&f, "m2", tagged("work"), None).await;
        f.provider.fail_on("set_tag_many", failed());
        // Once the group failed, and before its retry: m1 moves (a new
        // provider id), m2 goes to the trash.
        let provider = f.provider.clone();
        let mails = f.mails.clone();
        let changed = std::sync::atomic::AtomicBool::new(false);
        let stop = StopWhen(Box::new(move || {
            if provider
                .calls()
                .iter()
                .any(|c| c.starts_with("set_tag_many"))
                && !changed.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                provider.insert(mail("m1-new", Location::Inbox, received()));
                mails.edit(one, |_, now| {
                    now.provider_id = ProviderMailId::new("m1-new").unwrap()
                });
                mails.edit(two, |_, now| now.location = Location::Trash);
            }
            false
        }));
        let (outcome, _) = resume_with(&f, false, &stop).await.unwrap();
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(singles(&f), ["set_tag m1-new Some(\"work\")"]);
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn stop_before_a_group_call_is_cut() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        // Reads: the page, m1, m2, then before the group call.
        let (outcome, _) = resume_with(&f, false, &stop_at_read(4)).await.unwrap();
        let LabelOutcome::Cut(counts) = outcome else {
            panic!("not cut: {outcome:?}");
        };
        assert_eq!(counts, LabelCounts::default());
        assert!(set_tags(&f).is_empty(), "{:?}", set_tags(&f));
        assert_eq!(f.resync.state(f.id()).label_after, None);
    }

    #[tokio::test]
    async fn checkpoint_after_classifier_uses_the_settled_cursor() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m0", tagged("work"), Some("work")).await;
        stored(&f, "m1", tagged("work"), None).await;
        let classified = stored(&f, "m2", None, None).await;
        stored(&f, "m3", tagged("news"), Some("news")).await;
        f.classifier.push(answer("news"));
        // The stored cursor at each read of the stop.
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        let resync = f.resync.clone();
        let account = f.id();
        let stop = StopWhen(Box::new(move || {
            record
                .lock()
                .unwrap()
                .push(resync.state(account).label_after);
            false
        }));
        let (outcome, _) = resume_with(&f, true, &stop).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        // Reads: the page, m0, m1, m2 (and again before its classifier
        // call), then m3, after m2's checkpoint, then before the group
        // call.
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 7, "{seen:?}");
        // m1, buffered, is not passed: m2's checkpoint stores m0.
        assert_eq!(seen[5], Some(first));
        assert_ne!(seen[5], Some(classified));
        assert_eq!(batches(&f), ["set_tag_many work m1"]);
    }

    #[tokio::test]
    async fn stop_after_a_taken_abandon_stores_it() {
        let f = checking().await;
        started(&f).await;
        stored_checkpoint(
            &f,
            domain::LabelCheckpoint {
                stalled_since: Some(Some(t0() - TimeDelta::hours(7))),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
        f.pause_classifier().await;
        let before = f.classifier.requests().len();
        let first = stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        // Raised from the third read: the top of the page, of m1 (where
        // the abandon is taken, without a fetch), then of m2.
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let stop = StopWhen(Box::new(move || {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 2
        }));
        let (outcome, _) = resume_with(&f, true, &stop).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Cut(..)), "{outcome:?}");
        let state = f.resync.state(f.id());
        assert_eq!(
            state.label_abandoned.map(|a| a.cause),
            Some(AbandonCause::Stalled)
        );
        assert_eq!(state.label_after, Some(first));
        assert_eq!(f.classifier.requests().len(), before);
    }

    // Replay (#122): rows walked again after a rewind only do their
    // relabel, counting nothing else.

    #[tokio::test]
    async fn rewound_pass_counts_unclassified_once() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", None, None).await;
        let last = stored(&f, "m3", None, None).await;
        f.provider.fail_on("set_tag_many", unavailable(None));
        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(
            first,
            LabelCounts {
                unclassified: 2,
                ..LabelCounts::default()
            }
        );
        let state = f.resync.state(f.id());
        // Rewound before m1, walked up to m3.
        assert_eq!(state.label_after, None);
        assert_eq!(state.label_walked, Some(last));

        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn replayed_row_is_not_fetched_or_adopted_again() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        let failing = stored(&f, "m2", None, None).await;
        let adopted = stored(&f, "m3", None, Some("news")).await;
        f.provider.fail_on("fetch", failed());
        f.provider.fail_on("set_tag_many", unavailable(None));
        let (outcome, _) = resume(&f, true).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(
            first,
            LabelCounts {
                label_failed: 1,
                adopted: 1,
                ..LabelCounts::default()
            }
        );
        // The adoption is undone meanwhile: a replay leaves it alone.
        f.mails.edit(adopted, |mail, _| mail.category = None);

        f.classifier.push(answer("work"));
        let (outcome, _) = resume(&f, true).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
        let fetches = f.calls().iter().filter(|c| c.starts_with("fetch")).count();
        assert_eq!(fetches, 1);
        assert!(f.classifier.requests().is_empty());
        assert_eq!(category(&f, failing), None);
        assert_eq!(category(&f, adopted), None);
    }

    #[tokio::test]
    async fn replayed_relabel_refused_by_the_mode_counts_simulated() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", tagged("news"), Some("news")).await;
        f.provider.fail_on("set_tag_many", unavailable(None));
        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        // m1 was buffered, then dropped: counted nowhere yet.
        assert_eq!(first, LabelCounts::default());
        // The user switches to dry-run before the next pass.
        f.settings.store_mode(Mode::DryRun);

        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                simulated: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(box_label(&f, "m1"), None);
    }

    #[tokio::test]
    async fn walked_mark_is_cleared_once_the_cursor_reaches_it() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        let walked = stored(&f, "m2", None, None).await;
        f.provider.fail_on("set_tag_many", unavailable(None));
        let (outcome, _) = resume(&f, false).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
        assert_eq!(f.resync.state(f.id()).label_walked, Some(walked));

        // The next pass classifies: m2, replayed, is not sent to Claude;
        // m3 is, and m4 waits for the classifier cap.
        let classified = stored(&f, "m3", None, None).await;
        stored(&f, "m4", None, None).await;
        f.classifier.push(answer("news"));
        let (outcome, _) = resume(&f, true).await.unwrap();
        let LabelOutcome::Continue(second) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                labeled: 2,
                classified: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.classifier.requests().len(), 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(classified));
        assert_eq!(state.label_walked, None);
    }

    // Stale stall (#146): a stalled abandon re-reads the stored stall,
    // which the user's lift of the sync pause clears meanwhile.

    /// A started run whose stored stall is at the bound (7 hours).
    async fn stalled_at_the_bound(f: &Fixture) {
        started(f).await;
        stored_checkpoint(
            f,
            domain::LabelCheckpoint {
                stalled_since: Some(Some(t0() - TimeDelta::hours(7))),
                ..domain::LabelCheckpoint::default()
            },
        )
        .await;
    }

    /// Clears every stored stall, as `SetSyncPaused` does when the user
    /// lifts the sync pause.
    fn lift(f: &Fixture) -> impl Fn() + Send + 'static {
        let resync = f.resync.clone();
        move || {
            futures_util::FutureExt::now_or_never(resync.clear_label_stalls())
                .expect("the in-memory repository answers at once")
                .unwrap();
        }
    }

    #[tokio::test]
    async fn lift_mid_walk_prevents_a_stalled_abandon() {
        let f = checking().await;
        stalled_at_the_bound(&f).await;
        stored(&f, "m1", None, None).await;
        let second = stored(&f, "m2", None, None).await;
        f.classifier.push(transient());
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(lift(&f)));
        let (outcome, stall) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(stall.abandon, None);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_abandoned, None);
        // The wait starts again from the lift's pass.
        assert_eq!(state.label_stalled_since, Some(t0()));
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, second), None);
    }

    #[tokio::test]
    async fn lift_before_a_pending_abandon_is_taken() {
        let f = checking().await;
        stalled_at_the_bound(&f).await;
        f.pause_classifier().await;
        let before = f.classifier.requests().len();
        let id = stored(&f, "m1", None, None).await;
        *f.hooked.after_tagged.lock().unwrap() = Some(Box::new(lift(&f)));
        let (outcome, stall) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Continue(..)), "{outcome:?}");
        assert_eq!(stall.abandon, None);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_abandoned, None);
        assert_eq!(state.label_stalled_since, Some(t0()));
        // The mail went on to the classifier, still paused.
        let calls = f.calls();
        assert!(calls.iter().any(|c| c.starts_with("fetch m1")), "{calls:?}");
        assert_eq!(f.classifier.requests().len(), before);
        assert_eq!(category(&f, id), None);
    }

    #[tokio::test]
    async fn lift_then_stop_writes_no_checkpoint() {
        let f = checking().await;
        stalled_at_the_bound(&f).await;
        f.pause_classifier().await;
        stored(&f, "m1", None, None).await;
        *f.hooked.after_tagged.lock().unwrap() = Some(Box::new(lift(&f)));
        // The server stops while the mail, no longer given up on, is
        // fetched.
        let stop = Arc::new(StopFlag::new());
        let raised = stop.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || raised.stop()));
        let before = f.resync.checkpoints();
        let (outcome, _) = resume_with(&f, true, stop.as_ref()).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Cut(..)), "{outcome:?}");
        // The re-read cleared stall is the pass's own: nothing to write.
        assert_eq!(f.resync.checkpoints(), before);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
    }

    #[tokio::test]
    async fn stall_still_at_the_bound_is_abandoned_after_the_re_read() {
        let f = checking().await;
        stalled_at_the_bound(&f).await;
        stored(&f, "m1", None, None).await;
        let second = stored(&f, "m2", None, None).await;
        f.classifier.push(transient());
        let (outcome, stall) = resume(&f, true).await.unwrap();
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(counts.unclassified, 2);
        assert!(given_up(AbandonCause::Stalled)(&stall), "{stall:?}");
        assert_eq!(f.classifier.requests().len(), 1);
        assert_eq!(category(&f, second), None);
    }

    #[tokio::test]
    async fn pending_abandon_keeps_its_detail_once_the_pause_is_over() {
        let f = checking().await;
        stalled_at_the_bound(&f).await;
        f.pause_classifier().await;
        let detail = f.deps.classifier.pause().unwrap().detail;
        assert!(detail.is_some());
        let id = stored(&f, "m1", None, None).await;
        // The classifier's pause ends during the listing; the stall is
        // still at the bound.
        let clock = f.clock.clone();
        *f.hooked.after_tagged.lock().unwrap() =
            Some(Box::new(move || clock.set(t0() + TimeDelta::hours(1))));
        let (outcome, stall) = resume(&f, true).await.unwrap();
        assert!(f.deps.classifier.pause().is_none());
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        assert_eq!(
            stall.abandon,
            Some(LabelAbandon {
                cause: AbandonCause::Stalled,
                detail,
            })
        );
        assert_eq!(category(&f, id), None);
    }

    #[tokio::test]
    async fn permanent_abandon_is_not_re_read() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(refused_for_good());
        // A re-read would fail the pass.
        let resync = f.resync.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            resync.fail_next(boom());
        }));
        let (outcome, stall) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Done(_)), "{outcome:?}");
        assert!(given_up(AbandonCause::Permanent)(&stall), "{stall:?}");
    }

    #[tokio::test]
    async fn failing_stall_re_read_fails_the_pass() {
        let f = checking().await;
        stalled_at_the_bound(&f).await;
        stored(&f, "m1", None, None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(transient());
        let resync = f.resync.clone();
        *f.hooked.on_fetch.lock().unwrap() = Some(Box::new(move || {
            resync.fail_next(boom());
        }));
        assert!(resume(&f, true).await.is_err());
        assert_eq!(f.resync.state(f.id()).label_abandoned, None);
    }

    // A failed label write counts once per run (#158): the mail is
    // marked, and a replay of it in a later pass writes nothing.

    /// Arms the failures of the `news` group's write and of its retry
    /// on `m2`.
    fn fail_news_on_m2(f: &Fixture) {
        f.provider.fail_on("set_tag_many news", failed());
        f.provider.fail_on("set_tag m2", failed());
    }

    /// First pass with `m1` (`work`) and `m2` (`news`), neither labelled:
    /// the end flush settles `news`, `m2`'s write failing, then `work`
    /// ends the pass. Returns `m2`.
    async fn news_failed_then_work_ended(f: &Fixture) -> MailId {
        started(f).await;
        stored(f, "m1", tagged("work"), None).await;
        let m2 = stored(f, "m2", tagged("news"), None).await;
        fail_news_on_m2(f);
        f.provider.fail_on("set_tag_many work", unavailable(None));
        let (outcome, _) = resume(f, false).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(
            first,
            LabelCounts {
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        m2
    }

    #[tokio::test]
    async fn replayed_failed_write_is_not_counted_again() {
        let f = checking().await;
        let m2 = news_failed_then_work_ended(&f).await;
        assert_eq!(f.resync.state(f.id()).label_failed, [m2]);

        fail_news_on_m2(&f);
        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn replayed_failed_write_is_not_written_again() {
        let f = checking().await;
        news_failed_then_work_ended(&f).await;
        let before = f.calls().len();

        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(box_label(&f, "m2"), None);
        let calls = f.calls().split_off(before);
        assert!(
            !calls
                .iter()
                .any(|c| c.starts_with("set_tag_many news") || c.starts_with("set_tag m2")),
            "{calls:?}"
        );
    }

    #[tokio::test]
    async fn replayed_failed_label_after_classification_is_skipped() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", None, None).await;
        f.classifier.push(answer("news"));
        f.provider.fail_on("set_tag m2", failed());
        f.provider.fail_on("set_tag_many work", unavailable(None));
        let (outcome, _) = resume(&f, true).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(
            first,
            LabelCounts {
                classified: 1,
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        let before = f.calls().len();

        let (outcome, _) = resume(&f, true).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                labeled: 1,
                ..LabelCounts::default()
            }
        );
        let calls = f.calls().split_off(before);
        assert!(!calls.iter().any(|c| c.contains("m2")), "{calls:?}");
        assert_eq!(f.classifier.requests().len(), 1);
    }

    #[tokio::test]
    async fn retry_ended_midway_skips_only_the_failed_rows() {
        let f = checking().await;
        started(&f).await;
        let m1 = stored(&f, "m1", tagged("news"), None).await;
        stored(&f, "m2", tagged("news"), None).await;
        stored(&f, "m3", tagged("news"), None).await;
        f.provider.fail_on("set_tag_many", failed());
        f.provider.fail_on("set_tag m1", failed());
        f.provider.fail_on("set_tag m2", unavailable(None));
        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(
            first,
            LabelCounts {
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        assert_eq!(f.resync.state(f.id()).label_failed, [m1]);

        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            batches(&f),
            ["set_tag_many news m1,m2,m3", "set_tag_many news m2,m3"]
        );
        assert_eq!(
            second,
            LabelCounts {
                labeled: 2,
                ..LabelCounts::default()
            }
        );
        assert_eq!(box_label(&f, "m1"), None);
    }

    #[tokio::test]
    async fn buffered_row_failing_on_replay_is_counted() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("news"), None).await;
        f.provider.fail_on("set_tag_many", unavailable(None));
        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(first, LabelCounts::default());
        assert!(f.resync.state(f.id()).label_failed.is_empty());

        // Dropped unwritten, not failed: its replay is written, and its
        // failure counted.
        f.provider.fail_on("set_tag_many", failed());
        f.provider.fail_on("set_tag m1", failed());
        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Done(second) = outcome else {
            panic!("not done: {outcome:?}");
        };
        assert_eq!(
            second,
            LabelCounts {
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
    }

    #[tokio::test]
    async fn failure_mark_is_stored_with_the_walked_mark() {
        let f = checking().await;
        let m2 = news_failed_then_work_ended(&f).await;
        let last = f.resync.written_checkpoints().pop().expect("a checkpoint");
        assert_eq!(last.walked, Some(Some(m2)));
        assert_eq!(last.failed, Some(vec![m2]));
    }

    #[tokio::test]
    async fn failure_mark_is_cleared_with_the_walked_mark() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        let m2 = news_failed_then_work_ended(&f).await;
        assert_eq!(f.resync.state(f.id()).label_failed, [m2]);

        // m3 is classified, m4 waits for the classifier cap: the cursor
        // reaches the walked mark.
        let classified = stored(&f, "m3", None, None).await;
        stored(&f, "m4", None, None).await;
        f.classifier.push(answer("news"));
        let (outcome, _) = resume(&f, true).await.unwrap();
        assert!(matches!(outcome, LabelOutcome::Continue(_)), "{outcome:?}");
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(classified));
        assert_eq!(state.label_walked, None);
        assert!(state.label_failed.is_empty(), "{:?}", state.label_failed);
    }

    #[tokio::test]
    async fn settled_failure_without_rewind_stores_no_mark() {
        let mut f = checking().await;
        f.deps.sync_policy.index_per_cycle = 1;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        stored(&f, "m2", None, None).await;
        stored(&f, "m3", None, None).await;
        f.provider.fail_on("set_tag_many", failed());
        f.provider.fail_on("set_tag m1", failed());
        f.classifier.push(answer("news"));
        let (outcome, _) = resume(&f, true).await.unwrap();
        let LabelOutcome::Continue(counts) = outcome else {
            panic!("not continued: {outcome:?}");
        };
        assert_eq!(
            counts,
            LabelCounts {
                labeled: 1,
                classified: 1,
                label_failed: 1,
                ..LabelCounts::default()
            }
        );
        let checkpoints = f.resync.written_checkpoints();
        assert!(!checkpoints.is_empty());
        assert!(
            checkpoints.iter().all(|c| c.failed.is_none()),
            "{checkpoints:?}"
        );
        assert!(f.resync.state(f.id()).label_failed.is_empty());
    }

    #[tokio::test]
    async fn failure_behind_the_cursor_is_not_kept() {
        let f = checking().await;
        started(&f).await;
        let m1 = stored(&f, "m1", tagged("news"), None).await;
        let m2 = stored(&f, "m2", tagged("work"), None).await;
        // `news` settles with m1's write failed, `work` ends the pass:
        // the cursor rewinds to just before m2, past m1.
        f.provider.fail_on("set_tag_many news", failed());
        f.provider.fail_on("set_tag m1", failed());
        f.provider.fail_on("set_tag_many work", unavailable(None));
        let (outcome, _) = resume(&f, false).await.unwrap();
        let LabelOutcome::Ended(_, first) = outcome else {
            panic!("not ended: {outcome:?}");
        };
        assert_eq!(first.label_failed, 1);
        let state = f.resync.state(f.id());
        assert_eq!(state.label_after, Some(m1));
        assert_eq!(state.label_walked, Some(m2));
        // The next pass resumes after m1: no replay of it to skip.
        assert!(state.label_failed.is_empty(), "{:?}", state.label_failed);
    }

    // A mail the provider always refuses for now.

    /// The blocked mail stored, as its id and its passes.
    fn blocked(f: &Fixture) -> Option<(MailId, u32)> {
        let blocked = f.resync.state(f.id()).label_blocked;
        blocked.map(|b| (b.mail, b.passes))
    }

    /// Runs a pass whose calls starting with each of `refused` are.
    async fn refused_pass(f: &Fixture, classify: bool, refused: &[&str]) -> LabelOutcome {
        for call in refused {
            f.provider.fail_on(call, unavailable(None));
        }
        resume(f, classify).await.unwrap().0
    }

    /// Runs passes `from` to the one before the last allowed, each ended
    /// by the refusal of `refused` and blocked at `at`.
    async fn blocked_passes(f: &Fixture, classify: bool, refused: &[&str], at: MailId, from: u32) {
        for pass in from..BLOCKED_PASSES {
            let outcome = refused_pass(f, classify, refused).await;
            assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
            assert_eq!(outcome.counts().label_failed, 0);
            assert_eq!(blocked(f), Some((at, pass)));
        }
    }

    fn done_counts(outcome: &LabelOutcome) -> (u64, u64) {
        let LabelOutcome::Done(counts) = outcome else {
            panic!("not done: {outcome:?}");
        };
        (counts.labeled, counts.label_failed)
    }

    #[test]
    fn five_blocked_passes_are_allowed() {
        assert_eq!(BLOCKED_PASSES, 5);
    }

    #[tokio::test]
    async fn a_mail_refused_at_every_pass_is_left_and_the_walk_goes_on() {
        capture_warnings();
        let f = checking().await;
        started(&f).await;
        let refused = stored(&f, "m1", tagged("news"), None).await;
        stored(&f, "m2", tagged("work"), None).await;
        blocked_passes(&f, false, &["set_tag_many news"], refused, 1).await;
        assert_eq!(box_label(&f, "m2"), None);

        let outcome = refused_pass(&f, false, &["set_tag_many news"]).await;
        assert_eq!(done_counts(&outcome), (1, 1));
        assert_eq!(box_label(&f, "m2").as_deref(), Some("work"));
        assert!(singles(&f).is_empty(), "{:?}", singles(&f));
        assert!(logs().contains("label_check_gave_up"), "{}", logs());
        assert!(!logs().contains("m1"), "no mail id in the log: {}", logs());
    }

    #[tokio::test]
    async fn a_group_refused_at_every_pass_loses_only_the_refused_mail() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", tagged("work"), None).await;
        let refused = stored(&f, "m2", tagged("work"), None).await;
        stored(&f, "m3", tagged("work"), None).await;
        // The group names no mail: its first one stands for it.
        refused_pass(&f, false, &["set_tag_many"]).await;
        assert_eq!(blocked(&f), Some((first, 1)));
        assert!(singles(&f).is_empty(), "{:?}", singles(&f));
        // Then the refused one is found, and counted from there.
        let calls = ["set_tag_many", "set_tag m2"];
        blocked_passes(&f, false, &calls, refused, 1).await;
        assert_eq!(box_label(&f, "m1").as_deref(), Some("work"));

        let outcome = refused_pass(&f, false, &calls).await;
        assert_eq!(done_counts(&outcome), (1, 1));
        assert_eq!(box_label(&f, "m2"), None);
        assert_eq!(box_label(&f, "m3").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn a_label_that_never_shows_does_not_hide_the_refused_mail() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        let refused = stored(&f, "m2", tagged("work"), None).await;
        let calls = ["set_tag_many", "set_tag m2"];
        refused_pass(&f, false, &["set_tag_many"]).await;
        for pass in 1..BLOCKED_PASSES {
            let outcome = refused_pass(&f, false, &calls).await;
            assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
            assert_eq!(blocked(&f), Some((refused, pass)));
            // Taken, but absent from the next listing: a folder without
            // keywords does that. It is in every group again.
            let taken = ProviderMailId::new("m1").unwrap();
            f.provider.set_tag(&taken, None).await.unwrap();
        }
        let outcome = refused_pass(&f, false, &calls).await;
        assert_eq!(done_counts(&outcome), (1, 1));
    }

    #[tokio::test]
    async fn a_mail_refused_once_is_not_left_for_the_one_before_it() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", tagged("work"), None).await;
        let second = stored(&f, "m2", tagged("work"), None).await;
        refused_pass(&f, false, &["set_tag_many"]).await;
        blocked_passes(&f, false, &["set_tag_many", "set_tag m1"], first, 2).await;
        // The first one is taken at last; the second is refused.
        let outcome = refused_pass(&f, false, &["set_tag_many", "set_tag m2"]).await;
        assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
        assert_eq!(outcome.counts().label_failed, 0);
        assert_eq!(blocked(&f), Some((second, 1)));
    }

    #[tokio::test]
    async fn a_provider_that_is_down_loses_one_mail_not_all() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", tagged("work"), None).await;
        let second = stored(&f, "m2", tagged("work"), None).await;
        stored(&f, "m3", tagged("work"), None).await;
        refused_pass(&f, false, &["set_tag_many"]).await;
        blocked_passes(&f, false, &["set_tag_many", "set_tag m1"], first, 2).await;

        let calls = ["set_tag_many", "set_tag m1", "set_tag m2"];
        let outcome = refused_pass(&f, false, &calls).await;
        assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
        assert_eq!(outcome.counts().label_failed, 1);
        assert_eq!(blocked(&f), Some((second, 1)));

        // Back up: the mail left is not written again in this run.
        let outcome = refused_pass(&f, false, &[]).await;
        assert_eq!(done_counts(&outcome), (2, 0));
        assert_eq!(box_label(&f, "m1"), None);
        assert_eq!(box_label(&f, "m3").as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn another_blocked_mail_starts_again_from_one() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", tagged("news"), None).await;
        let second = stored(&f, "m2", tagged("work"), None).await;
        blocked_passes(&f, false, &["set_tag_many news"], first, 1).await;
        let outcome = refused_pass(&f, false, &["set_tag_many work"]).await;
        assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
        assert_eq!(blocked(&f), Some((second, 1)));
    }

    #[tokio::test]
    async fn only_a_refusal_for_now_counts_as_a_blocked_pass() {
        let reconnect = || MailProviderError::Reconnect {
            detail: "token_expired".to_owned(),
            refused: None,
        };
        let later = || unavailable(Some(t0() + TimeDelta::hours(1)));
        for error in [&reconnect as &dyn Fn() -> MailProviderError, &later] {
            let f = checking().await;
            started(&f).await;
            stored(&f, "m1", tagged("work"), None).await;
            stored(&f, "m2", tagged("work"), None).await;
            // By the group, then by a mail alone.
            for _ in 0..=BLOCKED_PASSES {
                f.provider.fail_on("set_tag_many", error());
                let (outcome, _) = resume(&f, false).await.unwrap();
                assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
                f.provider.fail_on("set_tag_many", failed());
                f.provider.fail_on("set_tag m1", error());
                let (outcome, _) = resume(&f, false).await.unwrap();
                assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
            }
            assert_eq!(blocked(&f), None);
        }
    }

    #[tokio::test]
    async fn a_mail_never_given_is_left_and_the_next_one_classified() {
        let f = checking().await;
        started(&f).await;
        let first = stored(&f, "m1", None, None).await;
        let second = stored(&f, "m2", None, None).await;
        blocked_passes(&f, true, &["fetch m1"], first, 1).await;

        f.classifier.push(answer("work"));
        let outcome = refused_pass(&f, true, &["fetch m1"]).await;
        assert_eq!(done_counts(&outcome), (1, 1));
        assert_eq!(category(&f, first), None);
        assert_eq!(category(&f, second), tagged("work"));
    }

    #[tokio::test]
    async fn the_label_of_a_mail_just_classified_counts_with_its_fetch() {
        let f = checking().await;
        started(&f).await;
        let id = stored(&f, "m1", None, None).await;
        blocked_passes(&f, true, &["fetch m1"], id, 1).await;
        f.classifier.push(answer("work"));
        let outcome = refused_pass(&f, true, &["set_tag m1"]).await;
        assert_eq!(done_counts(&outcome), (0, 1));
        assert_eq!(category(&f, id), tagged("work"));
    }

    #[tokio::test]
    async fn a_mail_left_at_its_fetch_is_not_counted_again_when_replayed() {
        let f = checking().await;
        started(&f).await;
        stored(&f, "m1", tagged("work"), None).await;
        let never_given = stored(&f, "m2", None, None).await;
        blocked_passes(&f, true, &["fetch m2"], never_given, 1).await;
        // Left, then the label waiting before it ends the pass.
        let outcome = refused_pass(&f, true, &["fetch m2", "set_tag_many"]).await;
        assert!(matches!(outcome, LabelOutcome::Ended(..)), "{outcome:?}");
        assert_eq!(outcome.counts().label_failed, 1);
        let outcome = refused_pass(&f, true, &[]).await;
        assert_eq!(done_counts(&outcome), (1, 0));
    }
}
