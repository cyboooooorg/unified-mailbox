//! The remote images of one view, being loaded. A browser on HTTP/1.1 has six
//! connections for the whole app, so slow images could hold up everything
//! else: they get a few places, and a fixed time. It also decodes them whole:
//! their pixels are counted.

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use async_lock::Semaphore;
use domain::{IMAGES_PIXELS_MAX, ImageSize};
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
const VIEW_PIXELS_REFUSED: RemoteImageError = RemoteImageError("view_pixels_refused");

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

/// The pixels of the remote images a view has given, by number. Kept as long
/// as the view: the time starts again, not this.
#[derive(Default)]
pub(crate) struct RemotePixels(Mutex<HashMap<usize, u64>>);

impl RemotePixels {
    /// Counts an image before it is given, or refuses it. Asked for again, it
    /// counts once, for the largest its server has sent.
    pub(crate) fn reserve(&self, number: usize, size: ImageSize) -> Result<(), RemoteImageError> {
        let mut given = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = given.get(&number).copied().unwrap_or(0);
        let pixels = size.pixels().max(before);
        let others = given.values().sum::<u64>() - before;
        if pixels > IMAGES_PIXELS_MAX.saturating_sub(others) {
            return Err(VIEW_PIXELS_REFUSED);
        }
        given.insert(number, pixels);
        Ok(())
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
            size: size(1),
            bytes: b"invented".to_vec(),
        }
    }

    fn size(pixels: u32) -> ImageSize {
        ImageSize {
            width: pixels,
            height: 1,
        }
    }

    const REFUSED: Result<(), RemoteImageError> = Err(VIEW_PIXELS_REFUSED);

    #[test]
    fn the_images_of_a_view_hold_a_hundred_million_pixels_together() {
        let pixels = RemotePixels::default();
        assert_eq!(pixels.reserve(0, size(50_000_000)), Ok(()));
        assert_eq!(pixels.reserve(1, size(49_999_999)), Ok(()));
        assert_eq!(pixels.reserve(2, size(2)), REFUSED);
        // The refused one took nothing.
        assert_eq!(pixels.reserve(3, size(1)), Ok(()));
        assert_eq!(pixels.reserve(4, size(1)), REFUSED);
    }

    #[test]
    fn an_image_asked_for_again_counts_once_for_the_largest_it_was() {
        let pixels = RemotePixels::default();
        for _ in 0..3 {
            assert_eq!(pixels.reserve(0, size(50_000_000)), Ok(()));
        }
        assert_eq!(pixels.reserve(1, size(1)), Ok(()));
        // Its server answers with another image: larger, too large, smaller.
        assert_eq!(pixels.reserve(1, size(40_000_000)), Ok(()));
        assert_eq!(pixels.reserve(1, size(50_000_001)), REFUSED);
        assert_eq!(pixels.reserve(1, size(1)), Ok(()));
        assert_eq!(pixels.reserve(2, size(10_000_001)), REFUSED);
        assert_eq!(pixels.reserve(2, size(10_000_000)), Ok(()));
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
