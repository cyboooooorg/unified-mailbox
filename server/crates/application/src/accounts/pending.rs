//! The OAuth authorizations that were started and not yet completed.

use std::fmt;
use std::sync::Mutex;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
#[cfg(test)]
use domain::SystemTask;
use domain::{AccountId, Actor, ProviderKind};
use ports::{Secret, SecretGenerator};
use sha2::{Digest, Sha256};

/// Random bytes of a `state` and of a `code_verifier`: 256 bits each.
const SECRET_BYTES: usize = 32;

/// What the callback needs to complete an authorization the server started.
/// `Debug` never prints the verifier.
#[derive(Clone)]
pub struct PendingAuthorization {
    pub provider: ProviderKind,
    pub code_verifier: Secret,
    /// The device that started it, captured at start.
    pub actor: Actor,
    /// The account being reconnected, when the flow reconnects one.
    pub reconnect: Option<AccountId>,
}

impl fmt::Debug for PendingAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAuthorization")
            .field("provider", &self.provider)
            .field("code_verifier", &"***")
            .field("actor", &self.actor)
            .field("reconnect", &self.reconnect)
            .finish()
    }
}

/// The values a new authorization hands out: the `state` to send to the
/// provider and the PKCE challenge of the stored verifier.
pub struct Started {
    pub state: Secret,
    pub code_challenge: String,
}

impl fmt::Debug for Started {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Started(..)")
    }
}

/// `base64url(sha256(verifier))` without padding: the PKCE `S256` challenge
/// (RFC 7636).
pub fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

type Entry = (String, DateTime<Utc>, PendingAuthorization);

/// Authorizations in flight, in memory only: a restart abandons them, the
/// user starts again. Entries live 10 minutes, at most 16 at a time; past
/// that the oldest is evicted.
#[derive(Default)]
pub struct PendingAuthorizations(Mutex<Vec<Entry>>);

impl fmt::Debug for PendingAuthorizations {
    /// Prints the entry count only: the keys are the plain `state`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAuthorizations")
            .field("entries", &self.0.lock().unwrap().len())
            .finish()
    }
}

impl PendingAuthorizations {
    /// How long an entry stays valid.
    pub const TTL: Duration = Duration::minutes(10);
    /// How many entries are kept.
    pub const CAPACITY: usize = 16;

    pub fn new() -> Self {
        Self::default()
    }

    /// Stores a new authorization and returns its `state` and challenge.
    /// Expired entries are purged, then the oldest is evicted if the store
    /// is full.
    pub fn start(
        &self,
        now: DateTime<Utc>,
        secrets: &dyn SecretGenerator,
        provider: ProviderKind,
        actor: Actor,
        reconnect: Option<AccountId>,
    ) -> Started {
        let state = random_secret(secrets);
        let verifier = random_secret(secrets);
        let challenge = code_challenge(verifier.expose());
        let mut entries = self.0.lock().unwrap();
        entries.retain(|(_, created, _)| now - *created <= Self::TTL);
        while entries.len() >= Self::CAPACITY {
            entries.remove(0);
        }
        entries.push((
            state.expose().to_owned(),
            now,
            PendingAuthorization {
                provider,
                code_verifier: verifier,
                actor,
                reconnect,
            },
        ));
        Started {
            state,
            code_challenge: challenge,
        }
    }

    /// Removes and returns the entry; `None` when unknown or expired.
    /// Expired entries are purged too.
    pub fn take(&self, now: DateTime<Utc>, state: &str) -> Option<PendingAuthorization> {
        let mut entries = self.0.lock().unwrap();
        entries.retain(|(_, created, _)| now - *created <= Self::TTL);
        // A plain comparison is enough: `state` is a lookup key, not a
        // secret checked against a known value, and 256 random bits cannot
        // be guessed from timing.
        let index = entries.iter().position(|(key, _, _)| key == state)?;
        Some(entries.remove(index).2)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

fn random_secret(secrets: &dyn SecretGenerator) -> Secret {
    let mut bytes = [0u8; SECRET_BYTES];
    secrets.fill(&mut bytes);
    Secret::new(URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::testing::SeqSecrets;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    }

    fn start(store: &PendingAuthorizations, now: DateTime<Utc>, secrets: &SeqSecrets) -> Started {
        store.start(
            now,
            secrets,
            ProviderKind::Gmail,
            Actor::system(SystemTask::Cli),
            None,
        )
    }

    #[test]
    fn challenge_matches_rfc7636() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn take_is_single_use() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        let started = store.start(
            t0(),
            &secrets,
            ProviderKind::Gmail,
            Actor::system(SystemTask::Cli),
            Some(AccountId::new(3)),
        );
        let taken = store.take(t0(), started.state.expose()).unwrap();
        assert_eq!(taken.provider, ProviderKind::Gmail);
        assert_eq!(taken.reconnect, Some(AccountId::new(3)));
        assert_eq!(
            started.code_challenge,
            code_challenge(taken.code_verifier.expose())
        );
        assert!(store.take(t0(), started.state.expose()).is_none());
        assert!(store.take(t0(), "unknown").is_none());
    }

    #[test]
    fn expired_after_ttl() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        let late = start(&store, t0(), &secrets);
        let edge = start(&store, t0(), &secrets);
        let ttl = PendingAuthorizations::TTL;
        assert!(store.take(t0() + ttl, edge.state.expose()).is_some());
        assert!(
            store
                .take(t0() + ttl + Duration::seconds(1), late.state.expose())
                .is_none()
        );
    }

    #[test]
    fn seventeenth_evicts_the_oldest() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        let states: Vec<_> = (0..17)
            .map(|i| start(&store, t0() + Duration::seconds(i), &secrets).state)
            .collect();
        let now = t0() + Duration::seconds(17);
        assert!(store.take(now, states[0].expose()).is_none());
        for state in &states[1..] {
            assert!(store.take(now, state.expose()).is_some());
        }
    }

    #[test]
    fn expired_entries_are_purged_on_start() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        for _ in 0..16 {
            start(&store, t0(), &secrets);
        }
        assert_eq!(store.len(), 16);
        start(
            &store,
            t0() + PendingAuthorizations::TTL + Duration::seconds(1),
            &secrets,
        );
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn expired_entries_are_purged_on_take() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        start(&store, t0(), &secrets);
        start(&store, t0(), &secrets);
        let late = t0() + PendingAuthorizations::TTL + Duration::seconds(1);
        assert!(store.take(late, "unknown").is_none());
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn state_and_verifier_are_32_bytes_base64url() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        let started = start(&store, t0(), &secrets);
        let pending = store.take(t0(), started.state.expose()).unwrap();
        let (state, verifier) = (started.state.expose(), pending.code_verifier.expose());
        for value in [state, verifier] {
            assert_eq!(value.len(), 43);
            assert!(
                value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            );
        }
        assert_ne!(state, verifier);
    }

    #[test]
    fn debug_hides_the_verifier_and_the_state() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        let started = start(&store, t0(), &secrets);
        let state = started.state.expose().to_owned();
        let pending = store.take(t0(), &state).unwrap();
        let shown = format!("{pending:?} {started:?} {store:?}");
        assert!(!shown.contains(&state));
        assert!(!shown.contains(pending.code_verifier.expose()));
    }

    #[test]
    fn store_debug_hides_a_stored_state() {
        let store = PendingAuthorizations::new();
        let secrets = SeqSecrets::new();
        let started = start(&store, t0(), &secrets);
        let shown = format!("{store:?}");
        assert!(!shown.contains(started.state.expose()));
    }
}
