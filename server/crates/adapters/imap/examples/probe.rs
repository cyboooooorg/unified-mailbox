//! Reads a mailbox through the adapter and prints what it understood, to
//! check a server before connecting it. Writes nothing to the mailbox and
//! prints no address, subject or body.
//!
//! See "Diagnostic" in the crate's README for the variables.

use std::env;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{AccountId, TagKey, default_tags};
use imap_mail::{ImapConnector, ImapSettings, TlsMode};
use ports::{
    Clock, CredentialsSink, ListScope, MailConnector, ProviderCredentials, RepositoryError, Secret,
};

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        DateTime::from(SystemTime::now())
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
        Ok(false)
    }
}

type AnyError = Box<dyn std::error::Error>;

fn settings() -> Result<ImapSettings, AnyError> {
    let var = |name: &str| env::var(name).map_err(|_| format!("{name} is not set"));
    Ok(ImapSettings {
        host: var("IMAP_HOST")?,
        port: var("IMAP_PORT")?.parse()?,
        tls: match var("IMAP_TLS")?.as_str() {
            "tls" => TlsMode::Tls,
            "starttls" => TlsMode::StartTls,
            _ => return Err("IMAP_TLS is tls or starttls".into()),
        },
        username: var("IMAP_USERNAME")?,
        password: Secret::new(var("IMAP_PASSWORD")?),
        certificate: match env::var("IMAP_CERTIFICATE") {
            Ok(text) => Some(
                text.parse()
                    .map_err(|_| "IMAP_CERTIFICATE is not a SHA-256")?,
            ),
            Err(_) => None,
        },
        authserv_id: env::var("IMAP_AUTHSERV_ID").ok(),
    })
}

#[tokio::main]
async fn main() -> Result<(), AnyError> {
    let connector = ImapConnector::new(Arc::new(SystemClock));
    let provider = connector
        .open(
            AccountId::new(1),
            settings()?.to_provider(),
            Arc::new(NoSink),
        )
        .await?;

    let start = Instant::now();
    println!("user folders: {}", provider.folders().await?.len());
    let inventory = provider.inventory(100_000).await?;
    let mut places = std::collections::BTreeMap::<&str, usize>::new();
    for mail in &inventory.mails {
        *places
            .entry(mail.location.as_ref().map_or("?", |l| l.code()))
            .or_default() += 1;
    }
    let keys = inventory.mails.iter().filter(|m| m.key.is_some()).count();
    println!(
        "inventory: {places:?}, {keys} with a Message-ID, complete: {}, {:?}",
        inventory.complete.present,
        start.elapsed()
    );

    let keys: Vec<TagKey> = default_tags().into_iter().map(|tag| tag.key).collect();
    let tagged = provider.tagged(&keys).await?;
    for (key, mails) in tagged.keys.iter().filter(|(_, mails)| !mails.is_empty()) {
        println!("tag {key}: {}", mails.len());
    }
    let locked = provider.locked_ids().await?;
    println!(
        "locked: {}, tags can be read: {}",
        locked.ids.len(),
        tagged.complete
    );

    let since = SystemClock.now() - TimeDelta::days(30);
    for scope in [ListScope::Inbox, ListScope::Junk, ListScope::Sent] {
        let listing = provider.list(scope, since, 20).await?;
        println!("{scope:?}: {} listed", listing.items.len());
        for listed in listing.items {
            let mail = provider.fetch(&listed.id).await?;
            let found = provider
                .locate(&listed.id, mail.message_key.as_ref())
                .await?;
            println!(
                "  {} {}, key {}, dmarc {}, tag {:?}, locked {}, read {:?}, thread {}, {} chars",
                mail.meta.received_at.format("%F %R"),
                found.location.code(),
                match (&listed.key, &mail.message_key) {
                    (Some(a), Some(b)) if a == b => "ok",
                    (None, None) => "none",
                    _ => "MISMATCH",
                },
                mail.meta.dmarc_passed,
                mail.tag,
                mail.meta.locked,
                mail.meta.is_read,
                mail.meta.thread.is_some(),
                mail.body.chars().count()
            );
        }
    }
    println!("done in {:?}", start.elapsed());
    Ok(())
}
