//! Showing a mail as HTML: read from its mailbox, sanitized, then kept for
//! a few minutes under a token.

use std::sync::Arc;

use domain::{DeviceId, ImageKind, MailId};
use ports::{CleanMail, MailDetail, MailHtml, MailProviderError, RepositoryError, ViewImage};

use super::get_mail::GetMail;
use super::mailbox::{self, MailboxError};
use super::views::{Found, OpenView};
use crate::Deps;
use crate::devices::DeviceIsActive;
use crate::senders::SenderStanding;
use crate::sync::locate::locate_row;

#[derive(Debug, thiserror::Error)]
pub enum OpenViewError {
    /// Unknown mail, or one of an account being removed.
    #[error("not_found")]
    NotFound,
    /// The mail may only be shown as text.
    #[error("formatted_view_refused")]
    Refused,
    /// The index has the mail, its mailbox does not.
    #[error("mail_missing")]
    Missing,
    /// The mailbox cannot be reached, refuses, or waits for a reconnection.
    #[error("provider_unavailable")]
    Unavailable,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

impl From<MailboxError> for OpenViewError {
    fn from(error: MailboxError) -> Self {
        match error {
            MailboxError::Gone => OpenViewError::NotFound,
            MailboxError::Missing => OpenViewError::Missing,
            MailboxError::Unavailable { .. } | MailboxError::Refused => OpenViewError::Unavailable,
            MailboxError::Repository(error) => OpenViewError::Repository(error),
        }
    }
}

/// A mail ready to be shown.
#[derive(Clone, Debug)]
pub struct ShownMail {
    pub view: OpenView,
    /// Show the remote images at once: the sender is trusted, and this mail
    /// proved to be from them.
    pub load_images: bool,
}

/// Makes the view of a mail, for the device that asks.
pub struct OpenMailView(Deps);

impl OpenMailView {
    pub fn new(deps: Deps) -> Self {
        OpenMailView(deps)
    }

    /// `None` when the mail has no HTML to show. The mailbox is asked last:
    /// not for a mail that may not show as HTML, that is known as missing,
    /// or whose view the device has already.
    pub async fn execute(
        &self,
        id: MailId,
        device: DeviceId,
    ) -> Result<Option<ShownMail>, OpenViewError> {
        let deps = &self.0;
        let opened = GetMail::new(deps.clone()).execute(id).await?;
        let opened = opened.ok_or(OpenViewError::NotFound)?;
        if !opened.formatted {
            return Err(OpenViewError::Refused);
        }
        if opened.detail.mail.gone {
            return Err(OpenViewError::Missing);
        }
        let view = match deps.views.reusable(id, device, deps.clock.now()) {
            Some(view) => Some(view),
            None => make(deps, id, device).await?,
        };
        let Some(view) = view else { return Ok(None) };
        let load_images = loads_images(deps, &opened.detail).await?;
        Ok(Some(ShownMail { view, load_images }))
    }
}

/// An address is easily forged: a trusted one counts only once DMARC passed.
async fn loads_images(deps: &Deps, detail: &MailDetail) -> Result<bool, RepositoryError> {
    let Some(sender) = detail.mail.sender.as_ref().filter(|_| detail.authenticated) else {
        return Ok(false);
    };
    let standing = SenderStanding::new(deps.clone());
    Ok(standing.execute(sender, None).await?.trusted)
}

async fn make(
    deps: &Deps,
    id: MailId,
    device: DeviceId,
) -> Result<Option<OpenView>, OpenViewError> {
    let Some(html) = fetch(deps, id).await? else {
        return Ok(None);
    };
    let Some(mail) = deps.sanitizer.clean(html).await else {
        return Ok(None);
    };
    let now = deps.clock.now();
    let view = deps
        .views
        .keep(id, device, mail, deps.secrets.as_ref(), now);
    if view.is_none() {
        tracing::warn!(mail = %id, "a sanitized mail is too large to be kept");
    }
    Ok(view)
}

async fn fetch(deps: &Deps, id: MailId) -> Result<Option<MailHtml>, OpenViewError> {
    let target = deps.mails.read_targets(&[id]).await?.pop();
    let target = target.ok_or(OpenViewError::NotFound)?;
    let provider = mailbox::open(deps, target.account).await?;
    let mut fetched = provider.fetch_html(&target.provider_id).await;
    if matches!(fetched, Err(MailProviderError::NotFound)) {
        // Moved since the last pass, under another id: the next pass
        // stores that id.
        let (provider, key) = (provider.as_ref(), target.message_key.as_ref());
        fetched = match locate_row(deps, target.account, provider, &target.provider_id, key).await?
        {
            Ok(located) => provider.fetch_html(&located.id).await,
            Err(error) => Err(error),
        };
    }
    match fetched {
        Ok(html) => Ok(html),
        Err(error) => Err(mailbox::refusal(deps, target.account, error).await?.into()),
    }
}

/// Reads a view by its token, which is the only authentication.
pub struct ReadMailView(Deps);

impl ReadMailView {
    pub fn new(deps: Deps) -> Self {
        ReadMailView(deps)
    }

    /// `None` whatever the reason: see [`readable`].
    pub async fn execute(&self, token: &str) -> Result<Option<Arc<CleanMail>>, RepositoryError> {
        Ok(readable(&self.0, token).await?.map(|found| found.mail))
    }
}

/// `None` whatever the reason: unknown, expired, device revoked, or a mail
/// that may no longer show as HTML. Both are checked again at each read: the
/// mail may have been flagged as phishing meanwhile.
async fn readable(deps: &Deps, token: &str) -> Result<Option<Found>, RepositoryError> {
    let Some(found) = deps.views.find(token, deps.clock.now()) else {
        return Ok(None);
    };
    if !DeviceIsActive::new(deps.clone())
        .execute(found.device)
        .await?
    {
        return Ok(None);
    }
    let opened = GetMail::new(deps.clone()).execute(found.id).await?;
    Ok(opened.filter(|opened| opened.formatted).map(|_| found))
}

/// Gives an image of a view: from the view when the mail holds it, from the
/// internet otherwise.
pub struct ReadMailImage(Deps);

impl ReadMailImage {
    pub fn new(deps: Deps) -> Self {
        ReadMailImage(deps)
    }

    /// `None` when the view cannot be read, has no such image, or when the
    /// image could not be fetched.
    pub async fn execute(
        &self,
        token: &str,
        number: usize,
    ) -> Result<Option<(ImageKind, Vec<u8>)>, RepositoryError> {
        let deps = &self.0;
        let Some(found) = readable(deps, token).await? else {
            return Ok(None);
        };
        let url = match found.mail.images.get(number) {
            Some(ViewImage::Inline { kind, bytes }) => return Ok(Some((*kind, bytes.clone()))),
            Some(ViewImage::Remote { url }) => url,
            None => return Ok(None),
        };
        let fetch = deps.remote_images.fetch(url);
        let loaded = found.remote.load(&deps.sleeper, fetch).await;
        // The mail may have been flagged while the image came.
        if readable(deps, token).await?.is_none() {
            return Ok(None);
        }
        let counted = loaded.and_then(|image| {
            found.pixels.reserve(number, image.size)?;
            Ok((image.kind, image.bytes))
        });
        if let Err(error) = &counted {
            // Never the address: it often identifies the recipient.
            tracing::info!(mail = %found.id, code = %error, "a remote image did not load");
        }
        Ok(counted.ok())
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use domain::{Actor, AuditAction, AuditEntry, Location, MessageKey, Resource, SystemTask};
    use ports::{AccountRepository, NewDevice, NewPairingCode};

    use super::*;
    use crate::mails::get_mail::tests::detail;
    use crate::sync::account::tests::{Fixture, fixture, hours, reconnect, seed_keyed, t0};
    use crate::testing::InMemoryMailQueries;

    const HTML: &str = "<p>Invented</p>";

    struct Reader {
        f: Fixture,
        queries: Arc<InMemoryMailQueries>,
        id: MailId,
        device: DeviceId,
    }

    /// One mail with HTML, its id in the mailbox `m1`, and one device.
    async fn reader() -> Reader {
        let mut f = fixture();
        let queries = InMemoryMailQueries::new();
        f.deps.mail_queries = queries.clone();
        let received = t0() - hours(1);
        let key = MessageKey::new("<a@example.test>").unwrap();
        let id = seed_keyed(
            &f,
            "m1",
            Location::Inbox,
            received,
            Some(false),
            None,
            Some(key),
        )
        .await;
        f.provider.set_html("m1", HTML);
        queries.add_detail(detail(id.get()));
        let device = pair(&f, "code").await;
        Reader {
            f,
            queries,
            id,
            device,
        }
    }

    fn audit() -> AuditEntry {
        let actor = Actor::system(SystemTask::Cli);
        AuditEntry::new(t0(), &actor, Resource::Device, AuditAction::Added)
    }

    async fn pair(f: &Fixture, code: &str) -> DeviceId {
        let new = NewPairingCode {
            code_hash: code.to_owned(),
            created_by: None,
            created_at: t0(),
            expires_at: t0() + hours(1),
        };
        let repo = &f.deps.repo;
        repo.insert_pairing_code(new, &audit()).await.unwrap();
        let device = NewDevice {
            name: domain::DeviceName::new("Test phone").unwrap(),
            token_hash: code.to_owned(),
            created_at: t0(),
        };
        let paired = repo.redeem_pairing_code(code, t0(), device, audit()).await;
        paired.unwrap().unwrap().id
    }

    impl Reader {
        async fn open_for(&self, device: DeviceId) -> Result<Option<OpenView>, OpenViewError> {
            let shown = self.show(device).await?;
            Ok(shown.map(|shown| shown.view))
        }

        async fn show(&self, device: DeviceId) -> Result<Option<ShownMail>, OpenViewError> {
            OpenMailView::new(self.f.deps.clone())
                .execute(self.id, device)
                .await
        }

        async fn open(&self) -> Result<Option<OpenView>, OpenViewError> {
            self.open_for(self.device).await
        }

        async fn read(&self, view: &OpenView) -> Option<Arc<CleanMail>> {
            ReadMailView::new(self.f.deps.clone())
                .execute(view.token.as_str())
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn a_mail_is_read_from_its_mailbox_once_and_shown() {
        let r = reader().await;
        let view = r.open().await.unwrap().unwrap();
        assert_eq!(view.expires_at, t0() + TimeDelta::minutes(10));
        assert_eq!(r.read(&view).await.unwrap().pieces, [HTML]);
        let again = r.open().await.unwrap().unwrap();
        assert_eq!(again.token, view.token);
        assert_eq!(r.f.calls(), ["fetch_html m1"]);
        // Another device gets its own.
        let laptop = pair(&r.f, "other").await;
        let other = r.open_for(laptop).await.unwrap().unwrap();
        assert_ne!(other.token, view.token);
        assert_eq!(r.f.calls().len(), 2);
    }

    #[tokio::test]
    async fn images_load_at_once_for_a_trusted_sender_that_passed_dmarc() {
        let cases = [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ];
        for (trusted, authenticated, expected) in cases {
            let mut r = reader().await;
            if trusted {
                let pattern = domain::TrustedPattern::parse("shop.example").unwrap();
                r.f.deps.trusted_config = [pattern].into();
            }
            r.queries.edit_detail(r.id, |detail| {
                detail.mail.sender = Some(domain::EmailAddress::parse("a@shop.example").unwrap());
                detail.authenticated = authenticated;
            });
            // Made, then given again.
            for _ in 0..2 {
                let shown = r.show(r.device).await.unwrap().unwrap();
                assert_eq!(shown.load_images, expected, "{trusted} {authenticated}");
            }
            r.queries
                .edit_detail(r.id, |detail| detail.mail.sender = None);
            let shown = r.show(r.device).await.unwrap().unwrap();
            assert!(!shown.load_images, "no sender");
        }
    }

    #[tokio::test]
    async fn an_unknown_mail_or_one_of_an_account_being_removed_is_not_found() {
        let mut r = reader().await;
        let known = std::mem::replace(&mut r.id, MailId::new(999));
        assert!(matches!(r.open().await, Err(OpenViewError::NotFound)));
        r.id = known;
        r.f.accounts.begin_removal_now(r.f.id());
        assert!(matches!(r.open().await, Err(OpenViewError::NotFound)));
        assert!(r.f.calls().is_empty());
    }

    #[tokio::test]
    async fn a_mail_kept_as_text_is_refused_before_the_mailbox_is_asked() {
        let r = reader().await;
        // Even with a view open, and known as missing.
        r.open().await.unwrap().unwrap();
        r.queries.edit_detail(r.id, |detail| {
            detail.mail.is_phishing = true;
            detail.mail.gone = true;
        });
        assert!(matches!(r.open().await, Err(OpenViewError::Refused)));
        assert_eq!(r.f.calls().len(), 1);
    }

    #[tokio::test]
    async fn a_mail_known_as_missing_costs_no_call() {
        let r = reader().await;
        r.queries
            .edit_detail(r.id, |detail| detail.mail.gone = true);
        assert!(matches!(r.open().await, Err(OpenViewError::Missing)));
        assert!(r.f.calls().is_empty());
        assert!(r.f.connector.opened().is_empty());
    }

    #[tokio::test]
    async fn a_mail_moved_under_another_id_is_found_by_its_key() {
        let r = reader().await;
        r.f.provider.change_id("m1", "m1-new");
        assert!(r.open().await.unwrap().is_some());
        assert_eq!(
            r.f.calls(),
            ["fetch_html m1", "locate m1", "fetch_html m1-new"]
        );
    }

    #[tokio::test]
    async fn a_mail_the_mailbox_no_longer_has_is_missing() {
        let r = reader().await;
        r.f.provider.remove_from_box("m1");
        assert!(matches!(r.open().await, Err(OpenViewError::Missing)));
        assert_eq!(r.f.calls(), ["fetch_html m1", "locate m1"]);
    }

    #[tokio::test]
    async fn a_mailbox_that_does_not_give_the_mail_is_unavailable() {
        for error in [
            MailProviderError::Unavailable {
                detail: "invented".to_owned(),
                retry_at: None,
            },
            MailProviderError::Failed {
                detail: "invented".to_owned(),
            },
            MailProviderError::Rejected {
                detail: "invented".to_owned(),
            },
        ] {
            let r = reader().await;
            r.f.provider.fail_next(error);
            assert!(matches!(r.open().await, Err(OpenViewError::Unavailable)));
            // Nothing is kept of the failure.
            assert!(r.open().await.unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn refused_credentials_mark_the_account() {
        for on_open in [true, false] {
            let r = reader().await;
            if on_open {
                r.f.connector.fail_next(reconnect());
            } else {
                r.f.provider.fail_next(reconnect());
            }
            assert!(matches!(r.open().await, Err(OpenViewError::Unavailable)));
            let credentials = r.f.accounts.credentials(r.f.id()).await.unwrap();
            assert!(credentials.is_none(), "on_open: {on_open}");
        }
    }

    #[tokio::test]
    async fn a_mail_without_html_to_show_has_no_view() {
        let r = reader().await;
        // Nothing left once sanitized.
        r.f.provider.set_html("m1", "");
        assert!(r.open().await.unwrap().is_none());
        // No HTML part.
        let r = reader().await;
        r.f.provider.clear_html("m1");
        assert!(r.open().await.unwrap().is_none());
        assert_eq!(r.f.calls(), ["fetch_html m1"]);
    }

    #[tokio::test]
    async fn a_view_too_large_to_keep_counts_as_no_html() {
        let r = reader().await;
        r.f.provider.set_html("m1", &"x".repeat(65 * 1024 * 1024));
        assert!(r.open().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn an_unknown_or_expired_token_reads_nothing() {
        let r = reader().await;
        let view = r.open().await.unwrap().unwrap();
        let unknown = ReadMailView::new(r.f.deps.clone()).execute("unknown").await;
        assert!(unknown.unwrap().is_none());
        r.f.clock.advance(TimeDelta::minutes(10));
        assert!(r.read(&view).await.is_none());
    }

    #[tokio::test]
    async fn a_mail_flagged_or_moved_to_the_junk_after_opening_is_no_longer_read() {
        let r = reader().await;
        let view = r.open().await.unwrap().unwrap();
        r.queries
            .edit_detail(r.id, |detail| detail.mail.is_phishing = true);
        assert!(r.read(&view).await.is_none());
        r.queries.edit_detail(r.id, |detail| {
            detail.mail.is_phishing = false;
            detail.mail.location = Location::Junk;
        });
        assert!(r.read(&view).await.is_none());
        r.queries
            .edit_detail(r.id, |detail| detail.mail.location = Location::Inbox);
        assert!(r.read(&view).await.is_some());
    }

    #[tokio::test]
    async fn the_view_of_a_revoked_device_is_no_longer_read() {
        let r = reader().await;
        let laptop = pair(&r.f, "other").await;
        let view = r.open().await.unwrap().unwrap();
        let other = r.open_for(laptop).await.unwrap().unwrap();
        r.f.deps.repo.revoke(r.device, t0(), audit()).await.unwrap();
        assert!(r.read(&view).await.is_none());
        assert!(r.read(&other).await.is_some());
    }
}
