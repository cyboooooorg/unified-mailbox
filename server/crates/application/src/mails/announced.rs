//! The mail repository that tells when a listed mail changed.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{
    AccountId, AiOutcome, AuditEntry, Category, MailId, MailUpdate, ProviderMailId, Stored, TagKey,
    ThreadId,
};
use ports::{
    ActionResult, Inserted, LabelRow, LabelTarget, LockState, MailConversation, MailRepository,
    NewMail, PendingMail, ReadTarget, ReconcileRow, RecordError, RepositoryError,
    StoredClassification, StoredUsage, SyncWaker,
};

/// Passes every call on to a repository, and wakes `waker` after each write
/// that changed what a list of mails shows: a use case that stores or
/// changes a mail has nothing to publish. What the lists do not show (a
/// retry, a provider id, the lock seen in the mailbox) wakes nobody.
pub struct AnnouncedMails {
    inner: Arc<dyn MailRepository>,
    waker: Arc<dyn SyncWaker>,
}

impl AnnouncedMails {
    pub fn new(inner: Arc<dyn MailRepository>, waker: Arc<dyn SyncWaker>) -> Self {
        AnnouncedMails { inner, waker }
    }
}

#[async_trait]
impl MailRepository for AnnouncedMails {
    async fn exists(
        &self,
        account: AccountId,
        id: &ProviderMailId,
    ) -> Result<bool, RepositoryError> {
        self.inner.exists(account, id).await
    }

    async fn known(
        &self,
        account: AccountId,
        ids: &[ProviderMailId],
    ) -> Result<HashSet<ProviderMailId>, RepositoryError> {
        self.inner.known(account, ids).await
    }

    async fn pending(
        &self,
        account: AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<PendingMail>, RepositoryError> {
        self.inner.pending(account, now).await
    }

    async fn pending_mail(&self, id: MailId) -> Result<Option<PendingMail>, RepositoryError> {
        self.inner.pending_mail(id).await
    }

    async fn insert(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Inserted, RepositoryError> {
        let result = self.inner.insert(mail, audit).await;
        if matches!(result, Ok(Inserted::Stored(_))) {
            self.waker.wake();
        }
        result
    }

    async fn insert_unless_muted(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Option<Inserted>, RepositoryError> {
        let result = self.inner.insert_unless_muted(mail, audit).await;
        if matches!(result, Ok(Some(Inserted::Stored(_)))) {
            self.waker.wake();
        }
        result
    }

    async fn conversation(&self, id: MailId) -> Result<Option<MailConversation>, RepositoryError> {
        self.inner.conversation(id).await
    }

    async fn is_muted(
        &self,
        account: AccountId,
        thread: &ThreadId,
    ) -> Result<bool, RepositoryError> {
        self.inner.is_muted(account, thread).await
    }

    async fn set_muted(
        &self,
        account: AccountId,
        thread: &ThreadId,
        muted: bool,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let result = self
            .inner
            .set_muted(account, thread, muted, at, audit)
            .await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn record_action(
        &self,
        id: MailId,
        result: ActionResult,
        audit: Option<AuditEntry>,
    ) -> Result<(), RecordError> {
        let result = self.inner.record_action(id, result, audit).await;
        if result.is_ok() {
            self.waker.wake();
        }
        result
    }

    async fn defer_action(
        &self,
        id: MailId,
        attempts: u32,
        retry_at: DateTime<Utc>,
    ) -> Result<(), RecordError> {
        self.inner.defer_action(id, attempts, retry_at).await
    }

    async fn lock_states(
        &self,
        account: AccountId,
        box_ids: &[ProviderMailId],
    ) -> Result<Vec<LockState>, RepositoryError> {
        self.inner.lock_states(account, box_ids).await
    }

    async fn lock_targets(&self, ids: &[MailId]) -> Result<Vec<LockState>, RepositoryError> {
        self.inner.lock_targets(ids).await
    }

    async fn set_locks(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<u64, RepositoryError> {
        let result = self.inner.set_locks(mails, locked, at).await;
        if matches!(result, Ok(changed) if changed > 0) {
            self.waker.wake();
        }
        result
    }

    async fn lock_sent(
        &self,
        id: MailId,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        self.inner.lock_sent(id, locked, at).await
    }

    async fn mirror_lock(
        &self,
        id: MailId,
        expected: (bool, bool),
        locked: bool,
        locked_remote: bool,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let shown = expected.0 != locked;
        let result = self
            .inner
            .mirror_lock(id, expected, locked, locked_remote, audit)
            .await;
        if shown && matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn lock_refused(&self, id: MailId, tries: u32) -> Result<(), RepositoryError> {
        self.inner.lock_refused(id, tries).await
    }

    async fn reconcile_rows(
        &self,
        account: AccountId,
        since: DateTime<Utc>,
        listed: &[ProviderMailId],
    ) -> Result<Vec<ReconcileRow>, RepositoryError> {
        self.inner.reconcile_rows(account, since, listed).await
    }

    async fn inventory_rows(
        &self,
        account: AccountId,
        after: Option<MailId>,
        limit: usize,
    ) -> Result<Vec<ReconcileRow>, RepositoryError> {
        self.inner.inventory_rows(account, after, limit).await
    }

    async fn reconcile(
        &self,
        id: MailId,
        expected: &Stored,
        update: &MailUpdate,
        reconcile_from: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let shown = update.location.is_some() || update.is_read.is_some() || update.gone.is_some();
        let result = self
            .inner
            .reconcile(id, expected, update, reconcile_from, at, audit)
            .await;
        if shown && matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn label_rows(
        &self,
        account: AccountId,
        since: Option<DateTime<Utc>>,
        after: Option<MailId>,
        up_to: MailId,
        limit: usize,
    ) -> Result<Vec<LabelRow>, RepositoryError> {
        self.inner
            .label_rows(account, since, after, up_to, limit)
            .await
    }

    async fn last_id(&self, account: AccountId) -> Result<Option<MailId>, RepositoryError> {
        self.inner.last_id(account).await
    }

    async fn read_targets(&self, ids: &[MailId]) -> Result<Vec<ReadTarget>, RepositoryError> {
        self.inner.read_targets(ids).await
    }

    async fn set_read(
        &self,
        id: MailId,
        read: bool,
        asked_at: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let result = self.inner.set_read(id, read, asked_at, at, audit).await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn label_target(&self, id: MailId) -> Result<Option<LabelTarget>, RepositoryError> {
        self.inner.label_target(id).await
    }

    async fn adopt_category(
        &self,
        id: MailId,
        expected: Option<Category>,
        key: TagKey,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let result = self.inner.adopt_category(id, expected, key, audit).await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn store_classification(
        &self,
        id: MailId,
        answer: StoredClassification,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let result = self.inner.store_classification(id, answer, audit).await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn remember_rejection(
        &self,
        id: MailId,
        outcome: AiOutcome,
        at: DateTime<Utc>,
        usage: Option<StoredUsage>,
    ) -> Result<bool, RepositoryError> {
        self.inner.remember_rejection(id, outcome, at, usage).await
    }

    async fn prune(
        &self,
        id: MailId,
        expected_gone_since: DateTime<Utc>,
        reconcile_from: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let result = self
            .inner
            .prune(id, expected_gone_since, reconcile_from, audit)
            .await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn repair_received_at(
        &self,
        id: MailId,
        received_at: DateTime<Utc>,
        floor: DateTime<Utc>,
        ceiling: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let result = self
            .inner
            .repair_received_at(id, received_at, floor, ceiling)
            .await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn mark_gone(
        &self,
        id: MailId,
        at: DateTime<Utc>,
        expected_locked: (bool, bool),
    ) -> Result<bool, RepositoryError> {
        let result = self.inner.mark_gone(id, at, expected_locked).await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::{
        ActionStatus, AuditAction, Location, MailMeta, MessageKey, PlannedAction, Resource,
    };
    use ports::RepositoryError;

    use super::*;
    use crate::testing::{InMemoryMails, RecordingWaker};

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, hour, 0, 0).unwrap()
    }

    fn new_mail(id: &str) -> NewMail {
        NewMail {
            meta: MailMeta {
                account: AccountId::new(1),
                provider_id: ProviderMailId::new(id).unwrap(),
                thread: None,
                received_at: at(1),
                sender: None,
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location: Location::Inbox,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            source: Location::Inbox,
            category: None,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: AiOutcome::NotAsked,
            ai_tried_at: None,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        }
    }

    fn entry() -> AuditEntry {
        AuditEntry::new(
            at(9),
            &domain::Actor::system(domain::SystemTask::Prune),
            Resource::Mail,
            AuditAction::Pruned,
        )
    }

    struct Setup {
        mails: AnnouncedMails,
        inner: Arc<InMemoryMails>,
        waker: Arc<RecordingWaker>,
        id: MailId,
        /// The mail as stored, for the compare-and-set writes.
        stored: Stored,
        account: AccountId,
    }

    /// A repository that holds one mail, stored before anyone listened.
    async fn holding(mail: NewMail) -> Setup {
        let inner = InMemoryMails::new();
        let waker = Arc::new(RecordingWaker::new());
        let stored = Stored {
            provider_id: mail.meta.provider_id.clone(),
            message_key: mail.message_key.clone(),
            location: mail.meta.location.clone(),
            is_read: mail.meta.is_read,
            received_at: mail.meta.received_at,
            gone_since: None,
        };
        let account = mail.meta.account;
        let Inserted::Stored(id) = inner.insert(mail, None).await.unwrap() else {
            panic!("not stored");
        };
        Setup {
            mails: AnnouncedMails::new(inner.clone(), waker.clone()),
            inner,
            waker,
            id,
            stored,
            account,
        }
    }

    async fn setup() -> Setup {
        holding(new_mail("m1")).await
    }

    #[tokio::test]
    async fn a_mail_stored_is_announced_once_and_a_known_one_is_not() {
        let s = setup().await;
        s.mails.insert(new_mail("m2"), None).await.unwrap();
        assert_eq!(s.waker.wakes(), 1);
        let again = s.mails.insert(new_mail("m2"), None).await.unwrap();
        assert!(matches!(again, Inserted::AlreadyKnown));
        s.inner.gone(s.account);
        s.mails.insert(new_mail("m3"), None).await.unwrap();
        assert_eq!(s.waker.wakes(), 1);
    }

    #[tokio::test]
    async fn the_result_of_an_action_is_announced_but_not_its_retry() {
        let mut mail = new_mail("m1");
        mail.action = Some(PlannedAction::Archive);
        mail.action_status = Some(ActionStatus::Pending);
        let s = holding(mail).await;
        s.mails.defer_action(s.id, 1, at(10)).await.unwrap();
        assert_eq!(s.waker.wakes(), 0);
        let result = || ActionResult {
            status: ActionStatus::Applied,
            location: Location::Archive,
            provider_id: s.stored.provider_id.clone(),
            review: None,
            at: at(9),
        };
        s.mails.record_action(s.id, result(), None).await.unwrap();
        assert_eq!(s.waker.wakes(), 1);
        let unknown = MailId::new(999);
        assert!(
            s.mails
                .record_action(unknown, result(), None)
                .await
                .is_err()
        );
        assert_eq!(s.waker.wakes(), 1);
    }

    #[tokio::test]
    async fn a_read_state_is_announced_when_it_changes() {
        let s = setup().await;
        for read in [true, true] {
            s.mails
                .set_read(s.id, read, at(9), at(9), entry())
                .await
                .unwrap();
            assert_eq!(s.waker.wakes(), 1);
        }
    }

    #[tokio::test]
    async fn a_lock_is_announced_when_ours_changes_not_when_only_the_mailbox_s_does() {
        let s = setup().await;
        let unlocked = (false, false);
        assert!(
            s.mails
                .mirror_lock(s.id, unlocked, false, true, None)
                .await
                .unwrap()
        );
        s.mails.lock_refused(s.id, 1).await.unwrap();
        assert_eq!(s.waker.wakes(), 0);
        assert!(
            s.mails
                .mirror_lock(s.id, (false, true), true, true, None)
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 1);
        // The row no longer reads as expected.
        assert!(
            !s.mails
                .mirror_lock(s.id, unlocked, true, true, None)
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 1);
    }

    #[tokio::test]
    async fn a_lock_set_from_here_is_announced_when_it_changes_a_mail() {
        let s = setup().await;
        for _ in 0..2 {
            s.mails
                .set_locks(vec![(s.id, entry())], true, at(9))
                .await
                .unwrap();
            assert_eq!(s.waker.wakes(), 1);
        }
        s.mails.lock_sent(s.id, true, at(9)).await.unwrap();
        assert_eq!(s.waker.wakes(), 1);
    }

    #[tokio::test]
    async fn a_reconciliation_is_announced_when_a_list_shows_its_change() {
        for update in [
            MailUpdate {
                location: Some(Location::Archive),
                ..MailUpdate::default()
            },
            MailUpdate {
                is_read: Some(true),
                ..MailUpdate::default()
            },
            MailUpdate {
                gone: Some(true),
                ..MailUpdate::default()
            },
        ] {
            let s = setup().await;
            assert!(
                s.mails
                    .reconcile(s.id, &s.stored, &update, at(8), at(9), None)
                    .await
                    .unwrap()
            );
            assert_eq!(s.waker.wakes(), 1, "{update:?}");
            // The row changed: the same expectation is now refused.
            let other = Stored {
                location: Location::Junk,
                ..s.stored.clone()
            };
            assert!(
                !s.mails
                    .reconcile(s.id, &other, &update, at(8), at(9), None)
                    .await
                    .unwrap()
            );
            assert_eq!(s.waker.wakes(), 1, "{update:?}");
        }
    }

    #[tokio::test]
    async fn an_id_or_a_key_alone_is_not_announced() {
        let s = setup().await;
        let update = MailUpdate {
            provider_id: Some(ProviderMailId::new("m1-moved").unwrap()),
            message_key: Some(MessageKey::new("<k1@example.test>").unwrap()),
            ..MailUpdate::default()
        };
        assert!(
            s.mails
                .reconcile(s.id, &s.stored, &update, at(8), at(9), None)
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 0);
    }

    #[tokio::test]
    async fn a_category_is_announced_when_it_is_written() {
        let work = TagKey::from_stored("work").unwrap();
        let s = setup().await;
        assert!(
            s.mails
                .adopt_category(s.id, None, work.clone(), None)
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 1);
        assert!(
            !s.mails
                .adopt_category(s.id, None, work.clone(), None)
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 1);

        let s = setup().await;
        let answer = || StoredClassification {
            category: Category::Tag(work.clone()),
            classification: None,
            classified_at: at(9),
            usage: None,
            ai_outcome: AiOutcome::Classified,
        };
        s.mails
            .remember_rejection(s.id, AiOutcome::Rejected, at(9), None)
            .await
            .unwrap();
        assert_eq!(s.waker.wakes(), 0);
        assert!(
            s.mails
                .store_classification(s.id, answer(), None)
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 1);
        assert!(
            !s.mails
                .store_classification(s.id, answer(), None)
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 1);
    }

    #[tokio::test]
    async fn a_mail_gone_then_pruned_is_announced_each_time() {
        let s = setup().await;
        assert!(
            s.mails
                .mark_gone(s.id, at(9), (false, false))
                .await
                .unwrap()
        );
        assert_eq!(s.waker.wakes(), 1);
        assert!(
            !s.mails
                .mark_gone(s.id, at(10), (false, false))
                .await
                .unwrap()
        );
        assert!(!s.mails.prune(s.id, at(10), at(11), entry()).await.unwrap());
        assert_eq!(s.waker.wakes(), 1);
        assert!(s.mails.prune(s.id, at(9), at(11), entry()).await.unwrap());
        assert_eq!(s.waker.wakes(), 2);
    }

    #[tokio::test]
    async fn a_repaired_date_is_announced() {
        let mut mail = new_mail("m1");
        mail.meta.received_at = Utc.with_ymd_and_hms(1970, 1, 1, 0, 0, 0).unwrap();
        let s = holding(mail).await;
        let floor = Utc.with_ymd_and_hms(1990, 1, 1, 0, 0, 0).unwrap();
        let repair = || s.mails.repair_received_at(s.id, at(8), floor, at(23));
        assert!(repair().await.unwrap());
        assert_eq!(s.waker.wakes(), 1);
        assert!(!repair().await.unwrap());
        assert_eq!(s.waker.wakes(), 1);
    }

    #[tokio::test]
    async fn a_failed_write_is_not_announced() {
        let s = setup().await;
        s.inner.fail_next(RepositoryError("storage down".into()));
        assert!(s.mails.insert(new_mail("m2"), None).await.is_err());
        assert_eq!(s.waker.wakes(), 0);
    }

    #[tokio::test]
    async fn an_insert_refused_by_a_mute_is_not_announced() {
        let s = setup().await;
        let mut mail = new_mail("m2");
        mail.meta.thread = Some(ThreadId::new("t1").unwrap());
        s.inner.mute(mail.meta.account, "t1", true);
        let refused = s.mails.insert_unless_muted(mail, None).await.unwrap();
        assert_eq!(refused, None);
        assert_eq!(s.waker.wakes(), 0);
    }

    #[tokio::test]
    async fn a_conversation_muted_or_unmuted_wakes_once_each() {
        let waker = Arc::new(RecordingWaker::new());
        let mails = AnnouncedMails::new(InMemoryMails::new(), waker.clone());
        let thread = ThreadId::new("t1").unwrap();
        for (muted, wakes) in [(true, 1), (true, 1), (false, 2), (false, 2)] {
            let actor = domain::Actor::system(domain::SystemTask::Sync);
            let entry = AuditEntry::new(at(9), &actor, Resource::Mail, AuditAction::Muted);
            let account = AccountId::new(1);
            let set = mails.set_muted(account, &thread, muted, at(9), entry);
            set.await.unwrap();
            assert_eq!(waker.wakes(), wakes);
        }
    }
}
