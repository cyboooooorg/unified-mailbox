//! The provider against a server in memory. What is expected comes from
//! the spec, `docs/superpowers/specs/2026-12-23-imap-adapter-design.md`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    AccountId, FolderPath, ImageKind, Location, MessageKey, Move, ProviderMailId, TagKey,
};
use ports::{
    Clock, ConnectFailure, CredentialsSink, InlineImage, ListScope, LockWritten, MailConnector,
    MailHtml, MailProvider, MailProviderError, PasswordConnector, PasswordLogin,
    ProviderCredentials, RepositoryError, Secret, ServerTls,
};

use crate::fake::{FakeFolder, FakeServer, Fault, State};
use crate::{Fingerprint, ImapConnector, ImapSettings, TlsMode};

const NOW: &str = "2026-12-23T12:00:00Z";
const TODAY: &str = "2026-12-23T10:00:00Z";

struct TestClock(Mutex<DateTime<Utc>>);

impl TestClock {
    fn advance(&self, by: TimeDelta) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for TestClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct NoSink;

#[async_trait]
impl CredentialsSink for NoSink {
    async fn store(
        &self,
        _: AccountId,
        _: &ProviderCredentials,
        _: &ProviderCredentials,
    ) -> Result<bool, RepositoryError> {
        panic!("a password never changes by itself")
    }
}

struct Env {
    server: FakeServer,
    clock: Arc<TestClock>,
    connector: ImapConnector,
}

fn credentials(password: &str) -> ProviderCredentials {
    with_authserv(password, None)
}

fn with_authserv(password: &str, authserv_id: Option<&str>) -> ProviderCredentials {
    ImapSettings {
        host: "mail.example.com".into(),
        port: 993,
        tls: TlsMode::Tls,
        username: "ann@example.com".into(),
        password: Secret::new(password.into()),
        certificate: None,
        authserv_id: authserv_id.map(str::to_owned),
    }
    .to_provider()
}

impl Env {
    fn new(server: FakeServer) -> Self {
        let clock = Arc::new(TestClock(Mutex::new(NOW.parse().unwrap())));
        Self {
            connector: ImapConnector::with_dial(clock.clone(), Arc::new(server.clone())),
            server,
            clock,
        }
    }

    async fn open_with(&self, password: &str) -> Arc<dyn MailProvider> {
        self.open_as(credentials(password)).await
    }

    async fn open_as(&self, credentials: ProviderCredentials) -> Arc<dyn MailProvider> {
        self.connector
            .open(AccountId::new(1), credentials, Arc::new(NoSink))
            .await
            .unwrap()
    }

    /// Another client moves the only mail of `from` to `to`, just before
    /// the server answers `command`.
    fn moved_before(&self, command: &str, from: &'static str, to: &'static str) {
        let act = move |state: &mut State| {
            let mail = state.folder(from).mails.remove(0);
            state.folder(to).take_in(mail);
        };
        self.server
            .with(|s| s.meanwhile = Some((command.into(), Box::new(act))));
    }

    async fn open(&self) -> Arc<dyn MailProvider> {
        self.open_with("pw-test").await
    }
}

fn generic() -> Env {
    Env::new(FakeServer::new(
        false,
        &[
            ("INBOX", ""),
            ("Junk", "\\Junk"),
            ("Sent", "\\Sent"),
            ("Trash", "\\Trash"),
            ("Drafts", "\\Drafts"),
            ("Clients", ""),
        ],
    ))
}

fn bridge() -> Env {
    Env::new(FakeServer::new(
        true,
        &[
            ("INBOX", ""),
            ("Archive", "\\Archive"),
            ("Spam", "\\Junk"),
            ("All Mail", "\\All"),
            ("Folders", "\\Noselect"),
            ("Folders/Clients", ""),
            ("Labels", "\\Noselect"),
            ("Labels/Mailbot: work", ""),
            ("Labels/Mailbot: Verrouill&AOk-", ""),
        ],
    ))
}

fn mail(n: u32) -> String {
    format!("Message-ID: <m{n}@example.com>\nX-Pm-Internal-Id: pm{n}\nSubject: s{n}\n\nbody {n}\n")
}

fn id(text: &str) -> ProviderMailId {
    ProviderMailId::new(text).unwrap()
}

fn key(n: u32) -> MessageKey {
    MessageKey::new(format!("<m{n}@example.com>")).unwrap()
}

fn unavailable(detail: &str) -> MailProviderError {
    MailProviderError::Unavailable {
        detail: detail.into(),
        retry_at: None,
    }
}

fn since() -> DateTime<Utc> {
    "2026-12-20T12:00:00Z".parse().unwrap()
}

// --- login -----------------------------------------------------------------

#[tokio::test]
async fn opening_an_account_makes_no_connection() {
    let env = generic();
    env.open().await;
    assert_eq!(env.server.with(|s| s.dials), 0);
}

#[tokio::test]
async fn a_refused_login_names_its_credentials_and_is_not_repeated() {
    let env = generic();
    env.server
        .with(|s| s.login = "NO [AUTHENTICATIONFAILED] private".into());
    let provider = env.open().await;
    for _ in 0..2 {
        assert_eq!(
            provider.folders().await.unwrap_err(),
            MailProviderError::Reconnect {
                detail: "imap_login_refused".into(),
                refused: Some(credentials("pw-test")),
            }
        );
    }
    assert_eq!(env.server.commands("LOGIN"), 1);
}

#[tokio::test]
async fn a_busy_server_does_not_blame_the_credentials() {
    let env = generic();
    env.server
        .with(|s| s.login = "NO [UNAVAILABLE] private".into());
    assert_eq!(
        env.open().await.folders().await.unwrap_err(),
        unavailable("imap_login_unavailable")
    );
}

#[tokio::test]
async fn bridge_must_refuse_for_ten_minutes_before_a_reconnection() {
    let env = bridge();
    env.server.with(|s| s.login = "NO no such user".into());
    let refused = |error: &MailProviderError| matches!(error, MailProviderError::Reconnect { .. });

    let first = env.open().await.folders().await.unwrap_err();
    assert_eq!(
        first,
        MailProviderError::Unavailable {
            detail: "imap_bridge_login_refused".into(),
            retry_at: Some("2026-12-23T12:01:00Z".parse().unwrap()),
        }
    );
    env.clock.advance(TimeDelta::seconds(599));
    assert!(!refused(&env.open().await.folders().await.unwrap_err()));
    // Other credentials start again from zero.
    env.clock.advance(TimeDelta::seconds(1));
    assert!(!refused(
        &env.open_with("pw-new").await.folders().await.unwrap_err()
    ));
    env.clock.advance(TimeDelta::minutes(10));
    assert_eq!(
        env.open_with("pw-new").await.folders().await.unwrap_err(),
        MailProviderError::Reconnect {
            detail: "imap_login_refused".into(),
            refused: Some(credentials("pw-new")),
        }
    );
}

#[tokio::test]
async fn a_login_that_works_forgets_the_refusals() {
    let env = bridge();
    env.server.with(|s| s.login = "NO no such user".into());
    env.open().await.folders().await.unwrap_err();
    env.clock.advance(TimeDelta::minutes(9));
    env.server.with(|s| s.login = "OK done".into());
    env.open().await.folders().await.unwrap();
    env.server.with(|s| s.login = "NO no such user".into());
    env.clock.advance(TimeDelta::minutes(2));
    assert!(matches!(
        env.open().await.folders().await.unwrap_err(),
        MailProviderError::Unavailable { .. }
    ));
}

// --- the connection --------------------------------------------------------

#[tokio::test]
async fn one_connection_serves_every_call_and_two_providers_have_two() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let (a, b) = (env.open().await, env.open().await);
    let one = id("100:1:INBOX");
    let (x, y, z) = tokio::join!(a.fetch(&one), a.fetch(&one), b.fetch(&one));
    assert!(x.is_ok() && y.is_ok() && z.is_ok());
    assert_eq!(env.server.with(|s| s.dials), 2);
}

#[tokio::test(start_paused = true)]
async fn a_lost_or_silent_connection_is_unavailable_and_replaced() {
    for (fault, detail) in [
        (Fault::Drop, "imap_unreachable"),
        (Fault::Stall, "imap_timeout"),
    ] {
        let env = generic();
        env.server.with(|s| s.fault = Some(("UID SEARCH", fault)));
        env.server.add("INBOX", &[], TODAY, &mail(1));
        let provider = env.open().await;
        let list = || provider.list(ListScope::Inbox, since(), 10);
        assert_eq!(list().await.unwrap_err(), unavailable(detail));
        assert_eq!(list().await.unwrap().items.len(), 1);
        assert_eq!(env.server.with(|s| s.dials), 2);
    }
}

#[tokio::test]
async fn a_refused_command_keeps_the_connection_and_the_server_text_out() {
    for (fault, expected) in [
        (Fault::No, unavailable("imap_no")),
        (
            Fault::Bad,
            MailProviderError::Failed {
                detail: "imap_bad".into(),
            },
        ),
    ] {
        let env = generic();
        env.server.with(|s| s.fault = Some(("LIST", fault)));
        let provider = env.open().await;
        assert_eq!(provider.folders().await.unwrap_err(), expected);
        assert!(provider.folders().await.is_ok());
        assert_eq!(env.server.with(|s| s.dials), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn an_idle_connection_is_checked_before_use() {
    let env = generic();
    let provider = env.open().await;
    provider.folders().await.unwrap();
    assert_eq!(env.server.commands("NOOP"), 0);
    tokio::time::advance(Duration::from_secs(31)).await;
    env.server.with(|s| s.fault = Some(("NOOP", Fault::Drop)));
    provider.folders().await.unwrap();
    assert_eq!(env.server.with(|s| s.dials), 2);
}

#[tokio::test(start_paused = true)]
async fn a_call_given_up_does_not_spoil_the_next() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server
        .with(|s| s.fault = Some(("UID SEARCH", Fault::Stall)));
    let provider = env.open().await;
    let list = || provider.list(ListScope::Inbox, since(), 10);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), list())
            .await
            .is_err()
    );
    assert_eq!(list().await.unwrap().items.len(), 1);
}

#[tokio::test]
async fn a_cut_answer_never_reads_as_an_empty_mailbox() {
    for command in ["LIST", "EXAMINE", "UID SEARCH", "UID FETCH"] {
        for (fault, detail) in [(Fault::Drop, "imap_unreachable"), (Fault::No, "imap_no")] {
            let env = generic();
            env.server.add("INBOX", &[], TODAY, &mail(1));
            env.server.with(|s| s.fault = Some((command, fault)));
            let result = env.open().await.inventory(10).await;
            assert_eq!(result.unwrap_err(), unavailable(detail), "{command}");
        }
    }
}

// --- listings --------------------------------------------------------------

#[tokio::test]
async fn a_listing_is_newest_first_since_the_instant() {
    let env = generic();
    env.server
        .add("INBOX", &["\\Seen"], "2026-12-22T10:00:00Z", &mail(1));
    env.server
        .add("INBOX", &[], "2026-12-20T11:59:59Z", &mail(2));
    env.server
        .add("INBOX", &[], "2026-12-20T12:00:00Z", "Subject: no key\n\n");
    env.server.add("INBOX", &[], TODAY, &mail(4));
    env.server.add("INBOX", &["\\Deleted"], TODAY, &mail(5));
    let provider = env.open().await;

    let listing = provider.list(ListScope::Inbox, since(), 10).await.unwrap();

    let read: Vec<_> = listing
        .items
        .iter()
        .map(|l| (l.id.as_str(), l.key.clone(), l.is_read))
        .collect();
    assert_eq!(
        read,
        [
            ("100:4:INBOX", Some(key(4)), Some(false)),
            ("100:1:INBOX", Some(key(1)), Some(true)),
            ("100:3:INBOX", None, Some(false)),
        ]
    );
    assert!(listing.complete);

    let exact = provider.list(ListScope::Inbox, since(), 3).await.unwrap();
    assert!(exact.complete);
    let cut = provider.list(ListScope::Inbox, since(), 2).await.unwrap();
    assert_eq!((cut.items.len(), cut.complete), (2, false));
    assert_eq!(cut.items[0].id.as_str(), "100:4:INBOX");
}

#[tokio::test]
async fn each_scope_reads_its_folder_and_a_missing_one_is_empty() {
    let env = generic();
    env.server.add("Junk", &[], TODAY, &mail(1));
    env.server.add("Sent", &[], TODAY, &mail(2));
    let provider = env.open().await;
    let junk = provider.list(ListScope::Junk, since(), 10).await.unwrap();
    assert_eq!(junk.items[0].id.as_str(), "101:1:Junk");
    let sent = provider.list(ListScope::Sent, since(), 10).await.unwrap();
    assert_eq!(sent.items[0].id.as_str(), "102:1:Sent");

    let bare = Env::new(FakeServer::new(false, &[("INBOX", "")]));
    let none = bare
        .open()
        .await
        .list(ListScope::Junk, since(), 10)
        .await
        .unwrap();
    assert!(none.items.is_empty() && none.complete);
}

#[tokio::test]
async fn the_inventory_covers_the_mailbox_and_says_when_it_is_cut() {
    let env = bridge();
    for folder in [
        "INBOX",
        "Folders/Clients",
        "All Mail",
        "Labels/Mailbot: work",
    ] {
        env.server.add(folder, &["\\Seen"], TODAY, &mail(1));
    }
    env.server.add("INBOX", &["\\Deleted"], TODAY, &mail(2));
    env.server.add("INBOX", &[], TODAY, &mail(3));
    let provider = env.open().await;

    let all = provider.inventory(10).await.unwrap();
    let read: Vec<_> = all
        .mails
        .iter()
        .map(|m| (m.provider_id.as_str(), m.key.clone(), m.is_read))
        .collect();
    assert_eq!(
        read,
        [
            ("100:1:INBOX", Some(key(1)), Some(true)),
            ("100:3:INBOX", Some(key(3)), Some(false)),
            ("105:1:Folders/Clients", Some(key(1)), Some(true)),
        ]
    );
    assert_eq!(
        all.mails[2]
            .location
            .as_ref()
            .unwrap()
            .folder_path()
            .unwrap()
            .to_path_string(),
        "Clients"
    );
    assert!(all.complete.present && all.complete.locations && all.complete.read);

    let cut = provider.inventory(1).await.unwrap();
    assert!(!cut.complete.present && !cut.complete.locations && !cut.complete.read);
    assert_eq!(cut.mails[0].provider_id.as_str(), "100:3:INBOX");
}

#[tokio::test]
async fn folders_are_the_users_only() {
    let env = generic();
    let paths = env.open().await.folders().await.unwrap();
    assert_eq!(
        paths.iter().map(|p| p.to_path_string()).collect::<Vec<_>>(),
        ["Clients"]
    );
}

// --- one mail --------------------------------------------------------------

#[tokio::test]
async fn a_mail_is_read_without_being_marked() {
    let env = generic();
    env.server.add(
        "INBOX",
        &["Mailbot-work", "MailbotLocked", "$Forwarded"],
        TODAY,
        &format!("From: Bob <bob@example.org>\n{}", mail(1)),
    );
    let got = env.open().await.fetch(&id("100:1:INBOX")).await.unwrap();
    assert_eq!(
        got.meta.received_at,
        TODAY.parse::<DateTime<Utc>>().unwrap()
    );
    assert_eq!(got.meta.location, Location::Inbox);
    assert_eq!((got.meta.is_read, got.meta.locked), (Some(false), true));
    assert_eq!(
        (got.tag.as_deref(), got.body.as_str()),
        (Some("work"), "body 1")
    );
    assert_eq!(env.server.commands("SELECT"), 0);
    let marks = env
        .server
        .with(|s| s.commands.iter().any(|c| c.contains("BODY[")));
    assert!(!marks, "only BODY.PEEK leaves a mail unread");
}

#[tokio::test]
async fn an_id_that_names_no_mail_is_not_found() {
    let env = generic();
    env.server.add("INBOX", &["\\Deleted"], TODAY, &mail(1));
    env.server.add("INBOX", &[], TODAY, &mail(2));
    env.server.add("Drafts", &[], TODAY, &mail(3));
    let provider = env.open().await;
    for gone in [
        "100:1:INBOX",
        "100:9:INBOX",
        "999:2:INBOX",
        "104:1:Drafts",
        "1:1:Nope",
        "gmail-like-id",
    ] {
        assert_eq!(
            provider.fetch(&id(gone)).await.unwrap_err(),
            MailProviderError::NotFound,
            "{gone}"
        );
    }
    assert!(provider.fetch(&id("100:2:INBOX")).await.is_ok());
}

#[tokio::test]
async fn proton_is_the_trusted_server_on_bridge_only() {
    let signed = |n: u32| {
        format!(
            "Authentication-Results: mail.protonmail.ch; dkim=pass\n\
             Authentication-Results: mail.protonmail.ch; dmarc=pass header.from=example.org\n\
             From: bob@example.org\n{}",
            mail(n)
        )
    };
    for (env, passed) in [(bridge(), true), (generic(), false)] {
        env.server.add("INBOX", &[], TODAY, &signed(1));
        let got = env.open().await.fetch(&id("100:1:INBOX")).await.unwrap();
        assert_eq!(got.meta.dmarc_passed, passed);
    }
}

// --- locate ----------------------------------------------------------------

#[tokio::test]
async fn a_moved_mail_is_found_by_its_exact_key() {
    let env = generic();
    env.server
        .add("Clients", &[], TODAY, "Message-ID: <m1@example.com>x\n\n");
    env.server.add("Clients", &[], TODAY, &mail(1));
    env.server.add("Sent", &[], TODAY, &mail(1));
    env.server.add("Drafts", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let old = id("100:1:INBOX");

    let found = provider.locate(&old, Some(&key(1))).await.unwrap();
    assert_eq!(found.id.as_str(), "105:2:Clients");
    assert_eq!(provider.locate(&found.id, None).await.unwrap(), found);
    assert_eq!(
        provider.locate(&old, None).await.unwrap_err(),
        MailProviderError::NotFound
    );
    assert_eq!(
        provider.locate(&old, Some(&key(9))).await.unwrap_err(),
        MailProviderError::NotFound
    );
}

#[tokio::test]
async fn a_lookup_that_cannot_tell_is_never_not_found() {
    let env = generic();
    env.server.add("Clients", &[], TODAY, &mail(1));
    env.server.add("Trash", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let old = id("100:1:INBOX");
    for (key, detail) in [
        (key(1), "imap_key_ambiguous"),
        (
            MessageKey::new("<é@example.com>").unwrap(),
            "imap_key_unsearchable",
        ),
    ] {
        assert_eq!(
            provider.locate(&old, Some(&key)).await.unwrap_err(),
            MailProviderError::Failed {
                detail: detail.into()
            }
        );
    }
}

// --- tags and lock ---------------------------------------------------------

#[tokio::test]
async fn keywords_tell_the_tags_and_the_lock() {
    let env = generic();
    env.server.add("INBOX", &["Mailbot-work"], TODAY, &mail(1));
    env.server
        .add("Trash", &["mailbot-work", "MailbotLocked"], TODAY, &mail(2));
    env.server
        .add("INBOX", &["Mailbot-work", "\\Deleted"], TODAY, &mail(3));
    let provider = env.open().await;
    let keys = [
        TagKey::from_stored("work").unwrap(),
        TagKey::from_stored("shop").unwrap(),
    ];

    let tagged = provider.tagged(&keys).await.unwrap();

    assert!(tagged.complete);
    let under = |wanted: &str| {
        let (_, mails) = tagged.keys.iter().find(|(k, _)| k == wanted).unwrap();
        let mut ids: Vec<_> = mails.iter().map(|m| m.as_str().to_owned()).collect();
        ids.sort();
        ids
    };
    assert_eq!(under("work"), ["100:1:INBOX", "103:1:Trash"]);
    assert!(under("shop").is_empty());
    let locked = provider.locked_ids().await.unwrap();
    assert_eq!(
        (locked.ids, locked.complete),
        (vec![id("103:1:Trash")], true)
    );
}

#[tokio::test]
async fn a_server_without_keywords_concludes_nothing() {
    let env = generic();
    env.server.with(|s| s.keywords = false);
    let provider = env.open().await;
    let keys = [TagKey::from_stored("work").unwrap()];
    assert!(!provider.tagged(&keys).await.unwrap().complete);
    assert!(!provider.locked_ids().await.unwrap().complete);
}

#[tokio::test]
async fn bridge_labels_name_the_mail_where_it_sits() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.add("INBOX", &[], TODAY, &mail(2));
    env.server.add("Folders/Clients", &[], TODAY, &mail(3));
    for n in [2, 3] {
        env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(n));
    }
    env.server
        .add("Labels/Mailbot: Verrouill&AOk-", &[], TODAY, &mail(3));
    let provider = env.open().await;

    let tagged = provider.tagged(&[]).await.unwrap();
    assert!(tagged.complete);
    assert_eq!(
        tagged.keys,
        [(
            "work".to_owned(),
            [id("100:2:INBOX"), id("105:1:Folders/Clients")].into()
        )]
    );
    assert_eq!(
        provider.locked_ids().await.unwrap().ids,
        [id("105:1:Folders/Clients")]
    );
    let labelled = provider.fetch(&id("105:1:Folders/Clients")).await.unwrap();
    assert_eq!(
        (labelled.tag.as_deref(), labelled.meta.locked),
        (Some("work"), true)
    );
    let plain = provider.fetch(&id("100:1:INBOX")).await.unwrap();
    assert_eq!((plain.tag, plain.meta.locked), (None, false));
}

#[tokio::test]
async fn bridge_folders_are_read_again_only_for_what_changed() {
    let env = bridge();
    for n in [1, 2] {
        env.server.add("INBOX", &[], TODAY, &mail(n));
        env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(n));
    }
    let tagged = async || env.open().await.tagged(&[]).await.unwrap().keys;
    assert_eq!(tagged().await[0].1.len(), 2);

    // One leaves, one comes: the count is the same.
    env.server.with(|s| {
        s.folder("INBOX").mails.remove(0);
        s.commands.clear();
    });
    env.server.add("INBOX", &[], TODAY, &mail(3));
    env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(3));
    let expected = [id("100:2:INBOX"), id("100:3:INBOX")].into();
    assert_eq!(tagged().await, [("work".to_owned(), expected)]);
    assert_eq!(env.server.commands("UID FETCH 1:"), 0);

    // Another UIDVALIDITY: nothing kept holds.
    env.server.with(|s| s.folder("INBOX").validity = 500);
    let expected = [id("500:2:INBOX"), id("500:3:INBOX")].into();
    assert_eq!(tagged().await, [("work".to_owned(), expected)]);
}

// --- moves -----------------------------------------------------------------

fn path(text: &str) -> FolderPath {
    FolderPath::parse(text).unwrap()
}

fn rejected(detail: &str) -> MailProviderError {
    MailProviderError::Rejected {
        detail: detail.into(),
    }
}

/// The UIDs in a folder.
fn uids(env: &Env, name: &str) -> Vec<u32> {
    env.server
        .with(|s| s.folder(name).mails.iter().map(|m| m.uid).collect())
}

#[tokio::test]
async fn a_move_is_one_command_and_gives_the_new_id() {
    for (env, clients) in [(generic(), "Clients"), (bridge(), "Folders/Clients")] {
        env.server.add("INBOX", &["\\Seen"], TODAY, &mail(1));
        env.server.add(clients, &[], TODAY, &mail(2));
        let provider = env.open().await;
        let moved = provider
            .move_to(
                &id("100:1:INBOX"),
                &Location::Inbox,
                &Move::Folder(path("Clients")),
            )
            .await
            .unwrap();
        assert_eq!(moved, id(&format!("105:2:{clients}")));
        assert_eq!(uids(&env, "INBOX"), [0u32; 0]);
        assert_eq!(env.server.commands("UID MOVE"), 1);
        assert_eq!(env.server.commands("UID EXPUNGE"), 0);
        let fetched = provider.fetch(&moved).await.unwrap();
        assert_eq!(fetched.meta.location, Location::Folder(path("Clients")));
    }
}

#[tokio::test]
async fn each_place_has_its_folder_and_never_a_subfolder() {
    let env = generic();
    env.server.with(|s| {
        s.folders.insert(0, folder("Junk/Old", ""));
        s.folders.push(folder("Archive", "\\Archive"));
    });
    let provider = env.open().await;
    for (to, place) in [
        (Move::Junk, "Junk"),
        (Move::Trash, "Trash"),
        (Move::Archive, "Archive"),
    ] {
        env.server.add("INBOX", &[], TODAY, &mail(1));
        let uid = uids(&env, "INBOX")[0];
        let moved = provider
            .move_to(&id(&format!("100:{uid}:INBOX")), &Location::Inbox, &to)
            .await
            .unwrap();
        assert!(moved.as_str().ends_with(&format!(":{place}")), "{moved:?}");
        let back = provider
            .move_to(&moved, &Location::Junk, &Move::Inbox)
            .await;
        assert!(back.unwrap().as_str().ends_with(":INBOX"));
        env.server.with(|s| s.folder("INBOX").mails.clear());
    }
}

#[tokio::test]
async fn a_mail_goes_back_from_the_trash_to_its_folder() {
    for (env, clients) in [(generic(), "Clients"), (bridge(), "Folders/Clients")] {
        env.server.with(|s| {
            if !s.folders.iter().any(|f| f.name == "Trash") {
                s.folders.push(folder("Trash", "\\Trash"));
            }
        });
        env.server.add(clients, &[], TODAY, &mail(1));
        let provider = env.open().await;
        let there = Location::Folder(path("Clients"));
        let stored = id(&format!("105:1:{clients}"));
        let trashed = provider.move_to(&stored, &there, &Move::Trash).await;
        let trashed = trashed.unwrap();
        assert_eq!(uids(&env, clients), [0u32; 0]);
        let back = provider
            .move_to(&trashed, &Location::Trash, &Move::Folder(path("Clients")))
            .await
            .unwrap();
        assert_eq!(uids(&env, clients).len(), 1);
        assert_eq!(provider.fetch(&back).await.unwrap().meta.location, there);
    }
}

#[tokio::test]
async fn a_mail_already_there_or_gone_is_not_moved() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.add("INBOX", &["\\Deleted"], TODAY, &mail(2));
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    let stay = provider.move_to(&one, &Location::Junk, &Move::Inbox).await;
    assert_eq!(stay.unwrap(), one);
    for gone in [
        "100:2:INBOX",
        "100:9:INBOX",
        "7:1:INBOX",
        "100:1:Nowhere",
        "x",
    ] {
        let moved = provider
            .move_to(&id(gone), &Location::Inbox, &Move::Folder(path("New")))
            .await;
        assert_eq!(moved.unwrap_err(), MailProviderError::NotFound, "{gone}");
    }
    assert_eq!(env.server.commands("UID MOVE"), 0);
    assert_eq!(env.server.commands("CREATE"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_move_whose_outcome_is_unknown_is_unavailable_and_sent_once() {
    for (fault, detail, done) in [
        (Fault::Drop, "imap_unreachable", false),
        (Fault::DropAfter, "imap_unreachable", true),
        (Fault::Stall, "imap_timeout", false),
        (Fault::GarbageAfter, "imap_move_unconfirmed", true),
        // Bridge, for a mail another session moved meanwhile.
        (Fault::Nothing, "imap_move_unconfirmed", false),
        // Bridge, when Proton failed halfway.
        (Fault::No, "imap_no", false),
    ] {
        let env = generic();
        env.server.add("INBOX", &[], TODAY, &mail(1));
        env.server.with(|s| s.fault = Some(("UID MOVE", fault)));
        let provider = env.open().await;
        let one = id("100:1:INBOX");
        let moved = provider.move_to(&one, &Location::Inbox, &Move::Trash).await;
        assert_eq!(moved.unwrap_err(), unavailable(detail), "{fault:?}");
        assert_eq!(env.server.commands("UID MOVE"), 1, "{fault:?}");
        // What the application asks next tells what happened.
        let found = provider.locate(&one, Some(&key(1))).await.unwrap();
        let expected = if done { "103:1:Trash" } else { "100:1:INBOX" };
        assert_eq!(found.id, id(expected), "{fault:?}");
    }
}

#[tokio::test]
async fn a_move_without_copyuid_is_not_taken_as_done() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.with(|s| s.no_copy_uid = true);
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    let moved = provider.move_to(&one, &Location::Inbox, &Move::Trash).await;
    assert_eq!(moved.unwrap_err(), unavailable("imap_move_unconfirmed"));
    let found = provider.locate(&one, Some(&key(1))).await.unwrap();
    assert_eq!(found.location, Location::Trash);
}

#[tokio::test]
async fn a_refused_move_is_final() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server
        .with(|s| s.fault = Some(("UID MOVE", Fault::Bad)));
    let moved = env
        .open()
        .await
        .move_to(&id("100:1:INBOX"), &Location::Inbox, &Move::Trash)
        .await;
    assert_eq!(
        moved.unwrap_err(),
        MailProviderError::Failed {
            detail: "imap_bad".into()
        }
    );
}

#[tokio::test]
async fn a_missing_folder_is_made_level_by_level_before_the_move() {
    for (env, root) in [(generic(), ""), (bridge(), "Folders/")] {
        env.server.add("INBOX", &[], TODAY, &mail(1));
        let provider = env.open().await;
        let to = Move::Folder(path("Clients/Été & fils/2026"));
        let moved = provider
            .move_to(&id("100:1:INBOX"), &Location::Inbox, &to)
            .await
            .unwrap();
        let made: Vec<String> = env.server.with(|s| {
            let made = s.commands.iter().filter_map(|c| c.strip_prefix("CREATE "));
            made.map(str::to_owned).collect()
        });
        let level = format!("{root}Clients/&AMk-t&AOk- &- fils");
        assert_eq!(made, [format!("\"{level}\""), format!("\"{level}/2026\"")]);
        assert_eq!(env.server.commands("SUBSCRIBE"), 2);
        let place = provider.fetch(&moved).await.unwrap().meta.location;
        assert_eq!(place, Location::Folder(path("Clients/Été & fils/2026")));
    }
}

#[tokio::test]
async fn a_new_folder_goes_under_inbox_where_all_the_others_are() {
    let env = Env::new(FakeServer::new(
        false,
        &[("INBOX", ""), ("INBOX/Trash", "\\Trash")],
    ));
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let to = Move::Folder(path("Clients"));
    let moved = env
        .open()
        .await
        .move_to(&id("100:1:INBOX"), &Location::Inbox, &to)
        .await;
    assert_eq!(moved.unwrap(), id("102:1:INBOX/Clients"));
}

#[tokio::test]
async fn only_archive_is_made_among_the_special_folders() {
    let env = Env::new(FakeServer::new(false, &[("INBOX", "")]));
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    for to in [Move::Junk, Move::Trash] {
        let moved = provider.move_to(&one, &Location::Inbox, &to).await;
        assert_eq!(moved.unwrap_err(), rejected("imap_folder_missing"));
    }
    assert_eq!(env.server.commands("CREATE"), 0);
    let moved = provider
        .move_to(&one, &Location::Inbox, &Move::Archive)
        .await;
    assert_eq!(moved.unwrap(), id("101:1:Archive"));

    // Two folders look like the archive: neither is, and no third is made.
    let env = Env::new(FakeServer::new(
        false,
        &[("INBOX", ""), ("Archives", ""), ("archive", "")],
    ));
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let moved = provider
        .move_to(&one, &Location::Inbox, &Move::Archive)
        .await;
    assert_eq!(moved.unwrap_err(), rejected("imap_folder_missing"));
    assert_eq!(env.server.commands("CREATE"), 0);
}

#[tokio::test]
async fn a_folder_that_cannot_be_made_stops_the_move() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.with(|s| s.fault = Some(("CREATE", Fault::No)));
    let provider = env.open().await;
    let to = Move::Folder(path("New"));
    let one = id("100:1:INBOX");
    let moved = provider.move_to(&one, &Location::Inbox, &to).await;
    assert_eq!(moved.unwrap_err(), unavailable("imap_no"));
    // Another client made it just before.
    env.server.with(|s| {
        s.meanwhile = Some((
            "CREATE".into(),
            Box::new(|s| s.folders.push(folder("New", ""))),
        ));
    });
    let moved = provider.move_to(&one, &Location::Inbox, &to).await;
    assert_eq!(moved.unwrap(), id("900:1:New"));
}

#[tokio::test]
async fn a_folder_removed_since_it_was_listed_is_made_at_the_next_try() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    provider.folders().await.unwrap();
    env.server
        .with(|s| s.folders.retain(|f| f.name != "Clients"));
    let to = Move::Folder(path("Clients"));
    let one = id("100:1:INBOX");
    let moved = provider.move_to(&one, &Location::Inbox, &to).await;
    assert_eq!(moved.unwrap_err(), unavailable("imap_no"));
    assert_eq!(env.server.commands("UID MOVE"), 1);
    assert!(provider.move_to(&one, &Location::Inbox, &to).await.is_ok());
}

#[tokio::test]
async fn two_sessions_moving_one_mail_send_one_move() {
    // Tried on real servers: two moves at once leave two copies on Dovecot,
    // and none in any folder on Bridge.
    for env in [generic(), bridge()] {
        env.server.add("INBOX", &[], TODAY, &mail(1));
        let (a, b) = (env.open().await, env.open().await);
        let one = id("100:1:INBOX");
        let to = Move::Folder(path("Clients"));
        let (x, y) = tokio::join!(
            a.move_to(&one, &Location::Inbox, &to),
            b.move_to(&one, &Location::Inbox, &to)
        );
        assert_eq!(env.server.commands("UID MOVE"), 1);
        assert_eq!([&x, &y].iter().filter(|r| r.is_ok()).count(), 1);
        assert!([x, y].contains(&Err(MailProviderError::NotFound)));
        for provider in [a, b] {
            let found = provider.locate(&one, Some(&key(1))).await.unwrap();
            assert_eq!(found.location, Location::Folder(path("Clients")));
        }
    }
}

#[tokio::test]
async fn a_session_sees_at_once_what_another_wrote() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let (a, b) = (env.open().await, env.open().await);
    let one = id("100:1:INBOX");
    assert_eq!(b.fetch(&one).await.unwrap().tag, None);
    a.set_tag(&one, Some(&tag("work"))).await.unwrap();
    assert_eq!(a.set_locked(&one, true).await, Ok(LockWritten::Yes));
    // Not from the folder and the labels it read before.
    let examined = env.server.commands("EXAMINE \"INBOX\"");
    let mail = b.fetch(&one).await.unwrap();
    assert_eq!(
        (mail.tag.as_deref(), mail.meta.locked),
        (Some("work"), true)
    );
    assert_eq!(env.server.commands("EXAMINE \"INBOX\""), examined + 1);
}

#[tokio::test]
async fn a_lookup_opens_the_folder_again() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    for examined in [1, 2] {
        let found = provider.locate(&id("100:1:INBOX"), None).await;
        assert!(found.is_ok());
        assert_eq!(env.server.commands("EXAMINE"), examined);
    }
}

#[tokio::test]
async fn a_copyuid_of_another_mail_proves_nothing() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.with(|s| s.other_copy_uid = true);
    let moved = env
        .open()
        .await
        .move_to(&id("100:1:INBOX"), &Location::Inbox, &Move::Trash)
        .await;
    assert_eq!(moved.unwrap_err(), unavailable("imap_move_unconfirmed"));
}

#[tokio::test]
async fn a_read_state_written_by_one_session_is_seen_by_the_other() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let (a, b) = (env.open().await, env.open().await);
    let one = id("100:1:INBOX");
    b.fetch(&one).await.unwrap();
    a.set_read(&one, true).await.unwrap();
    let examined = env.server.commands("EXAMINE \"INBOX\"");
    assert_eq!(b.fetch(&one).await.unwrap().meta.is_read, Some(true));
    assert_eq!(env.server.commands("EXAMINE \"INBOX\""), examined + 1);
}

#[tokio::test]
async fn a_refused_subscription_does_not_stop_the_move() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server
        .with(|s| s.fault = Some(("SUBSCRIBE", Fault::No)));
    let to = Move::Folder(path("New"));
    let provider = env.open().await;
    let moved = provider
        .move_to(&id("100:1:INBOX"), &Location::Inbox, &to)
        .await;
    assert!(moved.is_ok(), "{moved:?}");
}

#[tokio::test]
async fn a_folder_made_since_the_last_list_is_found() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let (moving, writing) = (env.open().await, env.open().await);
    moving.folders().await.unwrap();
    writing.folders().await.unwrap();
    env.server.with(|s| s.folders.push(folder("New", "")));
    env.server.add("New", &[], TODAY, &mail(2));
    assert_eq!(writing.set_read(&id("900:1:New"), true).await, Ok(()));
    let to = Move::Folder(path("New"));
    let moved = moving
        .move_to(&id("100:1:INBOX"), &Location::Inbox, &to)
        .await;
    assert_eq!(moved.unwrap(), id("900:2:New"));
    assert_eq!(env.server.commands("CREATE"), 0);
}

#[tokio::test]
async fn a_folder_the_user_may_not_open_takes_no_write() {
    let env = Env::new(FakeServer::new(
        false,
        &[("INBOX", ""), ("Shared", "\\Forbidden")],
    ));
    let provider = env.open().await;
    assert_eq!(
        provider.set_read(&id("101:1:Shared"), true).await,
        Err(MailProviderError::NotFound)
    );
}

// --- writing tags, lock and read state -------------------------------------

fn tag(name: &str) -> TagKey {
    TagKey::from_stored(name).unwrap()
}

const LOCK: &str = "Labels/Mailbot: Verrouill&AOk-";

#[tokio::test]
async fn keywords_are_replaced_and_leave_the_others() {
    let env = generic();
    env.server.add(
        "INBOX",
        &["\\Seen", "$Forwarded", "mailbot-shop", "MailbotLocked"],
        TODAY,
        &mail(1),
    );
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    let state = async || {
        let got = provider.fetch(&one).await.unwrap();
        (got.tag, got.meta.locked, got.meta.is_read == Some(true))
    };
    provider.set_tag(&one, Some(&tag("work"))).await.unwrap();
    assert_eq!(state().await, (Some("work".into()), true, true));
    assert_eq!(provider.set_locked(&one, false).await, Ok(LockWritten::Yes));
    provider.set_read(&one, false).await.unwrap();
    assert_eq!(state().await, (Some("work".into()), false, false));
    provider.set_tag(&one, None).await.unwrap();
    assert_eq!(provider.set_locked(&one, true).await, Ok(LockWritten::Yes));
    provider.set_read(&one, true).await.unwrap();
    assert_eq!(state().await, (None, true, true));
    let flags = env
        .server
        .with(|s| s.folder("INBOX").mails[0].flags.clone());
    assert!(flags.contains(&"$Forwarded".to_owned()));
    assert_eq!(env.server.commands("UID EXPUNGE"), 0);
}

#[tokio::test]
async fn a_server_without_keywords_lets_the_sorting_go_on() {
    let env = generic();
    env.server.with(|s| s.keywords = false);
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    assert_eq!(provider.set_tag(&one, Some(&tag("work"))).await, Ok(()));
    let locked = provider.set_locked(&one, true).await;
    assert_eq!(locked, Ok(LockWritten::Unsupported));
    // It holds none, as asked.
    let unlocked = provider.set_locked(&one, false).await;
    assert_eq!(unlocked, Ok(LockWritten::Yes));
    assert_eq!(env.server.commands("UID STORE"), 0);
}

#[tokio::test]
async fn a_folder_without_keywords_does_not_stop_the_sorting() {
    let env = generic();
    env.server
        .with(|s| s.folders.push(folder("Shared", "\\Keywordless")));
    env.server.add("Shared", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let one = id("900:1:Shared");
    assert_eq!(provider.set_tag(&one, Some(&tag("work"))).await, Ok(()));
    let locked = provider.set_locked(&one, true).await;
    assert_eq!(locked, Ok(LockWritten::Unsupported));
    assert_eq!(env.server.commands("UID STORE"), 0);
    // Neither can a lock it holds be taken off.
    env.server
        .add("Shared", &["MailbotLocked"], TODAY, &mail(3));
    let unlocked = provider.set_locked(&id("900:2:Shared"), false).await;
    assert_eq!(unlocked, Ok(LockWritten::Unsupported));
    assert_eq!(env.server.commands("UID STORE"), 0);
    // In the inbox of the same mailbox, it is taken.
    env.server.add("INBOX", &[], TODAY, &mail(2));
    let locked = provider.set_locked(&id("100:1:INBOX"), true).await;
    assert_eq!(locked, Ok(LockWritten::Yes));
    assert_eq!(env.server.commands("UID STORE"), 1);
}

#[tokio::test]
async fn a_login_answered_bad_is_refused_and_not_tried_again() {
    let env = generic();
    env.server.with(|s| s.login = "BAD private words".into());
    assert_eq!(
        connect(&env, login()).await,
        Err(ConnectFailure::LoginRefused)
    );
    let provider = env.open().await;
    for _ in 0..2 {
        assert_eq!(
            provider.folders().await.unwrap_err(),
            MailProviderError::Reconnect {
                detail: "imap_login_refused".into(),
                refused: Some(credentials("pw-test")),
            }
        );
    }
    assert_eq!(env.server.commands("LOGIN"), 2);
}

#[tokio::test]
async fn a_mail_gone_takes_no_write() {
    for env in [generic(), bridge()] {
        env.server.add("INBOX", &["\\Deleted"], TODAY, &mail(1));
        let provider = env.open().await;
        let gone = id("100:1:INBOX");
        let missing = Err(MailProviderError::NotFound);
        assert_eq!(provider.set_tag(&gone, Some(&tag("work"))).await, missing);
        let locked = provider.set_locked(&gone, true).await;
        assert_eq!(locked.map(|_| ()), missing);
        assert_eq!(provider.set_read(&gone, true).await, missing);
        assert_eq!(env.server.commands("UID STORE"), 0);
        assert_eq!(env.server.commands("UID COPY"), 0);
    }
}

#[tokio::test]
async fn bridge_labels_a_mail_and_leaves_it_where_it_is() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    let state = async || {
        let got = provider.fetch(&one).await.unwrap();
        (got.tag, got.meta.locked)
    };
    assert_eq!(state().await, (None, false));
    provider.set_tag(&one, Some(&tag("work"))).await.unwrap();
    assert_eq!(provider.set_locked(&one, true).await, Ok(LockWritten::Yes));
    assert_eq!(state().await, (Some("work".into()), true));
    // Already so: nothing to do.
    provider.set_tag(&one, Some(&tag("work"))).await.unwrap();
    assert_eq!(env.server.commands("UID COPY"), 2);

    // Another tag, whose label is made; the lock is not a tag.
    provider.set_tag(&one, Some(&tag("shop"))).await.unwrap();
    assert_eq!(env.server.commands("CREATE \"Labels/Mailbot: shop\""), 1);
    assert_eq!(state().await, (Some("shop".into()), true));
    assert_eq!(uids(&env, "Labels/Mailbot: work"), [0u32; 0]);
    assert_eq!(env.server.commands("UID EXPUNGE"), 0);

    provider.set_tag(&one, None).await.unwrap();
    assert_eq!(state().await, (None, true));
    assert_eq!(provider.set_locked(&one, false).await, Ok(LockWritten::Yes));
    assert_eq!(state().await, (None, false));
    assert_eq!(uids(&env, "INBOX"), [1]);
}

#[tokio::test]
async fn bridge_expunges_from_the_tools_labels_only() {
    let env = bridge();
    env.server.with(|s| {
        s.folders.push(folder("Labels/Holidays", ""));
        s.folders.push(folder("Labels/Mailbot: shop", ""));
        s.folders.push(folder("Trash", "\\Trash"));
    });
    let all = ["Labels/Mailbot: work", "Labels/Mailbot: shop", LOCK];
    for name in all.into_iter().chain(["Labels/Holidays", "Trash", "INBOX"]) {
        env.server.add(name, &[], TODAY, &mail(9));
        env.server.add(name, &["\\Deleted"], TODAY, &mail(8));
        env.server.add(name, &[], TODAY, &mail(1));
    }
    let provider = env.open().await;
    let one = id("100:3:INBOX");
    provider.set_tag(&one, Some(&tag("new"))).await.unwrap();
    provider.set_tag(&one, None).await.unwrap();
    assert_eq!(provider.set_locked(&one, false).await, Ok(LockWritten::Yes));
    provider.set_read(&one, true).await.unwrap();
    provider
        .move_to(&one, &Location::Inbox, &Move::Trash)
        .await
        .unwrap();

    let commands = env.server.with(|s| s.commands.clone());
    let mut open = "";
    let mut expunged = 0;
    for command in &commands {
        if command.starts_with("SELECT ") || command.starts_with("EXAMINE ") {
            open = command;
        }
        assert!(!command.starts_with("EXPUNGE") && !command.starts_with("CLOSE"));
        if command.contains("EXPUNGE") || command.contains("\\Deleted") {
            assert!(open.starts_with("SELECT \"Labels/Mailbot: "), "{open}");
            expunged += 1;
        }
    }
    assert!(expunged > 0);
    // What another client flagged or labelled stays.
    for name in all {
        assert_eq!(uids(&env, name), [1, 2], "{name}");
    }
    assert_eq!(uids(&env, "Labels/Holidays"), [1, 2, 3]);
    assert_eq!(uids(&env, "INBOX"), [1, 2]);
    assert_eq!(uids(&env, "Trash"), [1, 2, 3, 4]);
}

#[tokio::test]
async fn a_label_removal_cut_halfway_is_finished_by_the_next_write() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(1));
    env.server
        .with(|s| s.fault = Some(("UID EXPUNGE", Fault::Drop)));
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    assert_eq!(
        provider.set_tag(&one, None).await,
        Err(unavailable("imap_unreachable"))
    );
    assert_eq!(uids(&env, "Labels/Mailbot: work"), [1]);
    provider.set_tag(&one, None).await.unwrap();
    assert_eq!(uids(&env, "Labels/Mailbot: work"), [0u32; 0]);
}

#[tokio::test]
async fn a_label_that_may_not_be_set_is_not_taken_as_set() {
    for (with_other, command) in [(false, "UID COPY"), (true, "UID MOVE")] {
        let env = bridge();
        env.server.add("INBOX", &[], TODAY, &mail(1));
        if with_other {
            env.server.with(|s| {
                s.folders.push(folder("Labels/Mailbot: shop", ""));
            });
            env.server.add("Labels/Mailbot: shop", &[], TODAY, &mail(1));
        }
        env.server
            .with(|s| s.fault = Some((command, Fault::Nothing)));
        assert_eq!(
            env.open()
                .await
                .set_tag(&id("100:1:INBOX"), Some(&tag("work")))
                .await,
            Err(unavailable("imap_move_unconfirmed")),
            "{command}"
        );
    }
}

#[tokio::test]
async fn a_mail_bridge_gives_no_id_for_is_not_labelled() {
    let env = bridge();
    env.server
        .add("INBOX", &[], TODAY, "Message-ID: <m1@example.com>\n\n");
    let provider = env.open().await;
    assert_eq!(
        provider.set_locked(&id("100:1:INBOX"), true).await,
        Err(MailProviderError::Failed {
            detail: "imap_internal_id_missing".into()
        })
    );
}

#[tokio::test]
async fn a_tag_or_a_lock_set_again_stays() {
    let env = generic();
    env.server.add(
        "INBOX",
        &["mailbot-Work", "MailbotLocked", "\\Seen"],
        TODAY,
        &mail(1),
    );
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    provider.set_tag(&one, Some(&tag("work"))).await.unwrap();
    assert_eq!(provider.set_locked(&one, true).await, Ok(LockWritten::Yes));
    provider.set_read(&one, true).await.unwrap();
    assert_eq!(env.server.commands("UID STORE"), 0);
    let mail = provider.fetch(&one).await.unwrap();
    assert!(mail.tag.is_some() && mail.meta.locked);

    let env = bridge();
    env.server
        .with(|s| s.folder("Labels/Mailbot: work").name = "Labels/mailbot: Work".into());
    env.server.add("INBOX", &[], TODAY, &self::mail(1));
    env.server
        .add("Labels/mailbot: Work", &[], TODAY, &self::mail(1));
    let provider = env.open().await;
    provider.set_tag(&one, Some(&tag("work"))).await.unwrap();
    for command in ["CREATE", "UID COPY", "UID MOVE", "UID STORE"] {
        assert_eq!(env.server.commands(command), 0, "{command}");
    }
}

#[tokio::test]
async fn the_new_keyword_is_written_before_the_old_goes() {
    let env = generic();
    env.server.add("INBOX", &["Mailbot-shop"], TODAY, &mail(1));
    let provider = env.open().await;
    provider
        .set_tag(&id("100:1:INBOX"), Some(&tag("work")))
        .await
        .unwrap();
    let stores = env.server.with(|s| {
        let all = s.commands.iter().filter(|c| c.starts_with("UID STORE"));
        all.cloned().collect::<Vec<_>>()
    });
    assert_eq!(
        stores,
        [
            "UID STORE 1 +FLAGS.SILENT (Mailbot-work)",
            "UID STORE 1 -FLAGS.SILENT (Mailbot-shop)"
        ]
    );
}

#[tokio::test]
async fn a_label_wanted_again_after_a_cut_removal_is_kept() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    for label in ["Labels/Mailbot: work", LOCK] {
        env.server.add(label, &["\\Deleted"], TODAY, &mail(1));
    }
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    provider.set_tag(&one, Some(&tag("work"))).await.unwrap();
    assert_eq!(provider.set_locked(&one, true).await, Ok(LockWritten::Yes));
    let mail = provider.fetch(&one).await.unwrap();
    assert_eq!(
        (mail.tag.as_deref(), mail.meta.locked),
        (Some("work"), true)
    );
    assert_eq!(env.server.commands("UID COPY"), 0);
    assert_eq!(env.server.commands("UID EXPUNGE"), 0);
}

/// A mail of the inbox under `Mailbot: shop`, flagged with `flags` there.
fn shop(flags: &[&str]) -> Env {
    let env = bridge();
    env.server
        .with(|s| s.folders.push(folder("Labels/Mailbot: shop", "")));
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server
        .add("Labels/Mailbot: shop", flags, TODAY, &mail(1));
    env
}

#[tokio::test]
async fn a_label_on_its_way_out_is_not_moved_to_another() {
    let env = shop(&["\\Deleted"]);
    let provider = env.open().await;
    provider
        .set_tag(&id("100:1:INBOX"), Some(&tag("work")))
        .await
        .unwrap();
    assert_eq!(env.server.commands("UID MOVE"), 0);
    assert_eq!(env.server.commands("UID COPY"), 1);
    assert_eq!(uids(&env, "Labels/Mailbot: shop"), [0u32; 0]);
    assert_eq!(uids(&env, "Labels/Mailbot: work"), [1]);
}

#[tokio::test]
async fn a_label_made_anew_meanwhile_is_not_written_to() {
    for wanted in [Some(tag("work")), None] {
        let env = shop(&[]);
        env.server.with(|s| {
            s.meanwhile = Some((
                "SELECT \"Labels/Mailbot: shop\"".into(),
                Box::new(|s| s.folder("Labels/Mailbot: shop").validity = 999),
            ));
        });
        let provider = env.open().await;
        assert_eq!(
            provider.set_tag(&id("100:1:INBOX"), wanted.as_ref()).await,
            Err(unavailable("imap_mailbox_changed"))
        );
        assert_eq!(env.server.commands("UID MOVE"), 0);
        assert_eq!(env.server.commands("UID STORE"), 0);
    }
}

#[tokio::test]
async fn a_label_folder_removed_meanwhile_holds_the_mail_no_more() {
    let env = shop(&[]);
    env.server.with(|s| {
        s.meanwhile = Some((
            "EXAMINE \"Labels/Mailbot: shop\"".into(),
            Box::new(|s| s.folders.retain(|f| f.name != "Labels/Mailbot: shop")),
        ));
    });
    let provider = env.open().await;
    assert_eq!(provider.set_tag(&id("100:1:INBOX"), None).await, Ok(()));
}

// --- a Bridge that fills its mailbox again ---------------------------------

#[tokio::test]
async fn a_mail_missing_from_a_folder_made_anew_is_not_gone() {
    for env in [generic(), bridge()] {
        env.server.add("INBOX", &[], TODAY, &mail(2));
        let provider = env.open().await;
        let renumbered = MailProviderError::Failed {
            detail: "imap_folder_renumbered".into(),
        };
        for old in ["99:1:INBOX", "100:1:Vanished"] {
            let old = id(old);
            let located = provider.locate(&old, Some(&key(1))).await;
            assert_eq!(located.unwrap_err(), renumbered);
            // The mails that are back are found.
            let located = provider.locate(&old, Some(&key(2))).await;
            assert_eq!(located.unwrap().id, id("100:1:INBOX"));
            // Without a key, the id is all there is.
            let located = provider.locate(&old, None).await;
            assert_eq!(located.unwrap_err(), MailProviderError::NotFound);
        }
        let located = provider.locate(&id("100:7:INBOX"), Some(&key(1))).await;
        assert_eq!(located.unwrap_err(), MailProviderError::NotFound);
    }
}

#[tokio::test]
async fn a_label_filled_during_the_walk_concludes_nothing() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let arrive = |env: &Env| {
        env.server.with(|s| {
            let act = |s: &mut State| {
                let mail = s.folder("INBOX").mails[0].clone();
                s.folder(LOCK).take_in(mail);
            };
            s.meanwhile = Some(("EXAMINE \"INBOX\"".into(), Box::new(act)));
        });
    };
    env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(1));
    arrive(&env);
    assert!(!provider.locked_ids().await.unwrap().complete);
    let locked = provider.locked_ids().await.unwrap();
    assert_eq!(
        (locked.ids, locked.complete),
        (vec![id("100:1:INBOX")], true)
    );
}

#[tokio::test]
async fn a_lock_that_comes_while_no_label_holds_a_mail_concludes_nothing() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.with(|s| {
        let act = |s: &mut State| {
            let mail = s.folder("INBOX").mails[0].clone();
            s.folder(LOCK).take_in(mail);
        };
        s.meanwhile = Some(("EXAMINE \"Labels/Mailbot: work\"".into(), Box::new(act)));
    });
    assert!(!env.open().await.locked_ids().await.unwrap().complete);
}

// --- connecting an account -------------------------------------------------

fn login() -> PasswordLogin {
    PasswordLogin {
        host: " mail.example.com ".into(),
        port: 993,
        tls: ServerTls::Tls,
        username: "ann@example.com".into(),
        password: Secret::new("pw-test".into()),
        certificate: None,
        authserv_id: None,
    }
}

async fn connect(env: &Env, login: PasswordLogin) -> Result<ProviderCredentials, ConnectFailure> {
    env.connector.connect(&login).await
}

#[tokio::test]
async fn a_login_that_works_gives_the_credentials_to_store() {
    for env in [generic(), bridge()] {
        assert_eq!(connect(&env, login()).await, Ok(credentials("pw-test")));
        assert_eq!(env.server.commands("LOGIN"), 1);
        assert_eq!(env.server.commands("SELECT"), 0);
    }
}

#[tokio::test]
async fn a_server_that_cannot_move_is_refused() {
    let env = generic();
    env.server
        .with(|s| s.capabilities = "IMAP4rev1 UIDPLUS XMOVE");
    assert_eq!(
        connect(&env, login()).await,
        Err(ConnectFailure::Unsupported {
            detail: "imap_move_missing".into()
        })
    );
}

#[tokio::test]
async fn an_unknown_certificate_is_shown_before_any_login() {
    let env = bridge();
    let shown = Fingerprint([0xab; 32]);
    env.server.with(|s| s.certificate = Some(shown));
    let unknown = Err(ConnectFailure::CertificateUnknown {
        fingerprint: "ab".repeat(32),
    });
    assert_eq!(connect(&env, login()).await, unknown);
    let with = |certificate: &str| PasswordLogin {
        certificate: Some(certificate.into()),
        ..login()
    };
    assert_eq!(connect(&env, with(&"cd".repeat(32))).await, unknown);
    assert_eq!(env.server.commands("LOGIN"), 0);
    let stored = connect(&env, with(&"AB".repeat(32))).await.unwrap();
    let stored = ImapSettings::from_provider(&stored).unwrap();
    assert_eq!(stored.certificate, Some(shown));
}

#[tokio::test]
async fn a_refused_login_is_said_at_once_and_tried_once() {
    for env in [generic(), bridge()] {
        env.server.with(|s| s.login = "NO private words".into());
        assert_eq!(
            connect(&env, login()).await,
            Err(ConnectFailure::LoginRefused)
        );
        assert_eq!(env.server.commands("LOGIN"), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_that_cannot_answer_now_is_unavailable() {
    let failure = |detail: &str| {
        Err(ConnectFailure::Unavailable {
            detail: detail.into(),
        })
    };
    let env = generic();
    env.server.with(|s| s.login = "NO [INUSE] later".into());
    assert_eq!(
        connect(&env, login()).await,
        failure("imap_login_unavailable")
    );
    env.server.with(|s| s.down = true);
    assert_eq!(connect(&env, login()).await, failure("imap_unreachable"));

    let env = generic();
    env.server
        .with(|s| s.fault = Some(("CAPABILITY", Fault::Stall)));
    let start = tokio::time::Instant::now();
    assert_eq!(connect(&env, login()).await, failure("imap_timeout"));
    assert_eq!(start.elapsed().as_secs(), 30);

    // The greeting alone does not make a Bridge.
    let env = Env::new(FakeServer::new(true, &[("INBOX", "")]));
    assert_eq!(
        connect(&env, login()).await,
        failure("imap_bridge_unconfirmed")
    );
}

#[tokio::test]
async fn fields_that_cannot_work_are_refused_without_a_connection() {
    let env = generic();
    type Spoil = fn(&mut PasswordLogin);
    let bad: [(&str, Spoil); 9] = [
        ("host", |l| l.host = "mail example.com".into()),
        ("password", |l| l.password = Secret::new(String::new())),
        ("authserv_id", |l| l.authserv_id = Some("a\r\nb".into())),
        ("host", |l| l.host = " ".into()),
        ("port", |l| l.port = 0),
        ("username", |l| l.username = "ann\r\nX".into()),
        ("username", |l| l.username = " ".into()),
        ("password", |l| l.password = Secret::new("a\nb".into())),
        ("certificate", |l| l.certificate = Some("ab".into())),
    ];
    for (field, spoil) in bad {
        let mut login = login();
        spoil(&mut login);
        assert_eq!(
            connect(&env, login).await,
            Err(ConnectFailure::Invalid { field })
        );
    }
    assert_eq!(env.server.with(|s| s.dials), 0);
}

// --- what must never read as gone ------------------------------------------

fn work() -> [TagKey; 1] {
    [TagKey::from_stored("work").unwrap()]
}

fn folder(name: &str, attributes: &str) -> FakeFolder {
    let server = FakeServer::new(false, &[(name, attributes)]);
    server.with(|s| FakeFolder {
        validity: 900,
        ..s.folders.remove(0)
    })
}

#[tokio::test]
async fn a_folder_the_server_cannot_open_is_not_a_folder_gone() {
    for env in [generic(), bridge()] {
        env.server.add("INBOX", &["MailbotLocked"], TODAY, &mail(1));
        let old = id("1:1:INBOX");
        let provider = env.open().await;
        let fail = || env.server.with(|s| s.fault = Some(("EXAMINE", Fault::No)));
        let expected = unavailable("imap_no");
        fail();
        assert_eq!(
            provider.locate(&old, Some(&key(9))).await.unwrap_err(),
            expected
        );
        fail();
        assert_eq!(provider.locked_ids().await.unwrap_err(), expected);
        fail();
        assert_eq!(provider.tagged(&work()).await.unwrap_err(), expected);
        fail();
        let listed = provider.list(ListScope::Inbox, since(), 10).await;
        assert_eq!(listed.unwrap_err(), expected);
        fail();
        assert_eq!(
            provider.fetch(&id("100:1:INBOX")).await.unwrap_err(),
            expected
        );
    }
}

#[tokio::test]
async fn a_folder_removed_during_a_walk_concludes_nothing() {
    for (env, gone) in [
        (generic(), "Clients"),
        (bridge(), "Folders/Clients"),
        (bridge(), "Labels/Mailbot: work"),
    ] {
        if env.server.with(|s| s.bridge) {
            env.server
                .add("Labels/Mailbot: Verrouill&AOk-", &[], TODAY, &mail(1));
        }
        let remove = || {
            let start = format!("EXAMINE \"{gone}\"");
            let act = move |s: &mut State| s.folders.retain(|f| f.name != gone);
            env.server.with(|s| {
                if s.folders.iter().all(|f| f.name != gone) {
                    s.folders.push(folder(gone, ""));
                }
                s.meanwhile = Some((start, Box::new(act)));
            });
        };
        let provider = env.open().await;
        remove();
        assert!(!provider.locked_ids().await.unwrap().complete, "{gone}");
        remove();
        assert!(!provider.tagged(&work()).await.unwrap().complete, "{gone}");
        if !gone.starts_with("Labels") {
            remove();
            // The inventory reads again what changed, and concludes.
            assert!(provider.inventory(10).await.unwrap().complete.present);
            remove();
            assert_eq!(
                provider
                    .locate(&id("1:1:INBOX"), Some(&key(9)))
                    .await
                    .unwrap_err(),
                unavailable("imap_mailbox_changed")
            );
        }
    }
}

#[tokio::test]
async fn a_mail_moved_during_a_walk_is_not_gone() {
    for (env, clients) in [(generic(), "Clients"), (bridge(), "Folders/Clients")] {
        let provider = env.open().await;
        let before = format!("EXAMINE \"{clients}\"");
        env.server.add(clients, &["MailbotLocked"], TODAY, &mail(1));
        if env.server.with(|s| s.bridge) {
            env.server
                .add("Labels/Mailbot: Verrouill&AOk-", &[], TODAY, &mail(1));
        }
        // From a folder read last to one read first: the walk misses it.
        env.moved_before(&before, clients, "INBOX");
        assert!(!provider.locked_ids().await.unwrap().complete);
        assert!(provider.locked_ids().await.unwrap().complete);

        let back = |s: &mut State| {
            let mail = s.folder("INBOX").mails.remove(0);
            s.folder(clients).take_in(mail);
        };
        env.server.with(back);
        env.moved_before(&before, clients, "INBOX");
        let again = provider.inventory(10).await.unwrap();
        assert!(again.complete.present);
        assert_eq!(again.mails.len(), 1);
        assert_eq!(again.mails[0].location, Some(Location::Inbox));

        env.server.with(back);
        env.moved_before(&before, clients, "INBOX");
        let old = id("1:1:INBOX");
        assert_eq!(
            provider.locate(&old, Some(&key(1))).await.unwrap_err(),
            unavailable("imap_mailbox_changed")
        );
        let found = provider.locate(&old, Some(&key(1))).await.unwrap();
        assert_eq!(found.location, Location::Inbox);
    }
}

#[tokio::test]
async fn a_folder_just_made_is_searched() {
    let env = generic();
    let provider = env.open().await;
    provider.folders().await.unwrap();
    env.server.with(|s| s.folders.push(folder("Fresh", "")));
    env.server
        .add("Fresh", &["MailbotLocked", "Mailbot-work"], TODAY, &mail(1));
    let there = id("900:1:Fresh");
    assert!(provider.fetch(&there).await.is_ok());
    let provider = env.open().await;
    env.server.with(|s| s.folders.retain(|f| f.name != "Fresh"));
    provider.folders().await.unwrap();
    env.server.with(|s| s.folders.push(folder("Fresh", "")));
    env.server
        .add("Fresh", &["MailbotLocked", "Mailbot-work"], TODAY, &mail(1));
    let located = provider.locate(&id("1:1:INBOX"), Some(&key(1))).await;
    assert_eq!(located.unwrap().id, there);
    assert_eq!(provider.locked_ids().await.unwrap().ids, [there]);
}

#[tokio::test]
async fn a_lost_connection_during_a_lookup_is_not_not_found() {
    for command in ["LIST", "EXAMINE", "UID FETCH", "UID SEARCH"] {
        let env = generic();
        env.server.add("Clients", &[], TODAY, &mail(1));
        env.server.with(|s| s.fault = Some((command, Fault::Drop)));
        let located = env
            .open()
            .await
            .locate(&id("105:9:Clients"), Some(&key(1)))
            .await;
        assert_eq!(
            located.unwrap_err(),
            unavailable("imap_unreachable"),
            "{command}"
        );
    }
}

// --- more rules of the spec ------------------------------------------------

#[tokio::test]
async fn a_greeting_alone_does_not_make_a_bridge() {
    let env = Env::new(FakeServer::new(true, &[("INBOX", ""), ("Clients", "")]));
    let expected = unavailable("imap_bridge_unconfirmed");
    assert_eq!(env.open().await.inventory(10).await.unwrap_err(), expected);
    assert_eq!(env.open().await.locked_ids().await.unwrap_err(), expected);
}

#[tokio::test]
async fn the_configured_server_is_the_one_believed() {
    let raw = "Authentication-Results: mx.example.com; dmarc=pass header.from=example.org\n\
               From: bob@example.org\n\n";
    for env in [generic(), bridge()] {
        env.server.add("INBOX", &[], TODAY, raw);
        for (configured, passed) in [
            (Some("mx.example.com"), true),
            (Some("other.example.com"), false),
            (Some(" "), false),
            (None, false),
        ] {
            let provider = env.open_as(with_authserv("pw-test", configured)).await;
            let got = provider.fetch(&id("100:1:INBOX")).await.unwrap();
            assert_eq!(got.meta.dmarc_passed, passed, "{configured:?}");
        }
    }
}

#[tokio::test]
async fn a_bridge_out_of_reach_starts_the_ten_minutes_again() {
    let env = bridge();
    let refuse = || env.server.with(|s| s.login = "NO no such user".into());
    refuse();
    env.open().await.folders().await.unwrap_err();
    env.server.with(|s| s.down = true);
    env.clock.advance(TimeDelta::minutes(10));
    env.open().await.folders().await.unwrap_err();
    env.server.with(|s| s.down = false);
    assert!(matches!(
        env.open().await.folders().await.unwrap_err(),
        MailProviderError::Unavailable { .. }
    ));
}

#[tokio::test]
async fn a_bridge_refusal_is_not_repeated_by_the_same_provider() {
    let env = bridge();
    env.server.with(|s| s.login = "NO no such user".into());
    let provider = env.open().await;
    let first = provider.folders().await.unwrap_err();
    assert_eq!(provider.folders().await.unwrap_err(), first);
    assert_eq!(env.server.commands("LOGIN"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_login_cut_short_does_not_blame_the_credentials() {
    for (fault, detail) in [
        (Fault::Drop, "imap_unreachable"),
        (Fault::Stall, "imap_timeout"),
    ] {
        let env = generic();
        env.server.with(|s| s.fault = Some(("LOGIN", fault)));
        let provider = env.open().await;
        assert_eq!(provider.folders().await.unwrap_err(), unavailable(detail));
        assert!(provider.folders().await.is_ok());
    }
}

#[tokio::test]
async fn an_unreadable_answer_ends_the_connection() {
    let env = generic();
    env.server
        .with(|s| s.fault = Some(("LIST", Fault::Garbage)));
    let provider = env.open().await;
    assert_eq!(
        provider.folders().await.unwrap_err(),
        MailProviderError::Failed {
            detail: "imap_response_unreadable".into()
        }
    );
    assert!(provider.folders().await.is_ok());
    assert_eq!(env.server.with(|s| s.dials), 2);
}

#[tokio::test]
async fn a_server_without_uidvalidity_gives_no_id() {
    let env = generic();
    env.server.with(|s| s.folder("INBOX").validity = 0);
    let listed = env.open().await.list(ListScope::Inbox, since(), 1).await;
    assert_eq!(
        listed.unwrap_err(),
        MailProviderError::Failed {
            detail: "imap_uidvalidity_missing".into()
        }
    );
}

#[tokio::test(start_paused = true)]
async fn folders_are_listed_again_after_a_minute() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let list = || provider.list(ListScope::Inbox, since(), 1);
    list().await.unwrap();
    list().await.unwrap();
    assert_eq!(env.server.commands("LIST"), 1);
    tokio::time::advance(Duration::from_secs(61)).await;
    list().await.unwrap();
    assert_eq!(env.server.commands("LIST"), 2);
    // The connection was checked, and kept.
    assert_eq!(
        (env.server.commands("NOOP"), env.server.with(|s| s.dials)),
        (1, 1)
    );
}

#[tokio::test(start_paused = true)]
async fn the_labels_of_a_mail_are_read_again_after_a_minute() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let locked = async || {
        provider
            .fetch(&id("100:1:INBOX"))
            .await
            .unwrap()
            .meta
            .locked
    };
    assert!(!locked().await);
    env.server
        .add("Labels/Mailbot: Verrouill&AOk-", &[], TODAY, &mail(1));
    env.server.with(|s| s.commands.clear());
    assert!(!locked().await);
    assert_eq!(env.server.commands("EXAMINE \"Labels"), 0);
    tokio::time::advance(Duration::from_secs(61)).await;
    assert!(locked().await);
    // The listings never use what was kept.
    env.server
        .with(|s| s.folder("Labels/Mailbot: Verrouill&AOk-").mails.clear());
    assert!(provider.locked_ids().await.unwrap().ids.is_empty());
}

#[tokio::test]
async fn a_folder_is_selected_once_and_opened_again_after() {
    let env = generic();
    env.server.with(|s| s.keywords = false);
    env.server.add("Clients", &[], TODAY, &mail(1));
    let provider = env.open().await;
    let one = id("105:1:Clients");
    provider.fetch(&one).await.unwrap();
    provider.tagged(&work()).await.unwrap();
    provider.fetch(&one).await.unwrap();
    provider.locked_ids().await.unwrap();
    assert_eq!(env.server.commands("SELECT"), 1);
    assert_eq!(env.server.commands("ID "), 0);
}

#[tokio::test]
async fn a_mail_that_came_since_the_folder_was_opened_is_read() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.add("INBOX", &[], TODAY, "Subject: s\n\n");
    let provider = env.open().await;
    provider.fetch(&id("100:1:INBOX")).await.unwrap();
    // The fake shows new mail only to a folder opened again.
    env.server
        .with(|s| s.fault = Some(("UID FETCH", Fault::Nothing)));
    provider.fetch(&id("100:2:INBOX")).await.unwrap();
    assert_eq!(env.server.commands("EXAMINE"), 2);
}

#[tokio::test]
async fn a_message_is_read_up_to_two_mebibytes() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.open().await.fetch(&id("100:1:INBOX")).await.unwrap();
    let asked = env.server.with(|s| s.commands.last().unwrap().clone());
    assert!(asked.contains("BODY.PEEK[]<0.2097152>"), "{asked}");
}

#[tokio::test]
async fn since_allows_for_the_time_zone_of_the_server() {
    let env = generic();
    env.server
        .with(|s| s.zone = chrono::FixedOffset::west_opt(11 * 3600).unwrap());
    env.server
        .add("INBOX", &[], "2026-12-20T00:30:00Z", &mail(1));
    let since = "2026-12-20T00:00:00Z".parse().unwrap();
    let listing = env
        .open()
        .await
        .list(ListScope::Inbox, since, 1)
        .await
        .unwrap();
    assert_eq!((listing.items.len(), listing.complete), (1, true));
}

#[tokio::test]
async fn a_long_folder_is_read_whole_and_news_are_left_out() {
    let env = generic();
    for n in 1..=501 {
        env.server.add("INBOX", &[], TODAY, &mail(n));
    }
    env.server
        .with(|s| s.news = "* 9 FETCH (UID 9999 FLAGS ())\r\n".into());
    let provider = env.open().await;
    let listing = provider
        .list(ListScope::Inbox, since(), 1000)
        .await
        .unwrap();
    assert_eq!(listing.items.len(), 501);
}

#[tokio::test]
async fn attributes_tell_the_roles_and_closed_folders_are_not_opened() {
    let env = Env::new(FakeServer::new(
        false,
        &[
            ("INBOX", ""),
            ("Envois-x", "\\Sent"),
            ("Bin-x", "\\Trash"),
            ("Spam-x", "\\Junk"),
            ("Old-x", "\\Archive"),
            ("Notes-x", "\\Drafts"),
            ("Star-x", "\\Flagged"),
            ("Imp-x", "\\Important"),
            ("Everything-x", "\\All"),
            ("Root-x", "\\Noselect"),
            ("Lost-x", "\\NonExistent"),
            ("b", ""),
            ("a", ""),
        ],
    ));
    for n in 0..13_usize {
        let name = env.server.with(|s| s.folders[n].name.clone());
        env.server.add(&name, &[], TODAY, &mail(n as u32));
    }
    let provider = env.open().await;
    let inventory = provider.inventory(10).await.unwrap();
    assert!(inventory.complete.present);
    let places: Vec<_> = inventory
        .mails
        .iter()
        .map(|m| m.location.as_ref().unwrap().code())
        .collect();
    assert_eq!(
        places,
        [
            "inbox", "trash", "sent", "archive", "junk", "folder", "folder"
        ]
    );
    let folders = provider.folders().await.unwrap();
    let names: Vec<_> = folders.iter().map(|p| p.to_path_string()).collect();
    assert_eq!(names, ["a", "b"]);
}

#[tokio::test]
async fn a_name_with_quotes_or_backslashes_is_opened() {
    let env = Env::new(FakeServer::new(
        false,
        &[("INBOX", ""), (r#"Say "hi" \o"#, "")],
    ));
    env.server.add(r#"Say "hi" \o"#, &[], TODAY, &mail(1));
    let provider = env.open().await;
    let found = provider
        .locate(&id("1:1:INBOX"), Some(&key(1)))
        .await
        .unwrap();
    assert_eq!(found.id.as_str(), r#"101:1:Say "hi" \o"#);
    assert!(provider.fetch(&found.id).await.is_ok());
}

#[tokio::test]
async fn a_sent_copy_is_the_mail_when_there_is_no_other() {
    let env = generic();
    env.server.add("Sent", &[], TODAY, &mail(1));
    env.server.add("Clients", &["\\Deleted"], TODAY, &mail(1));
    let provider = env.open().await;
    let found = provider
        .locate(&id("1:1:INBOX"), Some(&key(1)))
        .await
        .unwrap();
    assert_eq!(
        (found.id, found.location),
        (id("102:1:Sent"), Location::Sent)
    );
}

// --- Bridge's index --------------------------------------------------------

#[tokio::test]
async fn bridge_leaves_out_deleted_mails_and_searches_no_header() {
    let env = bridge();
    env.server.add("INBOX", &["\\Deleted"], TODAY, &mail(1));
    env.server.add("Folders/Clients", &[], TODAY, &mail(2));
    for n in [1, 2] {
        env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(n));
    }
    let provider = env.open().await;
    let there = id("105:1:Folders/Clients");
    let tagged = provider.tagged(&[]).await.unwrap();
    assert_eq!(tagged.keys, [("work".to_owned(), [there.clone()].into())]);
    let old = id("1:1:INBOX");
    assert_eq!(
        provider.locate(&old, Some(&key(2))).await.unwrap().id,
        there
    );
    assert_eq!(
        provider
            .locate(&id("100:1:INBOX"), Some(&key(1)))
            .await
            .unwrap_err(),
        MailProviderError::NotFound
    );
    assert_eq!(env.server.commands("UID SEARCH UNDELETED HEADER"), 0);
}

#[tokio::test]
async fn a_first_reading_cut_short_goes_on_where_it_stopped() {
    let env = bridge();
    for n in 1..=250 {
        env.server.add("INBOX", &[], TODAY, &mail(n));
    }
    let locate = async || {
        let provider = env.open().await;
        provider.locate(&id("1:1:INBOX"), Some(&key(250))).await
    };
    let cut = |s: &mut State| s.fault = Some(("UID FETCH 201:250", Fault::Drop));
    env.server.with(cut);
    assert_eq!(locate().await.unwrap_err(), unavailable("imap_unreachable"));
    env.server.with(|s| s.commands.clear());
    assert_eq!(locate().await.unwrap().id, id("100:250:INBOX"));
    assert_eq!(env.server.commands("UID FETCH"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_waits_for_bridge_does_not_hold_the_other() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.add("Folders/Clients", &[], TODAY, &mail(2));
    env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(2));
    env.server
        .with(|s| s.fault = Some(("EXAMINE \"Folders/Clients", Fault::Stall)));
    let (slow, quick) = (env.open().await, env.open().await);
    let one = id("100:1:INBOX");
    tokio::select! {
        biased;
        result = slow.tagged(&[]) => panic!("the server was to stall: {result:?}"),
        fetched = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            quick.fetch(&one).await
        } => assert!(fetched.is_ok()),
    }
}

#[tokio::test]
async fn another_uidvalidity_forgets_what_the_index_held() {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, &mail(1));
    let locate = async |n| {
        let provider = env.open().await;
        provider.locate(&id("1:1:INBOX"), Some(&key(n))).await
    };
    assert!(locate(1).await.is_ok());
    env.server.with(|s| {
        let inbox = s.folder("INBOX");
        inbox.validity = 500;
        inbox.mails[0].raw = mail(2).replace('\n', "\r\n");
    });
    assert_eq!(locate(2).await.unwrap().id, id("500:1:INBOX"));
    assert_eq!(
        locate(1).await.unwrap_err(),
        MailProviderError::Failed {
            detail: "imap_folder_renumbered".into()
        }
    );
}

#[tokio::test]
async fn a_folder_made_during_a_walk_concludes_nothing() {
    let env = generic();
    let act = |s: &mut State| s.folders.push(folder("Fresh", ""));
    env.server
        .with(|s| s.meanwhile = Some(("EXAMINE \"Trash".into(), Box::new(act))));
    let provider = env.open().await;
    assert!(!provider.locked_ids().await.unwrap().complete);
    assert!(provider.locked_ids().await.unwrap().complete);
}

#[tokio::test]
async fn a_folder_removed_since_it_was_listed_cuts_the_listing() {
    let env = generic();
    let provider = env.open().await;
    provider.folders().await.unwrap();
    env.server.with(|s| s.folders.retain(|f| f.name != "Junk"));
    let listing = provider.list(ListScope::Junk, since(), 10).await.unwrap();
    assert!(listing.items.is_empty() && !listing.complete);
}

#[tokio::test]
async fn too_many_tagged_mails_cut_the_listing() {
    for env in [generic(), bridge()] {
        let add = |n| {
            env.server.add("INBOX", &["Mailbot-work"], TODAY, &mail(n));
            if env.server.with(|s| s.bridge) {
                env.server.add("Labels/Mailbot: work", &[], TODAY, &mail(n));
            }
        };
        (1..=3).for_each(add);
        let provider = env.open().await;
        let whole = provider.tagged(&work()).await.unwrap();
        assert_eq!((whole.keys[0].1.len(), whole.complete), (3, true));
        add(4);
        let cut = provider.tagged(&work()).await.unwrap();
        assert_eq!((cut.keys[0].1.len(), cut.complete), (3, false));
    }
}

#[tokio::test]
async fn a_mailbox_that_never_settles_is_not_complete() {
    for unsettle in [
        (|s: &mut State| s.busy = true) as fn(&mut State),
        |s: &mut State| s.no_uid_next = true,
    ] {
        let env = generic();
        env.server.with(unsettle);
        env.server.add("INBOX", &["MailbotLocked"], TODAY, &mail(1));
        let provider = env.open().await;
        let inventory = provider.inventory(10).await.unwrap();
        assert_eq!(
            (inventory.mails.len(), inventory.complete.present),
            (1, false)
        );
        assert!(!provider.locked_ids().await.unwrap().complete);
        let old = id("1:1:INBOX");
        assert!(provider.locate(&old, Some(&key(1))).await.is_ok());
        assert_ne!(
            provider.locate(&old, Some(&key(9))).await.unwrap_err(),
            MailProviderError::NotFound
        );
    }
}

#[tokio::test]
async fn a_server_without_uidnext_does_not_ask_to_try_again() {
    let env = generic();
    env.server.with(|s| s.no_uid_next = true);
    let located = env
        .open()
        .await
        .locate(&id("1:1:INBOX"), Some(&key(9)))
        .await;
    assert_eq!(
        located.unwrap_err(),
        MailProviderError::Failed {
            detail: "imap_uidnext_missing".into()
        }
    );
}

#[tokio::test]
async fn a_folder_the_user_may_not_open_is_outside_the_mailbox() {
    let env = Env::new(FakeServer::new(
        false,
        &[
            ("INBOX", ""),
            ("Shared", "\\Forbidden"),
            ("Shared junk", "\\Junk \\Forbidden"),
        ],
    ));
    env.server.add("INBOX", &["MailbotLocked"], TODAY, &mail(1));
    let provider = env.open().await;
    let inventory = provider.inventory(10).await.unwrap();
    assert_eq!(
        (inventory.mails.len(), inventory.complete.present),
        (1, true)
    );
    let locked = provider.locked_ids().await.unwrap();
    assert_eq!((locked.ids.len(), locked.complete), (1, true));
    let junk = provider.list(ListScope::Junk, since(), 10).await.unwrap();
    assert!(junk.items.is_empty() && junk.complete);
    for gone in ["100:9:INBOX", "101:1:Shared"] {
        assert_eq!(
            provider.locate(&id(gone), Some(&key(9))).await.unwrap_err(),
            MailProviderError::NotFound
        );
    }
}

#[tokio::test]
async fn a_sent_copy_does_not_hide_a_mail_moved_during_the_walk() {
    let env = generic();
    env.server.add("Trash", &[], TODAY, &mail(1));
    env.server.add("Sent", &[], TODAY, &mail(1));
    env.moved_before("EXAMINE \"Trash", "Trash", "Clients");
    let provider = env.open().await;
    let old = id("1:1:INBOX");
    assert_eq!(
        provider.locate(&old, Some(&key(1))).await.unwrap_err(),
        unavailable("imap_mailbox_changed")
    );
    let found = provider.locate(&old, Some(&key(1))).await.unwrap();
    assert_eq!(found.id, id("105:1:Clients"));
}

#[tokio::test]
async fn a_folder_made_anew_under_an_open_one_gives_no_other_mail() {
    let env = generic();
    env.server.add("Clients", &[], TODAY, &mail(1));
    env.server.add("Clients", &[], TODAY, &mail(2));
    let provider = env.open().await;
    provider.fetch(&id("105:1:Clients")).await.unwrap();
    env.server.with(|s| {
        s.folder("Clients").validity = 700;
        s.fault = Some(("UID FETCH", Fault::Nothing));
    });
    assert_eq!(
        provider.fetch(&id("105:2:Clients")).await.unwrap_err(),
        MailProviderError::NotFound
    );
}

#[tokio::test]
async fn a_server_without_starttls_is_unsupported() {
    let env = generic();
    env.server.with(|s| s.no_starttls = true);
    assert_eq!(
        connect(&env, login()).await,
        Err(ConnectFailure::Unsupported {
            detail: "imap_starttls_missing".into()
        })
    );
}

#[tokio::test]
async fn the_fields_are_stored_as_given_but_for_the_spaces() {
    let env = generic();
    for (given, kept) in [(" mx.example.com ", Some("mx.example.com")), ("  ", None)] {
        let login = PasswordLogin {
            tls: ServerTls::StartTls,
            certificate: Some(format!(" {}\n", "ab".repeat(32))),
            authserv_id: Some(given.into()),
            ..login()
        };
        let stored = connect(&env, login).await.unwrap();
        let stored = ImapSettings::from_provider(&stored).unwrap();
        assert_eq!(stored.tls, TlsMode::StartTls);
        assert_eq!(stored.host, "mail.example.com");
        assert_eq!(stored.certificate, Some(Fingerprint([0xab; 32])));
        assert_eq!(stored.authserv_id.as_deref(), kept);
    }
}

// --- the HTML of a mail ---------------------------------------------------

/// PNG bytes, told by their signature.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";
const PNG_BASE64: &str = "iVBORw0KGgppbWFnZQ==";

/// The HTML `fetch_html` reads of the only mail of the inbox, `raw`.
async fn html_of(raw: &str) -> Option<MailHtml> {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, raw);
    env.open()
        .await
        .fetch_html(&id("100:1:INBOX"))
        .await
        .unwrap()
}

/// A `multipart` of `subtype` made of `parts`, each its headers, a blank
/// line and its content.
fn multipart(subtype: &str, parts: &[&str]) -> String {
    let parts: String = parts
        .iter()
        .map(|part| format!("--{subtype}\n{part}\n"))
        .collect();
    format!("Content-Type: multipart/{subtype}; boundary={subtype}\n\n{parts}--{subtype}--\n")
}

const TEXT_PART: &str = "Content-Type: text/plain\n\nPlain";
const HTML_PART: &str = "Content-Type: text/html\n\n<p>Rich</p>";

#[tokio::test]
async fn the_html_of_a_mail_is_read_without_the_text() {
    let mail = html_of(&multipart("alternative", &[TEXT_PART, HTML_PART]))
        .await
        .unwrap();

    assert_eq!(mail.html, "<p>Rich</p>");
    assert!(mail.images.is_empty());
    assert!(mail.complete);
}

#[tokio::test]
async fn a_text_mail_has_no_html() {
    assert_eq!(html_of(&mail(1)).await, None);
    assert_eq!(html_of(&multipart("mixed", &[TEXT_PART])).await, None);
}

#[tokio::test]
async fn the_html_is_read_in_its_charset() {
    let raw = "Content-Type: text/html; charset=iso-8859-1\n\
               Content-Transfer-Encoding: quoted-printable\n\n<p>caf=E9</p>";

    assert_eq!(html_of(raw).await.unwrap().html, "<p>café</p>");
}

#[tokio::test]
async fn attachments_are_not_part_of_the_html() {
    let forwarded = format!("Content-Type: message/rfc822\n\nSubject: other\n{HTML_PART}");
    let attached = [
        "Content-Type: text/html\nContent-Disposition: attachment; filename=a.html\n\n<p>file</p>",
        "Content-Type: text/html\nContent-Disposition: Attachment\n\n<p>file</p>",
        &forwarded,
    ];
    for attachment in attached {
        let mail = html_of(&multipart("mixed", &[HTML_PART, attachment])).await;
        assert_eq!(mail.unwrap().html, "<p>Rich</p>", "{attachment}");
        let mail = html_of(&multipart("mixed", &[TEXT_PART, attachment])).await;
        assert_eq!(mail, None, "{attachment}");
    }
    // The mail itself declared an attachment.
    let raw = "Content-Type: text/html\nContent-Disposition: attachment\n\n<p>file</p>";
    assert_eq!(html_of(raw).await, None);
}

#[tokio::test]
async fn a_named_html_part_counts_only_without_an_unnamed_one() {
    let file = "Content-Type: text/html; name=a.html\n\n<p>file</p>";

    let mail = html_of(&multipart("mixed", &[HTML_PART, file])).await;
    assert_eq!(mail.unwrap().html, "<p>Rich</p>");

    let mail = html_of(&multipart("mixed", &[TEXT_PART, file])).await;
    assert_eq!(mail.unwrap().html, "<p>file</p>");
}

#[tokio::test]
async fn the_html_parts_of_a_mail_are_joined_in_order() {
    let second = "Content-Type: text/html\n\n<p>two</p>";

    let mail = html_of(&multipart("mixed", &[HTML_PART, second])).await;

    assert_eq!(mail.unwrap().html, "<p>Rich</p>\n<p>two</p>");
}

#[tokio::test]
async fn the_html_beside_a_text_inside_an_alternative_is_read() {
    // Apple Mail sends this shape.
    let inner = multipart("mixed", &[TEXT_PART, HTML_PART]);

    let mail = html_of(&multipart("alternative", &[TEXT_PART, &inner])).await;

    assert_eq!(mail.unwrap().html, "<p>Rich</p>");
}

#[tokio::test]
async fn the_images_the_html_refers_to_come_with_it() {
    let image = |cid: &str, mime: &str, content: &str| {
        format!(
            "Content-Type: {mime}\nContent-ID: <{cid}>\n\
             Content-Transfer-Encoding: base64\n\n{content}"
        )
    };
    let raw = multipart(
        "related",
        &[
            "Content-Type: text/html\n\n<img src=cid:one@x><img src=CID:two%40x><img src=cid:svg@x>",
            &image("one@x", "image/png", PNG_BASE64),
            // The bytes tell the kind, not the declared type.
            &image("two@x", "application/octet-stream", PNG_BASE64),
            // `<svg/>` declared as an image.
            &image("svg@x", "image/png", "PHN2Zy8+"),
            &image("unused@x", "image/png", PNG_BASE64),
        ],
    );

    let mail = html_of(&raw).await.unwrap();

    let expected = ["one@x", "two@x"].map(|cid| InlineImage {
        content_id: cid.into(),
        kind: ImageKind::Png,
        bytes: PNG.to_vec(),
    });
    assert_eq!(mail.images, expected);
}

#[tokio::test]
async fn the_html_of_a_long_message_is_whole_and_the_mail_stays_unread() {
    let env = generic();
    let long = "a".repeat(3 * 1024 * 1024);
    let raw = format!("Content-Type: text/html\n\n{long}<p>end</p>");
    env.server.add("INBOX", &[], TODAY, &raw);
    let provider = env.open().await;

    let mail = provider
        .fetch_html(&id("100:1:INBOX"))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(mail.html, format!("{long}<p>end</p>"));
    assert!(mail.complete);
    let asked = env.server.with(|s| s.commands.last().unwrap().clone());
    assert!(asked.contains("BODY.PEEK[]<0.16777217>"), "{asked}");
    let marks = env.server.with(|s| {
        s.commands
            .iter()
            .any(|c| c.contains("BODY[") || c.contains("STORE"))
    });
    assert!(!marks && env.server.commands("SELECT") == 0);
}

#[tokio::test]
async fn a_cut_message_gives_the_html_it_has() {
    let head = "Content-Type: text/html\n\n<p>start</p>";
    // The message is past the limit, its decoded HTML is not: what follows
    // the HTML part is what was cut.
    let raw = multipart(
        "mixed",
        &[
            head,
            &format!(
                "Content-Type: application/pdf\n\n{}",
                "a".repeat(ports::HTML_MAX_BYTES)
            ),
        ],
    );

    let mail = html_of(&raw).await.unwrap();

    assert_eq!(mail.html, "<p>start</p>");
    assert!(!mail.complete);
}

#[tokio::test]
async fn html_past_the_limit_once_decoded_is_cut() {
    // One byte of Latin-1 is two of UTF-8: the message is under the limit,
    // its HTML is not.
    let latin1 = format!(
        "Content-Type: text/html; charset=iso-8859-1\n\
         Content-Transfer-Encoding: base64\n\n{}",
        // Three `0xE9` bytes a group.
        "6enp".repeat(3 * 1024 * 1024)
    );

    let mail = html_of(&latin1).await.unwrap();

    assert_eq!(mail.html.len(), ports::HTML_MAX_BYTES);
    assert!(!mail.complete);
}

#[tokio::test]
async fn the_html_of_an_unknown_mail_is_not_found() {
    let env = generic();
    env.server.add("INBOX", &[], TODAY, &mail(1));

    assert_eq!(
        env.open().await.fetch_html(&id("100:7:INBOX")).await,
        Err(MailProviderError::NotFound)
    );
}
