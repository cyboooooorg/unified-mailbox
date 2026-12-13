//! Reception date: which date a mail is stored with.
//!
//! A provider may return a bogus date (Gmail can send `internalDate` 0,
//! which would file the mail in 1970). [`received_at`] takes the first
//! plausible date among the provider's, the `Date` header's and the
//! time the mail was first seen.

use chrono::{DateTime, TimeDelta, TimeZone, Utc};

/// How far past `now` a date may sit and still be plausible.
pub const RECEIVED_FUTURE_MARGIN: TimeDelta = TimeDelta::days(1);

/// Earliest plausible reception date: 2000-01-01T00:00:00Z, inclusive.
pub fn received_floor() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0)
        .single()
        .expect("2000-01-01T00:00:00Z is a valid instant")
}

/// Whether `at` lies between the floor and `now` plus the margin, both
/// bounds inclusive.
pub fn is_plausible_received(at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    at >= received_floor() && at <= now + RECEIVED_FUTURE_MARGIN
}

/// Where a stored reception date came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceivedSource {
    /// The provider's own date.
    Provider,
    /// The mail's `Date` header.
    DateHeader,
    /// No plausible date: the time the server first saw the mail.
    FirstSeen,
}

impl ReceivedSource {
    /// Stable English code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::DateHeader => "date_header",
            Self::FirstSeen => "first_seen",
        }
    }
}

/// Pick the reception date: the provider's, else the `Date` header's,
/// else `now`, taking the first one that is plausible.
pub fn received_at(
    provider: Option<DateTime<Utc>>,
    header: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, ReceivedSource) {
    if let Some(at) = provider.filter(|at| is_plausible_received(*at, now)) {
        (at, ReceivedSource::Provider)
    } else if let Some(at) = header.filter(|at| is_plausible_received(*at, now)) {
        (at, ReceivedSource::DateHeader)
    } else {
        (now, ReceivedSource::FirstSeen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    fn now() -> DateTime<Utc> {
        at(2026, 6, 1)
    }

    #[test]
    fn plausible_provider_date_wins() {
        let (p, h) = (at(2026, 5, 31), at(2026, 5, 1));
        assert_eq!(
            received_at(Some(p), Some(h), now()),
            (p, ReceivedSource::Provider)
        );
    }

    #[test]
    fn epoch_provider_falls_back_to_header() {
        let h = at(2026, 5, 1);
        assert_eq!(
            received_at(Some(at(1970, 1, 1)), Some(h), now()),
            (h, ReceivedSource::DateHeader)
        );
    }

    #[test]
    fn missing_provider_falls_back_to_header() {
        let h = at(2026, 5, 1);
        assert_eq!(
            received_at(None, Some(h), now()),
            (h, ReceivedSource::DateHeader)
        );
    }

    #[test]
    fn nothing_plausible_gives_now() {
        assert_eq!(
            received_at(Some(at(1970, 1, 1)), Some(at(2027, 1, 1)), now()),
            (now(), ReceivedSource::FirstSeen)
        );
        assert_eq!(
            received_at(None, None, now()),
            (now(), ReceivedSource::FirstSeen)
        );
    }

    #[test]
    fn floor_is_inclusive() {
        assert!(is_plausible_received(received_floor(), now()));
        assert!(!is_plausible_received(
            received_floor() - TimeDelta::milliseconds(1),
            now()
        ));
    }

    #[test]
    fn margin_is_inclusive() {
        assert!(is_plausible_received(now() + RECEIVED_FUTURE_MARGIN, now()));
        assert!(!is_plausible_received(
            now() + RECEIVED_FUTURE_MARGIN + TimeDelta::milliseconds(1),
            now()
        ));
    }

    #[test]
    fn source_codes() {
        assert_eq!(ReceivedSource::Provider.code(), "provider");
        assert_eq!(ReceivedSource::DateHeader.code(), "date_header");
        assert_eq!(ReceivedSource::FirstSeen.code(), "first_seen");
    }
}
