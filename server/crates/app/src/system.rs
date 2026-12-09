//! The real clock, the operating system's randomness, and the Tokio
//! primitives the sync loop is driven by.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ports::{Clock, SecretGenerator};
use tokio::sync::{Notify, watch};

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

pub struct OsSecrets;

impl SecretGenerator for OsSecrets {
    /// Panics when the OS has no entropy: no token may be issued then.
    fn fill(&self, buf: &mut [u8]) {
        getrandom::fill(buf).expect("the OS random number generator failed");
    }
}

/// The Tokio timer, for the timeouts the use cases race against.
pub struct TokioSleeper;

#[async_trait::async_trait]
impl ports::Sleeper for TokioSleeper {
    async fn sleep(&self, duration: std::time::Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// Wakes the sync loop through the `Notify` it waits on. A wake while
/// the loop is not waiting (during a cycle) stores a permit, so the loop
/// runs one more cycle right after the current one.
pub struct NotifyWaker(pub Arc<Notify>);

impl ports::SyncWaker for NotifyWaker {
    fn wake(&self) {
        self.0.notify_one();
    }
}

/// The server's shutdown channel seen as a [`ports::StopSignal`]: raised
/// once `true` is sent, or once the sender is gone.
pub struct WatchStop(pub watch::Receiver<bool>);

impl ports::StopSignal for WatchStop {
    fn stopped(&self) -> bool {
        *self.0.borrow() || self.0.has_changed().is_err()
    }
}

#[cfg(test)]
mod tests {
    use ports::StopSignal;

    use super::*;

    #[test]
    fn watch_stop_raised_by_true_or_a_dropped_sender() {
        let (tx, rx) = watch::channel(false);
        let stop = WatchStop(rx);
        assert!(!stop.stopped());
        tx.send(true).unwrap();
        assert!(stop.stopped());

        let (tx, rx) = watch::channel(false);
        let stop = WatchStop(rx);
        drop(tx);
        assert!(stop.stopped());
    }
}
