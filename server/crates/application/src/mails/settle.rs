use domain::{Actor, AuditAction, AuditEntry, MailId, Resource};
use ports::RepositoryError;

use crate::Deps;

/// Says that nothing more is expected of conversations, up to some of their
/// mails: they are no longer to reply, nor waiting for a reply. Nothing
/// changes in their mailbox, so the dry-run mode has nothing to hold back.
pub struct SettleMails(Deps);

impl SettleMails {
    pub fn new(deps: Deps) -> Self {
        SettleMails(deps)
    }

    /// Returns the mails that changed, by id, the earlier ones of the
    /// conversations included: the ones to give back, with `settled` false, to
    /// undo. Audited as `settled` or `unsettled`, one entry for each mail of
    /// `ids` that changed.
    pub async fn execute(
        &self,
        ids: &[MailId],
        settled: bool,
        actor: &Actor,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let deps = &self.0;
        let action = if settled {
            AuditAction::Settled
        } else {
            AuditAction::Unsettled
        };
        let entry = AuditEntry::new(deps.clock.now(), actor, Resource::Mail, action);
        deps.corrections.settle(ids, settled, entry).await
    }
}
