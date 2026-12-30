//! The files of a mail: listed from its mailbox, then one of them read into
//! memory and kept for a few minutes under a link.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use domain::{
    ATTACHMENT_MAX_BYTES, AttachmentId, AttachmentWarning, DeviceId, MailId, attachment_name,
    attachment_warning, surely_too_large, view_has_room, view_shows,
};
use futures_util::future::{Either, select};
use ports::{AttachmentContent, ListedAttachment, MailProvider, ReadTarget, RepositoryError};

use super::attachment_links::{AttachmentFile, Linked, PreparedAttachment};
use super::get_mail::GetMail;
use super::mailbox::{self, MailboxError};
use crate::Deps;
use crate::devices::DeviceIsActive;

/// The longest each step is waited for, the list then the file: an adapter
/// may read the whole message for either.
const READ_TIME: Duration = Duration::from_secs(120);

#[derive(Debug, thiserror::Error)]
pub enum AttachmentError {
    /// Unknown mail, or one of an account being removed.
    #[error("not_found")]
    NotFound,
    /// The index has the mail, its mailbox does not.
    #[error("mail_missing")]
    Missing,
    /// The mail has no such file.
    #[error("attachment_not_found")]
    UnknownAttachment,
    /// A link to a file kept elsewhere.
    #[error("attachment_not_downloadable")]
    CloudLink,
    /// The file is over the limit, or the mail that must be read whole for
    /// it is.
    #[error("attachment_too_large")]
    TooLarge,
    /// The file is given only once the user accepted the warning.
    #[error("confirmation_required")]
    ConfirmationRequired(AttachmentWarning),
    /// The mailbox answered, and refused.
    #[error("provider_refused")]
    Refused,
    /// The mailbox cannot be reached, takes too long, or waits for a
    /// reconnection.
    #[error("provider_unavailable")]
    Unavailable,
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

impl From<MailboxError> for AttachmentError {
    fn from(error: MailboxError) -> Self {
        match error {
            MailboxError::Gone => AttachmentError::NotFound,
            MailboxError::Missing => AttachmentError::Missing,
            MailboxError::Unavailable { .. } => AttachmentError::Unavailable,
            MailboxError::Refused => AttachmentError::Refused,
            MailboxError::TooLarge => AttachmentError::TooLarge,
            MailboxError::Repository(error) => AttachmentError::Repository(error),
        }
    }
}

/// Whether a file can be downloaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Download {
    Yes,
    TooLarge,
    CloudLink,
}

/// One file of a mail, as the reader shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailAttachment {
    pub id: AttachmentId,
    /// Cleaned: safe to show and to save under.
    pub name: String,
    /// An estimate, `None` when the mailbox does not tell it.
    pub size: Option<u64>,
    pub warning: Option<AttachmentWarning>,
    pub download: Download,
}

/// The files of a mail, and the mailbox they were read from.
struct MailFiles {
    target: ReadTarget,
    provider: Arc<dyn MailProvider>,
    files: Vec<MailAttachment>,
}

/// [`ask_files`], within [`READ_TIME`].
async fn read_files(deps: &Deps, id: MailId) -> Result<MailFiles, AttachmentError> {
    let asking = pin!(ask_files(deps, id));
    match select(asking, deps.sleeper.sleep(READ_TIME)).await {
        Either::Left((files, _)) => files,
        Either::Right(_) => {
            tracing::warn!(mail = %id, "the files of a mail took too long to be listed");
            Err(AttachmentError::Unavailable)
        }
    }
}

/// Asks the mailbox for the files of a mail; not for one known as missing.
async fn ask_files(deps: &Deps, id: MailId) -> Result<MailFiles, AttachmentError> {
    let opened = GetMail::new(deps.clone()).execute(id).await?;
    let opened = opened.ok_or(AttachmentError::NotFound)?;
    if opened.detail.mail.gone {
        return Err(AttachmentError::Missing);
    }
    let target = deps.mails.read_targets(&[id]).await?.pop();
    let mut target = target.ok_or(AttachmentError::NotFound)?;
    let provider = mailbox::open(deps, target.account).await?;
    let listed = mailbox::read_mail(deps, &provider, &mut target, |provider, id| async move {
        provider.attachments(&id).await
    })
    .await?;
    let dangerous = !opened.formatted;
    let shown = !dangerous && view_holds_the_images(&listed);
    let files = listed
        .into_iter()
        .filter(|file| !(shown && shown_in_text(file)))
        .map(|file| describe(file, dangerous))
        .collect();
    Ok(MailFiles {
        target,
        provider,
        files,
    })
}

/// Whether the view has room for every image of the text it could show:
/// if not, none is left out of the list, as nothing tells which it keeps.
fn view_holds_the_images(files: &[ListedAttachment]) -> bool {
    let images = files.iter().filter(|file| shown_in_text(file));
    view_has_room(images.map(|file| file.size.map(|size| size.bytes)))
}

/// An image the formatted view can show is one touch away: it is not a file
/// of the list.
fn shown_in_text(file: &ListedAttachment) -> bool {
    file.in_html && view_shows(&file.mime, file.size.map(|size| size.bytes))
}

fn describe(file: ListedAttachment, dangerous: bool) -> MailAttachment {
    let name = attachment_name(file.name.as_deref(), &file.mime);
    let warning = attachment_warning(dangerous, &name, &file.mime);
    let download = if file.cloud_link {
        Download::CloudLink
    } else if surely_too_large(file.size) {
        Download::TooLarge
    } else {
        Download::Yes
    };
    MailAttachment {
        id: file.id,
        name,
        size: file.size.map(|size| size.bytes),
        warning,
        download,
    }
}

/// The files of a mail, in its order.
pub struct ListAttachments(Deps);

impl ListAttachments {
    pub fn new(deps: Deps) -> Self {
        ListAttachments(deps)
    }

    pub async fn execute(&self, id: MailId) -> Result<Vec<MailAttachment>, AttachmentError> {
        Ok(read_files(&self.0, id).await?.files)
    }
}

/// Reads one file of a mail and links it, for the device that asks.
pub struct PrepareAttachment(Deps);

impl PrepareAttachment {
    pub fn new(deps: Deps) -> Self {
        PrepareAttachment(deps)
    }

    /// The list is read again: nothing the client says of the file is
    /// trusted. The content is asked for last, not for a file that is
    /// refused. `confirmed`: the user accepted the warning.
    pub async fn execute(
        &self,
        id: MailId,
        device: DeviceId,
        attachment: &AttachmentId,
        confirmed: bool,
    ) -> Result<PreparedAttachment, AttachmentError> {
        let deps = &self.0;
        let MailFiles {
            mut target,
            provider,
            files,
        } = read_files(deps, id).await?;
        let file = files.into_iter().find(|file| &file.id == attachment);
        let file = file.ok_or(AttachmentError::UnknownAttachment)?;
        match file.download {
            Download::Yes => {}
            Download::CloudLink => return Err(AttachmentError::CloudLink),
            Download::TooLarge => return Err(AttachmentError::TooLarge),
        }
        if let Some(warning) = file.warning.filter(|_| !confirmed) {
            return Err(AttachmentError::ConfirmationRequired(warning));
        }
        let _place = deps.attachments.place().await;
        let bytes = content(deps, &provider, &mut target, attachment).await?;
        tracing::info!(mail = %id, bytes = bytes.len(), "a file is ready to be downloaded");
        let linked = Linked {
            id,
            device,
            // Only the warning about the mail outlives a mail that turns
            // dangerous: no other confirmation was about it.
            confirmed: confirmed && file.warning == Some(AttachmentWarning::DangerousMail),
            file: Arc::new(AttachmentFile {
                name: file.name,
                bytes,
            }),
        };
        let now = deps.clock.now();
        Ok(deps.attachments.keep(linked, deps.secrets.as_ref(), now))
    }
}

/// The bytes of one file, within [`READ_TIME`].
async fn content(
    deps: &Deps,
    provider: &Arc<dyn MailProvider>,
    target: &mut ReadTarget,
    attachment: &AttachmentId,
) -> Result<Vec<u8>, AttachmentError> {
    let mail = target.id;
    let reading = pin!(mailbox::read_mail(
        deps,
        provider,
        target,
        |provider, id| {
            let attachment = attachment.clone();
            async move {
                provider
                    .attachment(&id, &attachment, ATTACHMENT_MAX_BYTES)
                    .await
            }
        }
    ));
    // The content is looked at first: one that is there is not given up.
    let content = match select(reading, deps.sleeper.sleep(READ_TIME)).await {
        Either::Left((content, _)) => content?,
        Either::Right(_) => {
            tracing::warn!(%mail, "a file took too long to be read");
            return Err(AttachmentError::Unavailable);
        }
    };
    match content {
        AttachmentContent::Bytes(bytes) => Ok(bytes),
        AttachmentContent::TooLarge => Err(AttachmentError::TooLarge),
        AttachmentContent::Gone => Err(AttachmentError::UnknownAttachment),
    }
}

/// Reads a file by its token, which is the only authentication.
pub struct ReadAttachment(Deps);

impl ReadAttachment {
    pub fn new(deps: Deps) -> Self {
        ReadAttachment(deps)
    }

    /// `None` whatever the reason: unknown or expired token, device revoked,
    /// or a mail that became dangerous since, unless the warning the user
    /// accepted for the link was that one.
    pub async fn execute(
        &self,
        token: &str,
    ) -> Result<Option<Arc<AttachmentFile>>, RepositoryError> {
        let deps = &self.0;
        let Some(linked) = deps.attachments.find(token, deps.clock.now()) else {
            return Ok(None);
        };
        let device = DeviceIsActive::new(deps.clone());
        if !device.execute(linked.device).await? {
            return Ok(None);
        }
        // Checked again at each read: the mail may have been flagged as
        // phishing meanwhile.
        let opened = GetMail::new(deps.clone()).execute(linked.id).await?;
        let readable = opened.is_some_and(|opened| opened.formatted || linked.confirmed);
        Ok(readable.then_some(linked.file))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use domain::{DeclaredSize, Location, MessageKey};
    use ports::{AccountRepository, MailProviderError};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::mails::get_mail::tests::detail;
    use crate::mails::open_view::tests::{audit, pair};
    use crate::sync::account::tests::{Fixture, fixture, hours, reconnect, seed_keyed, t0};
    use crate::testing::{InMemoryMailQueries, RecordingSleeper};

    struct Reader {
        f: Fixture,
        queries: Arc<InMemoryMailQueries>,
        id: MailId,
        device: DeviceId,
    }

    fn listed(id: &str, name: &str, mime: &str) -> ListedAttachment {
        ListedAttachment {
            id: AttachmentId::new(id).unwrap(),
            name: Some(name.to_owned()),
            mime: mime.to_owned(),
            size: Some(DeclaredSize {
                bytes: 8,
                reliable: true,
            }),
            in_html: false,
            cloud_link: false,
        }
    }

    fn pdf(id: &str) -> ListedAttachment {
        listed(id, "facture.pdf", "application/pdf")
    }

    fn sized(mut file: ListedAttachment, bytes: u64) -> ListedAttachment {
        file.size = Some(DeclaredSize {
            bytes,
            reliable: true,
        });
        file
    }

    fn content(file: ListedAttachment) -> (ListedAttachment, Vec<u8>) {
        (file, b"invented".to_vec())
    }

    /// One mail with a PDF as file `2`, its id in the mailbox `m1`, and one
    /// device.
    async fn reader() -> Reader {
        let mut f = fixture();
        let queries = InMemoryMailQueries::new();
        f.deps.mail_queries = queries.clone();
        let key = MessageKey::new("<a@example.test>").unwrap();
        let received = t0() - hours(1);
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
        f.provider.set_attachments("m1", vec![content(pdf("2"))]);
        queries.add_detail(detail(id.get()));
        let device = pair(&f, "code").await;
        Reader {
            f,
            queries,
            id,
            device,
        }
    }

    impl Reader {
        fn holds(&self, files: Vec<ListedAttachment>) {
            let files = files.into_iter().map(content).collect();
            self.f.provider.set_attachments("m1", files);
        }

        fn flag_as_phishing(&self) {
            self.queries
                .edit_detail(self.id, |detail| detail.mail.is_phishing = true);
        }

        async fn list(&self) -> Result<Vec<MailAttachment>, AttachmentError> {
            ListAttachments::new(self.f.deps.clone())
                .execute(self.id)
                .await
        }

        async fn names(&self) -> Vec<String> {
            let files = self.list().await.unwrap();
            files.into_iter().map(|file| file.name).collect()
        }

        async fn prepare(
            &self,
            attachment: &str,
            confirmed: bool,
        ) -> Result<PreparedAttachment, AttachmentError> {
            let attachment = AttachmentId::new(attachment).unwrap();
            PrepareAttachment::new(self.f.deps.clone())
                .execute(self.id, self.device, &attachment, confirmed)
                .await
        }

        /// A preparation of file `2`, gone as far as it can.
        async fn start(&self) -> JoinHandle<Result<PreparedAttachment, AttachmentError>> {
            let (deps, id, device) = (self.f.deps.clone(), self.id, self.device);
            let preparing = tokio::spawn(async move {
                let attachment = AttachmentId::new("2").unwrap();
                PrepareAttachment::new(deps)
                    .execute(id, device, &attachment, false)
                    .await
            });
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            preparing
        }

        async fn read(&self, link: &PreparedAttachment) -> Option<Arc<AttachmentFile>> {
            ReadAttachment::new(self.f.deps.clone())
                .execute(link.token.as_str())
                .await
                .unwrap()
        }

        /// How many times a content was asked for.
        fn contents_asked(&self) -> usize {
            let calls = self.f.calls();
            calls
                .iter()
                .filter(|c| c.starts_with("attachment "))
                .count()
        }
    }

    #[tokio::test]
    async fn the_files_are_listed_in_their_order_with_clean_names() {
        let r = reader().await;
        let mut unnamed = listed("3", "", "text/calendar");
        unnamed.name = None;
        unnamed.size = None;
        r.holds(vec![
            sized(listed("9", "été \u{202e}fdp.exe", "text/plain"), 12),
            unnamed,
            pdf("2"),
        ]);
        let files = r.list().await.unwrap();
        assert_eq!(
            files[0],
            MailAttachment {
                id: AttachmentId::new("9").unwrap(),
                name: "été fdp.exe".to_owned(),
                size: Some(12),
                warning: Some(AttachmentWarning::RiskyType),
                download: Download::Yes,
            }
        );
        assert_eq!(
            (files[1].name.as_str(), files[1].size),
            ("invite.ics", None)
        );
        assert_eq!(files[1].warning, None);
        assert_eq!(files[2].name, "facture.pdf");
        assert_eq!(r.f.calls(), ["attachments m1"]);
    }

    fn inline(id: &str, name: &str, mime: &str) -> ListedAttachment {
        let mut image = listed(id, name, mime);
        image.in_html = true;
        image
    }

    #[tokio::test]
    async fn an_image_of_the_text_is_left_out_while_the_view_shows_it() {
        let r = reader().await;
        r.holds(vec![
            inline("1", "shown.png", "image/png"),
            listed("2", "unreferred.png", "image/png"),
            inline("3", "drawing.svg", "image/svg+xml"),
            sized(inline("4", "large.png", "image/png"), 3_000_001),
        ]);
        let others = ["unreferred.png", "drawing.svg", "large.png"];
        assert_eq!(r.names().await, others);
        let all = ["shown.png", "unreferred.png", "drawing.svg", "large.png"];
        r.flag_as_phishing();
        assert_eq!(r.names().await, all);
        r.queries.edit_detail(r.id, |detail| {
            detail.mail.is_phishing = false;
            detail.mail.location = Location::Junk;
        });
        assert_eq!(r.names().await, all);
    }

    /// Images of the text of `sizes` bytes, and how many are listed.
    async fn listed_images(sizes: &[Option<u64>]) -> usize {
        let r = reader().await;
        let images = sizes.iter().enumerate().map(|(at, size)| {
            let mut image = inline(&format!("i{at}"), "shown.png", "image/png");
            image.size = size.map(|bytes| DeclaredSize {
                bytes,
                reliable: true,
            });
            image
        });
        r.holds(images.collect());
        r.list().await.unwrap().len()
    }

    #[tokio::test]
    async fn the_images_are_all_listed_when_the_view_has_no_room_for_them() {
        assert_eq!(listed_images(&[Some(1); 50]).await, 0);
        assert_eq!(listed_images(&[Some(1); 51]).await, 51);
        let (large, rest) = (Some(3_000_000), Some(2_000_000));
        assert_eq!(listed_images(&[large, large, rest]).await, 0);
        let over = Some(2_000_001);
        assert_eq!(listed_images(&[large, large, over]).await, 3);
        assert_eq!(listed_images(&[Some(1), None]).await, 2);
    }

    #[tokio::test]
    async fn an_image_the_view_cannot_show_takes_none_of_its_room() {
        let r = reader().await;
        let mut images = vec![sized(inline("l", "large.png", "image/png"), 3_000_001)];
        images.push(inline("s", "drawing.svg", "image/svg+xml"));
        images.push(sized(listed("u", "unreferred.png", "image/png"), 8_000_000));
        for at in 0..50 {
            images.push(inline(&format!("i{at}"), "shown.png", "image/png"));
        }
        r.holds(images);
        let names = ["large.png", "drawing.svg", "unreferred.png"];
        assert_eq!(r.names().await, names);
    }

    #[tokio::test]
    async fn a_dangerous_mail_warns_on_every_file() {
        let r = reader().await;
        r.holds(vec![pdf("2"), listed("3", "a.exe", "text/plain")]);
        r.flag_as_phishing();
        for file in r.list().await.unwrap() {
            assert_eq!(file.warning, Some(AttachmentWarning::DangerousMail));
        }
    }

    #[tokio::test]
    async fn the_list_says_what_can_be_downloaded() {
        let r = reader().await;
        let mut cloud = sized(listed("3", "shared.docx", ""), 60_000_000);
        cloud.cloud_link = true;
        let mut encoded = sized(pdf("4"), 60_000_000);
        encoded.size = encoded.size.map(|size| DeclaredSize {
            reliable: false,
            ..size
        });
        r.holds(vec![
            sized(pdf("1"), 52_500_000),
            sized(pdf("2"), 52_500_001),
            cloud,
            encoded,
        ]);
        let downloads: Vec<_> = r.list().await.unwrap().iter().map(|f| f.download).collect();
        use Download::{CloudLink, TooLarge, Yes};
        assert_eq!(downloads, [Yes, TooLarge, CloudLink, Yes]);
    }

    #[tokio::test]
    async fn an_unknown_mail_or_one_of_an_account_being_removed_is_not_found() {
        let mut r = reader().await;
        let known = std::mem::replace(&mut r.id, MailId::new(999));
        assert!(matches!(r.list().await, Err(AttachmentError::NotFound)));
        r.id = known;
        r.f.accounts.begin_removal_now(r.f.id());
        assert!(matches!(r.list().await, Err(AttachmentError::NotFound)));
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::NotFound)));
        assert!(r.f.calls().is_empty());
    }

    #[tokio::test]
    async fn a_mail_known_as_missing_costs_no_call() {
        let r = reader().await;
        r.queries
            .edit_detail(r.id, |detail| detail.mail.gone = true);
        assert!(matches!(r.list().await, Err(AttachmentError::Missing)));
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::Missing)));
        assert!(r.f.calls().is_empty());
        assert!(r.f.connector.opened().is_empty());
    }

    #[tokio::test]
    async fn a_mail_moved_under_another_id_is_found_by_its_key() {
        let r = reader().await;
        r.f.provider.change_id("m1", "m1-new");
        assert_eq!(r.names().await, ["facture.pdf"]);
        r.prepare("2", false).await.unwrap();
        // Located once for the two reads of a preparation.
        let moved = ["attachments m1", "locate m1", "attachments m1-new"];
        assert_eq!(r.f.calls()[..3], moved);
        assert_eq!(r.f.calls()[3..6], moved);
        assert_eq!(r.f.calls()[6..], ["attachment m1-new 2"]);
    }

    #[tokio::test]
    async fn a_mail_the_mailbox_no_longer_has_is_missing() {
        let r = reader().await;
        r.f.provider.remove_from_box("m1");
        assert!(matches!(r.list().await, Err(AttachmentError::Missing)));
        assert_eq!(r.f.calls(), ["attachments m1", "locate m1"]);
    }

    #[tokio::test]
    async fn a_mailbox_that_does_not_answer_is_unavailable_and_one_that_refuses_is_told() {
        let unavailable = MailProviderError::Unavailable {
            detail: "invented".to_owned(),
            retry_at: None,
        };
        let r = reader().await;
        r.f.provider.fail_next(unavailable.clone());
        assert!(matches!(r.list().await, Err(AttachmentError::Unavailable)));
        r.f.provider.fail_on("attachment ", unavailable);
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::Unavailable)));
        for error in [
            MailProviderError::Failed {
                detail: "invented".to_owned(),
            },
            MailProviderError::Rejected {
                detail: "invented".to_owned(),
            },
        ] {
            r.f.provider.fail_next(error.clone());
            assert!(matches!(r.list().await, Err(AttachmentError::Refused)));
            r.f.provider.fail_on("attachment ", error);
            let prepared = r.prepare("2", false).await;
            assert!(matches!(prepared, Err(AttachmentError::Refused)));
        }
    }

    #[tokio::test]
    async fn a_mail_too_large_to_be_read_is_too_large_for_the_list_and_the_file() {
        let r = reader().await;
        r.f.provider.fail_next(MailProviderError::TooLarge);
        assert!(matches!(r.list().await, Err(AttachmentError::TooLarge)));
        r.f.provider
            .fail_on("attachment ", MailProviderError::TooLarge);
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::TooLarge)));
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
            assert!(matches!(r.list().await, Err(AttachmentError::Unavailable)));
            let credentials = r.f.accounts.credentials(r.f.id()).await.unwrap();
            assert!(credentials.is_none(), "on_open: {on_open}");
        }
    }

    #[tokio::test]
    async fn a_file_that_is_not_in_the_list_is_unknown() {
        let r = reader().await;
        r.holds(vec![pdf("2"), inline("3", "shown.png", "image/png")]);
        // Neither one the mail lacks nor an image of the text.
        for id in ["9", "3"] {
            let prepared = r.prepare(id, true).await;
            assert!(matches!(prepared, Err(AttachmentError::UnknownAttachment)));
        }
        assert_eq!(r.contents_asked(), 0);
    }

    #[tokio::test]
    async fn a_cloud_link_or_a_file_surely_too_large_is_refused_before_the_warning() {
        let r = reader().await;
        let mut cloud = sized(listed("1", "a.exe", ""), 60_000_000);
        cloud.cloud_link = true;
        let large = sized(listed("2", "a.exe", ""), 60_000_000);
        r.holds(vec![cloud, large]);
        let prepared = r.prepare("1", false).await;
        assert!(matches!(prepared, Err(AttachmentError::CloudLink)));
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::TooLarge)));
        assert_eq!(r.contents_asked(), 0);
    }

    #[tokio::test]
    async fn a_file_with_a_warning_is_read_only_once_confirmed() {
        use AttachmentWarning::{DangerousMail, RiskyType};
        for warning in [RiskyType, DangerousMail] {
            let r = reader().await;
            if warning == RiskyType {
                r.holds(vec![listed("2", "a.exe", "text/plain")]);
            } else {
                r.flag_as_phishing();
            }
            let prepared = r.prepare("2", false).await;
            assert!(
                matches!(prepared, Err(AttachmentError::ConfirmationRequired(w)) if w == warning),
                "{warning:?}"
            );
            assert_eq!(r.contents_asked(), 0);
            let link = r.prepare("2", true).await.unwrap();
            assert_eq!(r.read(&link).await.unwrap().bytes, b"invented");
        }
    }

    #[tokio::test]
    async fn a_content_larger_than_the_mail_declared_is_too_large() {
        let r = reader().await;
        let bytes = vec![0; ATTACHMENT_MAX_BYTES + 1];
        r.f.provider.set_attachments("m1", vec![(pdf("2"), bytes)]);
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::TooLarge)));
        let bytes = vec![0; ATTACHMENT_MAX_BYTES];
        r.f.provider.set_attachments("m1", vec![(pdf("2"), bytes)]);
        r.prepare("2", false).await.unwrap();
    }

    #[tokio::test]
    async fn a_content_gone_since_the_list_is_an_unknown_file() {
        let r = reader().await;
        r.f.provider.lose_content("2");
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::UnknownAttachment)));
    }

    #[tokio::test]
    async fn a_third_file_waits_for_one_of_the_first_two() {
        let r = reader().await;
        r.f.provider.attachment_hangs(true);
        let first = r.start().await;
        let second = r.start().await;
        let third = r.start().await;
        assert_eq!(r.contents_asked(), 2);
        first.abort();
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(r.contents_asked(), 3);
        second.abort();
        third.abort();
    }

    #[tokio::test]
    async fn a_read_past_two_minutes_is_given_up_and_frees_its_place() {
        let mut r = reader().await;
        let sleeper = RecordingSleeper::new();
        r.f.deps.sleeper = sleeper.clone();
        r.f.provider.attachment_hangs(true);
        for _ in 0..3 {
            let prepared = r.prepare("2", false).await;
            assert!(matches!(prepared, Err(AttachmentError::Unavailable)));
        }
        assert_eq!(sleeper.slept(), [Duration::from_secs(120); 3]);
        r.f.provider.attachment_hangs(false);
        r.prepare("2", false).await.unwrap();
    }

    #[tokio::test]
    async fn a_list_past_two_minutes_is_given_up() {
        let mut r = reader().await;
        let sleeper = RecordingSleeper::new();
        r.f.deps.sleeper = sleeper.clone();
        r.f.provider.attachments_hang();
        let listed = ListAttachments::new(r.f.deps.clone()).execute(r.id).await;
        assert!(matches!(listed, Err(AttachmentError::Unavailable)));
        let prepared = r.prepare("2", false).await;
        assert!(matches!(prepared, Err(AttachmentError::Unavailable)));
        assert_eq!(sleeper.slept(), [Duration::from_secs(120); 2]);
        assert_eq!(r.contents_asked(), 0);
    }

    #[tokio::test]
    async fn a_link_gives_the_file_under_its_clean_name_for_five_minutes() {
        let r = reader().await;
        r.holds(vec![listed("2", "a/b.pdf", "application/pdf")]);
        let link = r.prepare("2", false).await.unwrap();
        assert_eq!(link.expires_at, t0() + TimeDelta::minutes(5));
        for _ in 0..2 {
            let file = r.read(&link).await.unwrap();
            assert_eq!(
                (file.name.as_str(), &file.bytes[..]),
                ("a_b.pdf", &b"invented"[..])
            );
        }
        let unknown = ReadAttachment::new(r.f.deps.clone())
            .execute("unknown")
            .await;
        assert!(unknown.unwrap().is_none());
        r.f.clock.advance(TimeDelta::minutes(5));
        assert!(r.read(&link).await.is_none());
    }

    #[tokio::test]
    async fn two_links_to_one_file_both_work() {
        let r = reader().await;
        let (first, second) = tokio::join!(r.prepare("2", false), r.prepare("2", false));
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_ne!(first.token, second.token);
        assert!(r.read(&first).await.is_some());
        assert!(r.read(&second).await.is_some());
    }

    #[tokio::test]
    async fn the_link_of_a_revoked_device_no_longer_works() {
        let r = reader().await;
        let link = r.prepare("2", false).await.unwrap();
        r.f.deps.repo.revoke(r.device, t0(), audit()).await.unwrap();
        assert!(r.read(&link).await.is_none());
    }

    #[tokio::test]
    async fn a_mail_the_index_no_longer_gives_is_no_longer_downloaded() {
        let r = reader().await;
        let link = r.prepare("2", true).await.unwrap();
        // As when its account is being removed, confirmed or not.
        r.queries.clear_details();
        assert!(r.read(&link).await.is_none());
    }

    #[tokio::test]
    async fn a_mail_turned_dangerous_is_no_longer_downloaded() {
        let r = reader().await;
        r.holds(vec![pdf("2"), listed("3", "a.exe", "text/plain")]);
        let links = [
            r.prepare("2", false).await.unwrap(),
            // A confirmation nothing asked for.
            r.prepare("2", true).await.unwrap(),
            // One of the type of the file, not of the mail.
            r.prepare("3", true).await.unwrap(),
        ];
        r.flag_as_phishing();
        for link in &links {
            assert!(r.read(link).await.is_none());
        }
    }

    #[tokio::test]
    async fn a_link_confirmed_for_a_dangerous_mail_still_gives_its_file() {
        let r = reader().await;
        r.holds(vec![listed("2", "a.exe", "text/plain")]);
        r.flag_as_phishing();
        let link = r.prepare("2", true).await.unwrap();
        assert!(r.read(&link).await.is_some());
    }
}
