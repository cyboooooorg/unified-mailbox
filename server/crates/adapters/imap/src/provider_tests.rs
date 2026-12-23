//! The provider against a server in memory. What is expected comes from
//! the spec, `docs/superpowers/specs/2026-12-23-imap-adapter-design.md`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{AccountId, Location, MessageKey, ProviderMailId, TagKey};
use ports::{
    Clock, CredentialsSink, ListScope, MailConnector, MailProvider, MailProviderError,
    ProviderCredentials, RepositoryError, Secret,
};

use crate::fake::{FakeServer, Fault};
use crate::{ImapConnector, ImapSettings, TlsMode};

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
    ImapSettings {
        host: "mail.example.com".into(),
        port: 993,
        tls: TlsMode::Tls,
        username: "ann@example.com".into(),
        password: Secret::new(password.into()),
        certificate: None,
        authserv_id: None,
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
        self.connector
            .open(AccountId::new(1), credentials(password), Arc::new(NoSink))
            .await
            .unwrap()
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
            match (command, fault) {
                // A folder that cannot be opened: the inventory is cut.
                ("EXAMINE", Fault::No) => assert!(!result.unwrap().complete.present),
                _ => assert_eq!(result.unwrap_err(), unavailable(detail), "{command}"),
            }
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
    assert_eq!(
        under("work"),
        ["100:1:INBOX", "103:2:Trash"].map(|s| s.replace(":2:", ":1:"))
    );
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

// --- writes ----------------------------------------------------------------

#[tokio::test]
async fn writes_are_refused_for_now_without_a_command() {
    let env = generic();
    let provider = env.open().await;
    let one = id("100:1:INBOX");
    let refused = Err(MailProviderError::Rejected {
        detail: "imap_write_unsupported".into(),
    });
    assert_eq!(provider.set_read(&one, true).await, refused);
    assert_eq!(provider.set_locked(&one, true).await, refused);
    assert_eq!(provider.set_tag(&one, None).await, refused);
    assert!(
        provider
            .move_to(&one, &Location::Inbox, &domain::Move::Trash)
            .await
            .is_err()
    );
    assert_eq!(env.server.with(|s| s.dials), 0);
}
