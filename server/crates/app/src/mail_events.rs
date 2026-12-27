//! Announces the mails that changed, no faster than the clients need.

use std::sync::Arc;
use std::time::Duration;

use domain::Event;
use ports::EventBus;
use tokio::sync::Notify;

/// The least time between two announcements: a pass that writes a thousand
/// mails must not push the other events out of the bus.
const PAUSE: Duration = Duration::from_secs(1);

/// Publishes [`Event::MailsChanged`] when `changed` is notified, at once
/// for a lone change. What changes during the pause is announced after it:
/// `Notify` keeps one permit.
pub async fn announce(changed: Arc<Notify>, events: Arc<dyn EventBus>) {
    loop {
        changed.notified().await;
        events.publish(Event::MailsChanged);
        tokio::time::sleep(PAUSE).await;
    }
}

#[cfg(test)]
mod tests {
    use application::testing::RecordingBus;

    use super::*;

    /// Lets the spawned task run while the paused clock stands still.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_gives_one_event_at_once_and_one_after_the_pause() {
        let changed = Arc::new(Notify::new());
        let bus = Arc::new(RecordingBus::new());
        let task = tokio::spawn(announce(changed.clone(), bus.clone()));
        settle().await;
        assert_eq!(bus.events().len(), 0);

        changed.notify_one();
        settle().await;
        assert!(matches!(bus.events()[..], [Event::MailsChanged]));

        for _ in 0..10 {
            changed.notify_one();
            settle().await;
        }
        tokio::time::advance(PAUSE - Duration::from_millis(1)).await;
        settle().await;
        assert_eq!(bus.events().len(), 1);
        tokio::time::advance(Duration::from_millis(1)).await;
        settle().await;
        assert_eq!(bus.events().len(), 2);

        // Nothing changed since: silence.
        tokio::time::advance(PAUSE * 10).await;
        settle().await;
        assert_eq!(bus.events().len(), 2);
        task.abort();
    }
}
