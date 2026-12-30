//! Mail provider adapter over IMAP: Proton Mail through Proton Mail Bridge,
//! and any other IMAP mailbox.
//!
//! A mail is never deleted: `EXPUNGE` only takes it out of one of the
//! tool's labels on Bridge, and a move whose outcome is unknown is never
//! sent again.

mod auth_results;
mod connection;
mod error;
mod folders;
mod headers;
mod index;
mod login;
mod message;
mod nesting;
mod provider;
mod settings;
mod structure;
mod tags;
mod tls;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod provider_tests;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use domain::AccountId;
use ports::{
    Clock, CredentialsSink, MailConnector, MailProvider, MailProviderError, ProviderCredentials,
};
use tokio::sync::{Mutex, MutexGuard, Semaphore};

use crate::connection::{Dial, Network};
use crate::error::unavailable_until;
use crate::index::AccountIndex;
use crate::provider::{ImapProvider, WHOLE_BYTES};

pub use settings::{BadFingerprint, Fingerprint, ImapSettings, TlsMode};

/// How long Bridge must keep refusing the same credentials before they are
/// held to be wrong: it refuses an account it has not loaded yet the same
/// way.
const BRIDGE_REFUSAL_GRACE: TimeDelta = TimeDelta::minutes(10);

/// How many messages read whole are held at once: each takes tens of
/// megabytes, and nothing else bounds how many lists are asked for.
const WHOLE_READS: usize = 2;

/// When to try again after such a refusal.
const BRIDGE_REFUSAL_RETRY: TimeDelta = TimeDelta::minutes(1);

/// Opens IMAP mailboxes. Keeps, per account, what outlives one opening.
pub struct ImapConnector {
    dial: Arc<dyn Dial>,
    shared: Arc<Shared>,
}

/// What the providers of the connector share.
pub(crate) struct Shared {
    pub clock: Arc<dyn Clock>,
    /// The credentials Bridge refuses, and since when.
    refusals: Mutex<HashMap<AccountId, (ProviderCredentials, DateTime<Utc>)>>,
    indexes: Mutex<HashMap<AccountId, Arc<Mutex<AccountIndex>>>>,
    writes: Mutex<HashMap<AccountId, Arc<Writes>>>,
    /// How much of a message is read whole: [`WHOLE_BYTES`], less in a test.
    pub whole_bytes: usize,
    /// The turns to hold a message read whole, for every account.
    pub whole_reads: Arc<Semaphore>,
}

/// What the sessions of one account tell each other of their writes.
#[derive(Default)]
pub(crate) struct Writes {
    /// Held during a write: two sessions moving the same mail at once leave
    /// two copies on some servers, and none on Bridge.
    turn: Mutex<()>,
    /// How many writes were made: what was read before the last is old.
    done: AtomicU64,
}

impl Writes {
    pub(crate) async fn turn(&self) -> Turn<'_> {
        Turn {
            _held: self.turn.lock().await,
            done: &self.done,
        }
    }

    pub(crate) fn done(&self) -> u64 {
        self.done.load(Ordering::SeqCst)
    }
}

/// The right to write. Counts one write when it ends, even cut short.
pub(crate) struct Turn<'a> {
    _held: MutexGuard<'a, ()>,
    done: &'a AtomicU64,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.done.fetch_add(1, Ordering::SeqCst);
    }
}

impl ImapConnector {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self::with_dial(clock, Arc::new(Network))
    }

    pub(crate) fn with_dial(clock: Arc<dyn Clock>, dial: Arc<dyn Dial>) -> Self {
        Self {
            dial,
            shared: Arc::new(Shared {
                clock,
                refusals: Mutex::default(),
                indexes: Mutex::default(),
                writes: Mutex::default(),
                whole_bytes: WHOLE_BYTES,
                whole_reads: Arc::new(Semaphore::new(WHOLE_READS)),
            }),
        }
    }
}

#[cfg(test)]
impl ImapConnector {
    /// Before any mailbox is opened.
    pub(crate) fn with_whole_bytes(mut self, bytes: usize) -> Self {
        Arc::get_mut(&mut self.shared).unwrap().whole_bytes = bytes;
        self
    }
}

impl Shared {
    pub(crate) async fn index(&self, account: AccountId) -> Arc<Mutex<AccountIndex>> {
        self.indexes
            .lock()
            .await
            .entry(account)
            .or_default()
            .clone()
    }

    pub(crate) async fn writes(&self, account: AccountId) -> Arc<Writes> {
        self.writes.lock().await.entry(account).or_default().clone()
    }

    /// After a login that worked, or when the server is out of reach: a
    /// Bridge that stopped loads its accounts again.
    pub(crate) async fn forget_refusals(&self, account: AccountId) {
        self.refusals.lock().await.remove(&account);
    }

    /// What a login Bridge refused means, given how long it has.
    pub(crate) async fn refused_by_bridge(
        &self,
        account: AccountId,
        credentials: &ProviderCredentials,
    ) -> MailProviderError {
        let now = self.clock.now();
        let mut refusals = self.refusals.lock().await;
        let (refused, since) = refusals
            .entry(account)
            .or_insert_with(|| (credentials.clone(), now));
        if refused != credentials {
            (*refused, *since) = (credentials.clone(), now);
        }
        if now - *since < BRIDGE_REFUSAL_GRACE {
            return unavailable_until(
                "imap_bridge_login_refused",
                Some(now + BRIDGE_REFUSAL_RETRY),
            );
        }
        refusals.remove(&account);
        login_refused(credentials)
    }
}

pub(crate) fn login_refused(credentials: &ProviderCredentials) -> MailProviderError {
    MailProviderError::Reconnect {
        detail: "imap_login_refused".into(),
        refused: Some(credentials.clone()),
    }
}

#[async_trait]
impl MailConnector for ImapConnector {
    /// Reads the settings; no network call. The credentials never change
    /// by themselves, so the sink is not used.
    async fn open(
        &self,
        account: AccountId,
        credentials: ProviderCredentials,
        _sink: Arc<dyn CredentialsSink>,
    ) -> Result<Arc<dyn MailProvider>, MailProviderError> {
        let settings = ImapSettings::from_provider(&credentials)?;
        Ok(Arc::new(ImapProvider::new(
            account,
            settings,
            credentials,
            self.dial.clone(),
            self.shared.clone(),
        )))
    }
}

/// Shows nothing of the accounts.
impl fmt::Debug for ImapConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapConnector").finish_non_exhaustive()
    }
}
