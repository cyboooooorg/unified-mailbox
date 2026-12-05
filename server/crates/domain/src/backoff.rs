//! Backoff of the classifier gate after a transient failure.

use chrono::{DateTime, TimeDelta, Utc};

/// First pause after a failure.
pub const MIN_DELAY: TimeDelta = TimeDelta::minutes(1);

/// A pause never grows beyond this.
pub const MAX_DELAY: TimeDelta = TimeDelta::minutes(30);

/// The delay after `previous` (none on the first failure): it doubles,
/// from [`MIN_DELAY`] up to [`MAX_DELAY`].
pub fn next_delay(previous: Option<TimeDelta>) -> TimeDelta {
    match previous {
        None => MIN_DELAY,
        Some(p) => (p * 2).clamp(MIN_DELAY, MAX_DELAY),
    }
}

/// When a pause started at `now` ends: after `delay`, or at the provider's
/// `retry_at` hint when that is later.
pub fn pause_end(
    now: DateTime<Utc>,
    delay: TimeDelta,
    retry_at: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    let own = now + delay;
    retry_at.map_or(own, |hint| hint.max(own))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_to_the_cap() {
        let mut d = None;
        let got: Vec<i64> = (0..7)
            .map(|_| {
                let n = next_delay(d);
                d = Some(n);
                n.num_minutes()
            })
            .collect();
        assert_eq!(got, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn pause_end_takes_the_later() {
        let now: DateTime<Utc> = "2026-12-04T10:00:00Z".parse().unwrap();
        assert_eq!(
            pause_end(now, TimeDelta::minutes(2), None),
            now + TimeDelta::minutes(2)
        );
        let later = now + TimeDelta::hours(3);
        assert_eq!(pause_end(now, TimeDelta::minutes(2), Some(later)), later);
        let earlier = now + TimeDelta::seconds(10);
        assert_eq!(
            pause_end(now, TimeDelta::minutes(2), Some(earlier)),
            now + TimeDelta::minutes(2)
        );
    }
}
