//! The mail connectors available to the use cases, by provider kind.

use std::collections::HashMap;
use std::sync::Arc;

use domain::ProviderKind;
use ports::{MailConnector, OAuthConnector};

/// What `app` wires for one provider kind: the connector that opens its
/// mailboxes and, for OAuth providers, the one that connects an account.
#[derive(Clone)]
pub struct MailConnectorEntry {
    pub connector: Arc<dyn MailConnector>,
    pub oauth: Option<Arc<dyn OAuthConnector>>,
}

/// The connectors wired in this process. A kind with no entry is not
/// configured (for instance Gmail without a Google client).
#[derive(Clone, Default)]
pub struct MailConnectors(HashMap<ProviderKind, MailConnectorEntry>);

impl MailConnectors {
    pub fn with(mut self, kind: ProviderKind, entry: MailConnectorEntry) -> Self {
        self.0.insert(kind, entry);
        self
    }

    pub fn get(&self, kind: ProviderKind) -> Option<&MailConnectorEntry> {
        self.0.get(&kind)
    }

    /// The OAuth connector of a kind, `None` when the kind is not wired or
    /// connects without OAuth.
    pub fn oauth(&self, kind: ProviderKind) -> Option<Arc<dyn OAuthConnector>> {
        self.get(kind).and_then(|entry| entry.oauth.clone())
    }

    /// The kinds a new account can be connected to through OAuth, sorted
    /// by code.
    pub fn connectable(&self) -> Vec<ProviderKind> {
        let mut kinds: Vec<ProviderKind> = self
            .0
            .iter()
            .filter(|(_, entry)| entry.oauth.is_some())
            .map(|(kind, _)| *kind)
            .collect();
        kinds.sort_by_key(|kind| kind.as_code());
        kinds
    }
}
