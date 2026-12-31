use std::sync::Arc;

use domain::{AccountId, Event, ProviderMailId};
use ports::{FetchedMail, MailProvider, StopSignal};

use crate::Deps;

/// How many mails are read for a code in one pass.
const READ_MAX: usize = 10;

/// Keeps the code of a mail just read, and tells the clients.
pub(crate) fn offer_code(deps: &Deps, mail: &FetchedMail) {
    if deps.codes.offer(mail, deps.clock.now()) {
        deps.events.publish(Event::CodesChanged);
    }
}

/// Reads the newest mails of the inbox for their codes only, while Claude's
/// pause keeps them from being processed.
pub(crate) struct ReadCodes(Deps);

impl ReadCodes {
    pub(crate) fn new(deps: Deps) -> Self {
        ReadCodes(deps)
    }

    /// `ids`: the mails that wait, the newest first. Each is read once, up
    /// to the first that is too old for a code. A mail that cannot be read
    /// ends it, for this pass: the pass itself meets the same error and
    /// deals with it.
    pub(crate) async fn execute(
        &self,
        account: AccountId,
        provider: &Arc<dyn MailProvider>,
        ids: &[ProviderMailId],
        stop: &dyn StopSignal,
    ) {
        let deps = &self.0;
        for id in ids.iter().take(READ_MAX) {
            // The ones behind it were read before, or are older.
            if stop.stopped() || deps.codes.was_read(account, id) {
                return;
            }
            let _slot = deps.sync.slots.acquire().await;
            let Ok(mail) = provider.fetch(id).await else {
                return;
            };
            deps.codes.read(account, id.clone());
            offer_code(deps, &mail);
            if mail.meta.received_at + super::CODE_TTL <= deps.clock.now() {
                return;
            }
        }
    }
}
