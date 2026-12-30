//! The correction repository that tells when a listed mail changed.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::{AuditEntry, MailId, TagKey};
use ports::{CorrectionRepository, CorrectionSubject, RepositoryError, SyncWaker, TagCorrected};

/// As [`AnnouncedMails`](super::AnnouncedMails) does: wakes `waker` once a
/// correction is stored.
pub struct AnnouncedCorrections {
    inner: Arc<dyn CorrectionRepository>,
    waker: Arc<dyn SyncWaker>,
}

impl AnnouncedCorrections {
    pub fn new(inner: Arc<dyn CorrectionRepository>, waker: Arc<dyn SyncWaker>) -> Self {
        AnnouncedCorrections { inner, waker }
    }
}

#[async_trait]
impl CorrectionRepository for AnnouncedCorrections {
    async fn correction_subjects(
        &self,
        ids: &[MailId],
    ) -> Result<Vec<CorrectionSubject>, RepositoryError> {
        self.inner.correction_subjects(ids).await
    }

    async fn correct_tag(
        &self,
        id: MailId,
        tag: Option<&TagKey>,
        is_phishing: Option<bool>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<TagCorrected, RepositoryError> {
        let inner = &self.inner;
        let result = inner.correct_tag(id, tag, is_phishing, at, audit).await;
        if matches!(result, Ok(TagCorrected::Over(_))) {
            self.waker.wake();
        }
        result
    }

    async fn flag_phishing(
        &self,
        id: MailId,
        phishing: bool,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let result = self.inner.flag_phishing(id, phishing, audit).await;
        if matches!(result, Ok(true)) {
            self.waker.wake();
        }
        result
    }

    async fn confirm_spam(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        confirmed: bool,
        at: DateTime<Utc>,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let result = self.inner.confirm_spam(mails, confirmed, at).await;
        if matches!(&result, Ok(changed) if !changed.is_empty()) {
            self.waker.wake();
        }
        result
    }

    async fn leave_out(
        &self,
        ids: &[MailId],
        left_out: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let result = self.inner.leave_out(ids, left_out, audit).await;
        if matches!(&result, Ok(changed) if !changed.is_empty()) {
            self.waker.wake();
        }
        result
    }

    async fn settle(
        &self,
        ids: &[MailId],
        settled: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let result = self.inner.settle(ids, settled, audit).await;
        if matches!(&result, Ok(changed) if !changed.is_empty()) {
            self.waker.wake();
        }
        result
    }
}
