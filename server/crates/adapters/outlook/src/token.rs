//! Access tokens and the grants behind them, one slot per account, one
//! refresh at a time per account.
//!
//! Microsoft gives a new refresh token on each refresh. The slot holds the
//! current one and writes it back through the [`CredentialsSink`] it was
//! opened with. A failed write does not fail the call: the previous token
//! stays valid at Microsoft, so the value still stored keeps working after
//! a restart, and the next refresh writes again.
//!
//! Several passes share the slot of an account, opened with credentials
//! read at different moments: [`TokenCache::adopt`] tells an older value of
//! the same grant from a reconnection. Refresh tokens are compared by their
//! SHA-256.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use domain::AccountId;
use futures_util::future::join_all;
use ports::{CredentialsSink, MailProviderError, ProviderCredentials, Secret};
use sha2::{Digest, Sha256};

use crate::StoredCredentials;
use crate::error::unauthorized;
use crate::http::{Core, Replay};

/// How long before its expiry an access token is refreshed.
const REFRESH_MARGIN: TimeDelta = TimeDelta::seconds(60);

/// The longest lifetime trusted from the token endpoint; Microsoft gives
/// about one hour.
const MAX_LIFETIME_SECS: u64 = 24 * 60 * 60;

type RefreshHash = [u8; 32];

fn refresh_hash(refresh: &Secret) -> RefreshHash {
    Sha256::digest(refresh.expose().as_bytes()).into()
}

struct Access {
    token: Secret,
    expires_at: DateTime<Utc>,
}

/// What [`TokenCache::access`] hands out. No `Debug`: nothing in it is for
/// a log.
pub(crate) struct Granted {
    pub(crate) token: Secret,
    /// The credentials to name when `token` is refused for good: those of
    /// its grant, as last known to be in the database.
    pub(crate) stored: ProviderCredentials,
}

/// What an account's slot holds. No `Debug`: nothing in it is for a log.
struct Grant {
    current: StoredCredentials,
    /// The value last known to be in the database.
    stored: ProviderCredentials,
    /// The last store did not answer `Ok(true)`.
    unsaved: bool,
    /// Every refresh token this grant was opened with or rotated to.
    lineage: HashSet<RefreshHash>,
    /// The lineages of the grants a reconnection replaced in this slot.
    superseded: HashSet<RefreshHash>,
    access: Option<Access>,
    sink: Arc<dyn CredentialsSink>,
}

/// One slot per account, its async lock held across a refresh and its
/// store, so that concurrent callers wait for it instead of refreshing too.
type Slot = Arc<tokio::sync::Mutex<Option<Grant>>>;

/// The grants and access tokens of every account of a connector.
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

    /// Opens the slot of `account` with `credentials`, as just read from
    /// the database. No network call, but it waits for a refresh under way.
    ///
    /// - A token of the slot's lineage: the slot is kept, since it holds
    ///   the same grant or a later rotation of it. After a store that did
    ///   not succeed, `credentials` tell what the database holds.
    /// - A token of a grant this slot has already replaced: the slot is
    ///   kept too, since the caller read the database before the
    ///   reconnection. But only while the last store succeeded: otherwise
    ///   the slot may itself hold the older grant (opened after a restart,
    ///   it could not know the order), so `credentials` win and the slot
    ///   starts over from them.
    /// - Any other token is a reconnection: the slot starts over from it.
    pub(crate) async fn adopt(
        &self,
        account: AccountId,
        credentials: ProviderCredentials,
        sink: Arc<dyn CredentialsSink>,
    ) -> Result<(), MailProviderError> {
        let given = StoredCredentials::from_provider(&credentials)?;
        let hash = refresh_hash(&given.refresh_token);
        let slot = self.slot(account);
        let mut slot = slot.lock().await;
        let mut superseded = HashSet::new();
        if let Some(grant) = slot.as_mut() {
            if grant.lineage.contains(&hash) {
                if grant.unsaved {
                    grant.unsaved = refresh_hash(&grant.current.refresh_token) != hash;
                    grant.stored = credentials;
                }
                return Ok(());
            }
            if !grant.unsaved && grant.superseded.contains(&hash) {
                return Ok(());
            }
            superseded.extend(grant.superseded.drain());
            superseded.extend(grant.lineage.drain());
            superseded.remove(&hash);
        }
        *slot = Some(Grant {
            current: given,
            stored: credentials,
            unsaved: false,
            lineage: HashSet::from([hash]),
            superseded,
            access: None,
            sink,
        });
        Ok(())
    }

    /// A valid access token for `account`: the cached one, or a new one
    /// when none is cached or it expires within 60 s. Without a grant (never
    /// opened, forgotten or refused), a `Reconnect` that names no
    /// credentials: which ones failed is not known here.
    ///
    /// A refresh that ends in `Reconnect` empties the slot: the grant is
    /// dead at Microsoft, and the next [`Self::adopt`] starts from what the
    /// database holds. The error names the credentials last known to be
    /// stored. Any other failure keeps the grant.
    pub(crate) async fn access(&self, account: AccountId) -> Result<Granted, MailProviderError> {
        let slot = self.slot(account);
        let mut slot = slot.lock().await;
        let grant = slot.as_mut().ok_or_else(unauthorized)?;
        if let Some(access) = &grant.access
            && self.core.now() < access.expires_at - REFRESH_MARGIN
        {
            return Ok(Granted {
                token: access.token.clone(),
                stored: grant.stored.clone(),
            });
        }
        let config = self.core.config();
        // No `scope`: the grant keeps what the user consented to.
        let refreshed = self
            .core
            .token_request(
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", grant.current.refresh_token.expose()),
                    ("client_id", &config.client_id),
                    ("client_secret", config.client_secret.expose()),
                ],
                Replay::Safe,
            )
            .await;
        let response = match refreshed {
            Ok(response) => response,
            Err(error) => {
                let error = error.refusing(&grant.stored);
                if matches!(error, MailProviderError::Reconnect { .. }) {
                    *slot = None;
                }
                return Err(error);
            }
        };

        // From here to the store there is no `await`: a caller dropped
        // during the store leaves the new grant in the slot, unsaved.
        let lifetime = TimeDelta::seconds(
            i64::try_from(response.expires_in.min(MAX_LIFETIME_SECS)).unwrap_or(0),
        );
        let token = response.access_token;
        grant.access = Some(Access {
            token: token.clone(),
            expires_at: self.core.now() + lifetime,
        });
        if let Some(scope) = response.scope {
            grant.current.scope = scope;
        }
        if let Some(refresh) = response.refresh_token
            && !refresh.expose().is_empty()
            && refresh.expose() != grant.current.refresh_token.expose()
        {
            grant.lineage.insert(refresh_hash(&refresh));
            grant.current.refresh_token = refresh;
            grant.unsaved = true;
        }
        if grant.unsaved {
            grant.save(account).await;
        }
        Ok(Granted {
            token,
            stored: grant.stored.clone(),
        })
    }

    /// Drops the access token of `account` after Graph refused it (401),
    /// unless another caller already replaced it: `stale` is the token
    /// that was refused. The grant stays.
    pub(crate) async fn invalidate(&self, account: AccountId, stale: &Secret) {
        let slot = self.slot(account);
        let mut slot = slot.lock().await;
        if let Some(grant) = slot.as_mut() {
            grant
                .access
                .take_if(|access| access.token.expose() == stale.expose());
        }
    }

    /// Drops every grant whose lineage holds `refresh`, whatever the
    /// account: called when that grant is revoked. A provider still open on
    /// it gets `Reconnect`.
    ///
    /// The slots are visited side by side: the caller gives up after a
    /// while, and one held by another account's refresh must not keep the
    /// others from being reached.
    pub(crate) async fn forget(&self, refresh: &Secret) {
        let hash = refresh_hash(refresh);
        let slots: Vec<Slot> = self
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        join_all(slots.iter().map(|slot| async {
            let mut slot = slot.lock().await;
            slot.take_if(|grant| grant.lineage.contains(&hash));
        }))
        .await;
    }
}

impl Grant {
    /// Writes the current credentials over the last stored ones. The grant
    /// stays `unsaved` unless the sink says it wrote them.
    async fn save(&mut self, account: AccountId) {
        let new = self.current.to_provider();
        match self.sink.store(account, &self.stored, &new).await {
            Ok(true) => {
                self.stored = new;
                self.unsaved = false;
            }
            // A reconnection, a reconnect mark or a removal came first, or
            // an earlier store was written although it reported a failure.
            Ok(false) => tracing::debug!(
                account = account.get(),
                code = "outlook_credentials_not_stored",
                "the database holds other credentials"
            ),
            Err(_) => tracing::warn!(
                account = account.get(),
                code = "outlook_credentials_not_stored",
                "rotated credentials not stored, the next refresh tries again"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::{Mutex, Once};

    use application::testing::{FixedClock, RecordingSink};
    use ports::RepositoryError;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::http::tests::{config, now};

    fn account() -> AccountId {
        AccountId::new(1)
    }

    fn credentials(refresh: &str) -> ProviderCredentials {
        stored(refresh, "s1")
    }

    fn stored(refresh: &str, scope: &str) -> ProviderCredentials {
        StoredCredentials {
            refresh_token: Secret::new(refresh.into()),
            scope: scope.into(),
        }
        .to_provider()
    }

    /// What a sink records when `previous` is replaced by `new`.
    fn pair(previous: &str, new: &str) -> (String, String) {
        let text = |refresh| credentials(refresh).expose().to_owned();
        (text(previous), text(new))
    }

    // Logs: one global subscriber, installed before any test reaches a log
    // call (a scoped one would lose the callsites the other tests cached),
    // writing into a buffer per thread.
    thread_local! {
        static LOGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    #[derive(Clone, Copy)]
    struct ThreadLogs;

    impl std::io::Write for ThreadLogs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            LOGS.with(|logs| logs.borrow_mut().extend_from_slice(bytes));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn capture_logs() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_writer(|| ThreadLogs)
                .with_ansi(false)
                .with_env_filter("outlook=debug")
                .finish();
            tracing::subscriber::set_global_default(subscriber).unwrap();
        });
    }

    struct Env {
        server: MockServer,
        clock: Arc<FixedClock>,
        sink: Arc<RecordingSink>,
        cache: TokenCache,
    }

    async fn env() -> Env {
        capture_logs();
        let server = MockServer::start().await;
        let clock = Arc::new(FixedClock::new(now()));
        let core = Core::new(config(&server), clock.clone()).unwrap();
        Env {
            server,
            clock,
            sink: Arc::new(RecordingSink::new()),
            cache: TokenCache::new(Arc::new(core)),
        }
    }

    impl Env {
        /// The next refresh gives `access`, for an hour, and `refresh`.
        async fn answer(&self, access: &str, refresh: Option<&str>) {
            let mut body = json!({"access_token": access, "expires_in": 3600});
            if let Some(refresh) = refresh {
                body["refresh_token"] = refresh.into();
            }
            self.respond(ResponseTemplate::new(200).set_body_json(body))
                .await;
        }

        async fn respond(&self, response: ResponseTemplate) {
            Mock::given(method("POST"))
                .and(path("/v1.0/token"))
                .respond_with(response)
                .up_to_n_times(1)
                .mount(&self.server)
                .await;
        }

        async fn adopt(&self, refresh: &str) {
            self.cache
                .adopt(account(), credentials(refresh), self.sink.clone())
                .await
                .unwrap();
        }

        async fn access(&self) -> String {
            let granted = self.cache.access(account()).await.unwrap();
            granted.token.expose().to_owned()
        }

        async fn refused(&self) -> MailProviderError {
            let result = self.cache.access(account()).await;
            result.map(|_| ()).unwrap_err()
        }

        /// The access token expires: the next `access` refreshes.
        fn expire(&self) {
            self.clock.advance(TimeDelta::hours(1));
        }

        /// The refresh token of each token request, in order.
        async fn posted(&self) -> Vec<String> {
            self.forms()
                .await
                .into_iter()
                .map(|form| {
                    let token = form.into_iter().find(|(k, _)| k == "refresh_token");
                    token.unwrap().1
                })
                .collect()
        }

        async fn forms(&self) -> Vec<Vec<(String, String)>> {
            let requests = self.server.received_requests().await.unwrap();
            requests
                .iter()
                .map(|request| {
                    let body = std::str::from_utf8(&request.body).unwrap();
                    let url = reqwest::Url::parse(&format!("http://form/?{body}")).unwrap();
                    url.query_pairs().into_owned().collect()
                })
                .collect()
        }
    }

    #[tokio::test]
    async fn an_access_token_is_reused_until_a_minute_before_expiry() {
        let env = env().await;
        env.answer("at-1", None).await;
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;

        assert_eq!(env.access().await, "at-1");
        env.clock.advance(TimeDelta::seconds(3600 - 61));
        assert_eq!(env.access().await, "at-1");
        env.clock.advance(TimeDelta::seconds(1));
        assert_eq!(env.access().await, "at-2");
        assert_eq!(env.posted().await.len(), 2);
    }

    #[tokio::test]
    async fn an_absurd_lifetime_is_cut_to_a_day() {
        let env = env().await;
        env.respond(
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token": "at-1", "expires_in": u64::MAX})),
        )
        .await;
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;

        assert_eq!(env.access().await, "at-1");
        env.clock
            .advance(TimeDelta::hours(24) - TimeDelta::seconds(61));
        assert_eq!(env.access().await, "at-1");
        env.clock.advance(TimeDelta::seconds(1));
        assert_eq!(env.access().await, "at-2");
    }

    #[tokio::test]
    async fn a_refresh_posts_the_grant_without_a_scope() {
        let env = env().await;
        env.answer("at-1", None).await;
        env.adopt("rt-1").await;

        env.access().await;

        let mut form = env.forms().await.remove(0);
        form.sort();
        let expected = [
            ("client_id", "client-id-test"),
            ("client_secret", "cs-test-not-real"),
            ("grant_type", "refresh_token"),
            ("refresh_token", "rt-1"),
        ];
        assert_eq!(form, expected.map(|(k, v)| (k.to_owned(), v.to_owned())));
    }

    #[tokio::test]
    async fn a_new_refresh_token_is_stored_and_used_next() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;

        env.access().await;
        env.expire();
        env.access().await;

        assert_eq!(env.sink.calls(), [pair("rt-1", "rt-2")]);
        assert_eq!(env.sink.accounts(), [account()]);
        assert_eq!(env.posted().await, ["rt-1", "rt-2"]);
    }

    #[tokio::test]
    async fn the_granted_scope_replaces_the_stored_one() {
        let env = env().await;
        env.respond(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-1",
            "expires_in": 3600,
            "refresh_token": "rt-2",
            "scope": "s1 s2",
        })))
        .await;
        env.adopt("rt-1").await;

        env.access().await;

        let new = stored("rt-2", "s1 s2").expose().to_owned();
        assert_eq!(env.sink.calls(), [(pair("rt-1", "").0, new)]);
    }

    #[tokio::test]
    async fn the_same_refresh_token_is_not_stored() {
        let env = env().await;
        env.answer("at-1", Some("rt-1")).await;
        env.answer("at-2", None).await;
        // An empty token is no token: it must not replace the grant.
        env.answer("at-3", Some("")).await;
        env.answer("at-4", None).await;
        env.adopt("rt-1").await;

        for access in ["at-1", "at-2", "at-3", "at-4"] {
            assert_eq!(env.access().await, access);
            env.expire();
        }

        assert!(env.sink.calls().is_empty());
        assert_eq!(env.posted().await, ["rt-1"; 4]);
    }

    #[tokio::test]
    async fn a_failed_store_is_retried_against_the_stored_value() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", Some("rt-3")).await;
        env.adopt("rt-1").await;

        env.sink.fail_next();
        assert_eq!(env.access().await, "at-1");
        env.expire();
        env.access().await;

        assert_eq!(
            env.sink.calls(),
            [pair("rt-1", "rt-2"), pair("rt-1", "rt-3")]
        );
    }

    #[tokio::test]
    async fn a_failed_store_is_retried_when_the_token_stays() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", None).await;
        env.answer("at-3", None).await;
        env.adopt("rt-1").await;

        env.sink.fail_next();
        for _ in 0..3 {
            env.access().await;
            env.expire();
        }

        // The third refresh has nothing left to store.
        assert_eq!(env.sink.calls(), vec![pair("rt-1", "rt-2"); 2]);
    }

    #[tokio::test]
    async fn adopt_keeps_a_slot_of_the_same_lineage() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", Some("rt-3")).await;
        env.adopt("rt-1").await;
        env.access().await;

        // A pass that read the database just before the rotation.
        env.adopt("rt-1").await;
        assert_eq!(env.access().await, "at-1");
        assert_eq!(env.posted().await, ["rt-1"]);

        // Its older value does not become the stored one.
        env.expire();
        env.access().await;
        assert_eq!(env.posted().await, ["rt-1", "rt-2"]);
        assert_eq!(env.sink.calls()[1], pair("rt-2", "rt-3"));
    }

    #[tokio::test]
    async fn adopt_learns_what_the_database_holds() {
        for refused in [false, true] {
            let env = env().await;
            env.answer("at-1", Some("rt-2")).await;
            env.answer("at-2", Some("rt-3")).await;
            env.adopt("rt-1").await;
            if refused {
                env.sink.refuse_next();
            } else {
                env.sink.fail_next();
            }
            env.access().await;

            env.adopt("rt-2").await;
            assert_eq!(env.access().await, "at-1");
            env.expire();
            env.access().await;

            assert_eq!(
                env.sink.calls(),
                [pair("rt-1", "rt-2"), pair("rt-2", "rt-3")],
                "refused: {refused}"
            );
        }
    }

    #[tokio::test]
    async fn adopting_the_current_token_leaves_nothing_to_store() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;
        env.sink.fail_next();
        env.access().await;

        env.adopt("rt-2").await;
        env.expire();
        env.access().await;

        assert_eq!(env.sink.calls(), [pair("rt-1", "rt-2")]);
    }

    #[tokio::test]
    async fn adopt_resets_on_an_unrelated_token() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-9", Some("rt-10")).await;
        env.adopt("rt-1").await;
        env.access().await;

        env.adopt("rt-9").await;

        assert_eq!(env.access().await, "at-9");
        assert_eq!(env.posted().await, ["rt-1", "rt-9"]);
        assert_eq!(env.sink.calls()[1], pair("rt-9", "rt-10"));
    }

    #[tokio::test]
    async fn a_late_open_does_not_bring_back_a_replaced_grant() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-9", Some("rt-10")).await;
        env.answer("at-10", Some("rt-11")).await;
        env.adopt("rt-1").await;
        env.access().await;
        // The user reconnects.
        env.adopt("rt-9").await;
        env.access().await;

        // Passes that read the database before the reconnection.
        env.adopt("rt-1").await;
        env.adopt("rt-2").await;

        assert_eq!(env.access().await, "at-9");
        env.expire();
        env.access().await;
        assert_eq!(env.posted().await, ["rt-1", "rt-9", "rt-10"]);
        assert_eq!(env.sink.calls()[2], pair("rt-10", "rt-11"));

        // Two reconnections later, the first grant is still a replaced one.
        env.answer("at-20", None).await;
        env.adopt("rt-20").await;
        env.adopt("rt-1").await;
        assert_eq!(env.access().await, "at-20");
        assert_eq!(env.posted().await[3], "rt-20");
    }

    #[tokio::test]
    async fn a_superseded_grant_comes_back_when_the_store_is_refused() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-9", Some("rt-10")).await;
        // Opened after a restart: the slot never knew the older grant.
        env.adopt("rt-9").await;
        // A pass that read the database before the reconnection.
        env.adopt("rt-1").await;
        env.sink.refuse_next();
        assert_eq!(env.access().await, "at-1");

        env.adopt("rt-9").await;

        assert_eq!(env.access().await, "at-9");
        assert_eq!(env.posted().await, ["rt-1", "rt-9"]);
        assert_eq!(env.sink.calls()[1], pair("rt-9", "rt-10"));
    }

    #[tokio::test]
    async fn two_callers_share_one_refresh() {
        let env = env().await;
        for access in ["at-1", "at-2"] {
            env.respond(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token": access, "expires_in": 3600}))
                    .set_delay(std::time::Duration::from_millis(50)),
            )
            .await;
        }
        env.adopt("rt-1").await;

        let (a, b) = tokio::join!(env.access(), env.access());

        assert_eq!((a.as_str(), b.as_str()), ("at-1", "at-1"));
        assert_eq!(env.posted().await.len(), 1);
    }

    #[tokio::test]
    async fn accounts_do_not_share_a_token() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", Some("rt-c")).await;
        let other = AccountId::new(2);
        env.adopt("rt-1").await;
        env.cache
            .adopt(other, credentials("rt-b"), env.sink.clone())
            .await
            .unwrap();

        assert_eq!(env.access().await, "at-1");
        assert_eq!(
            env.cache.access(other).await.unwrap().token.expose(),
            "at-2"
        );
        assert_eq!(env.posted().await, ["rt-1", "rt-b"]);
        // Each rotated grant is stored for its own account.
        assert_eq!(env.sink.accounts(), [account(), other]);
        assert_eq!(
            env.sink.calls(),
            [pair("rt-1", "rt-2"), pair("rt-b", "rt-c")]
        );
    }

    /// Never answers its first call, then accepts like a [`RecordingSink`].
    #[derive(Default)]
    struct StuckOnce {
        entered: tokio::sync::Notify,
        calls: Mutex<Vec<(String, String)>>,
    }

    #[async_trait::async_trait]
    impl CredentialsSink for StuckOnce {
        async fn store(
            &self,
            _account: AccountId,
            previous: &ProviderCredentials,
            new: &ProviderCredentials,
        ) -> Result<bool, RepositoryError> {
            let first = {
                let mut calls = self.calls.lock().unwrap();
                calls.push((previous.expose().to_owned(), new.expose().to_owned()));
                calls.len() == 1
            };
            if first {
                self.entered.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(true)
        }
    }

    #[tokio::test]
    async fn a_caller_dropped_during_the_store_loses_nothing() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", Some("rt-3")).await;
        let sink = Arc::new(StuckOnce::default());
        env.cache
            .adopt(account(), credentials("rt-1"), sink.clone())
            .await
            .unwrap();

        tokio::select! {
            _ = env.cache.access(account()) => panic!("the store never answers"),
            () = sink.entered.notified() => {}
        }

        assert_eq!(env.access().await, "at-1");
        env.expire();
        assert_eq!(env.access().await, "at-2");
        assert_eq!(env.posted().await, ["rt-1", "rt-2"]);
        assert_eq!(
            *sink.calls.lock().unwrap(),
            [pair("rt-1", "rt-2"), pair("rt-1", "rt-3")]
        );
    }

    #[tokio::test]
    async fn a_caller_dropped_during_the_refresh_keeps_the_grant() {
        let env = env().await;
        env.respond(
            ResponseTemplate::new(200)
                .set_body_json(json!({
                    "access_token": "at-1", "expires_in": 3600, "refresh_token": "rt-2",
                }))
                .set_delay(std::time::Duration::from_secs(10)),
        )
        .await;
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;

        let sent = async {
            while env.posted().await.is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            _ = env.cache.access(account()) => panic!("the answer is delayed"),
            () = sent => {}
        }

        assert_eq!(env.access().await, "at-2");
        assert_eq!(env.posted().await, ["rt-1", "rt-1"]);
        assert!(env.sink.calls().is_empty());
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_grant() {
        let env = env().await;
        env.respond(
            ResponseTemplate::new(400).set_body_json(json!({"error": "temporary_problem"})),
        )
        .await;
        env.answer("at-1", None).await;
        env.adopt("rt-1").await;

        assert_eq!(
            env.refused().await,
            MailProviderError::Rejected {
                detail: "outlook_http_400_temporary_problem".into()
            }
        );
        assert_eq!(env.access().await, "at-1");
    }

    #[tokio::test]
    async fn an_outage_keeps_the_grant() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        // One refresh, given up after its three attempts.
        for _ in 0..3 {
            env.respond(ResponseTemplate::new(503)).await;
        }
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;
        env.access().await;
        env.expire();

        assert_eq!(
            env.refused().await,
            MailProviderError::Unavailable {
                detail: "outlook_http_503".into(),
                retry_at: None,
            }
        );

        assert_eq!(env.access().await, "at-2");
        assert_eq!(env.posted().await[1..], ["rt-2"; 4]);
    }

    #[tokio::test]
    async fn a_dead_grant_gives_way_to_the_stored_one() {
        let env = env().await;
        env.respond(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
            .await;
        env.answer("at-9", None).await;
        let reconnect = |detail: &str, refused| MailProviderError::Reconnect {
            detail: detail.into(),
            refused,
        };
        // Opened after a restart, then by a pass that read the database
        // before the reconnection.
        env.adopt("rt-9").await;
        env.adopt("rt-1").await;
        assert_eq!(
            env.refused().await,
            // The grant that failed, not the newer one also opened.
            reconnect("outlook_invalid_grant", Some(credentials("rt-1")))
        );
        // A caller still holding a provider does not ask Microsoft again,
        // and cannot tell which grant failed.
        assert_eq!(env.refused().await, reconnect("outlook_unauthorized", None));
        assert_eq!(env.posted().await, ["rt-1"]);

        env.adopt("rt-9").await;

        assert_eq!(env.access().await, "at-9");
        assert_eq!(env.posted().await, ["rt-1", "rt-9"]);
    }

    #[tokio::test]
    async fn a_refused_refresh_names_the_stored_credentials() {
        // Whether the rotated token was stored or not.
        for (fails, named) in [(false, "rt-2"), (true, "rt-1")] {
            let env = env().await;
            env.answer("at-1", Some("rt-2")).await;
            env.respond(
                ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})),
            )
            .await;
            env.adopt("rt-1").await;
            if fails {
                env.sink.fail_next();
            }
            env.access().await;
            env.expire();

            assert_eq!(
                env.refused().await,
                MailProviderError::Reconnect {
                    detail: "outlook_invalid_grant".into(),
                    refused: Some(credentials(named)),
                }
            );
            assert_eq!(env.posted().await, ["rt-1", "rt-2"]);
        }
    }

    #[tokio::test]
    async fn an_access_token_comes_with_the_stored_credentials() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;
        env.sink.fail_next();
        // Just refreshed, then cached: the database still holds `rt-1`.
        for _ in 0..2 {
            let granted = env.cache.access(account()).await.unwrap();
            assert_eq!(granted.token.expose(), "at-1");
            assert_eq!(granted.stored, credentials("rt-1"));
        }

        // The next refresh stores `rt-2`.
        env.expire();
        let granted = env.cache.access(account()).await.unwrap();
        assert_eq!(granted.stored, credentials("rt-2"));
    }

    #[tokio::test]
    async fn invalidate_drops_only_the_stale_access_token() {
        let env = env().await;
        env.answer("at-1", Some("rt-2")).await;
        env.answer("at-2", None).await;
        env.adopt("rt-1").await;
        let first = env.cache.access(account()).await.unwrap().token;

        env.cache.invalidate(account(), &first).await;
        assert_eq!(env.access().await, "at-2");
        // The grant was kept, with its rotated token.
        assert_eq!(env.posted().await, ["rt-1", "rt-2"]);

        // Another caller, refused with the same first token.
        env.cache.invalidate(account(), &first).await;
        assert_eq!(env.access().await, "at-2");
        assert_eq!(env.posted().await.len(), 2);
    }

    #[tokio::test]
    async fn a_forgotten_grant_asks_to_reconnect() {
        // Any token of the lineage: the one stored may be an older one.
        for token in ["rt-1", "rt-2"] {
            let env = env().await;
            env.answer("at-1", Some("rt-2")).await;
            env.adopt("rt-1").await;
            env.access().await;

            env.cache.forget(&Secret::new("rt-other".into())).await;
            assert_eq!(env.access().await, "at-1");

            env.cache.forget(&Secret::new(token.into())).await;
            assert_eq!(
                env.refused().await,
                MailProviderError::Reconnect {
                    detail: "outlook_unauthorized".into(),
                    refused: None,
                }
            );
            assert_eq!(env.posted().await.len(), 1);
        }
    }

    #[tokio::test]
    async fn a_busy_slot_does_not_delay_forgetting_the_others() {
        let env = env().await;
        env.adopt("rt-1").await;
        // Several, so that one is visited after the busy one whatever the
        // map's order.
        let others: Vec<AccountId> = (2..20).map(AccountId::new).collect();
        for &other in &others {
            env.cache
                .adopt(other, credentials("rt-b"), env.sink.clone())
                .await
                .unwrap();
        }
        let slot = env.cache.slot(account());
        let refreshing = slot.lock().await;

        let refresh = Secret::new("rt-b".into());
        let forget = env.cache.forget(&refresh);
        let waited = tokio::time::timeout(std::time::Duration::from_millis(50), forget).await;

        assert!(waited.is_err(), "the busy slot is waited for");
        for &other in &others {
            assert!(env.cache.slot(other).lock().await.is_none(), "{other:?}");
        }
        assert!(refreshing.is_some());
    }

    #[tokio::test]
    async fn unreadable_credentials_leave_the_slot() {
        let env = env().await;
        env.answer("at-1", None).await;
        env.adopt("rt-1").await;

        let bad = ProviderCredentials::new(Secret::new("not json".into()));
        let result = env
            .cache
            .adopt(account(), bad.clone(), env.sink.clone())
            .await;

        assert_eq!(
            result,
            Err(MailProviderError::Reconnect {
                detail: "outlook_credentials_unreadable".into(),
                refused: Some(bad),
            })
        );
        assert_eq!(env.access().await, "at-1");
    }

    #[tokio::test]
    async fn an_unsaved_grant_is_logged_as_a_code() {
        for (refused, level) in [(false, "WARN"), (true, "DEBUG")] {
            let env = env().await;
            env.answer("at-1", Some("rt-2")).await;
            env.adopt("rt-1").await;
            if refused {
                env.sink.refuse_next();
            } else {
                env.sink.fail_next();
            }
            LOGS.with(|logs| logs.borrow_mut().clear());
            env.access().await;

            let text = LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap());
            let line = text
                .lines()
                .find(|line| line.contains("outlook_credentials_not_stored"))
                .unwrap_or_else(|| panic!("no log line, refused: {refused}"));
            assert!(line.contains(level), "{line}");
            for secret in ["rt-1", "rt-2", "at-1", "cs-test"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }
}
