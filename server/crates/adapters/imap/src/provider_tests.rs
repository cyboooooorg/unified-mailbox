//! The provider against a server in memory. What is expected comes from
//! the spec, `docs/superpowers/specs/2026-12-23-imap-adapter-design.md`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    AccountId, AttachmentId, DeclaredSize, FolderPath, ImageKind, Location, MessageKey, Move,
    ProviderMailId, TagKey,
};
use ports::{
    AttachmentContent, Clock, ConnectFailure, CredentialsSink, InlineImage, ListScope,
    ListedAttachment, LockWritten, MailConnector, MailHtml, MailProvider, MailProviderError,
    PasswordConnector, PasswordLogin, ProviderCredentials, RepositoryError, Secret, ServerTls,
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

    let expected = [("one@x", "2"), ("two@x", "3")].map(|(cid, section)| InlineImage {
        content_id: cid.into(),
        file: Some(attachment_id(section)),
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

// Attachments. The structures are written by hand from RFC 3501 (section
// 7.4.2 for their form, 6.4.5 for the numbers of the sections).

/// A `text/html` part showing the image `logo@example.com`, in base64.
const HTML_WITH_LOGO: &str = "PGltZyBzcmM9ImNpZDpsb2dvQGV4YW1wbGUuY29tIj4=";

/// `multipart/mixed` of: a `related` (sections 1) holding an `alternative`
/// (1.1: text 1.1.1, HTML 1.1.2) and an image the HTML shows (1.2), a PDF
/// (2), an attached mail (3), a text file (4) and an image (5).
fn rich_structure() -> String {
    let text = r#"("TEXT" "PLAIN" ("CHARSET" "UTF-8") NIL NIL "7BIT" 5 1)"#;
    let html = r#"("TEXT" "HTML" ("CHARSET" "UTF-8") NIL NIL "BASE64" 44 1)"#;
    let logo = r#"("IMAGE" "PNG" NIL "<logo@example.com>" NIL "BASE64" 24 NIL ("INLINE" NIL))"#;
    let pdf = r#"("APPLICATION" "PDF" NIL NIL NIL "BASE64" 12 NIL ("ATTACHMENT" ("FILENAME*0*" "utf-8''%C3%A9t%C3%A9%20" "FILENAME*1*" "2026.pdf")) NIL NIL)"#;
    let inner = r#"(("TEXT" "PLAIN" NIL NIL NIL "7BIT" 2 1)("APPLICATION" "ZIP" ("NAME" "inner.zip") NIL NIL "BASE64" 4) "MIXED")"#;
    let envelope = r#"(NIL "s" NIL NIL NIL NIL NIL NIL NIL NIL)"#;
    let attached = format!(
        r#"("MESSAGE" "RFC822" NIL NIL NIL "7BIT" 16 {envelope} {inner} 1 NIL ("ATTACHMENT" ("FILENAME" "=?utf-8?q?R=C3=A9ponse.eml?=")))"#
    );
    let notes = "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\" \"NAME\" {9}\r\nnoté.txt) NIL NIL \"QUOTED-PRINTABLE\" 9 1)";
    let photo = r#"("IMAGE" "JPEG" ("NAME" "a \"b\".jpg") "<other@example.com>" NIL "BINARY" 4)"#;
    format!(
        r#"((({text}{html} "ALTERNATIVE"){logo} "RELATED"){pdf}{attached}{notes}{photo} "MIXED")"#
    )
}

const RICH_SECTIONS: [(&str, &str); 6] = [
    ("1.1.2", HTML_WITH_LOGO),
    ("1.2", "iVBORw0KGgppbWFnZQ=="),
    ("2", "JVBERi0xLjQ=\r\n"),
    ("3", "Subject: s\r\n\r\nhi"),
    ("4", "caf=C3=A9"),
    ("5", "jpeg"),
];

/// An inbox whose only mail, `100:1:INBOX`, has this structure.
fn described(structure: &str, sections: &[(&str, &str)]) -> Env {
    let env = generic();
    let uid = env.server.add("INBOX", &[], TODAY, &mail(1));
    env.server.describe("INBOX", uid, structure, sections);
    env
}

async fn attachments_of(env: &Env) -> Result<Vec<ListedAttachment>, MailProviderError> {
    let listed = env.open().await.attachments(&id("100:1:INBOX")).await?;
    assert!(listed.complete);
    Ok(listed.files)
}

async fn content_of(env: &Env, section: &str, max: usize) -> AttachmentContent {
    env.open()
        .await
        .attachment(&id("100:1:INBOX"), &attachment_id(section), max)
        .await
        .unwrap()
}

fn attachment_id(section: &str) -> AttachmentId {
    AttachmentId::new(section).unwrap()
}

fn listed(section: &str, name: Option<&str>, mime: &str, bytes: u64) -> ListedAttachment {
    ListedAttachment {
        id: attachment_id(section),
        name: name.map(str::to_owned),
        mime: mime.into(),
        size: Some(DeclaredSize {
            bytes,
            reliable: true,
        }),
        in_html: false,
        cloud_link: false,
    }
}

/// The sections asked for, in order, without their limit.
fn sections_asked(env: &Env) -> Vec<String> {
    env.server.with(|state| {
        let commands = state.commands.iter();
        commands
            .filter_map(|command| command.split_once("BODY.PEEK[")?.1.split_once(']'))
            .map(|(section, _)| section.to_owned())
            .filter(|section| !section.starts_with("HEADER"))
            .collect()
    })
}

/// How many bytes the last command for a section asked for.
fn asked(env: &Env) -> usize {
    env.server.with(|state| {
        let mut commands = state.commands.iter().rev();
        let last = commands
            .find_map(|command| command.split_once("]<0."))
            .unwrap();
        last.1.split('>').next().unwrap().parse().unwrap()
    })
}

#[tokio::test]
async fn the_files_of_a_mail_are_listed_under_their_section() {
    let env = described(&rich_structure(), &RICH_SECTIONS);

    let files = attachments_of(&env).await.unwrap();

    let logo = ListedAttachment {
        in_html: true,
        ..listed("1.2", None, "image/png", 18)
    };
    let notes = ListedAttachment {
        size: Some(DeclaredSize {
            bytes: 9,
            reliable: false,
        }),
        ..listed("4", Some("noté.txt"), "text/plain", 9)
    };
    assert_eq!(
        files,
        [
            logo,
            listed("2", Some("été 2026.pdf"), "application/pdf", 9),
            listed("3", Some("Réponse.eml"), "message/rfc822", 16),
            notes,
            listed("5", Some("a \"b\".jpg"), "image/jpeg", 4),
        ]
    );
    // The HTML alone is read, to know the images it shows.
    assert_eq!(sections_asked(&env), ["1.1.2"]);
}

#[tokio::test]
async fn without_an_image_that_has_an_id_no_body_is_read() {
    let structure = r#"(("TEXT" "HTML" NIL NIL NIL "7BIT" 9 1)("IMAGE" "PNG" ("NAME" "a.png") NIL NIL "BASE64" 8) "MIXED")"#;
    let env = described(structure, &[]);

    let files = attachments_of(&env).await.unwrap();

    assert_eq!(files, [listed("2", Some("a.png"), "image/png", 6)]);
    assert_eq!(sections_asked(&env), [] as [&str; 0]);
}

#[tokio::test]
async fn an_html_part_that_is_an_attachment_shows_no_image() {
    let structure = r#"(("TEXT" "HTML" NIL NIL NIL "BASE64" 44 1 NIL ("ATTACHMENT" ("FILENAME" "a.html")))("IMAGE" "PNG" NIL "<logo@example.com>" NIL "BASE64" 24) "RELATED")"#;
    let env = described(structure, &[("1", HTML_WITH_LOGO)]);

    let files = attachments_of(&env).await.unwrap();

    assert_eq!(
        files,
        [
            listed("1", Some("a.html"), "text/html", 33),
            listed("2", None, "image/png", 18),
        ]
    );
}

#[tokio::test]
async fn a_mail_that_is_only_a_file_is_section_1() {
    let zip = r#"("APPLICATION" "ZIP" ("NAME" "photos.zip") NIL NIL "BASE64" 8)"#;
    let attached = r#"("MESSAGE" "RFC822" NIL NIL NIL "7BIT" 2 (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) ("TEXT" "PLAIN" NIL NIL NIL "7BIT" 2 1) 1)"#;
    for (structure, file) in [
        (zip, listed("1", Some("photos.zip"), "application/zip", 6)),
        (attached, listed("1", None, "message/rfc822", 2)),
    ] {
        let env = described(structure, &[("1", "aGVsbG8=")]);

        assert_eq!(attachments_of(&env).await.unwrap(), [file]);
    }
}

#[tokio::test]
async fn a_name_cannot_add_a_parameter_or_a_header() {
    // The name holds a line break, a quote and what would be a parameter.
    let name = "a\"; filename=b\r\nContent-Disposition: attachment; filename=c";
    let structure = format!(
        "(\"APPLICATION\" \"PDF\" NIL NIL NIL \"7BIT\" 1 NIL (\"ATTACHMENT\" \
         (\"FILENAME\" {{{}}}\r\n{name} \"x y\" \"z\")))",
        name.len()
    );
    let env = described(&structure, &[]);

    let files = attachments_of(&env).await.unwrap();

    // Line breaks are dropped: a name holds none.
    assert_eq!(
        files[0].name.as_deref(),
        Some("a\"; filename=bContent-Disposition: attachment; filename=c")
    );
}

#[tokio::test]
async fn a_file_is_read_and_decoded_from_its_section_alone() {
    let env = described(&rich_structure(), &RICH_SECTIONS);
    let provider = env.open().await;

    for (section, content) in [
        ("1.2", &b"\x89PNG\r\n\x1a\nimage"[..]),
        ("2", b"%PDF-1.4"),
        ("3", b"Subject: s\r\n\r\nhi"),
        ("4", "café".as_bytes()),
        ("5", b"jpeg"),
    ] {
        let read = provider
            .attachment(&id("100:1:INBOX"), &attachment_id(section), 1_000)
            .await;

        assert_eq!(
            read,
            Ok(AttachmentContent::Bytes(content.to_vec())),
            "{section}"
        );
    }
    assert_eq!(sections_asked(&env), ["1.2", "2", "3", "4", "5"]);
}

#[tokio::test]
async fn reading_the_files_of_a_mail_leaves_it_unread() {
    let env = described(&rich_structure(), &RICH_SECTIONS);
    let provider = env.open().await;

    provider.attachments(&id("100:1:INBOX")).await.unwrap();
    content_of(&env, "2", 1_000).await;

    // Read-only opens and `PEEK`: nothing could set `\Seen`.
    assert_eq!(env.server.commands("SELECT "), 0);
    env.server.with(|state| {
        assert!(!state.commands.iter().any(|c| c.contains("STORE")));
        assert!(!state.commands.iter().any(|c| c.contains("BODY[")));
    });
}

#[tokio::test]
async fn a_section_that_is_not_a_file_of_the_mail_is_gone() {
    let env = described(&rich_structure(), &RICH_SECTIONS);
    let provider = env.open().await;

    // Unknown, a container, the text, inside the attached mail, and a text
    // that would end the command and start another.
    for section in ["9", "1", "1.1.1", "3.1", "1] BODY[", "2]<0.9> BODY[1"] {
        let read = provider
            .attachment(&id("100:1:INBOX"), &attachment_id(section), 1_000)
            .await;

        assert_eq!(read, Ok(AttachmentContent::Gone), "{section}");
    }
    assert_eq!(sections_asked(&env), [] as [&str; 0]);
}

#[tokio::test]
async fn the_files_of_a_mail_that_is_not_there_are_not_found() {
    let env = described(&rich_structure(), &RICH_SECTIONS);
    env.server.add("INBOX", &["\\Deleted"], TODAY, &mail(2));
    let provider = env.open().await;

    for mail in ["100:2:INBOX", "100:7:INBOX", "9:1:INBOX", "elsewhere"] {
        assert_eq!(
            provider.attachments(&id(mail)).await,
            Err(MailProviderError::NotFound),
            "{mail}"
        );
        assert_eq!(
            provider
                .attachment(&id(mail), &attachment_id("2"), 1_000)
                .await,
            Err(MailProviderError::NotFound),
            "{mail}"
        );
    }
}

fn binary(encoding: &str) -> String {
    format!(r#"("APPLICATION" "OCTET-STREAM" NIL NIL NIL "{encoding}" 10)"#)
}

#[tokio::test]
async fn a_file_past_the_limit_is_too_large() {
    let env = described(&binary("BINARY"), &[("1", "0123456789")]);

    let fits = content_of(&env, "1", 10).await;
    assert_eq!(fits, AttachmentContent::Bytes(b"0123456789".to_vec()));
    // One byte more than the file may take is enough to know.
    assert_eq!(asked(&env), 11);
    assert_eq!(content_of(&env, "1", 9).await, AttachmentContent::TooLarge);
}

/// `bytes` in base64, in lines of `width` characters.
fn base64_lines(bytes: &[u8], width: usize) -> String {
    let text = base64::engine::general_purpose::STANDARD.encode(bytes);
    let lines = text.as_bytes().chunks(width);
    lines
        .map(|line| format!("{}\r\n", std::str::from_utf8(line).unwrap()))
        .collect()
}

#[tokio::test]
async fn a_file_of_the_largest_size_is_read_whole_whatever_its_encoding() {
    let bytes: Vec<u8> = (0..30_000u32).map(|i| (i % 251) as u8).collect();
    let max = bytes.len();
    for width in [60, 64, 76] {
        let env = described(&binary("BASE64"), &[("1", &base64_lines(&bytes, width))]);

        let read = content_of(&env, "1", max).await;

        assert_eq!(read, AttachmentContent::Bytes(bytes.clone()), "{width}");
        let less = content_of(&env, "1", max - 1).await;
        assert_eq!(less, AttachmentContent::TooLarge, "{width}");
    }
    // Every byte escaped, in lines of 76 characters with their soft break
    // (RFC 2045, 6.7).
    let escaped = ["=C3".repeat(25), "=\r\n".into()].concat().repeat(400);
    let env = described(&binary("QUOTED-PRINTABLE"), &[("1", &escaped)]);
    let read = content_of(&env, "1", 10_000).await;
    assert_eq!(read, AttachmentContent::Bytes(vec![0xC3; 10_000]));
}

#[tokio::test]
async fn a_file_cut_by_the_limit_of_the_command_is_never_given_truncated() {
    // Lines of 4 characters: the encoded file is far longer than usual, and
    // the part asked for decodes to less than the limit.
    let bytes = vec![7u8; 3_000];
    let env = described(&binary("BASE64"), &[("1", &base64_lines(&bytes, 4))]);

    assert_eq!(
        content_of(&env, "1", 3_000).await,
        AttachmentContent::TooLarge
    );
}

#[tokio::test]
async fn a_mailbox_that_declares_less_than_it_sends_is_cut() {
    // The structure says 10 bytes, the section holds 100,000.
    for encoding in ["BINARY", "BASE64"] {
        let env = described(&binary(encoding), &[("1", &"AAAA".repeat(25_000))]);

        let read = content_of(&env, "1", 1_000).await;

        assert_eq!(read, AttachmentContent::TooLarge, "{encoding}");
        assert!(asked(&env) < 2_000, "{encoding}");
    }
}

#[tokio::test]
async fn a_file_past_the_first_16_mib_of_a_mail_is_read() {
    let structure = r#"(("TEXT" "PLAIN" NIL NIL NIL "7BIT" 17825792 1)("APPLICATION" "OCTET-STREAM" NIL NIL NIL "BINARY" 17825792) "MIXED")"#;
    let large = "a".repeat(17 * 1024 * 1024);
    let env = described(structure, &[("2", &large)]);

    let read = content_of(&env, "2", 50_000_000).await;

    assert_eq!(read, AttachmentContent::Bytes(large.into_bytes()));
    assert_eq!(sections_asked(&env), ["2"]);
}

#[tokio::test(start_paused = true)]
async fn a_file_is_given_two_minutes_to_come() {
    let env = described(&binary("BINARY"), &[("1", "0123456789")]);
    let provider = env.open().await;
    env.server.with(|s| {
        s.fault = Some(("UID FETCH 1 (UID FLAGS BODY.PEEK[1]", Fault::Stall));
    });
    let start = tokio::time::Instant::now();

    let read = provider
        .attachment(&id("100:1:INBOX"), &attachment_id("1"), 1_000)
        .await;

    assert_eq!(read, Err(unavailable("imap_timeout")));
    assert_eq!(start.elapsed().as_secs(), 120);
}

#[tokio::test]
async fn names_are_decoded_however_the_mail_writes_them() {
    for (params, name) in [
        // RFC 2231: one value in a charset, and pieces without one.
        (r#""FILENAME*" "iso-8859-1''%E9t%E9.pdf""#, Some("été.pdf")),
        (
            r#""FILENAME*0" "long " "FILENAME*1" "name.pdf""#,
            Some("long name.pdf"),
        ),
        // RFC 2047 words.
        (
            r#""FILENAME" "=?iso-8859-1?q?=E9t=E9.pdf?=""#,
            Some("été.pdf"),
        ),
        (r#""FILENAME" """#, None),
    ] {
        let structure =
            format!(r#"("APPLICATION" "PDF" NIL NIL NIL "7BIT" 1 NIL ("ATTACHMENT" ({params})))"#);
        let env = described(&structure, &[]);

        let files = attachments_of(&env).await.unwrap();

        assert_eq!(files[0].name.as_deref(), name, "{params}");
    }
}

#[tokio::test]
async fn an_encoding_sent_as_a_literal_is_still_decoded() {
    for (encoding, body) in [("BASE64", "aMOp"), ("Quoted-Printable", "h=C3=A9")] {
        let structure = format!(
            "(\"APPLICATION\" \"PDF\" NIL NIL NIL {{{}}}\r\n{encoding} 8)",
            encoding.len()
        );
        let env = described(&structure, &[("1", body)]);

        let read = content_of(&env, "1", 100).await;

        let expected = AttachmentContent::Bytes("hé".into());
        assert_eq!(read, expected, "{encoding}");
    }
}

/// `count` HTML parts, then an image with a `Content-ID`.
fn html_parts(count: usize) -> String {
    let html = r#"("TEXT" "HTML" NIL NIL NIL "7BIT" 9 1)"#.repeat(count);
    let logo = r#"("IMAGE" "PNG" NIL "<logo@example.com>" NIL "BASE64" 24)"#;
    format!(r#"({html}{logo} "MIXED")"#)
}

#[tokio::test]
async fn a_mail_of_many_html_parts_costs_ten_reads_at_most() {
    let env = described(&html_parts(11), &[]);

    let files = attachments_of(&env).await.unwrap();

    // Sections the server does not give show no image.
    assert_eq!(files, [listed("12", None, "image/png", 18)]);
    let first_ten: Vec<String> = (1..=10).map(|n| n.to_string()).collect();
    assert_eq!(sections_asked(&env), first_ten);
}

#[tokio::test]
async fn the_html_read_has_the_limit_of_the_view_in_all() {
    let full = "a".repeat(ports::HTML_MAX_BYTES);
    let env = described(&html_parts(2), &[("1", &full), ("2", "a")]);

    attachments_of(&env).await.unwrap();

    assert_eq!(sections_asked(&env), ["1"]);
}

#[tokio::test]
async fn a_section_the_server_does_not_give_is_an_error() {
    let env = described(&binary("BINARY"), &[]);
    let provider = env.open().await;

    let read = provider
        .attachment(&id("100:1:INBOX"), &attachment_id("1"), 1_000)
        .await;

    assert_eq!(
        read,
        Err(MailProviderError::Failed {
            detail: "imap_response_unreadable".into()
        })
    );
}

#[tokio::test]
async fn a_mail_removed_before_its_section_is_read_is_not_found() {
    let env = described(&binary("BINARY"), &[("1", "0123456789")]);
    let provider = env.open().await;
    let remove = |state: &mut State| state.folder("INBOX").mails.clear();
    env.server.with(|s| {
        s.meanwhile = Some((
            "UID FETCH 1 (UID FLAGS BODY.PEEK[1]".into(),
            Box::new(remove),
        ));
    });

    let read = provider
        .attachment(&id("100:1:INBOX"), &attachment_id("1"), 1_000)
        .await;

    assert_eq!(read, Err(MailProviderError::NotFound));
}

// Proton Mail Bridge writes a `BODYSTRUCTURE` that is not IMAP, so the
// whole message is read there, and anywhere a structure cannot be read.

/// As seen from Bridge: names in raw UTF-8, an escape a quoted string does
/// not have, an attached mail as a `multipart` without envelope, `()`.
const BRIDGE_STRUCTURE: &str = concat!(
    r#"((("text" "plain" ("charset" "utf-8") NIL NIL "7bit" 16 1 NIL NIL NIL NIL)"#,
    r#"("text" "html" ("charset" "utf-8") NIL NIL "7bit" 16 1 NIL NIL NIL NIL) "alternative" ("boundary" "a") NIL NIL NIL)"#,
    r#"("application" "octet-stream" NIL NIL NIL "base64" 16 NIL ("attachment" ("filename" "rapport d’été 2026.pdf")) NIL NIL)"#,
    r#"("application" "octet-stream" NIL NIL NIL "base64" 16 NIL ("attachment" ("filename" "fdp\u202efdp.exe")) NIL NIL)"#,
    r#"(("text" "plain" ("charset" "utf-8") NIL NIL "7bit" 13 1 NIL NIL NIL NIL) "rfc822" NIL ("attachment" ()) NIL NIL)"#,
    r#" "mixed" ("boundary" "m") NIL NIL NIL)"#,
);

/// The attached mail of [`whole_mail`], as written in it.
const ATTACHED: &str = "Subject: =?utf-8?q?R=C3=A9ponse?=\r\n\
    Content-Type: multipart/mixed; boundary=i\r\n\r\n\
    --i\r\nContent-Type: application/pdf\r\n\r\ninner\r\n--i--";

/// Text and HTML showing an image (1: 1.1 the alternative, 1.2 the image), a
/// PDF (2) and an attached mail without a name (3).
fn whole_mail() -> String {
    let text = "Content-Type: text/plain; charset=utf-8\n\nPlain";
    let html = format!(
        "Content-Type: text/html; charset=utf-8\n\
         Content-Transfer-Encoding: base64\n\n{HTML_WITH_LOGO}"
    );
    let logo = "Content-Type: image/png\nContent-ID: <logo@example.com>\n\
         Content-Transfer-Encoding: base64\n\niVBORw0KGgppbWFnZQ==";
    let pdf = "Content-Type: application/pdf\nContent-Disposition: attachment;\n \
         filename*=utf-8''rapport%20%C3%A9t%C3%A9.pdf\n\
         Content-Transfer-Encoding: base64\n\nJVBERi0xLjQ=";
    let attached = format!(
        "Content-Type: message/rfc822\nContent-Disposition: attachment\n\n{}",
        ATTACHED.replace("\r\n", "\n")
    );
    let alternative = multipart("alternative", &[text, &html]);
    let related = multipart("related", &[&alternative, logo]);
    multipart("mixed", &[&related, pdf, &attached])
}

/// The structure of [`whole_mail`], written from RFC 3501.
fn whole_structure() -> String {
    let text = r#"("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "7BIT" 5 1)"#;
    let html = r#"("TEXT" "HTML" ("CHARSET" "utf-8") NIL NIL "BASE64" 44 1)"#;
    let logo = r#"("IMAGE" "PNG" NIL "<logo@example.com>" NIL "BASE64" 20)"#;
    let pdf = r#"("APPLICATION" "PDF" NIL NIL NIL "BASE64" 12 NIL ("ATTACHMENT" ("FILENAME*" "utf-8''rapport%20%C3%A9t%C3%A9.pdf")))"#;
    let envelope = r#"(NIL "=?utf-8?q?R=C3=A9ponse?=" NIL NIL NIL NIL NIL NIL NIL NIL)"#;
    let inner = r#"(("APPLICATION" "PDF" NIL NIL NIL "7BIT" 5) "MIXED")"#;
    let attached = format!(
        r#"("MESSAGE" "RFC822" NIL NIL NIL "7BIT" {} {envelope} {inner} 9 NIL ("ATTACHMENT" NIL))"#,
        ATTACHED.len()
    );
    format!(r#"((({text}{html} "ALTERNATIVE"){logo} "RELATED"){pdf}{attached} "MIXED")"#)
}

fn whole_files() -> [ListedAttachment; 3] {
    let logo = ListedAttachment {
        in_html: true,
        ..listed("1.2", None, "image/png", 15)
    };
    let attached = ATTACHED.len() as u64;
    [
        logo,
        listed("2", Some("rapport été.pdf"), "application/pdf", 9),
        listed("3", Some("Réponse"), "message/rfc822", attached),
    ]
}

/// An inbox of Bridge whose only mail, `100:1:INBOX`, is `raw`.
fn behind_bridge(raw: &str) -> Env {
    let env = bridge();
    env.server.add("INBOX", &[], TODAY, raw);
    env
}

/// The same on another server, whose `BODYSTRUCTURE` is `structure`.
fn with_structure(raw: &str, structure: &str) -> Env {
    let env = generic();
    let uid = env.server.add("INBOX", &[], TODAY, raw);
    env.server.describe("INBOX", uid, structure, &[]);
    env
}

async fn assert_whole_mail_read(env: &Env) {
    let provider = env.open().await;
    let mail = id("100:1:INBOX");

    let listed = provider.attachments(&mail).await.unwrap();
    assert_eq!(listed.files, whole_files());
    assert!(listed.complete);
    for (section, content) in [
        ("1.2", &b"\x89PNG\r\n\x1a\nimage"[..]),
        ("2", b"%PDF-1.4"),
        ("3", ATTACHED.as_bytes()),
    ] {
        let read = provider
            .attachment(&mail, &attachment_id(section), 1_000)
            .await;

        let expected = AttachmentContent::Bytes(content.to_vec());
        assert_eq!(read, Ok(expected), "{section}");
    }
}

#[tokio::test]
async fn on_bridge_the_files_come_from_the_whole_message() {
    let env = behind_bridge(&whole_mail());
    env.server.describe("INBOX", 1, BRIDGE_STRUCTURE, &[]);

    assert_whole_mail_read(&env).await;

    env.server.with(|state| {
        let commands = &state.commands;
        assert!(!commands.iter().any(|c| c.contains("BODYSTRUCTURE")));
        assert!(!commands.iter().any(|c| c.starts_with("SELECT ")));
        assert!(!commands.iter().any(|c| c.contains("BODY[")));
    });
    assert_eq!(env.server.with(|s| s.dials), 1);
}

#[tokio::test]
async fn a_structure_that_cannot_be_read_gives_way_to_the_whole_message() {
    for (structure, dials_a_call) in [
        // Skipped by the parser as an item it does not know.
        (r#"("APPLICATION" 12)"#, 0),
        // Not parsed at all: the connection is dropped, and made again.
        (BRIDGE_STRUCTURE, 1),
    ] {
        let env = with_structure(&whole_mail(), structure);

        assert_whole_mail_read(&env).await;

        // The first connection, then one more for each of the four calls.
        let dials = env.server.with(|s| s.dials);
        assert_eq!(dials, 1 + 4 * dials_a_call, "{structure}");
    }
}

#[tokio::test]
async fn both_ways_of_reading_a_mail_give_the_same_files() {
    let by_structure = described(&whole_structure(), &[("1.1.2", HTML_WITH_LOGO)]);
    let by_message = behind_bridge(&whole_mail());

    let structure = attachments_of(&by_structure).await.unwrap();
    let message = attachments_of(&by_message).await.unwrap();

    assert_eq!(structure, whole_files());
    // The sizes too: both count the body as it is written.
    assert_eq!(message, whole_files());
}

#[tokio::test]
async fn an_attached_mail_without_a_name_is_named_after_its_subject() {
    let inner = r#"("TEXT" "PLAIN" NIL NIL NIL "7BIT" 2 1)"#;
    for (subject, disposition, name) in [
        ("\"a \\\"b\\\"\"", "NIL", Some("a \"b\"")),
        ("{5}\r\nété", "NIL", Some("été")),
        ("\"\"", "NIL", None),
        ("NIL", "NIL", None),
        (
            "\"s\"",
            r#"("ATTACHMENT" ("FILENAME" "f.eml"))"#,
            Some("f.eml"),
        ),
    ] {
        let structure = format!(
            r#"("MESSAGE" "RFC822" NIL NIL NIL "7BIT" 2 (NIL {subject} NIL NIL NIL NIL NIL NIL NIL NIL) {inner} 1 NIL {disposition})"#
        );
        let env = described(&structure, &[]);

        let files = attachments_of(&env).await.unwrap();

        assert_eq!(files[0].name.as_deref(), name, "{subject}");
    }
}

#[tokio::test]
async fn an_attached_mail_read_from_the_message_takes_its_name_too() {
    let named = "Content-Type: message/rfc822\nContent-Disposition: attachment; filename=f.eml\n\n\
         Subject: s\n\nhi";
    let without = "Content-Type: message/rfc822\n\nFrom: a@example.com\n\nhi";
    // In a digest, a part without a type is a mail (RFC 2046, 5.1.5).
    let digest = multipart("digest", &["\nSubject: digested\n\nhi"]);
    let env = behind_bridge(&multipart("mixed", &[named, without, &digest]));

    let files = attachments_of(&env).await.unwrap();

    let names: Vec<_> = files
        .iter()
        .map(|f| (f.id.as_str(), f.name.as_deref(), f.mime.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("1", Some("f.eml"), "message/rfc822"),
            ("2", None, "message/rfc822"),
            ("3.1", Some("digested"), "message/rfc822"),
        ]
    );
}

#[tokio::test]
async fn the_limits_hold_when_the_whole_message_is_read() {
    let env = behind_bridge(&whole_mail());
    let provider = env.open().await;
    let mail = id("100:1:INBOX");

    for (section, expected) in [
        ("2", AttachmentContent::TooLarge),
        ("9", AttachmentContent::Gone),
        ("1.1.1", AttachmentContent::Gone),
    ] {
        let read = provider.attachment(&mail, &attachment_id(section), 7).await;
        assert_eq!(read, Ok(expected), "{section}");
    }
    env.server
        .add("INBOX", &["\\Deleted"], TODAY, &whole_mail());
    assert_eq!(
        provider.attachments(&id("100:2:INBOX")).await,
        Err(MailProviderError::NotFound)
    );
}

#[tokio::test]
async fn a_message_past_the_largest_is_not_read() {
    let large = format!("Subject: s\n\n{}", "a".repeat(74_000_000));
    let env = behind_bridge(&large);
    let too_large = Err(MailProviderError::TooLarge);

    assert_eq!(attachments_of(&env).await, too_large);

    // A file of 50,000,000 bytes in base64 (66,666,668 characters and their
    // line breaks), and 4 MiB of the rest of the mail.
    let most = asked(&env);
    assert!(
        (66_666_668 + 4 * 1024 * 1024..74_000_000).contains(&most),
        "{most}"
    );
}

/// `levels` of `multipart`, one inside the other, around a PDF.
fn nested_multiparts(levels: usize) -> String {
    let open: String = (0..levels)
        .map(|i| format!("Content-Type: multipart/mixed; boundary=b{i}\n\n--b{i}\n"))
        .collect();
    let close: String = (0..levels).rev().map(|i| format!("\n--b{i}--")).collect();
    format!("{open}Content-Type: application/pdf\n\nx{close}\n")
}

#[tokio::test]
async fn a_message_nested_without_end_is_read_without_overflow() {
    let attached = "Content-Type: message/rfc822\n\n".repeat(5_000) + "Subject: s\n\nx";
    // A file deeper than the parser goes is not listed.
    for (raw, files) in [(nested_multiparts(5_000), 0), (attached, 1)] {
        assert_eq!(listing_of(&raw).await.0.len(), files);
    }
    let shallow = behind_bridge(&nested_multiparts(10));
    assert_eq!(attachments_of(&shallow).await.unwrap().len(), 1);
}

/// A message read whole, and whether its list is complete.
async fn listing_of(raw: &str) -> (Vec<String>, bool) {
    let provider = behind_bridge(raw).open().await;
    let listed = provider.attachments(&id("100:1:INBOX")).await.unwrap();
    let mimes = listed.files.into_iter().map(|file| file.mime);
    (mimes.collect(), listed.complete)
}

const PDF_PART: &str = "Content-Type: application/pdf\n\nx";

#[tokio::test]
async fn files_past_the_parts_the_parser_reads_are_told_to_be_missing() {
    // The `multipart` itself is a part: 9,999 files make the 10,000 that the
    // parser reads, and nothing is missing then.
    for (count, listed, complete) in [(9_999, 9_999, true), (10_000, 9_999, false)] {
        let raw = multipart("mixed", &vec![PDF_PART; count]);

        let (files, told) = listing_of(&raw).await;

        assert_eq!((files.len(), told), (listed, complete), "{count}");
    }
}

#[tokio::test]
async fn files_after_an_attached_mail_of_too_many_parts_are_told_to_be_missing() {
    let inner = multipart("digest", &vec!["Subject: s\n\nx"; 10_000]);
    let attached = format!("Content-Type: message/rfc822\n\n{inner}");

    let (files, complete) = listing_of(&multipart("mixed", &[&attached, PDF_PART])).await;

    assert_eq!(files, ["message/rfc822"]);
    assert!(!complete);
}

#[tokio::test]
async fn files_deeper_than_the_parser_goes_are_told_to_be_missing() {
    for (levels, listed) in [(63, 1), (64, 0)] {
        let (files, complete) = listing_of(&nested_multiparts(levels)).await;

        assert_eq!((files.len(), complete), (listed, listed == 1), "{levels}");
    }
    // An attached mail is one file, however deep it goes.
    let attached = "Content-Type: message/rfc822\n\n".repeat(100) + "Subject: s\n\nx";
    let (files, complete) = listing_of(&attached).await;
    assert_eq!((files.len(), complete), (1, true));
}

#[tokio::test]
async fn a_part_whose_type_is_past_the_headers_read_is_told_to_be_missing() {
    let part = format!("{}{PDF_PART}", "X-A: b\n".repeat(66_000));

    let (files, complete) = listing_of(&multipart("mixed", &[HTML_PART, &part])).await;

    assert!(files.is_empty());
    assert!(!complete);
}

/// The list names them the same, so the one not shown can be told.
#[tokio::test]
async fn an_image_is_named_as_its_file_when_two_have_its_id() {
    let image = |content: &str| {
        format!(
            "Content-Type: image/png\nContent-ID: <a@x>\n\
             Content-Transfer-Encoding: base64\n\n{content}"
        )
    };
    // `<svg/>`, then two images.
    let images = ["PHN2Zy8+", PNG_BASE64, PNG_BASE64].map(image);
    let html = "Content-Type: text/html\n\n<img src=cid:a@x>";
    let related = multipart("related", &[html, &images[0], &images[1], &images[2]]);
    let env = behind_bridge(&multipart("mixed", &[&related, PDF_PART]));
    let provider = env.open().await;

    let mail = provider.fetch_html(&id("100:1:INBOX")).await.unwrap();

    let shown = mail.unwrap().images.into_iter().map(|image| image.file);
    assert_eq!(shown.collect::<Vec<_>>(), [Some(attachment_id("1.3"))]);
    let listed = attachments_of(&env).await.unwrap();
    let listed: Vec<_> = listed.iter().map(|f| (f.id.as_str(), f.in_html)).collect();
    let all = [("1.2", true), ("1.3", true), ("1.4", true), ("2", false)];
    assert_eq!(listed, all);
}

#[tokio::test]
async fn an_image_cut_with_its_message_is_left_out() {
    let image = |cid: &str, content: &str| {
        format!(
            "Content-Type: image/png\nContent-ID: <{cid}>\n\
             Content-Transfer-Encoding: base64\n\n{content}"
        )
    };
    let filler = format!("X-A: b\n\n{}", "a".repeat(ports::HTML_MAX_BYTES - 2_000));
    let cut = format!("iVBORw0KGgpp{}", "AAAA".repeat(2_000));
    let raw = multipart(
        "related",
        &[
            "Content-Type: text/html\n\n<img src=cid:whole@x><img src=cid:cut@x>",
            &image("whole@x", PNG_BASE64),
            &filler,
            &image("cut@x", &cut),
        ],
    );

    let mail = html_of(&raw).await.unwrap();

    let shown: Vec<_> = mail.images.iter().map(|i| i.content_id.as_str()).collect();
    assert_eq!(shown, ["whole@x"]);

    // Last in a message that is whole, though its `multipart` is not closed.
    let html = "Content-Type: text/html\n\n<img src=cid:last@x>";
    let raw = multipart("related", &[html, &image("last@x", PNG_BASE64)]);
    let open = raw.trim_end().trim_end_matches("--related--");
    assert_eq!(html_of(open).await.unwrap().images.len(), 1);
}

/// `levels` attached mails, each inside the one before, in a mail of one
/// part: the deepest structure for its number of levels.
fn nested_mails(levels: usize) -> String {
    let mut structure = r#"("TEXT" "PLAIN" NIL NIL NIL "7BIT" 1 1)"#.to_owned();
    for _ in 0..levels {
        structure = format!(
            r#"("MESSAGE" "RFC822" NIL NIL NIL "7BIT" 1 (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) {structure} 1)"#
        );
    }
    structure
}

#[tokio::test]
async fn a_structure_nested_too_deep_is_not_parsed() {
    // The `FETCH` answer and the envelope of a mail take one level each.
    // Past 32, here deep enough to end the process if it were parsed, the
    // whole message is read, on a new connection.
    for (levels, dials) in [(30, 1), (31, 2), (5_000, 2)] {
        let raw = "Content-Type: application/pdf\n\nx";
        let env = with_structure(raw, &nested_mails(levels));

        let files = attachments_of(&env).await.unwrap();

        let mime = if levels == 30 {
            "message/rfc822"
        } else {
            "application/pdf"
        };
        assert_eq!(files[0].mime, mime, "{levels}");
        assert_eq!(env.server.with(|s| s.dials), dials, "{levels}");
    }
}

#[tokio::test]
async fn a_message_is_read_whole_up_to_one_byte_under_the_limit() {
    let raw = "Content-Type: application/pdf\n\nx";
    // As the server holds it, with its line breaks.
    let octets = raw.len() + 2;
    for (limit, read) in [(octets + 1, true), (octets, false)] {
        let mut env = behind_bridge(raw);
        env.connector = env.connector.with_whole_bytes(limit);
        let provider = env.open().await;
        let mail = id("100:1:INBOX");

        let files = provider.attachments(&mail).await;
        let file = provider.attachment(&mail, &attachment_id("1"), 1_000).await;

        if read {
            assert_eq!(files.unwrap().files.len(), 1, "{limit}");
            assert_eq!(file, Ok(AttachmentContent::Bytes(b"x".to_vec())));
        } else {
            assert_eq!(files, Err(MailProviderError::TooLarge), "{limit}");
            assert_eq!(file, Err(MailProviderError::TooLarge), "{limit}");
        }
    }
}

const WHOLE_FETCH: &str = "UID FETCH 1 (UID FLAGS BODY.PEEK[]<0.";

type Read = tokio::task::JoinHandle<Result<ports::ListedAttachments, MailProviderError>>;

fn list_on(provider: &Arc<dyn MailProvider>) -> Read {
    let provider = provider.clone();
    tokio::spawn(async move { provider.attachments(&id("100:1:INBOX")).await })
}

/// Lets every task go as far as it can: the paused clock moves only then.
async fn settle() {
    tokio::time::sleep(Duration::from_secs(1)).await;
}

/// A read of a whole message whose answer never comes.
async fn held_read(env: &Env) -> Read {
    env.server
        .with(|s| s.fault = Some((WHOLE_FETCH, Fault::Stall)));
    let read = list_on(&env.open().await);
    settle().await;
    read
}

#[tokio::test(start_paused = true)]
async fn two_messages_are_read_whole_at_a_time() {
    let env = behind_bridge(&whole_mail());
    let first = held_read(&env).await;
    let _second = held_read(&env).await;
    let provider = env.open().await;

    let third = list_on(&provider);
    settle().await;

    assert_eq!(env.server.commands(WHOLE_FETCH), 2);
    assert!(!third.is_finished());
    // The connection of the call that waits is free.
    let listing = provider
        .list(ListScope::Inbox, since(), 10)
        .await
        .expect("a listing");
    assert_eq!(listing.items.len(), 1);
    assert!(!third.is_finished());

    // A read given up lets the next one ask.
    first.abort();
    assert_eq!(third.await.unwrap().unwrap().files, whole_files());
    assert_eq!(env.server.commands(WHOLE_FETCH), 3);
}

#[tokio::test(start_paused = true)]
async fn a_read_given_up_while_it_waits_takes_no_turn() {
    let env = behind_bridge(&whole_mail());
    let first = held_read(&env).await;
    let _second = held_read(&env).await;
    let given_up = list_on(&env.open().await);
    settle().await;
    let next = list_on(&env.open().await);
    settle().await;

    given_up.abort();
    first.abort();

    assert_eq!(next.await.unwrap().unwrap().files, whole_files());
    assert_eq!(env.server.commands(WHOLE_FETCH), 3);
}

#[tokio::test]
async fn a_read_that_ends_frees_its_turn() {
    let mut env = behind_bridge(&whole_mail());
    env.connector = env.connector.with_whole_bytes(10);
    let provider = env.open().await;
    for _ in 0..3 {
        let read = provider.attachments(&id("100:1:INBOX")).await;
        assert_eq!(read, Err(MailProviderError::TooLarge));
    }
}

#[tokio::test]
async fn html_that_cannot_be_read_leaves_the_images_as_files() {
    for fault in [Fault::No, Fault::Bad, Fault::Garbage] {
        let env = described(&rich_structure(), &RICH_SECTIONS);
        env.server
            .with(|s| s.fault = Some(("UID FETCH 1 (UID FLAGS BODY.PEEK[1.1.2]", fault)));
        let provider = env.open().await;

        let files = provider.attachments(&id("100:1:INBOX")).await;

        let files = files.unwrap_or_else(|error| panic!("{fault:?}: {error}"));
        let files = files.files;
        assert_eq!(files.len(), 5, "{fault:?}");
        assert!(files.iter().all(|file| !file.in_html), "{fault:?}");
        // The next call has a connection that works.
        assert!(provider.attachments(&id("100:1:INBOX")).await.is_ok());
    }
}

#[tokio::test]
async fn a_connection_lost_while_the_html_is_read_fails_the_list() {
    let env = described(&rich_structure(), &RICH_SECTIONS);
    env.server
        .with(|s| s.fault = Some(("UID FETCH 1 (UID FLAGS BODY.PEEK[1.1.2]", Fault::Drop)));

    let files = attachments_of(&env).await;

    assert_eq!(files, Err(unavailable("imap_unreachable")));
}

/// Whether the image of a mail is shown by its one HTML part, whose encoding,
/// charset and body are these.
async fn shown(charset: &str, encoding: &str, body: &str) -> bool {
    let structure = format!(
        r#"(("TEXT" "HTML" ("CHARSET" "{charset}") NIL NIL "{encoding}" 9 1)("IMAGE" "PNG" NIL "<logo@example.com>" NIL "BASE64" 24) "RELATED")"#
    );
    let env = described(&structure, &[("1", body)]);
    attachments_of(&env).await.unwrap()[0].in_html
}

#[tokio::test]
async fn the_images_of_an_html_part_are_read_in_its_encoding_and_charset() {
    let quoted = "<img src=3D\"cid:logo@ex=\r\nample.com\">";
    assert!(shown("utf-8", "QUOTED-PRINTABLE", quoted).await);
    let wide: Vec<u8> = "<img src=\"cid:logo@example.com\">"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let wide = base64::engine::general_purpose::STANDARD.encode(wide);
    assert!(shown("utf-16le", "BASE64", &wide).await);
}

#[tokio::test]
async fn the_name_of_the_disposition_wins_over_the_name_of_the_type() {
    let structure = r#"("APPLICATION" "PDF" ("NAME" "type.pdf") NIL NIL "7BIT" 1 NIL ("ATTACHMENT" ("FILENAME" "disposition.pdf")))"#;
    let raw = "Content-Type: application/pdf; name=type.pdf\n\
         Content-Disposition: attachment; filename=disposition.pdf\n\nx";

    for env in [described(structure, &[]), behind_bridge(raw)] {
        let files = attachments_of(&env).await.unwrap();

        assert_eq!(files[0].name.as_deref(), Some("disposition.pdf"));
    }
}

#[tokio::test]
async fn an_attached_mail_in_base64_is_named_and_given_decoded() {
    let inner = "Subject: inside\r\n\r\nhi";
    let encoded = base64::engine::general_purpose::STANDARD.encode(inner);
    let env = behind_bridge(&format!(
        "Content-Type: message/rfc822\nContent-Transfer-Encoding: base64\n\n{encoded}"
    ));
    let provider = env.open().await;
    let mail = id("100:1:INBOX");

    let files = provider.attachments(&mail).await.unwrap().files;
    let read = provider.attachment(&mail, &attachment_id("1"), 1_000).await;

    assert_eq!(files[0].name.as_deref(), Some("inside"));
    assert_eq!(files[0].mime, "message/rfc822");
    assert_eq!(read, Ok(AttachmentContent::Bytes(inner.into())));
}

#[tokio::test]
async fn the_html_limit_holds_when_the_whole_message_is_read() {
    let image = "Content-Type: image/png\nContent-ID: <logo@example.com>\n\nx";
    let shows = "<img src=\"cid:logo@example.com\">";
    let part = |body: &str| format!("Content-Type: text/html\n\n{body}");
    let full = "a".repeat(ports::HTML_MAX_BYTES);
    let small = "a".repeat(100);
    for (padding, shown) in [(&small, true), (&full, false)] {
        // Past the limit in one part, and in a part after a full one.
        let one = part(&format!("{padding}{shows}"));
        let two = [part(padding), part(shows)];
        for raw in [
            multipart("mixed", &[&one, image]),
            multipart("mixed", &[&two[0], &two[1], image]),
        ] {
            let env = behind_bridge(&raw);

            let files = attachments_of(&env).await.unwrap();

            assert_eq!(files.last().unwrap().in_html, shown, "{}", padding.len());
        }
    }
}
