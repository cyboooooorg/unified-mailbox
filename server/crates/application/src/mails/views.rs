//! The sanitized mails being read, in memory, each under a random token.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{DeviceId, MailId};
use ports::{CleanMail, SecretGenerator};
use sha2::{Digest, Sha256};

use super::remote_loads::{RemoteLoads, RemoteTotals};

/// How long a view is served, whether it is used or not.
const VIEW_TTL: TimeDelta = TimeDelta::minutes(10);
/// A view with less left is not given again: a new one is made.
const REUSE_LEFT: TimeDelta = TimeDelta::minutes(5);
const VIEWS_MAX: usize = 32;
const VIEWS_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Random bytes in a token: 256 bits.
const TOKEN_BYTES: usize = 32;

/// Opens one view, without any other authentication: 32 random bytes in
/// base64url without padding. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct ViewToken(String);

impl ViewToken {
    fn generate(secrets: &dyn SecretGenerator) -> ViewToken {
        let mut bytes = [0u8; TOKEN_BYTES];
        secrets.fill(&mut bytes);
        ViewToken(URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ViewToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ViewToken(..)")
    }
}

/// A view given to the device that asked for it.
#[derive(Clone, Debug)]
pub struct OpenView {
    pub token: ViewToken,
    pub expires_at: DateTime<Utc>,
    pub mail: Arc<CleanMail>,
}

struct View {
    /// Of the token: the time a lookup takes tells nothing of it.
    hash: [u8; 32],
    id: MailId,
    device: DeviceId,
    bytes: usize,
    open: OpenView,
    remote: Arc<RemoteLoads>,
    totals: Arc<RemoteTotals>,
}

/// What a token opens.
pub(crate) struct Found {
    pub(crate) id: MailId,
    /// The one the view was given to.
    pub(crate) device: DeviceId,
    pub(crate) mail: Arc<CleanMail>,
    pub(crate) remote: Arc<RemoteLoads>,
    pub(crate) totals: Arc<RemoteTotals>,
}

/// The views of the process, the oldest first: 32 and 64 MiB at most. A
/// restart forgets them.
#[derive(Default)]
pub struct MailViews(Mutex<VecDeque<View>>);

impl MailViews {
    pub fn new() -> MailViews {
        MailViews::default()
    }

    /// The view of this mail for this device, with 5 minutes left at least.
    pub(crate) fn reusable(
        &self,
        id: MailId,
        device: DeviceId,
        now: DateTime<Utc>,
    ) -> Option<OpenView> {
        reusable(&mut self.at(now), id, device, now)
    }

    /// Keeps a view, or gives the one another request of the device kept
    /// meanwhile. The oldest views leave while a limit is passed; `None` for
    /// a view that passes it alone.
    pub(crate) fn keep(
        &self,
        id: MailId,
        device: DeviceId,
        mail: CleanMail,
        secrets: &dyn SecretGenerator,
        now: DateTime<Utc>,
    ) -> Option<OpenView> {
        let bytes = mail.bytes();
        if bytes > VIEWS_MAX_BYTES {
            return None;
        }
        let mut views = self.at(now);
        if let Some(open) = reusable(&mut views, id, device, now) {
            return Some(open);
        }
        let open = OpenView {
            token: ViewToken::generate(secrets),
            expires_at: now + VIEW_TTL,
            mail: Arc::new(mail),
        };
        views.push_back(View {
            hash: hash(open.token.as_str()),
            id,
            device,
            bytes,
            open: open.clone(),
            remote: Arc::new(RemoteLoads::new()),
            totals: Arc::default(),
        });
        while views.len() > VIEWS_MAX
            || views.iter().map(|view| view.bytes).sum::<usize>() > VIEWS_MAX_BYTES
        {
            views.pop_front();
        }
        Some(open)
    }

    pub(crate) fn find(&self, token: &str, now: DateTime<Utc>) -> Option<Found> {
        let hash = hash(token);
        let views = self.at(now);
        let view = views.iter().find(|view| view.hash == hash)?;
        Some(Found {
            id: view.id,
            device: view.device,
            mail: view.open.mail.clone(),
            remote: view.remote.clone(),
            totals: view.totals.clone(),
        })
    }

    /// The views still valid; the others are dropped.
    fn at(&self, now: DateTime<Utc>) -> MutexGuard<'_, VecDeque<View>> {
        let mut views = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        views.retain(|view| now < view.open.expires_at);
        views
    }
}

/// Given again, a view loads its remote images anew: the reader came back, and
/// the browser kept none. What they weigh stays counted.
fn reusable(
    views: &mut VecDeque<View>,
    id: MailId,
    device: DeviceId,
    now: DateTime<Utc>,
) -> Option<OpenView> {
    let view = views.iter_mut().find(|view| {
        view.id == id && view.device == device && view.open.expires_at - now >= REUSE_LEFT
    })?;
    view.remote = Arc::new(RemoteLoads::new());
    Some(view.open.clone())
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::testing::SeqSecrets;

    fn phone() -> DeviceId {
        DeviceId::new(1)
    }

    fn laptop() -> DeviceId {
        DeviceId::new(2)
    }

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
    }

    fn after(minutes: i64, seconds: i64) -> DateTime<Utc> {
        t0() + TimeDelta::minutes(minutes) + TimeDelta::seconds(seconds)
    }

    /// A mail that takes `bytes` in all.
    fn mail(bytes: usize) -> CleanMail {
        let mut mail = CleanMail {
            pieces: vec![String::new()],
            slots: vec![],
            images: vec![],
            links: vec![],
            truncated: false,
        };
        mail.pieces[0] = "x".repeat(bytes - mail.bytes());
        assert_eq!(mail.bytes(), bytes);
        mail
    }

    struct Store {
        views: MailViews,
        secrets: SeqSecrets,
    }

    impl Store {
        fn new() -> Store {
            Store {
                views: MailViews::new(),
                secrets: SeqSecrets::new(),
            }
        }

        fn keep(&self, id: i64, bytes: usize, now: DateTime<Utc>) -> Option<OpenView> {
            let id = MailId::new(id);
            self.views
                .keep(id, phone(), mail(bytes), &self.secrets, now)
        }

        fn holds(&self, view: &OpenView, now: DateTime<Utc>) -> bool {
            self.views.find(view.token.as_str(), now).is_some()
        }
    }

    #[test]
    fn a_view_lives_ten_minutes_used_or_not() {
        let store = Store::new();
        let view = store.keep(7, 100, t0()).unwrap();
        assert_eq!(view.expires_at, after(10, 0));
        let found = store.views.find(view.token.as_str(), after(9, 59)).unwrap();
        assert_eq!((found.id, found.device), (MailId::new(7), phone()));
        assert!(Arc::ptr_eq(&found.mail, &view.mail));
        assert!(!store.holds(&view, after(10, 0)));
        // Dropped, not only hidden.
        assert!(!store.holds(&view, t0()));
    }

    #[test]
    fn a_view_is_given_again_while_five_minutes_are_left() {
        let store = Store::new();
        let view = store.keep(7, 100, t0()).unwrap();
        let reusable = |id, device, now| store.views.reusable(MailId::new(id), device, now);
        assert_eq!(reusable(7, phone(), after(5, 0)).unwrap().token, view.token);
        assert!(reusable(7, phone(), after(5, 1)).is_none());
        assert!(reusable(7, laptop(), t0()).is_none());
        assert!(reusable(8, phone(), t0()).is_none());
    }

    #[test]
    fn the_time_of_the_remote_images_starts_again_when_a_view_is_given_again() {
        let store = Store::new();
        let view = store.keep(7, 100, t0()).unwrap();
        let remote = || store.views.find(view.token.as_str(), t0()).unwrap().remote;
        let first = remote();
        assert!(Arc::ptr_eq(&first, &remote()));
        let again = store.views.reusable(MailId::new(7), phone(), t0());
        assert_eq!(again.unwrap().token, view.token);
        assert!(!Arc::ptr_eq(&first, &remote()));
    }

    #[test]
    fn two_requests_at_once_share_one_view_and_two_devices_do_not() {
        let store = Store::new();
        let first = store.keep(7, 100, t0()).unwrap();
        let second = store.keep(7, 100, t0()).unwrap();
        assert_eq!(first.token, second.token);
        assert!(Arc::ptr_eq(&first.mail, &second.mail));
        let id = MailId::new(7);
        let other = store
            .views
            .keep(id, laptop(), mail(100), &store.secrets, t0())
            .unwrap();
        assert_ne!(other.token, first.token);
        let device = store.views.find(other.token.as_str(), t0()).unwrap().device;
        assert_eq!(device, laptop());
        // Near its end a view is made anew, and the old one still served.
        let third = store.keep(7, 100, after(5, 1)).unwrap();
        assert_ne!(third.token, first.token);
        assert!(store.holds(&first, after(5, 1)));
    }

    #[test]
    fn the_oldest_view_leaves_past_thirty_two() {
        let store = Store::new();
        let views: Vec<_> = (0..32).map(|n| store.keep(n, 100, t0()).unwrap()).collect();
        assert!(store.holds(&views[0], t0()));
        let last = store.keep(32, 100, t0()).unwrap();
        assert!(!store.holds(&views[0], t0()));
        assert!(store.holds(&views[1], t0()));
        assert!(store.holds(&last, t0()));
    }

    #[test]
    fn the_oldest_views_leave_past_the_bytes_allowed() {
        const HALF: usize = VIEWS_MAX_BYTES / 2;
        let store = Store::new();
        let first = store.keep(1, HALF, t0()).unwrap();
        let second = store.keep(2, HALF, t0()).unwrap();
        assert!(store.holds(&first, t0()));
        let third = store.keep(3, HALF + 1, t0()).unwrap();
        assert!(!store.holds(&first, t0()));
        assert!(!store.holds(&second, t0()));
        assert!(store.holds(&third, t0()));
    }

    #[test]
    fn a_view_larger_than_the_limit_is_not_kept_and_costs_no_other() {
        let store = Store::new();
        let small = store.keep(1, 100, t0()).unwrap();
        assert!(store.keep(2, VIEWS_MAX_BYTES + 1, t0()).is_none());
        assert!(store.holds(&small, t0()));
        assert!(store.keep(3, VIEWS_MAX_BYTES, t0()).is_some());
    }

    #[test]
    fn a_token_is_32_bytes_in_base64url_and_never_shows() {
        let store = Store::new();
        let view = store.keep(1, 100, t0()).unwrap();
        let token = view.token.as_str();
        assert_eq!(URL_SAFE_NO_PAD.decode(token).unwrap(), [1; 32]);
        assert!(!format!("{view:?}").contains(token));
        assert!(store.views.find("", t0()).is_none());
        assert!(store.views.find(&token[1..], t0()).is_none());
    }
}
