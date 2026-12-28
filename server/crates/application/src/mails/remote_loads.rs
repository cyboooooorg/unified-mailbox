//! The remote images of one view, being loaded. Slow senders could hold up the
//! server and, on HTTP/1.1, the six connections of a browser: they get a few
//! places, and a fixed time. An image stays in memory until the browser has
//! read it, and the browser decodes it whole: bytes and pixels are counted.

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use async_lock::Semaphore;
use domain::IMAGES_PIXELS_MAX;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Either, Shared, select};
use ports::{RemoteImage, RemoteImageError, Sleeper};

/// How many images one view loads at once: a mail does not take every place
/// of the fetcher.
const AT_ONCE: usize = 4;
/// From the first image asked for. Those not received by then fail, and the
/// later ones fail at once.
const TIME: Duration = Duration::from_secs(20);

/// The bytes of the remote images of a view: what a client that reads slowly
/// can keep in memory.
const BYTES_MAX: u64 = 30_000_000;

const VIEW_TOO_SLOW: RemoteImageError = RemoteImageError("view_too_slow");
const VIEW_PIXELS_REFUSED: RemoteImageError = RemoteImageError("view_pixels_refused");
const VIEW_TOO_LARGE: RemoteImageError = RemoteImageError("view_too_large");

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

/// The most an image has weighed.
#[derive(Clone, Copy, Default)]
struct Weight {
    pixels: u64,
    bytes: u64,
}

/// What the remote images a view has given weigh, by number. Kept as long as
/// the view: the time starts again, not this.
#[derive(Default)]
pub(crate) struct RemoteTotals(Mutex<HashMap<usize, Weight>>);

impl RemoteTotals {
    /// Counts an image before it is given, or refuses it. Asked for again, it
    /// counts once, for the largest its server has sent.
    pub(crate) fn reserve(
        &self,
        number: usize,
        image: &RemoteImage,
    ) -> Result<(), RemoteImageError> {
        let mut given = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = given.get(&number).copied().unwrap_or_default();
        let weight = Weight {
            pixels: image.size.pixels().max(before.pixels),
            bytes: (image.bytes.len() as u64).max(before.bytes),
        };
        let others = |of: fn(&Weight) -> u64| given.values().map(of).sum::<u64>() - of(&before);
        if weight.pixels > IMAGES_PIXELS_MAX.saturating_sub(others(|w| w.pixels)) {
            return Err(VIEW_PIXELS_REFUSED);
        }
        if weight.bytes > BYTES_MAX.saturating_sub(others(|w| w.bytes)) {
            return Err(VIEW_TOO_LARGE);
        }
        given.insert(number, weight);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use domain::{ImageKind, ImageSize};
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

    /// An image of `pixels` and `bytes`.
    fn of(pixels: u32, bytes: usize) -> RemoteImage {
        RemoteImage {
            kind: ImageKind::Png,
            size: size(pixels),
            bytes: vec![0; bytes],
        }
    }

    const REFUSED: Result<(), RemoteImageError> = Err(VIEW_PIXELS_REFUSED);

    #[test]
    fn the_images_of_a_view_hold_a_hundred_million_pixels_together() {
        let totals = RemoteTotals::default();
        assert_eq!(totals.reserve(0, &of(50_000_000, 1)), Ok(()));
        assert_eq!(totals.reserve(1, &of(49_999_999, 1)), Ok(()));
        assert_eq!(totals.reserve(2, &of(2, 1)), REFUSED);
        // The refused one took nothing.
        assert_eq!(totals.reserve(3, &of(1, 1)), Ok(()));
        assert_eq!(totals.reserve(4, &of(1, 1)), REFUSED);
    }

    #[test]
    fn an_image_asked_for_again_counts_once_for_the_largest_it_was() {
        let totals = RemoteTotals::default();
        for _ in 0..3 {
            assert_eq!(totals.reserve(0, &of(50_000_000, 1)), Ok(()));
        }
        assert_eq!(totals.reserve(1, &of(1, 1)), Ok(()));
        // Its server answers with another image: larger, too large, smaller.
        assert_eq!(totals.reserve(1, &of(40_000_000, 1)), Ok(()));
        assert_eq!(totals.reserve(1, &of(50_000_001, 1)), REFUSED);
        assert_eq!(totals.reserve(1, &of(1, 1)), Ok(()));
        assert_eq!(totals.reserve(2, &of(10_000_001, 1)), REFUSED);
        assert_eq!(totals.reserve(2, &of(10_000_000, 1)), Ok(()));
    }

    #[test]
    fn the_images_of_a_view_hold_thirty_megabytes_together() {
        let totals = RemoteTotals::default();
        for number in 0..5 {
            assert_eq!(totals.reserve(number, &of(1, 5_000_000)), Ok(()));
        }
        assert_eq!(totals.reserve(5, &of(1, 4_999_999)), Ok(()));
        let refused = totals.reserve(6, &of(50_000_000, 2));
        assert_eq!(refused, Err(VIEW_TOO_LARGE));
        // The refused one took nothing, neither bytes nor pixels.
        assert_eq!(totals.reserve(7, &of(99_999_994, 1)), Ok(()));
        assert_eq!(totals.reserve(0, &of(1, 5_000_001)), Err(VIEW_TOO_LARGE));
    }

    #[test]
    fn the_bytes_of_an_image_asked_for_again_count_once_for_the_most_it_was() {
        let totals = RemoteTotals::default();
        for _ in 0..10 {
            assert_eq!(totals.reserve(0, &of(1, 20_000_000)), Ok(()));
        }
        assert_eq!(totals.reserve(0, &of(1, 1)), Ok(()));
        let refused = totals.reserve(1, &of(1, 10_000_001));
        assert_eq!(refused, Err(VIEW_TOO_LARGE));
        assert_eq!(totals.reserve(1, &of(1, 10_000_000)), Ok(()));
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
