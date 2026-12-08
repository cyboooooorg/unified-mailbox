//! Account use cases: connecting, reconnecting and removing mailboxes.
//!
//! - [`PendingAuthorizations`]: the in-memory store of OAuth authorizations
//!   started and not yet completed, keyed by `state`, with PKCE.
//! - [`ListAccounts`]: the accounts and the providers a new one may use.
//! - [`StartConnect`], [`StartReconnect`]: start an authorization and
//!   return the provider's URL.
//! - [`FinishConnect`]: complete it from the provider's callback.

mod finish_connect;
mod list_accounts;
mod pending;
mod start_connect;

pub use finish_connect::*;
pub use list_accounts::*;
pub use pending::*;
pub use start_connect::*;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{TimeZone, Utc};
    use domain::{
        AccountId, Actor, AuditAction, ConnectOutcome, DeviceId, DeviceName, EmailAddress, Event,
        ProviderKind, Resource,
    };
    use ports::{
        AccountRepository, ConnectedAccount, MailProviderError, ProviderCredentials,
        RepositoryError, Secret,
    };

    use super::*;
    use crate::Deps;
    use crate::mail::{MailConnectorEntry, MailConnectors};
    use crate::testing::{
        FakeMailConnector, FakeMailProvider, FakeOAuthConnector, FakeSleeper, FixedClock,
        InMemoryAccounts, InMemoryAudit, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders,
        InMemorySettings, InMemoryTags, InMemoryTrustedSenders, RecordingBus, SeqSecrets,
        SleepMode,
    };

    struct Fixture {
        deps: Deps,
        accounts: Arc<InMemoryAccounts>,
        oauth: Arc<FakeOAuthConnector>,
        bus: Arc<RecordingBus>,
    }

    fn deps(
        mail: MailConnectors,
        accounts: Arc<InMemoryAccounts>,
        bus: Arc<RecordingBus>,
        sleep: SleepMode,
    ) -> Deps {
        Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(
                Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap(),
            )),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: Arc::new(InMemoryJobs::new()),
            events: bus,
            settings: Arc::new(InMemorySettings::new()),
            tags: Arc::new(InMemoryTags::new()),
            archive_tags: Default::default(),
            job_ends: Arc::new(crate::UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: crate::testing::idle_gate(),
            classifier_spend: Arc::new(crate::testing::InMemoryClassifierSpend::new()),
            mail,
            accounts,
            pending: Arc::new(PendingAuthorizations::new()),
            sleeper: FakeSleeper::new(sleep),
        }
    }

    fn entry(oauth: Option<Arc<FakeOAuthConnector>>) -> MailConnectorEntry {
        MailConnectorEntry {
            connector: Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
            oauth: oauth.map(|o| o as Arc<dyn ports::OAuthConnector>),
        }
    }

    fn fixture_with(sleep: SleepMode) -> Fixture {
        let accounts = InMemoryAccounts::new();
        let oauth = FakeOAuthConnector::new();
        let bus = Arc::new(RecordingBus::new());
        let mail = MailConnectors::default().with(ProviderKind::Gmail, entry(Some(oauth.clone())));
        Fixture {
            deps: deps(mail, accounts.clone(), bus.clone(), sleep),
            accounts,
            oauth,
            bus,
        }
    }

    fn fixture() -> Fixture {
        fixture_with(SleepMode::Never)
    }

    fn actor() -> Actor {
        Actor::device(DeviceId::new(7), &DeviceName::new("Test phone").unwrap())
    }

    fn email(raw: &str) -> EmailAddress {
        EmailAddress::parse(raw).unwrap()
    }

    fn grant(address: &str, token: &str) -> Result<ConnectedAccount, MailProviderError> {
        Ok(ConnectedAccount {
            email: email(address),
            credentials: ProviderCredentials::new(Secret::new(token.to_owned())),
        })
    }

    /// The `state` and `code_challenge` the fake's URL echoes.
    fn url_params(url: &AuthorizeUrl) -> (String, String) {
        let query = url.0.split_once('?').unwrap().1;
        let mut state = None;
        let mut challenge = None;
        for pair in query.split('&') {
            match pair.split_once('=').unwrap() {
                ("state", v) => state = Some(v.to_owned()),
                ("code_challenge", v) => challenge = Some(v.to_owned()),
                _ => {}
            }
        }
        (state.unwrap(), challenge.unwrap())
    }

    fn callback(state: Option<&str>, code: Option<&str>, error: Option<&str>) -> CallbackParams {
        CallbackParams {
            state: state.map(str::to_owned),
            code: code.map(str::to_owned),
            error: error.map(str::to_owned),
        }
    }

    fn changed(f: &Fixture) -> usize {
        f.bus
            .events()
            .iter()
            .filter(|e| matches!(e, Event::AccountsChanged))
            .count()
    }

    impl Fixture {
        /// Starts a connection and returns its `state`.
        async fn start(&self) -> String {
            let url = StartConnect::new(self.deps.clone())
                .execute(ProviderKind::Gmail, &actor())
                .await
                .unwrap();
            url_params(&url).0
        }

        async fn start_reconnect(&self, id: AccountId) -> String {
            let url = StartReconnect::new(self.deps.clone())
                .execute(id, &actor())
                .await
                .unwrap();
            url_params(&url).0
        }

        async fn finish(&self, params: CallbackParams) -> Result<ConnectOutcome, RepositoryError> {
            FinishConnect::new(self.deps.clone())
                .execute(ProviderKind::Gmail, params)
                .await
        }

        async fn finish_code(&self, state: &str) -> ConnectOutcome {
            self.finish(callback(Some(state), Some("auth-code"), None))
                .await
                .unwrap()
        }

        /// Connects `address` with `token` and returns its id.
        async fn connect(&self, address: &str, token: &str) -> AccountId {
            let state = self.start().await;
            self.oauth.push_exchange(grant(address, token));
            assert_eq!(self.finish_code(&state).await, ConnectOutcome::Connected);
            self.accounts
                .find_by_email(ProviderKind::Gmail, &email(address))
                .await
                .unwrap()
                .unwrap()
        }

        async fn begin_removal(&self, id: AccountId) {
            let audit = domain::AuditEntry::new(
                self.deps.clock.now(),
                &actor(),
                Resource::Account,
                AuditAction::Removed,
            );
            assert!(
                self.accounts
                    .begin_removal(id, self.deps.clock.now(), audit)
                    .await
                    .unwrap()
            );
        }
    }

    // ListAccounts

    #[tokio::test]
    async fn list_hides_removing_and_reports_connectable() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let bob = f.connect("bob@example.com", "token-b").await;
        f.begin_removal(bob).await;
        let list = ListAccounts::new(f.deps.clone()).execute().await.unwrap();
        let ids: Vec<_> = list.accounts.iter().map(|a| a.id).collect();
        assert_eq!(ids, [alice]);
        assert_eq!(list.connectable, [ProviderKind::Gmail]);

        let bare = deps(
            MailConnectors::default().with(ProviderKind::Gmail, entry(None)),
            InMemoryAccounts::new(),
            Arc::new(RecordingBus::new()),
            SleepMode::Never,
        );
        let list = ListAccounts::new(bare).execute().await.unwrap();
        assert!(list.connectable.is_empty());
    }

    #[tokio::test]
    async fn list_sorts_connectable_by_code() {
        let mail = MailConnectors::default()
            .with(
                ProviderKind::Outlook,
                entry(Some(FakeOAuthConnector::new())),
            )
            .with(ProviderKind::Imap, entry(None))
            .with(ProviderKind::Gmail, entry(Some(FakeOAuthConnector::new())));
        let d = deps(
            mail,
            InMemoryAccounts::new(),
            Arc::new(RecordingBus::new()),
            SleepMode::Never,
        );
        let list = ListAccounts::new(d).execute().await.unwrap();
        assert_eq!(
            list.connectable,
            [ProviderKind::Gmail, ProviderKind::Outlook]
        );
    }

    #[tokio::test]
    async fn list_storage_error_is_err() {
        let f = fixture();
        f.accounts.fail_next(RepositoryError("down".into()));
        assert!(ListAccounts::new(f.deps.clone()).execute().await.is_err());
    }

    // StartConnect, StartReconnect

    #[tokio::test]
    async fn start_connect_unconfigured() {
        let f = fixture();
        for provider in [ProviderKind::Outlook, ProviderKind::Imap] {
            assert!(matches!(
                StartConnect::new(f.deps.clone())
                    .execute(provider, &actor())
                    .await,
                Err(ConnectError::ProviderNotConfigured)
            ));
        }
        let bare = deps(
            MailConnectors::default().with(ProviderKind::Gmail, entry(None)),
            InMemoryAccounts::new(),
            Arc::new(RecordingBus::new()),
            SleepMode::Never,
        );
        assert!(matches!(
            StartConnect::new(bare)
                .execute(ProviderKind::Gmail, &actor())
                .await,
            Err(ConnectError::ProviderNotConfigured)
        ));
    }

    #[tokio::test]
    async fn start_reconnect_unknown() {
        let f = fixture();
        assert!(matches!(
            StartReconnect::new(f.deps.clone())
                .execute(AccountId::new(42), &actor())
                .await,
            Err(ConnectError::NotFound)
        ));
    }

    #[tokio::test]
    async fn start_reconnect_removing() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        f.begin_removal(alice).await;
        assert!(matches!(
            StartReconnect::new(f.deps.clone())
                .execute(alice, &actor())
                .await,
            Err(ConnectError::NotFound)
        ));
    }

    #[tokio::test]
    async fn start_reconnect_connected_account_is_allowed() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let state = f.start_reconnect(alice).await;
        let pending = f.deps.pending.take(f.deps.clock.now(), &state).unwrap();
        assert_eq!(pending.reconnect, Some(alice));
        assert_eq!(pending.provider, ProviderKind::Gmail);
        assert_eq!(pending.actor, actor());
    }

    #[tokio::test]
    async fn start_reconnect_of_an_unconfigured_provider() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let mut d = f.deps.clone();
        d.mail = MailConnectors::default().with(ProviderKind::Gmail, entry(None));
        assert!(matches!(
            StartReconnect::new(d).execute(alice, &actor()).await,
            Err(ConnectError::ProviderNotConfigured)
        ));
    }

    #[tokio::test]
    async fn start_reconnect_storage_error_is_err() {
        let f = fixture();
        f.accounts.fail_next(RepositoryError("down".into()));
        assert!(matches!(
            StartReconnect::new(f.deps.clone())
                .execute(AccountId::new(1), &actor())
                .await,
            Err(ConnectError::Repository(_))
        ));
    }

    #[tokio::test]
    async fn start_url_carries_state_and_s256_challenge() {
        let f = fixture();
        let url = StartConnect::new(f.deps.clone())
            .execute(ProviderKind::Gmail, &actor())
            .await
            .unwrap();
        let (state, challenge) = url_params(&url);
        f.oauth.push_exchange(grant("alice@example.com", "token-a"));
        f.finish_code(&state).await;
        let exchanges = f.oauth.exchanges();
        assert_eq!(exchanges.len(), 1);
        assert_eq!(exchanges[0].0, "auth-code");
        assert_eq!(challenge, code_challenge(&exchanges[0].1));
    }

    // FinishConnect: the state

    #[tokio::test]
    async fn finish_without_state_is_expired() {
        let f = fixture();
        f.start().await;
        let outcome = f.finish(callback(None, Some("auth-code"), None)).await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Expired);
        assert!(f.oauth.exchanges().is_empty());
    }

    #[tokio::test]
    async fn finish_with_unknown_state_is_expired() {
        let f = fixture();
        f.start().await;
        let outcome = f
            .finish(callback(Some("unknown-state"), Some("auth-code"), None))
            .await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Expired);
        assert!(f.oauth.exchanges().is_empty());
    }

    #[tokio::test]
    async fn finish_with_the_state_of_another_provider_is_expired() {
        let f = fixture();
        let state = f.start().await;
        let outcome = FinishConnect::new(f.deps.clone())
            .execute(
                ProviderKind::Outlook,
                callback(Some(&state), Some("auth-code"), None),
            )
            .await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Expired);
        assert!(f.oauth.exchanges().is_empty());
    }

    #[tokio::test]
    async fn finish_after_the_ttl_is_expired() {
        let f = fixture();
        let state = f.start().await;
        let late = FixedClock::new(
            f.deps.clock.now() + PendingAuthorizations::TTL + chrono::Duration::seconds(1),
        );
        let mut d = f.deps.clone();
        d.clock = Arc::new(late);
        let outcome = FinishConnect::new(d)
            .execute(
                ProviderKind::Gmail,
                callback(Some(&state), Some("auth-code"), None),
            )
            .await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Expired);
        assert!(f.oauth.exchanges().is_empty());
    }

    #[tokio::test]
    async fn finish_for_a_provider_whose_oauth_is_gone_is_failed() {
        let f = fixture();
        let state = f.start().await;
        let mut d = f.deps.clone();
        d.mail = MailConnectors::default().with(ProviderKind::Gmail, entry(None));
        let outcome = FinishConnect::new(d)
            .execute(
                ProviderKind::Gmail,
                callback(Some(&state), Some("auth-code"), None),
            )
            .await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Failed);
        assert!(f.oauth.exchanges().is_empty());
    }

    #[tokio::test]
    async fn second_callback_with_same_state_is_expired() {
        let f = fixture();
        let state = f.start().await;
        f.oauth.push_exchange(grant("alice@example.com", "token-a"));
        f.oauth.push_exchange(grant("alice@example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::Connected);
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::Expired);
        assert_eq!(f.oauth.exchanges().len(), 1);
        assert_eq!(f.accounts.audit().len(), 1);
    }

    // FinishConnect: the provider's answer

    #[tokio::test]
    async fn access_denied_is_denied() {
        let f = fixture();
        let state = f.start().await;
        let outcome = f
            .finish(callback(Some(&state), None, Some("access_denied")))
            .await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Denied);
        assert!(f.oauth.exchanges().is_empty());
    }

    #[tokio::test]
    async fn another_error_is_failed() {
        let f = fixture();
        let state = f.start().await;
        let outcome = f
            .finish(callback(
                Some(&state),
                Some("auth-code"),
                Some("server_error"),
            ))
            .await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Failed);
        assert!(f.oauth.exchanges().is_empty());
    }

    #[tokio::test]
    async fn neither_code_nor_error_is_failed() {
        let f = fixture();
        let state = f.start().await;
        let outcome = f.finish(callback(Some(&state), None, None)).await;
        assert_eq!(outcome.unwrap(), ConnectOutcome::Failed);
        assert!(f.oauth.exchanges().is_empty());
    }

    async fn outcome_of_exchange_error(error: MailProviderError) -> ConnectOutcome {
        let f = fixture();
        let state = f.start().await;
        f.oauth.push_exchange(Err(error));
        let outcome = f.finish_code(&state).await;
        assert_eq!(f.oauth.exchanges().len(), 1);
        assert!(f.accounts.audit().is_empty());
        assert_eq!(changed(&f), 0);
        outcome
    }

    #[tokio::test]
    async fn exchange_unavailable_is_unavailable() {
        let outcome = outcome_of_exchange_error(MailProviderError::Unavailable {
            detail: "gmail_http_503".into(),
            retry_at: None,
        })
        .await;
        assert_eq!(outcome, ConnectOutcome::Unavailable);
    }

    #[tokio::test]
    async fn exchange_scope_missing_is_scope_missing() {
        let outcome = outcome_of_exchange_error(MailProviderError::Rejected {
            detail: "gmail_scope_missing".into(),
        })
        .await;
        assert_eq!(outcome, ConnectOutcome::ScopeMissing);
    }

    #[tokio::test]
    async fn other_exchange_errors_are_failed() {
        for error in [
            MailProviderError::Rejected {
                detail: "gmail_invalid_request".into(),
            },
            MailProviderError::Reconnect {
                detail: "gmail_invalid_grant".into(),
            },
            MailProviderError::Failed {
                detail: "gmail_bad_response".into(),
            },
            MailProviderError::NotFound,
        ] {
            assert_eq!(
                outcome_of_exchange_error(error).await,
                ConnectOutcome::Failed
            );
        }
    }

    // FinishConnect: writing the account

    #[tokio::test]
    async fn success_is_connected_with_the_start_actor() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let entries = f.accounts.audit();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.action, AuditAction::Added);
        assert_eq!(entry.resource, Resource::Account);
        assert_eq!(entry.actor, actor());
        assert_eq!(entry.account_id, Some(alice));
        assert_eq!(entry.resource_label.as_deref(), Some("alice@example.com"));
        assert_eq!(changed(&f), 1);
        assert!(f.oauth.revoked().is_empty());
        let stored = f.accounts.credentials(alice).await.unwrap().unwrap();
        assert_eq!(stored.expose(), "token-a");
    }

    #[tokio::test]
    async fn same_address_again_is_reconnected() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let state = f.start().await;
        f.oauth.push_exchange(grant("alice@example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::Reconnected);
        let entries = f.accounts.audit();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].action, AuditAction::Reconnected);
        assert_eq!(entries[1].account_id, Some(alice));
        assert_eq!(changed(&f), 2);
        assert!(f.oauth.revoked().is_empty());
        let stored = f.accounts.credentials(alice).await.unwrap().unwrap();
        assert_eq!(stored.expose(), "token-b");
    }

    #[tokio::test]
    async fn reconnect_of_the_same_address_is_reconnected() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let state = f.start_reconnect(alice).await;
        f.oauth.push_exchange(grant("Alice@Example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::Reconnected);
        assert!(f.oauth.revoked().is_empty());
        assert_eq!(f.accounts.audit()[1].account_id, Some(alice));
    }

    #[tokio::test]
    async fn reconnect_to_an_unknown_address_is_mismatch_and_revokes() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let state = f.start_reconnect(alice).await;
        f.oauth.push_exchange(grant("bob@example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::AccountMismatch);
        assert_eq!(f.oauth.revoked(), ["token-b"]);
        assert_eq!(f.accounts.audit().len(), 1);
        assert_eq!(changed(&f), 1);
        let list = f.accounts.list().await.unwrap();
        assert_eq!(list.len(), 1);
        let stored = f.accounts.credentials(alice).await.unwrap().unwrap();
        assert_eq!(stored.expose(), "token-a");
    }

    #[tokio::test]
    async fn reconnect_to_a_known_address_is_mismatch_without_revoke() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let bob = f.connect("bob@example.com", "token-b").await;
        let state = f.start_reconnect(alice).await;
        f.oauth.push_exchange(grant("bob@example.com", "token-b2"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::AccountMismatch);
        assert!(f.oauth.revoked().is_empty());
        assert_eq!(f.accounts.audit().len(), 2);
        let stored = f.accounts.credentials(bob).await.unwrap().unwrap();
        assert_eq!(stored.expose(), "token-b");
    }

    #[tokio::test]
    async fn mismatch_revocation_error_or_timeout_still_answers() {
        let f = fixture_with(SleepMode::Instant);
        let alice = f.connect("alice@example.com", "token-a").await;
        let state = f.start_reconnect(alice).await;
        f.oauth.push_exchange(grant("bob@example.com", "token-b"));
        f.oauth.revoke_hangs();
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::AccountMismatch);

        let state = f.start_reconnect(alice).await;
        f.oauth.push_exchange(grant("bob@example.com", "token-c"));
        f.oauth.push_revoke(Err(MailProviderError::Unavailable {
            detail: "gmail_http_503".into(),
            retry_at: None,
        }));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::AccountMismatch);
        assert_eq!(f.oauth.revoked(), ["token-b", "token-c"]);
    }

    #[tokio::test]
    async fn reconnect_of_a_removed_account_is_failed_and_revokes() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let state = f.start_reconnect(alice).await;
        f.begin_removal(alice).await;
        f.accounts.delete(alice).await.unwrap();
        f.oauth.push_exchange(grant("alice@example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::Failed);
        assert_eq!(f.oauth.revoked(), ["token-b"]);
        assert_eq!(f.accounts.audit().len(), 2, "added, removed: nothing more");
        assert!(f.accounts.list().await.unwrap().is_empty());
        assert_eq!(changed(&f), 1);
    }

    #[tokio::test]
    async fn reconnect_of_an_account_being_removed_is_failed_without_revoke() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let state = f.start_reconnect(alice).await;
        f.begin_removal(alice).await;
        f.oauth.push_exchange(grant("alice@example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::Failed);
        assert!(f.oauth.revoked().is_empty());
        let stored = f.accounts.credentials(alice).await.unwrap().unwrap();
        assert_eq!(stored.expose(), "token-a");
    }

    #[tokio::test]
    async fn upsert_removing_is_account_removing() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        f.begin_removal(alice).await;
        let state = f.start().await;
        f.oauth.push_exchange(grant("alice@example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::AccountRemoving);
        assert!(f.oauth.revoked().is_empty());
        assert_eq!(changed(&f), 1);
        assert_eq!(f.accounts.audit().len(), 2);
        let stored = f.accounts.credentials(alice).await.unwrap().unwrap();
        assert_eq!(stored.expose(), "token-a");
    }

    #[tokio::test]
    async fn upsert_storage_error_is_err() {
        let f = fixture();
        let state = f.start().await;
        f.oauth.push_exchange(grant("alice@example.com", "token-a"));
        f.accounts.fail_next(RepositoryError("disk full".into()));
        assert!(f.finish_code_result(&state).await.is_err());
        assert_eq!(changed(&f), 0);
    }

    #[tokio::test]
    async fn revoked_device_is_still_the_actor() {
        let f = fixture();
        let phone = Actor::device(DeviceId::new(12), &DeviceName::new("Old phone").unwrap());
        let url = StartConnect::new(f.deps.clone())
            .execute(ProviderKind::Gmail, &phone)
            .await
            .unwrap();
        // The device is revoked meanwhile: the callback carries no device
        // token, the actor comes from the pending entry.
        f.oauth.push_exchange(grant("alice@example.com", "token-a"));
        assert_eq!(
            f.finish_code(&url_params(&url).0).await,
            ConnectOutcome::Connected
        );
        let entry = &f.accounts.audit()[0];
        assert_eq!(entry.actor.id.as_deref(), Some("12"));
        assert_eq!(entry.actor.label.as_deref(), Some("Old phone"));
    }

    impl Fixture {
        async fn finish_code_result(&self, state: &str) -> Result<ConnectOutcome, RepositoryError> {
            self.finish(callback(Some(state), Some("auth-code"), None))
                .await
        }
    }
}
