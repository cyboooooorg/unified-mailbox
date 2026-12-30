//! The files of mails ready to be downloaded, in memory, each under a random
//! token: nothing is written on disk, and a restart forgets them.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_lock::{Semaphore, SemaphoreGuard};
use chrono::{DateTime, TimeDelta, Utc};
use domain::{DeviceId, MailId};
use ports::SecretGenerator;

use super::token::{LinkToken, hash};

/// How long a link works, whether it is used or not.
const LINK_TTL: TimeDelta = TimeDelta::minutes(5);
/// The most bytes of files kept at once.
const BYTES_MAX: usize = 100_000_000;
/// How many files are read from their mailboxes at once.
const AT_ONCE: usize = 2;

/// One file as it is downloaded.
pub struct AttachmentFile {
    /// Cleaned: safe to show and to save under.
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Sizes only: the name and the content are the mail's.
impl fmt::Debug for AttachmentFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttachmentFile")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// A link given to the device that asked for it.
#[derive(Clone, Debug)]
pub struct PreparedAttachment {
    pub token: LinkToken,
    pub expires_at: DateTime<Utc>,
}

struct Link {
    hash: [u8; 32],
    expires_at: DateTime<Utc>,
    linked: Linked,
}

/// What a token downloads.
#[derive(Clone)]
pub(crate) struct Linked {
    pub(crate) id: MailId,
    /// The one the link was given to.
    pub(crate) device: DeviceId,
    /// The user accepted the warning that the mail is dangerous: the file
    /// is still given once the mail is. Not for another warning.
    pub(crate) confirmed: bool,
    pub(crate) file: Arc<AttachmentFile>,
}

/// The links of the process, the oldest first: 100 MB of files at most.
pub struct AttachmentLinks {
    links: Mutex<VecDeque<Link>>,
    places: Semaphore,
}

impl Default for AttachmentLinks {
    fn default() -> AttachmentLinks {
        AttachmentLinks {
            links: Mutex::default(),
            places: Semaphore::new(AT_ONCE),
        }
    }
}

impl AttachmentLinks {
    pub fn new() -> AttachmentLinks {
        AttachmentLinks::default()
    }

    /// A place to read one file: held while it is read. Dropped, waiting or
    /// not, it is free again.
    pub(crate) async fn place(&self) -> SemaphoreGuard<'_> {
        self.places.acquire().await
    }

    /// Keeps a file under a new link. The oldest files leave while the limit
    /// is passed; a download under way holds its own.
    pub(crate) fn keep(
        &self,
        linked: Linked,
        secrets: &dyn SecretGenerator,
        now: DateTime<Utc>,
    ) -> PreparedAttachment {
        let prepared = PreparedAttachment {
            token: LinkToken::generate(secrets),
            expires_at: now + LINK_TTL,
        };
        let mut links = self.at(now);
        links.push_back(Link {
            hash: hash(prepared.token.as_str()),
            expires_at: prepared.expires_at,
            linked,
        });
        while links
            .iter()
            .map(|l| l.linked.file.bytes.len())
            .sum::<usize>()
            > BYTES_MAX
        {
            links.pop_front();
        }
        prepared
    }

    pub(crate) fn find(&self, token: &str, now: DateTime<Utc>) -> Option<Linked> {
        let hash = hash(token);
        let links = self.at(now);
        let link = links.iter().find(|link| link.hash == hash)?;
        Some(link.linked.clone())
    }

    /// Frees the files whose link has ended. Called on time, so that none
    /// waits in memory for the next request.
    pub fn drop_expired(&self, now: DateTime<Utc>) {
        drop(self.at(now));
    }

    /// A file held under a link given `now`, to watch it leave: for the tests
    /// of the crates that call [`drop_expired`](Self::drop_expired).
    #[cfg(any(test, feature = "testing"))]
    pub fn keep_for_test(&self, now: DateTime<Utc>) -> std::sync::Weak<AttachmentFile> {
        let file = Arc::new(AttachmentFile {
            name: "invented.txt".to_owned(),
            bytes: b"invented".to_vec(),
        });
        let weak = Arc::downgrade(&file);
        let linked = Linked {
            id: MailId::new(1),
            device: DeviceId::new(1),
            confirmed: false,
            file,
        };
        self.keep(linked, &crate::testing::SeqSecrets::new(), now);
        weak
    }

    /// The links still valid; the others are dropped.
    fn at(&self, now: DateTime<Utc>) -> MutexGuard<'_, VecDeque<Link>> {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.retain(|link| now < link.expires_at);
        links
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use chrono::TimeZone;

    use super::*;
    use crate::testing::SeqSecrets;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
    }

    fn after(minutes: i64, seconds: i64) -> DateTime<Utc> {
        t0() + TimeDelta::minutes(minutes) + TimeDelta::seconds(seconds)
    }

    #[derive(Default)]
    struct Store {
        links: AttachmentLinks,
        secrets: SeqSecrets,
    }

    impl Store {
        fn keep(&self, bytes: usize, now: DateTime<Utc>) -> PreparedAttachment {
            let file = AttachmentFile {
                name: "secret name.pdf".to_owned(),
                bytes: vec![0; bytes],
            };
            let linked = Linked {
                id: MailId::new(7),
                device: DeviceId::new(1),
                confirmed: false,
                file: Arc::new(file),
            };
            self.links.keep(linked, &self.secrets, now)
        }

        fn file(
            &self,
            link: &PreparedAttachment,
            now: DateTime<Utc>,
        ) -> Option<Arc<AttachmentFile>> {
            let found = self.links.find(link.token.as_str(), now);
            found.map(|linked| linked.file)
        }
    }

    #[test]
    fn a_link_works_again_and_again_for_five_minutes() {
        let store = Store::default();
        let link = store.keep(100, t0());
        assert_eq!(link.expires_at, after(5, 0));
        let first = store.file(&link, t0()).unwrap();
        let again = store.file(&link, after(4, 59)).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        assert!(store.file(&link, after(5, 0)).is_none());
        // Dropped, not only hidden.
        assert!(store.file(&link, t0()).is_none());
    }

    #[test]
    fn the_oldest_file_leaves_past_a_hundred_megabytes() {
        const HALF: usize = 50_000_000;
        let store = Store::default();
        let first = store.keep(HALF, t0());
        let second = store.keep(HALF, t0());
        assert!(store.file(&first, t0()).is_some());
        let given = store.file(&first, t0()).unwrap();
        let third = store.keep(1, t0());
        assert!(store.file(&first, t0()).is_none());
        assert!(store.file(&second, t0()).is_some());
        assert!(store.file(&third, t0()).is_some());
        // A download under way keeps its file.
        assert_eq!(given.bytes.len(), HALF);
    }

    #[test]
    fn as_many_old_files_leave_as_a_large_one_needs() {
        let store = Store::default();
        let small = [25_000_000; 4].map(|bytes| store.keep(bytes, t0()));
        let large = store.keep(50_000_001, t0());
        let held = small.map(|link| store.file(&link, t0()).is_some());
        assert_eq!(held, [false, false, false, true]);
        assert!(store.file(&large, t0()).is_some());
    }

    #[test]
    fn expired_files_are_freed_on_time() {
        let store = Store::default();
        let old = Arc::downgrade(&store.file(&store.keep(100, t0()), t0()).unwrap());
        let link = store.keep(100, after(1, 0));
        let recent = Arc::downgrade(&store.file(&link, after(1, 0)).unwrap());
        store.links.drop_expired(after(4, 59));
        assert!(old.upgrade().is_some());
        store.links.drop_expired(after(5, 0));
        assert!(old.upgrade().is_none());
        assert!(recent.upgrade().is_some());
    }

    #[test]
    fn a_token_is_32_bytes_in_base64url_and_nothing_of_the_file_shows() {
        let store = Store::default();
        let link = store.keep(100, t0());
        let token = link.token.as_str();
        assert_eq!(URL_SAFE_NO_PAD.decode(token).unwrap(), [1; 32]);
        assert!(!format!("{link:?}").contains(token));
        let file = store.file(&link, t0()).unwrap();
        assert!(!format!("{file:?}").contains("secret"));
        assert!(store.links.find("", t0()).is_none());
        assert!(store.links.find(&token[1..], t0()).is_none());
    }
}
