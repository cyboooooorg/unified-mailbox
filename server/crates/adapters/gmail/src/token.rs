//! Access tokens, cached per account and refreshed shortly before they
//! expire, one refresh at a time per account.
//!
//! A cached token is served only for the refresh token it came from (kept
//! as a SHA-256, never in clear): an account id reused for another grant,
//! or credentials replaced on reconnection, get a token of their own.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use domain::AccountId;
use ports::{MailProviderError, Secret};
use sha2::{Digest, Sha256};

use crate::http::Core;

/// How long before its expiry a token is refreshed.
const REFRESH_MARGIN: TimeDelta = TimeDelta::seconds(60);

/// The longest lifetime trusted from the token endpoint; Google gives one
/// hour.
const MAX_LIFETIME_SECS: u64 = 24 * 60 * 60;

struct Cached {
    access: Secret,
    expires_at: DateTime<Utc>,
    /// SHA-256 of the refresh token the access token was obtained with.
    refresh_hash: RefreshHash,
}

type RefreshHash = [u8; 32];

fn refresh_hash(refresh: &Secret) -> RefreshHash {
    Sha256::digest(refresh.expose().as_bytes()).into()
}

/// One slot per account, its async lock held across a refresh so that
/// concurrent callers wait for it instead of refreshing too.
type Slot = Arc<tokio::sync::Mutex<Option<Cached>>>;

/// The access tokens of every account of a connector.
pub(crate) struct TokenCache {
    core: Arc<Core>,
    slots: std::sync::Mutex<HashMap<AccountId, Slot>>,
}

impl TokenCache {
    pub(crate) fn new(core: Arc<Core>) -> Self {
        Self {
            core,
            slots: std::sync::Mutex::new(HashMap::new()),
        }
    }

    fn slot(&self, account: AccountId) -> Slot {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        slots.entry(account).or_default().clone()
    }

    /// A valid access token for `account`: the cached one, or a new one
    /// from `refresh` when none is cached, it expires within 60 s or it
    /// came from another refresh token.
    pub(crate) async fn access(
        &self,
        account: AccountId,
        refresh: &Secret,
    ) -> Result<Secret, MailProviderError> {
        let hash = refresh_hash(refresh);
        let slot = self.slot(account);
        let mut cached = slot.lock().await;
        if let Some(token) = cached.as_ref()
            && token.refresh_hash == hash
            && self.core.now() < token.expires_at - REFRESH_MARGIN
        {
            return Ok(token.access.clone());
        }
        let config = self.core.config();
        let response = self
            .core
            .token_request(
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh.expose()),
                    ("client_id", &config.client_id),
                    ("client_secret", config.client_secret.expose()),
                ],
                true,
            )
            .await?;
        let lifetime = TimeDelta::seconds(
            i64::try_from(response.expires_in.min(MAX_LIFETIME_SECS)).unwrap_or(0),
        );
        let access = response.access_token;
        *cached = Some(Cached {
            access: access.clone(),
            expires_at: self.core.now() + lifetime,
            refresh_hash: hash,
        });
        Ok(access)
    }

    /// Drops the cached token of `account` after Gmail refused it (401),
    /// unless another caller already replaced it: `stale` is the token
    /// that was refused.
    pub(crate) async fn invalidate(&self, account: AccountId, stale: &Secret) {
        let slot = self.slot(account);
        let mut cached = slot.lock().await;
        if cached
            .as_ref()
            .is_some_and(|token| token.access.expose() == stale.expose())
        {
            *cached = None;
        }
    }

    /// Drops every cached token obtained with `refresh`, whatever the
    /// account: called when that grant is revoked.
    pub(crate) async fn forget(&self, refresh: &Secret) {
        let hash = refresh_hash(refresh);
        let slots: Vec<Slot> = self
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for slot in slots {
            let mut cached = slot.lock().await;
            if cached.as_ref().is_some_and(|t| t.refresh_hash == hash) {
                *cached = None;
            }
        }
    }
}
