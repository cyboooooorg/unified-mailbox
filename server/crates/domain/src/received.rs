//! Reception date: which date a mail is stored with.
//!
//! A provider may return a bogus date (Gmail can send `internalDate` 0,
//! which would file the mail in 1970). [`received_at`] takes the
//! provider's date when plausible, else the time the mail was first
//! seen; the `Date` header is the sender's and never used.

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
    at >= received_floor() && at <= received_ceiling(now)
}

/// Latest plausible reception date: `now` plus the margin, inclusive.
pub fn received_ceiling(now: DateTime<Utc>) -> DateTime<Utc> {
    now + RECEIVED_FUTURE_MARGIN
}

/// Where a stored reception date came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceivedSource {
    /// The provider's own date.
    Provider,
    /// No plausible date: the time the server first saw the mail.
    FirstSeen,
}

impl ReceivedSource {
    /// Stable English code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::FirstSeen => "first_seen",
        }
    }
}

/// Pick the reception date: the provider's when plausible, else `now`.
pub fn received_at(
    provider: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, ReceivedSource) {
    match provider.filter(|at| is_plausible_received(*at, now)) {
        Some(at) => (at, ReceivedSource::Provider),
        None => (now, ReceivedSource::FirstSeen),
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
        assert_eq!(
            received_at(Some(at(2026, 5, 31)), now()),
            (at(2026, 5, 31), ReceivedSource::Provider)
        );
    }

    #[test]
    fn epoch_provider_gives_now() {
        assert_eq!(
            received_at(Some(at(1970, 1, 1)), now()),
            (now(), ReceivedSource::FirstSeen)
        );
    }

    #[test]
    fn missing_provider_gives_now() {
        assert_eq!(received_at(None, now()), (now(), ReceivedSource::FirstSeen));
    }

    #[test]
    fn future_provider_gives_now() {
        assert_eq!(
            received_at(Some(at(2027, 1, 1)), now()),
            (now(), ReceivedSource::FirstSeen)
        );
    }

    #[test]
    fn ceiling_is_now_plus_margin() {
        assert_eq!(received_ceiling(now()), now() + RECEIVED_FUTURE_MARGIN);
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
        assert_eq!(ReceivedSource::FirstSeen.code(), "first_seen");
    }
}
