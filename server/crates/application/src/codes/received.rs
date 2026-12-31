use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    AccountId, EmailAddress, Location, MailId, OneTimeCode, ProviderMailId, one_time_code,
};
use ports::FetchedMail;

/// How long a code shows, from the reception of its mail.
pub const CODE_TTL: TimeDelta = TimeDelta::minutes(15);
/// How many codes are kept, the newest.
pub const CODES_MAX: usize = 20;

/// A code and the mail it came in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedCode {
    pub code: OneTimeCode,
    pub account: AccountId,
    pub sender: Option<EmailAddress>,
    pub sender_name: Option<String>,
    pub received_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// `None` until the mail is stored.
    pub mail: Option<MailId>,
}

/// How many mails read for their code only are remembered.
const READ_KEPT: usize = 500;

struct Kept {
    provider_id: ProviderMailId,
    received: ReceivedCode,
}

/// The codes of the process, the newest first. A restart forgets them.
#[derive(Default)]
pub struct ReceivedCodes {
    kept: Mutex<Vec<Kept>>,
    /// The mails read for their code while Claude was paused.
    read: Mutex<VecDeque<(AccountId, ProviderMailId)>>,
}

impl ReceivedCodes {
    /// Keeps the code of a mail just read, if it is one to show. Returns
    /// whether it is new.
    ///
    /// Only for a mail of the inbox whose sender passed DMARC: a stranger
    /// could otherwise write from the address of the site the user is
    /// waiting for. The name beside the address proves nothing.
    pub fn offer(&self, mail: &FetchedMail, now: DateTime<Utc>) -> bool {
        let meta = &mail.meta;
        let received_at = meta.received_at.min(now);
        let expires_at = received_at + CODE_TTL;
        let shown = meta.location == Location::Inbox && meta.dmarc_passed && expires_at > now;
        let code = shown.then(|| one_time_code(&meta.subject, &mail.body));
        let Some(code) = code.flatten() else {
            // It waited for Claude, and was moved meanwhile.
            self.forget_unstored(meta.account, &meta.provider_id);
            return false;
        };
        let mut kept = self.at(now);
        // Read again by a later pass, or by two at once.
        if kept.iter().any(|k| k.is(meta.account, &meta.provider_id)) {
            return false;
        }
        kept.push(Kept {
            provider_id: meta.provider_id.clone(),
            received: ReceivedCode {
                code,
                account: meta.account,
                sender: meta.sender.clone(),
                sender_name: meta.sender_name.clone(),
                received_at,
                expires_at,
                mail: None,
            },
        });
        // Stable: of two mails of the same instant, the last read is last.
        kept.sort_by_key(|k| std::cmp::Reverse(k.received.received_at));
        kept.truncate(CODES_MAX);
        true
    }

    /// The mail is in the index: what is known of it there now counts.
    pub fn stored(&self, account: AccountId, provider_id: &ProviderMailId, mail: MailId) {
        let mut kept = self.lock();
        if let Some(found) = kept.iter_mut().find(|k| k.is(account, provider_id)) {
            found.received.mail = Some(mail);
        }
    }

    /// The mail is not to be stored under this id.
    pub(crate) fn forget_unstored(&self, account: AccountId, provider_id: &ProviderMailId) {
        self.lock()
            .retain(|k| k.received.mail.is_some() || !k.is(account, provider_id));
    }

    /// Drops the codes whose mail left the inbox before it was stored:
    /// `listed` is the whole of the inbox since `since`.
    pub(crate) fn keep_listed(
        &self,
        account: AccountId,
        since: DateTime<Utc>,
        listed: &[ProviderMailId],
    ) {
        self.lock().retain(|k| {
            k.received.mail.is_some()
                || k.received.account != account
                || k.received.received_at < since
                || listed.contains(&k.provider_id)
        });
    }

    /// The mail was read for its code: once is enough.
    pub(crate) fn read(&self, account: AccountId, provider_id: ProviderMailId) {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        read.push_back((account, provider_id));
        if read.len() > READ_KEPT {
            read.pop_front();
        }
    }

    pub(crate) fn was_read(&self, account: AccountId, provider_id: &ProviderMailId) -> bool {
        let read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        read.iter()
            .any(|(of, id)| *of == account && id == provider_id)
    }

    /// The codes that still work, of these accounts, the newest first.
    pub(crate) fn live(
        &self,
        accounts: &HashSet<AccountId>,
        now: DateTime<Utc>,
    ) -> Vec<ReceivedCode> {
        let kept = self.at(now);
        let live = kept.iter().map(|k| &k.received);
        live.filter(|code| accounts.contains(&code.account))
            .cloned()
            .collect()
    }

    /// The codes, without those that no longer work.
    fn at(&self, now: DateTime<Utc>) -> MutexGuard<'_, Vec<Kept>> {
        let mut kept = self.lock();
        kept.retain(|k| k.received.expires_at > now);
        kept
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Kept {
    fn is(&self, account: AccountId, provider_id: &ProviderMailId) -> bool {
        self.received.account == account && self.provider_id == *provider_id
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::MailMeta;

    use super::*;

    fn a() -> AccountId {
        AccountId::new(1)
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()
    }

    fn pid(raw: &str) -> ProviderMailId {
        ProviderMailId::new(raw).unwrap()
    }

    fn mail(id: &str, code: u32, received_at: DateTime<Utc>) -> FetchedMail {
        FetchedMail {
            meta: MailMeta {
                account: a(),
                provider_id: pid(id),
                thread: None,
                received_at,
                sender: Some(EmailAddress::parse("login@example.test").unwrap()),
                sender_name: Some("Example".to_owned()),
                recipients: vec![],
                subject: format!("Your code is {code}"),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location: Location::Inbox,
            },
            message_key: None,
            body: String::new(),
            tag: None,
            has_unsubscribe: false,
        }
    }

    fn codes(all: &ReceivedCodes, now: DateTime<Utc>) -> Vec<String> {
        let live = all.live(&HashSet::from([a()]), now);
        live.iter().map(|c| c.code.as_str().to_owned()).collect()
    }

    #[test]
    fn a_code_shows_for_fifteen_minutes() {
        let all = ReceivedCodes::default();
        let received = now() - TimeDelta::minutes(5);
        assert!(all.offer(&mail("m1", 481_516, received), now()));
        let live = all.live(&HashSet::from([a()]), now());
        assert_eq!(live[0].sender_name.as_deref(), Some("Example"));
        assert_eq!(live[0].expires_at, received + CODE_TTL);
        let last = received + CODE_TTL - TimeDelta::milliseconds(1);
        assert_eq!(codes(&all, last), ["481516"]);
        assert!(codes(&all, received + CODE_TTL).is_empty());
        // Too old when it is read.
        assert!(!all.offer(&mail("m2", 1623, now() - CODE_TTL), now()));
    }

    #[test]
    fn a_mail_from_the_future_counts_from_now() {
        let all = ReceivedCodes::default();
        all.offer(&mail("m1", 481_516, now() + TimeDelta::days(1)), now());
        let live = all.live(&HashSet::from([a()]), now());
        assert_eq!(live[0].received_at, now());
        assert_eq!(live[0].expires_at, now() + CODE_TTL);
    }

    #[test]
    fn a_junk_mail_and_an_unproven_sender_give_none() {
        let all = ReceivedCodes::default();
        let mut junk = mail("m1", 481_516, now());
        junk.meta.location = Location::Junk;
        let mut unproven = mail("m2", 481_516, now());
        unproven.meta.dmarc_passed = false;
        let mut plain = mail("m3", 481_516, now());
        plain.meta.subject = "481516".to_owned();
        for mail in [junk, unproven, plain] {
            assert!(!all.offer(&mail, now()));
        }
        assert!(codes(&all, now()).is_empty());
    }

    #[test]
    fn a_mail_read_twice_is_one_code_and_keeps_its_place_in_the_index() {
        let all = ReceivedCodes::default();
        let one = mail("m1", 481_516, now());
        assert!(all.offer(&one, now()));
        all.stored(a(), &pid("m1"), MailId::new(7));
        assert!(!all.offer(&one, now()));
        let live = all.live(&HashSet::from([a()]), now());
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].mail, Some(MailId::new(7)));
        // Stored: only the index says what became of it.
        all.forget_unstored(a(), &pid("m1"));
        assert_eq!(codes(&all, now()), ["481516"]);
    }

    #[test]
    fn a_mail_moved_to_the_junk_while_it_waited_loses_its_code() {
        let all = ReceivedCodes::default();
        let mut one = mail("m1", 481_516, now());
        all.offer(&one, now());
        all.offer(&mail("m2", 1623, now()), now());
        one.meta.location = Location::Junk;
        all.offer(&one, now());
        assert_eq!(codes(&all, now()), ["1623"]);
    }

    #[test]
    fn a_mail_that_left_the_inbox_before_it_was_stored_loses_its_code() {
        let all = ReceivedCodes::default();
        let ago = |minutes| now() - TimeDelta::minutes(minutes);
        for (id, code, minutes) in [
            ("gone", 1111, 1),
            ("here", 2222, 2),
            ("stored", 3333, 3),
            ("before", 4444, 9),
        ] {
            all.offer(&mail(id, code, ago(minutes)), now());
        }
        let mut other = mail("other", 5555, ago(1));
        other.meta.account = AccountId::new(2);
        all.offer(&other, now());
        all.stored(a(), &pid("stored"), MailId::new(7));
        all.keep_listed(a(), ago(5), &[pid("here")]);
        assert_eq!(codes(&all, now()), ["2222", "3333", "4444"]);
        assert_eq!(
            all.live(&HashSet::from([AccountId::new(2)]), now()).len(),
            1
        );
    }

    #[test]
    fn the_newest_come_first_and_the_oldest_leave() {
        let all = ReceivedCodes::default();
        let at = |seconds: i64| now() - TimeDelta::seconds(seconds);
        for n in (0..=(CODES_MAX as u32)).rev() {
            all.offer(&mail(&format!("m{n}"), 5000 + n, at(i64::from(n))), now());
        }
        let shown = codes(&all, now());
        assert_eq!(shown.len(), CODES_MAX);
        assert_eq!((&*shown[0], &*shown[CODES_MAX - 1]), ("5000", "5019"));
    }

    #[test]
    fn another_account_s_codes_are_left_out() {
        let all = ReceivedCodes::default();
        all.offer(&mail("m1", 481_516, now()), now());
        // Its mail has the same id in another mailbox.
        let mut other = mail("m1", 1623, now());
        other.meta.account = AccountId::new(2);
        assert!(all.offer(&other, now()));
        assert_eq!(codes(&all, now()), ["481516"]);
    }
}
