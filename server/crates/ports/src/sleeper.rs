//! `Sleeper`: a timer the use cases can race a call against.

use std::time::Duration;

/// Waits for a duration. `application` has no timer of its own (no
/// `tokio`): a use case that needs a timeout races its call with
/// [`sleep`](Self::sleep), and `app` supplies the real timer.
#[async_trait::async_trait]
pub trait Sleeper: Send + Sync {
    async fn sleep(&self, duration: Duration);
}
