use domain::{AccountId, EmailAddress, ProviderMailId, TrustedSet};
use ports::RepositoryError;

use crate::Deps;

/// How much a sender is vouched for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    /// The sender matches a trusted pattern.
    pub trusted: bool,
    /// The mailbox itself vouches for the sender (see
    /// [`ports::KnownSenders`]).
    pub known: bool,
}

/// Tells whether a sender is trusted and whether it is known.
pub struct SenderStanding(Deps);

impl SenderStanding {
    pub fn new(deps: Deps) -> Self {
        SenderStanding(deps)
    }

    /// Reads the stored patterns on each call, so a pattern added through
    /// the API counts at once. `known` is always asked, even for a trusted
    /// sender: a trusted sender that fails DMARC is still not known.
    /// `exclude` is the mail being judged, left out of the known check.
    pub async fn execute(
        &self,
        sender: &EmailAddress,
        exclude: Option<(AccountId, &ProviderMailId)>,
    ) -> Result<Standing, RepositoryError> {
        let stored = self.0.trusted_senders.list().await?;
        let set = TrustedSet::new(
            self.0.trusted_config.iter().cloned(),
            stored.into_iter().map(|s| s.pattern),
        );
        let known = self.0.known_senders.is_known(sender, exclude).await?;
        Ok(Standing {
            trusted: set.matches(sender),
            known,
        })
    }
}
