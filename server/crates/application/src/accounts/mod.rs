//! Account use cases: connecting, reconnecting and removing mailboxes.
//!
//! - [`PendingAuthorizations`]: the in-memory store of OAuth authorizations
//!   started and not yet completed, keyed by `state`, with PKCE.
//! - [`ListAccounts`]: the accounts and the providers a new one may use.
//! - [`StartConnect`], [`StartReconnect`]: start an authorization and
//!   return the provider's URL.
//! - [`FinishConnect`]: complete it from the provider's callback.
//! - [`ConnectWithPassword`], [`ReconnectWithPassword`]: the same in one
//!   step, for a provider that takes a password.
//! - [`RemoveAccount`]: hide an account at once and delete it in an
//!   `account_removal` job; [`ResumeRemovals`] restarts the unfinished
//!   ones at start.
//! - [`MarkForReconnect`]: the sync found the credentials broken.
//! - [`AccountCredentialsSink`]: a provider rotated its credentials.
//! - [`SetHistory`]: turn the history import on or off.

mod finish_connect;
mod list_accounts;
mod mark_for_reconnect;
mod password;
mod pending;
mod remove_account;
mod rotation;
mod set_history;
mod start_connect;

pub use finish_connect::*;
pub use list_accounts::*;
pub use mark_for_reconnect::*;
pub use password::*;
pub use pending::*;
pub use remove_account::*;
pub use rotation::*;
pub use set_history::*;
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
        AccountRepository, ConnectFailure, ConnectedAccount, MailProviderError, PasswordLogin,
        ProviderCredentials, Refused, RepositoryError, Secret, ServerTls,
    };

    use super::*;
    use crate::Deps;
    use crate::mail::{MailConnectorEntry, MailConnectors};
    use crate::testing::{
        FakeMailConnector, FakeMailProvider, FakeOAuthConnector, FakePasswordConnector,
        FakeSleeper, FixedClock, InMemoryAccounts, InMemoryAudit, InMemoryDevices, InMemoryJobs,
        InMemoryKnownSenders, InMemorySettings, InMemoryTags, InMemoryTrustedSenders, RecordingBus,
        SeqSecrets, SleepMode,
    };

    struct Fixture {
        deps: Deps,
        accounts: Arc<InMemoryAccounts>,
        oauth: Arc<FakeOAuthConnector>,
        bus: Arc<RecordingBus>,
        jobs: Arc<InMemoryJobs>,
    }

    fn deps(
        mail: MailConnectors,
        accounts: Arc<InMemoryAccounts>,
        bus: Arc<RecordingBus>,
        jobs: Arc<InMemoryJobs>,
        sleep: SleepMode,
    ) -> Deps {
        Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(
                Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap(),
            )),
            secrets: Arc::new(SeqSecrets::new()),
            jobs,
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
            mails: crate::testing::InMemoryMails::new(),
            moves: crate::testing::InMemoryMails::new(),
            corrections: crate::testing::InMemoryMails::new(),
            mail_queries: crate::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(crate::testing::PlainSanitizer),
            remote_images: crate::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: domain::Mode::DryRun,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: crate::testing::spam_policy(),
            classifier_identity: crate::testing::classifier_identity(),
            mail_failures: Default::default(),
            sync_state: crate::testing::InMemorySyncState::new(),
            resync: crate::testing::InMemoryResync::new(),
            sync_policy: crate::testing::sync_policy(),
            sync: Default::default(),
            waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            resync_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
            history_waker: std::sync::Arc::new(crate::testing::RecordingWaker::new()),
        }
    }

    fn entry(oauth: Option<Arc<FakeOAuthConnector>>) -> MailConnectorEntry {
        MailConnectorEntry {
            connector: Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
            oauth: oauth.map(|o| o as Arc<dyn ports::OAuthConnector>),
            password: None,
        }
    }

    fn password_entry(password: Arc<FakePasswordConnector>) -> MailConnectorEntry {
        MailConnectorEntry {
            password: Some(password),
            ..entry(None)
        }
    }

    fn fixture_with(sleep: SleepMode) -> Fixture {
        let accounts = InMemoryAccounts::new();
        let oauth = FakeOAuthConnector::new();
        let bus = Arc::new(RecordingBus::new());
        let jobs = Arc::new(InMemoryJobs::new());
        let mail = MailConnectors::default().with(ProviderKind::Gmail, entry(Some(oauth.clone())));
        Fixture {
            deps: deps(mail, accounts.clone(), bus.clone(), jobs.clone(), sleep),
            accounts,
            oauth,
            bus,
            jobs,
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

    fn refused(raw: &str) -> Refused {
        Refused::Credentials(ports::ProviderCredentials::new(ports::Secret::new(
            raw.into(),
        )))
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
            Arc::new(InMemoryJobs::new()),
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
            .with(
                ProviderKind::Imap,
                password_entry(FakePasswordConnector::new()),
            )
            .with(ProviderKind::Gmail, entry(Some(FakeOAuthConnector::new())));
        let d = deps(
            mail,
            InMemoryAccounts::new(),
            Arc::new(RecordingBus::new()),
            Arc::new(InMemoryJobs::new()),
            SleepMode::Never,
        );
        let list = ListAccounts::new(d).execute().await.unwrap();
        assert_eq!(
            list.connectable,
            [
                ProviderKind::Gmail,
                ProviderKind::Imap,
                ProviderKind::Outlook
            ]
        );
    }

    // ConnectWithPassword, ReconnectWithPassword

    const IMAP: ProviderKind = ProviderKind::Imap;

    fn login() -> PasswordLogin {
        PasswordLogin {
            host: "mail.example.com".into(),
            port: 993,
            tls: ServerTls::Tls,
            username: "alice".into(),
            password: Secret::new("pw-a".into()),
            certificate: None,
            authserv_id: None,
        }
    }

    fn accepted(stored: &str) -> Result<ProviderCredentials, ConnectFailure> {
        Ok(ProviderCredentials::new(Secret::new(stored.into())))
    }

    /// A fixture where IMAP takes a password, and its connector.
    fn password_fixture() -> (Fixture, Arc<FakePasswordConnector>) {
        let mut f = fixture();
        let password = FakePasswordConnector::new();
        let mail = std::mem::take(&mut f.deps.mail);
        f.deps.mail = mail.with(IMAP, password_entry(password.clone()));
        (f, password)
    }

    async fn connect_imap(
        f: &Fixture,
        address: &str,
    ) -> Result<PasswordConnected, PasswordConnectError> {
        ConnectWithPassword::new(f.deps.clone())
            .execute(IMAP, address, &login(), &actor())
            .await
    }

    async fn reconnect_imap(
        f: &Fixture,
        id: AccountId,
    ) -> Result<PasswordConnected, PasswordConnectError> {
        ReconnectWithPassword::new(f.deps.clone())
            .execute(id, &login(), &actor())
            .await
    }

    async fn stored(f: &Fixture, id: AccountId) -> String {
        let credentials = f.accounts.credentials(id).await.unwrap().unwrap();
        credentials.expose().to_owned()
    }

    async fn alice_imap(f: &Fixture, password: &FakePasswordConnector) -> AccountId {
        password.push(accepted("stored-a"));
        match connect_imap(f, " Alice@Example.com ").await.unwrap() {
            PasswordConnected::Connected(id) => id,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_password_connects_then_reconnects_one_account() {
        let (f, password) = password_fixture();
        let id = alice_imap(&f, &password).await;
        assert_eq!(stored(&f, id).await, "stored-a");
        assert_eq!(changed(&f), 1);
        let account = f.accounts.get(id).await.unwrap().unwrap();
        assert_eq!(account.email, email("alice@example.com"));
        assert_eq!(account.provider, IMAP);

        password.push(accepted("stored-b"));
        assert_eq!(
            reconnect_imap(&f, id).await.unwrap(),
            PasswordConnected::Reconnected(id)
        );
        assert_eq!(stored(&f, id).await, "stored-b");
        assert_eq!(changed(&f), 2);
        let audit = f.accounts.audit();
        assert!(
            audit
                .iter()
                .all(|e| e.resource_label.as_deref() == Some("alice@example.com"))
        );
        let actions: Vec<_> = audit.iter().map(|e| (e.action, e.actor.clone())).collect();
        assert_eq!(
            actions,
            [
                (AuditAction::Added, actor()),
                (AuditAction::Reconnected, actor())
            ]
        );
    }

    #[tokio::test]
    async fn an_address_already_connected_is_refused_before_the_server_is_reached() {
        let (f, password) = password_fixture();
        let id = alice_imap(&f, &password).await;
        assert!(matches!(
            connect_imap(&f, "alice@example.com").await,
            Err(PasswordConnectError::AccountExists)
        ));
        f.begin_removal(id).await;
        assert!(matches!(
            connect_imap(&f, "alice@example.com").await,
            Err(PasswordConnectError::AccountRemoving)
        ));
        assert!(matches!(
            reconnect_imap(&f, id).await,
            Err(PasswordConnectError::NotFound)
        ));
        assert_eq!(password.logins().len(), 1);
        assert_eq!(stored(&f, id).await, "stored-a");
    }

    #[tokio::test]
    async fn an_address_connected_during_the_login_keeps_its_credentials() {
        let (f, password) = password_fixture();
        let (accounts, now) = (f.accounts.clone(), f.deps.clock.now());
        password.during(move || {
            let audit =
                domain::AuditEntry::new(now, &actor(), Resource::Account, AuditAction::Added);
            let (address, credentials) = (email("alice@example.com"), accepted("first").unwrap());
            let write = accounts.upsert_connected(IMAP, &address, &credentials, now, audit);
            futures_util::FutureExt::now_or_never(write)
                .unwrap()
                .unwrap();
        });
        password.push(accepted("second"));
        assert!(matches!(
            connect_imap(&f, "alice@example.com").await,
            Err(PasswordConnectError::AccountExists)
        ));
        let address = email("alice@example.com");
        let found = f.accounts.find_by_email(IMAP, &address).await;
        let id = found.unwrap().unwrap();
        assert_eq!(stored(&f, id).await, "first");
    }

    #[tokio::test]
    async fn an_address_whose_removal_starts_during_the_login_is_refused() {
        let (f, password) = password_fixture();
        let (accounts, now) = (f.accounts.clone(), f.deps.clock.now());
        password.during(move || {
            let audit =
                domain::AuditEntry::new(now, &actor(), Resource::Account, AuditAction::Added);
            let (address, credentials) = (email("alice@example.com"), accepted("first").unwrap());
            let write = accounts.upsert_connected(IMAP, &address, &credentials, now, audit);
            let added = futures_util::FutureExt::now_or_never(write).unwrap();
            let Ok(ports::Upserted::Added(id)) = added else {
                panic!("unexpected {added:?}");
            };
            accounts.begin_removal_now(id);
        });
        password.push(accepted("second"));
        assert!(matches!(
            connect_imap(&f, "alice@example.com").await,
            Err(PasswordConnectError::AccountRemoving)
        ));
    }

    #[tokio::test]
    async fn an_account_removed_during_the_login_is_not_added_again() {
        let (f, password) = password_fixture();
        let id = alice_imap(&f, &password).await;
        let accounts = f.accounts.clone();
        password.during(move || {
            accounts.begin_removal_now(id);
            let delete = accounts.delete(id);
            futures_util::FutureExt::now_or_never(delete)
                .unwrap()
                .unwrap();
        });
        password.push(accepted("stored-b"));
        assert!(matches!(
            reconnect_imap(&f, id).await,
            Err(PasswordConnectError::NotFound)
        ));
        assert!(f.accounts.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refusal_or_an_unknown_certificate_stores_nothing() {
        let (f, password) = password_fixture();
        let id = alice_imap(&f, &password).await;
        for _ in 0..2 {
            password.push(Err(ConnectFailure::CertificateUnknown {
                fingerprint: "ab".into(),
            }));
            password.push(Err(ConnectFailure::LoginRefused));
        }
        let unknown = PasswordConnected::CertificateUnknown {
            fingerprint: "ab".into(),
        };
        assert_eq!(connect_imap(&f, "bob@example.com").await.unwrap(), unknown);
        assert!(matches!(
            connect_imap(&f, "bob@example.com").await,
            Err(PasswordConnectError::Refused(ConnectFailure::LoginRefused))
        ));
        assert_eq!(reconnect_imap(&f, id).await.unwrap(), unknown);
        assert!(matches!(
            reconnect_imap(&f, id).await,
            Err(PasswordConnectError::Refused(ConnectFailure::LoginRefused))
        ));
        assert_eq!(f.accounts.list().await.unwrap().len(), 1);
        assert_eq!(stored(&f, id).await, "stored-a");
        assert_eq!(changed(&f), 1);
    }

    #[tokio::test]
    async fn a_password_is_only_for_the_providers_that_take_one() {
        let (f, password) = password_fixture();
        for address in ["", "alice", "a\u{1}b@example.com"] {
            assert!(matches!(
                connect_imap(&f, address).await,
                Err(PasswordConnectError::InvalidEmail)
            ));
        }
        let gmail = f.connect("alice@example.com", "token-a").await;
        assert!(matches!(
            reconnect_imap(&f, gmail).await,
            Err(PasswordConnectError::NotFound)
        ));
        let connect = ConnectWithPassword::new(f.deps.clone());
        assert!(matches!(
            connect
                .execute(ProviderKind::Gmail, "bob@example.com", &login(), &actor())
                .await,
            Err(PasswordConnectError::ProviderNotConfigured)
        ));
        assert!(password.logins().is_empty());

        let id = alice_imap(&f, &password).await;
        assert!(matches!(
            StartConnect::new(f.deps.clone())
                .execute(IMAP, &actor())
                .await,
            Err(ConnectError::UsesPassword)
        ));
        assert!(matches!(
            StartReconnect::new(f.deps.clone())
                .execute(id, &actor())
                .await,
            Err(ConnectError::UsesPassword)
        ));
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
            Arc::new(InMemoryJobs::new()),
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
    async fn a_refused_consent_is_denied() {
        for (error, expected) in [
            ("access_denied", ConnectOutcome::Denied),
            ("consent_required", ConnectOutcome::Denied),
            ("interaction_required", ConnectOutcome::Denied),
            ("server_error", ConnectOutcome::Failed),
        ] {
            let f = fixture();
            let state = f.start().await;
            let outcome = f.finish(callback(Some(&state), None, Some(error))).await;
            assert_eq!(outcome.unwrap(), expected, "{error}");
            assert!(f.oauth.exchanges().is_empty());
        }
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
            detail: ports::SCOPE_MISSING.into(),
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
                refused: None,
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
        assert_eq!(entry.resource_id, Some(alice.get().to_string()));
        assert_eq!(entry.resource_label.as_deref(), Some("alice@example.com"));
        assert!(!format!("{entries:?}").contains("token-a"));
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
        assert_eq!(f.oauth.revoked(), ["token-a"]);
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

    // RemoveAccount, run_removal, ResumeRemovals

    fn removed_audit(f: &Fixture) -> usize {
        f.accounts
            .audit()
            .iter()
            .filter(|e| e.action == AuditAction::Removed)
            .count()
    }

    impl Fixture {
        async fn remove(&self, id: AccountId) -> RemovalStarted {
            RemoveAccount::new(self.deps.clone())
                .execute(id, &actor())
                .await
                .unwrap()
        }

        async fn job(&self, id: domain::JobId) -> domain::Job {
            crate::GetJob::new(self.deps.clone())
                .execute(id)
                .await
                .unwrap()
                .unwrap()
        }

        async fn mails(&self, id: AccountId) -> u64 {
            self.accounts.count_mails(id).await.unwrap()
        }

        /// Whether the account row is gone, removing or not.
        async fn deleted(&self, id: AccountId) -> bool {
            self.accounts
                .find_by_email(ProviderKind::Gmail, &email("alice@example.com"))
                .await
                .unwrap()
                != Some(id)
        }
    }

    #[tokio::test]
    async fn remove_hides_at_once_and_returns_a_job() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        let before = changed(&f);
        let started = f.remove(id).await;

        assert!(f.accounts.get(id).await.unwrap().is_none());
        let removed: Vec<_> = f
            .accounts
            .audit()
            .into_iter()
            .filter(|e| e.action == AuditAction::Removed)
            .collect();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].actor, actor());
        assert_eq!(removed[0].resource, Resource::Account);
        assert_eq!(
            removed[0].resource_id.as_deref(),
            Some(id.get().to_string().as_str())
        );
        assert_eq!(
            removed[0].resource_label.as_deref(),
            Some("alice@example.com")
        );
        assert_eq!(removed[0].account_id, Some(id));
        assert_eq!(changed(&f) - before, 1);
        let job = f.job(started.job_id).await;
        assert_eq!(job.kind.as_str(), "account_removal");
        assert_eq!(job.status, domain::JobStatus::Running);
        // Nothing happened in the background yet.
        assert!(f.oauth.revoked().is_empty());
    }

    #[tokio::test]
    async fn remove_unknown_or_twice_is_not_found() {
        let f = fixture();
        let unknown = RemoveAccount::new(f.deps.clone())
            .execute(AccountId::new(99), &actor())
            .await;
        assert!(matches!(unknown, Err(RemoveError::NotFound)));

        let id = f.connect("alice@example.com", "token-a").await;
        let _started = f.remove(id).await;
        let before = changed(&f);
        let again = RemoveAccount::new(f.deps.clone())
            .execute(id, &actor())
            .await;
        assert!(matches!(again, Err(RemoveError::NotFound)));
        assert_eq!(removed_audit(&f), 1);
        assert_eq!(changed(&f), before);
    }

    #[tokio::test]
    async fn remove_storage_error_is_err() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.fail_next(RepositoryError("disk full".into()));
        let result = RemoveAccount::new(f.deps.clone())
            .execute(id, &actor())
            .await;
        assert!(matches!(result, Err(RemoveError::Repository(_))));
    }

    #[tokio::test]
    async fn work_revokes_before_deleting() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.set_mails(id, 10);
        f.oauth.revoke_hangs();
        let mut work = f.remove(id).await.work;
        // The revocation hangs and the timeout never fires: the work
        // stops at the revocation, before any deletion.
        assert!(futures_util::poll!(&mut work).is_pending());
        assert_eq!(f.oauth.revoked(), ["token-a"]);
        assert_eq!(f.mails(id).await, 10);
        assert!(f.accounts.deletions().is_empty());
        assert!(!f.deleted(id).await);
    }

    async fn removal_succeeds_despite(f: &Fixture, id: AccountId) {
        let started = f.remove(id).await;
        assert_eq!(started.work.await, domain::JobStatus::Succeeded);
        assert!(f.deleted(id).await);
        assert_eq!(
            f.job(started.job_id).await.status,
            domain::JobStatus::Succeeded
        );
    }

    #[tokio::test]
    async fn work_goes_on_after_revoke_error() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.oauth.push_revoke(Err(MailProviderError::Unavailable {
            detail: "google_unreachable".into(),
            retry_at: None,
        }));
        removal_succeeds_despite(&f, id).await;
        assert_eq!(f.oauth.revoked(), ["token-a"]);
    }

    #[tokio::test]
    async fn work_goes_on_after_timeout() {
        let f = fixture_with(SleepMode::Instant);
        let id = f.connect("alice@example.com", "token-a").await;
        f.oauth.revoke_hangs();
        removal_succeeds_despite(&f, id).await;
        assert_eq!(f.oauth.revoked(), ["token-a"]);
    }

    #[tokio::test]
    async fn work_goes_on_with_null_credentials() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        MarkForReconnect::new(f.deps.clone())
            .execute(id, &refused("token-a"), "gmail_invalid_grant")
            .await
            .unwrap();
        removal_succeeds_despite(&f, id).await;
        assert!(f.oauth.revoked().is_empty());
    }

    #[tokio::test]
    async fn work_goes_on_with_undecryptable_credentials() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.set_undecryptable(id);
        removal_succeeds_despite(&f, id).await;
        assert!(f.oauth.revoked().is_empty());
    }

    #[tokio::test]
    async fn work_goes_on_with_provider_no_longer_configured() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.set_mails(id, 3);
        // The server restarted without Google's OAuth configuration.
        let bare = deps(
            MailConnectors::default(),
            f.accounts.clone(),
            f.bus.clone(),
            f.jobs.clone(),
            SleepMode::Never,
        );
        let started = RemoveAccount::new(bare)
            .execute(id, &actor())
            .await
            .unwrap();
        assert_eq!(started.work.await, domain::JobStatus::Succeeded);
        assert!(f.deleted(id).await);
        assert!(f.oauth.revoked().is_empty());
    }

    #[tokio::test]
    async fn work_deletes_in_batches() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.set_mails(id, 2_500);
        let before = changed(&f);
        let started = f.remove(id).await;
        assert_eq!(started.work.await, domain::JobStatus::Succeeded);
        assert_eq!(
            f.accounts.deletions(),
            [(1_000, 1_000), (1_000, 1_000), (1_000, 500), (1_000, 0)]
        );
        let job = f.job(started.job_id).await;
        assert_eq!(job.progress.total, Some(2_500));
        assert_eq!(job.progress.done, 2_500);
        assert_eq!(job.progress.failed, 0);
        assert!(f.deleted(id).await);
        // One at the start, one at the end.
        assert_eq!(changed(&f) - before, 2);
    }

    #[tokio::test]
    async fn storage_error_fails_the_job_and_keeps_the_account_hidden() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.set_mails(id, 5);
        let started = f.remove(id).await;
        let before = changed(&f);
        f.accounts.fail_next(RepositoryError("disk full".into()));
        assert_eq!(started.work.await, domain::JobStatus::Failed);
        let job = f.job(started.job_id).await;
        assert_eq!(job.status, domain::JobStatus::Failed);
        assert_eq!(job.error.as_deref(), Some("storage_error"));
        assert!(f.accounts.get(id).await.unwrap().is_none());
        assert_eq!(
            f.accounts.removing().await.unwrap(),
            [(id, ProviderKind::Gmail)]
        );
        assert_eq!(f.mails(id).await, 5);
        assert_eq!(changed(&f), before);
    }

    #[tokio::test]
    async fn resume_starts_one_job_per_removing_account_without_new_audit() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let bob = f.connect("bob@example.com", "token-b").await;
        let keep = f.connect("carol@example.com", "token-c").await;
        f.accounts.set_mails(alice, 1_200);
        f.accounts.set_mails(bob, 4);
        // Alice's removal stopped during the revocation (the server
        // stopped); Bob's job never ran.
        f.oauth.revoke_hangs();
        let mut first = f.remove(alice).await.work;
        assert!(futures_util::poll!(&mut first).is_pending());
        drop(first);
        drop(f.remove(bob).await);
        let audit = f.accounts.audit().len();

        let works = ResumeRemovals::new(f.deps.clone()).execute().await.unwrap();
        assert_eq!(works.len(), 2);
        assert_eq!(f.accounts.audit().len(), audit);
        for work in works {
            assert_eq!(work.await, domain::JobStatus::Succeeded);
        }
        assert!(f.accounts.removing().await.unwrap().is_empty());
        let left: Vec<_> = f
            .accounts
            .list()
            .await
            .unwrap()
            .iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(left, [keep]);
        // Alice's grant is revoked again: harmless.
        let mut revoked = f.oauth.revoked();
        revoked.sort();
        assert_eq!(revoked, ["token-a", "token-a", "token-b"]);
        assert_eq!(f.accounts.audit().len(), audit);
    }

    #[tokio::test]
    async fn resume_skips_an_account_whose_job_cannot_be_stored() {
        let f = fixture();
        let alice = f.connect("alice@example.com", "token-a").await;
        let bob = f.connect("bob@example.com", "token-b").await;
        f.begin_removal(alice).await;
        f.begin_removal(bob).await;
        f.jobs.fail_next_create();
        let works = ResumeRemovals::new(f.deps.clone()).execute().await.unwrap();
        assert_eq!(works.len(), 1);
        for work in works {
            assert_eq!(work.await, domain::JobStatus::Succeeded);
        }
        // The skipped account stays hidden for the next start.
        assert_eq!(f.accounts.removing().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn resume_without_removing_accounts_starts_nothing() {
        let f = fixture();
        f.connect("alice@example.com", "token-a").await;
        let works = ResumeRemovals::new(f.deps.clone()).execute().await.unwrap();
        assert!(works.is_empty());
    }

    #[tokio::test]
    async fn resume_storage_error_is_err() {
        let f = fixture();
        f.accounts.fail_next(RepositoryError("disk full".into()));
        assert!(ResumeRemovals::new(f.deps.clone()).execute().await.is_err());
    }

    // MarkForReconnect

    #[tokio::test]
    async fn mark_for_reconnect_once() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        let audit = f.accounts.audit().len();
        let before = changed(&f);
        let mark = MarkForReconnect::new(f.deps.clone());

        assert!(
            mark.execute(id, &refused("token-a"), "gmail_invalid_grant")
                .await
                .unwrap()
        );
        let entries = f.accounts.audit();
        assert_eq!(entries.len(), audit + 1);
        let entry = entries.last().unwrap();
        assert_eq!(entry.action, AuditAction::Disconnected);
        assert_eq!(entry.actor, Actor::system(domain::SystemTask::Sync));
        assert_eq!(entry.account_id, Some(id));
        assert_eq!(
            entry.details,
            Some(domain::Details::new().with("code", "gmail_invalid_grant"))
        );
        assert_eq!(changed(&f) - before, 1);
        let account = f.accounts.get(id).await.unwrap().unwrap();
        assert_eq!(account.status, domain::AccountStatus::NeedsReconnect);
        assert_eq!(account.last_error.as_deref(), Some("gmail_invalid_grant"));

        assert!(
            !mark
                .execute(id, &refused("token-a"), "gmail_invalid_grant")
                .await
                .unwrap()
        );
        assert_eq!(f.accounts.audit().len(), audit + 1);
        assert_eq!(changed(&f) - before, 1);
    }

    #[tokio::test]
    async fn mark_for_reconnect_of_unknown_or_removing_is_false() {
        let f = fixture();
        let mark = MarkForReconnect::new(f.deps.clone());
        assert!(
            !mark
                .execute(
                    AccountId::new(99),
                    &Refused::Undecryptable,
                    "secret_undecryptable"
                )
                .await
                .unwrap()
        );
        let id = f.connect("alice@example.com", "token-a").await;
        f.begin_removal(id).await;
        let audit = f.accounts.audit().len();
        let before = changed(&f);
        assert!(
            !mark
                .execute(id, &refused("token-a"), "gmail_invalid_grant")
                .await
                .unwrap()
        );
        f.accounts.set_undecryptable(id);
        assert!(
            !mark
                .execute(id, &Refused::Undecryptable, "secret_undecryptable")
                .await
                .unwrap()
        );
        assert_eq!(f.accounts.audit().len(), audit);
        assert_eq!(changed(&f), before);
    }

    #[tokio::test]
    async fn mark_for_reconnect_after_a_reconnection_is_false() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        let state = f.start_reconnect(id).await;
        f.oauth.push_exchange(grant("alice@example.com", "token-b"));
        assert_eq!(f.finish_code(&state).await, ConnectOutcome::Reconnected);
        let audit = f.accounts.audit().len();
        let before = changed(&f);
        let mark = MarkForReconnect::new(f.deps.clone());

        for refused in [refused("token-a"), Refused::Undecryptable] {
            assert!(!mark.execute(id, &refused, "x").await.unwrap());
        }

        let held = f.accounts.credentials(id).await.unwrap().unwrap();
        assert_eq!(held.expose(), "token-b");
        let account = f.accounts.get(id).await.unwrap().unwrap();
        assert_eq!(account.status, domain::AccountStatus::Connected);
        assert_eq!(account.last_error, None);
        assert_eq!(f.accounts.audit().len(), audit);
        assert_eq!(changed(&f), before);
    }

    #[tokio::test]
    async fn mark_for_reconnect_of_undecryptable_credentials() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.set_undecryptable(id);
        let mark = MarkForReconnect::new(f.deps.clone());
        assert!(!mark.execute(id, &refused("token-a"), "x").await.unwrap());
        for marked in [true, false] {
            let done = mark.execute(id, &Refused::Undecryptable, "x").await;
            assert_eq!(done.unwrap(), marked);
        }
    }

    #[tokio::test]
    async fn mark_for_reconnect_storage_error_is_err() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.fail_next(RepositoryError("disk full".into()));
        assert!(
            MarkForReconnect::new(f.deps.clone())
                .execute(id, &refused("token-a"), "gmail_invalid_grant")
                .await
                .is_err()
        );
    }

    // SetHistory

    #[tokio::test]
    async fn set_history_twice_one_entry_one_event() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        let audit = f.accounts.audit().len();
        let before = changed(&f);
        let set = SetHistory::new(f.deps.clone());

        let (account, _, _) = set.execute(id, true, &actor()).await.unwrap();
        assert!(account.history_enabled);
        assert_eq!(account.id, id);
        let (account, _, _) = set.execute(id, true, &actor()).await.unwrap();
        assert!(account.history_enabled);

        let entries = f.accounts.audit();
        assert_eq!(entries.len(), audit + 1);
        let entry = entries.last().unwrap();
        assert_eq!(entry.action, AuditAction::Updated);
        assert_eq!(entry.actor, actor());
        assert_eq!(entry.account_id, Some(id));
        // Switching on again moves `next_run_at`: one more event.
        assert_eq!(changed(&f) - before, 2);
        assert!(f.accounts.get(id).await.unwrap().unwrap().history_enabled);

        let (account, _, _) = set.execute(id, false, &actor()).await.unwrap();
        assert!(!account.history_enabled);
        assert_eq!(f.accounts.audit().len(), audit + 2);
        assert_eq!(changed(&f) - before, 3);
    }

    fn recording_waker(f: &mut Fixture) -> Arc<crate::testing::RecordingWaker> {
        let waker = Arc::new(crate::testing::RecordingWaker::new());
        f.deps.history_waker = waker.clone();
        waker
    }

    #[tokio::test]
    async fn switching_history_on_wakes_the_task() {
        let mut f = fixture();
        let waker = recording_waker(&mut f);
        let id = f.connect("alice@example.com", "token-a").await;
        let audit = f.accounts.audit().len();
        let before = changed(&f);
        let set = SetHistory::new(f.deps.clone());

        set.execute(id, true, &actor()).await.unwrap();
        assert_eq!(waker.wakes(), 1);
        set.execute(id, true, &actor()).await.unwrap();
        assert_eq!(waker.wakes(), 2);
        assert_eq!(changed(&f) - before, 2);
        assert_eq!(f.accounts.audit().len(), audit + 1);
    }

    #[tokio::test]
    async fn switching_history_off_wakes_once_on_change() {
        let mut f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        let set = SetHistory::new(f.deps.clone());
        set.execute(id, true, &actor()).await.unwrap();
        let waker = recording_waker(&mut f);
        let set = SetHistory::new(f.deps.clone());
        let before = changed(&f);

        set.execute(id, false, &actor()).await.unwrap();
        assert_eq!(waker.wakes(), 1);
        assert_eq!(changed(&f) - before, 1);
        set.execute(id, false, &actor()).await.unwrap();
        assert_eq!(waker.wakes(), 1);
        assert_eq!(changed(&f) - before, 1);
    }

    #[tokio::test]
    async fn history_view_reports_next_run_and_job() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        let now = f.deps.clock.now();
        let set = SetHistory::new(f.deps.clone());

        let (_, _, view) = set.execute(id, false, &actor()).await.unwrap();
        assert_eq!(view.next_run_at, None);
        assert_eq!(view.job, None);

        let (account, _, view) = set.execute(id, true, &actor()).await.unwrap();
        assert_eq!(view.next_run_at, Some(now));
        assert_eq!(view.job, None);
        assert_eq!(view.state, account.history);

        f.deps
            .sync
            .history
            .lock()
            .unwrap()
            .insert(id, domain::JobId::new(5));
        let view = crate::history::history_view(&f.deps, &account);
        assert_eq!(view.job, Some(domain::JobId::new(5)));
        assert_eq!(view.next_run_at, None);
    }

    #[tokio::test]
    async fn list_accounts_carries_history_views() {
        let f = fixture();
        let a = f.connect("alice@example.com", "token-a").await;
        let b = f.connect("bob@example.com", "token-b").await;
        SetHistory::new(f.deps.clone())
            .execute(a, true, &actor())
            .await
            .unwrap();
        f.deps
            .sync
            .history
            .lock()
            .unwrap()
            .insert(a, domain::JobId::new(9));

        let list = ListAccounts::new(f.deps.clone()).execute().await.unwrap();
        assert_eq!(list.history.len(), 2);
        assert_eq!(list.history[&a].job, Some(domain::JobId::new(9)));
        assert_eq!(list.history[&a].next_run_at, None);
        assert_eq!(list.history[&b].job, None);
        assert_eq!(list.history[&b].next_run_at, None);
    }

    #[tokio::test]
    async fn set_history_on_resets_the_history_state() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        let set = SetHistory::new(f.deps.clone());
        set.execute(id, true, &actor()).await.unwrap();
        let at = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let code = Some(domain::HistoryErrorCode::MailsFailed);
        assert!(f.accounts.start_history(id, at).await.unwrap());
        assert!(
            f.accounts
                .record_history(id, 7, Some(at), code)
                .await
                .unwrap()
        );
        assert_eq!(f.accounts.history(id).done_at, Some(at));

        set.execute(id, true, &actor()).await.unwrap();
        let history = f.accounts.history(id);
        assert_eq!(history.done_at, None);
        assert_eq!(history.error, None);
        assert_eq!(history.indexed, 7);
        assert_eq!(history.run_at, Some(at));
    }

    #[tokio::test]
    async fn set_history_of_unknown_or_removing_is_not_found() {
        let f = fixture();
        let set = SetHistory::new(f.deps.clone());
        assert!(matches!(
            set.execute(AccountId::new(99), true, &actor()).await,
            Err(HistoryError::NotFound)
        ));
        let id = f.connect("alice@example.com", "token-a").await;
        f.begin_removal(id).await;
        let audit = f.accounts.audit().len();
        assert!(matches!(
            set.execute(id, true, &actor()).await,
            Err(HistoryError::NotFound)
        ));
        assert_eq!(f.accounts.audit().len(), audit);
    }

    #[tokio::test]
    async fn set_history_storage_error_is_err() {
        let f = fixture();
        let id = f.connect("alice@example.com", "token-a").await;
        f.accounts.fail_next(RepositoryError("disk full".into()));
        assert!(matches!(
            SetHistory::new(f.deps.clone())
                .execute(id, true, &actor())
                .await,
            Err(HistoryError::Repository(_))
        ));
    }
}
