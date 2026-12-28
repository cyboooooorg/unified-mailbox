//! The remote images of one view, being loaded. A browser on HTTP/1.1 has six
//! connections for the whole app, so slow images could hold up everything
//! else: they get a few places, and a fixed time.

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_lock::Semaphore;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Either, Shared, select};
use ports::{RemoteImage, RemoteImageError, Sleeper};

/// How many images one view loads at once: a mail does not take every place
/// of the fetcher.
const AT_ONCE: usize = 4;
/// From the first image asked for. Those not received by then fail, and the
/// later ones fail at once.
const TIME: Duration = Duration::from_secs(20);

const VIEW_TOO_SLOW: RemoteImageError = RemoteImageError("view_too_slow");

pub(crate) struct RemoteLoads {
    places: Semaphore,
    /// Starts with the first image; once over, it stays so.
    end: OnceLock<Shared<BoxFuture<'static, ()>>>,
}

impl RemoteLoads {
    pub(crate) fn new() -> RemoteLoads {
        RemoteLoads {
            places: Semaphore::new(AT_ONCE),
            end: OnceLock::new(),
        }
    }

    /// Runs `fetch` when a place is free, before the end. Dropped, it leaves
    /// its place, or its turn: the browser has gone.
    pub(crate) async fn load(
        &self,
        sleeper: &Arc<dyn Sleeper>,
        fetch: impl Future<Output = Result<RemoteImage, RemoteImageError>>,
    ) -> Result<RemoteImage, RemoteImageError> {
        let end = self.end.get_or_init(|| {
            let sleeper = sleeper.clone();
            async move { sleeper.sleep(TIME).await }.boxed().shared()
        });
        let loading = pin!(async {
            let _place = self.places.acquire().await;
            fetch.await
        });
        // The end is looked at first: nothing is fetched after it.
        match select(end.clone(), loading).await {
            Either::Left(_) => Err(VIEW_TOO_SLOW),
            Either::Right((loaded, _)) => loaded,
        }
    }
}

#[cfg(test)]
mod tests {
    use domain::ImageKind;
    use ports::RemoteImages;
    use tokio::task::JoinHandle;
    use tokio::time::{Instant, advance, sleep};

    use super::*;
    use crate::testing::FakeRemoteImages;

    struct TokioSleeper;

    #[async_trait::async_trait]
    impl Sleeper for TokioSleeper {
        async fn sleep(&self, duration: Duration) {
            tokio::time::sleep(duration).await;
        }
    }

    struct View {
        loads: Arc<RemoteLoads>,
        remote: Arc<FakeRemoteImages>,
    }

    type Loading = JoinHandle<Result<RemoteImage, RemoteImageError>>;

    impl View {
        /// `silent` never answers; `image` does at once.
        fn new() -> View {
            let remote = FakeRemoteImages::new();
            remote.serve("image", image());
            remote.hang("silent");
            View {
                loads: Arc::new(RemoteLoads::new()),
                remote,
            }
        }

        /// Starts to load, and lets it go as far as it can.
        async fn start(&self, url: &'static str) -> Loading {
            let (loads, remote) = (self.loads.clone(), self.remote.clone());
            let loading = tokio::spawn(async move {
                let sleeper: Arc<dyn Sleeper> = Arc::new(TokioSleeper);
                loads.load(&sleeper, remote.fetch(url)).await
            });
            settle().await;
            loading
        }

        async fn load(&self, url: &'static str) -> Result<RemoteImage, RemoteImageError> {
            self.start(url).await.await.unwrap()
        }
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    fn image() -> RemoteImage {
        RemoteImage {
            kind: ImageKind::Png,
            bytes: b"invented".to_vec(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_image_or_its_failure_comes_as_it_is() {
        let view = View::new();
        assert_eq!(view.load("image").await, Ok(image()));
        let failed = view.load("unknown").await;
        assert_eq!(failed, Err(RemoteImageError("unreachable")));
    }

    #[tokio::test(start_paused = true)]
    async fn those_not_received_twenty_seconds_after_the_first_fail() {
        let view = View::new();
        // Nothing runs before the first one.
        sleep(Duration::from_secs(60)).await;
        let start = Instant::now();
        let first = view.start("silent").await;
        advance(Duration::from_secs(15)).await;
        let second = view.start("silent").await;
        assert_eq!(view.load("image").await, Ok(image()));
        for loading in [first, second] {
            assert_eq!(loading.await.unwrap(), Err(VIEW_TOO_SLOW));
        }
        // Tokio's clock counts in milliseconds.
        let waited = start.elapsed().as_millis();
        assert!((20_000..=20_001).contains(&waited), "{waited}");
        assert_eq!(view.remote.running(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_time_runs_though_the_first_one_was_given_up() {
        let view = View::new();
        view.start("silent").await.abort();
        sleep(Duration::from_secs(21)).await;
        let asked = view.remote.asked().len();
        assert_eq!(view.load("image").await, Err(VIEW_TOO_SLOW));
        // Failed at once, without a request.
        assert_eq!(view.remote.asked().len(), asked);
    }

    #[tokio::test(start_paused = true)]
    async fn four_load_at_once_and_the_others_wait() {
        let view = View::new();
        let mut loading = vec![];
        for _ in 0..4 {
            loading.push(view.start("silent").await);
        }
        let fifth = view.start("image").await;
        assert_eq!(view.remote.asked(), ["silent"; 4]);
        loading.remove(0).abort();
        assert_eq!(fifth.await.unwrap(), Ok(image()));
        // Another view has its own places.
        assert_eq!(View::new().load("image").await, Ok(image()));
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_waits_and_is_given_up_takes_no_place() {
        let view = View::new();
        let mut loading = vec![];
        for _ in 0..4 {
            loading.push(view.start("silent").await);
        }
        view.start("silent").await.abort();
        let last = view.start("image").await;
        loading.remove(0).abort();
        assert_eq!(last.await.unwrap(), Ok(image()));
        assert_eq!(view.remote.asked().len(), 5);
    }
}
