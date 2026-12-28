//! One image, from an address that may be hostile to bytes that are an image.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use domain::{IMAGE_PIXELS_MAX, ImageKind, ImageSize, is_public_address};
use ports::{RemoteImage, RemoteImageError, RemoteImages};
use reqwest::header::LOCATION;
use reqwest::{Client, ClientBuilder, Response, StatusCode, redirect, retry};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tracing::Dispatch;
use tracing::instrument::WithSubscriber;
use url::{Host, Url};

use crate::resolver::{PublicResolver, SystemLookup};

const ADDRESS_REFUSED: RemoteImageError = RemoteImageError("address_refused");
pub(crate) const NETWORK_REFUSED: RemoteImageError = RemoteImageError("network_refused");
pub(crate) const NAME_NOT_FOUND: RemoteImageError = RemoteImageError("not_found_name");
const UNREACHABLE: RemoteImageError = RemoteImageError("unreachable");
const TOO_SLOW: RemoteImageError = RemoteImageError("too_slow");
const TOO_MANY_REDIRECTS: RemoteImageError = RemoteImageError("too_many_redirects");
const HTTP_STATUS: RemoteImageError = RemoteImageError("http_status");
const TOO_LARGE: RemoteImageError = RemoteImageError("too_large");
const NOT_AN_IMAGE: RemoteImageError = RemoteImageError("not_an_image");
/// Too many pixels, or nobody can tell how many.
const PIXELS_REFUSED: RemoteImageError = RemoteImageError("pixels_refused");

pub(crate) const HTTPS_PORT: u16 = 443;
pub(crate) const MAX_BYTES: usize = 5_000_000;
const MAX_REDIRECTS: usize = 3;
pub(crate) const MAX_AT_ONCE: usize = 16;
/// Names neither the project nor the owner: the sender reads it.
const USER_AGENT: &str = "Mozilla/5.0 (compatible; ImageProxy)";

/// How long a fetch may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Delays {
    /// For each connection: name, TCP and TLS.
    pub(crate) connect: Duration,
    /// From the first name to the last byte, redirects included.
    pub(crate) total: Duration,
}

pub(crate) const DELAYS: Delays = Delays {
    connect: Duration::from_secs(5),
    total: Duration::from_secs(15),
};

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error("the HTTP client of the remote images could not be built")]
pub struct ClientBuildError;

/// Fetches images from the public internet, over HTTPS.
pub struct HttpRemoteImages {
    client: Client,
    places: Semaphore,
    total: Duration,
}

impl HttpRemoteImages {
    pub fn new() -> Result<Self, ClientBuildError> {
        let resolver = PublicResolver::new(Arc::new(SystemLookup));
        Self::build(resolver, DELAYS, Client::builder())
    }

    /// `builder` is a plain one, except in the tests, which trust the
    /// certificate of their own server.
    pub(crate) fn build(
        resolver: PublicResolver,
        delays: Delays,
        builder: ClientBuilder,
    ) -> Result<Self, ClientBuildError> {
        let client = builder
            .dns_resolver(resolver)
            // A proxy would resolve the names itself.
            .no_proxy()
            // Followed by hand, to check each address.
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .https_only(true)
            .referer(false)
            .pool_max_idle_per_host(0)
            .connect_timeout(delays.connect)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| ClientBuildError)?;
        Ok(Self {
            client,
            places: Semaphore::new(MAX_AT_ONCE),
            total: delays.total,
        })
    }

    async fn follow(&self, address: &str) -> Result<RemoteImage, RemoteImageError> {
        let mut url = Url::parse(address).map_err(|_| ADDRESS_REFUSED)?;
        let mut redirects = 0;
        loop {
            check(&url)?;
            let sent = self.client.get(url.clone()).send().await;
            let response = sent.map_err(|error| code_of(&error))?;
            if !is_redirect(response.status()) {
                return read(response).await;
            }
            if redirects == MAX_REDIRECTS {
                return Err(TOO_MANY_REDIRECTS);
            }
            redirects += 1;
            url = target(&url, &response)?;
        }
    }
}

#[async_trait]
impl RemoteImages for HttpRemoteImages {
    async fn fetch(&self, url: &str) -> Result<RemoteImage, RemoteImageError> {
        // Waiting for a place does not count in the delay. Never closed.
        let _place = self.places.acquire().await.map_err(|_| UNREACHABLE)?;
        timeout(self.total, self.follow(url))
            // The HTTP client logs the hosts it connects to at `debug`.
            .with_subscriber(Dispatch::none())
            .await
            .unwrap_or(Err(TOO_SLOW))
    }
}

/// Whether a request may go to this address. The client asks its resolver
/// nothing for an address written as an IP, so this checks it; `Url` has
/// already read its unusual forms (`127.1`, `0x7f000001`).
fn check(url: &Url) -> Result<(), RemoteImageError> {
    let plain = url.scheme() == "https"
        && url.port_or_known_default() == Some(HTTPS_PORT)
        && url.username().is_empty()
        && url.password().is_none();
    if !plain {
        return Err(ADDRESS_REFUSED);
    }
    let public = match url.host() {
        Some(Host::Domain(_)) => true, // The resolver's to check.
        Some(Host::Ipv4(address)) => is_public_address(address.into()),
        Some(Host::Ipv6(address)) => is_public_address(address.into()),
        None => return Err(ADDRESS_REFUSED),
    };
    if public { Ok(()) } else { Err(NETWORK_REFUSED) }
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// Where a redirect leads, not checked yet.
fn target(from: &Url, response: &Response) -> Result<Url, RemoteImageError> {
    let location = response.headers().get(LOCATION).ok_or(HTTP_STATUS)?;
    let location = std::str::from_utf8(location.as_bytes()).map_err(|_| ADDRESS_REFUSED)?;
    from.join(location).map_err(|_| ADDRESS_REFUSED)
}

async fn read(mut response: Response) -> Result<RemoteImage, RemoteImageError> {
    if !response.status().is_success() {
        return Err(HTTP_STATUS);
    }
    let announced = response.content_length().unwrap_or(0);
    if announced > MAX_BYTES as u64 {
        return Err(TOO_LARGE);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| code_of(&error))? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            return Err(TOO_LARGE);
        }
        bytes.extend_from_slice(&chunk);
    }
    // It may be kept for a while, and grew by doubling.
    bytes.shrink_to_fit();
    let kind = ImageKind::of(&bytes).ok_or(NOT_AN_IMAGE)?;
    let size = ImageSize::of(&bytes)
        .filter(|size| size.pixels() <= IMAGE_PIXELS_MAX)
        .ok_or(PIXELS_REFUSED)?;
    Ok(RemoteImage { kind, size, bytes })
}

/// The code of a failed request. The error itself holds the address: it is
/// dropped here.
fn code_of(error: &reqwest::Error) -> RemoteImageError {
    let mut source = error.source();
    while let Some(cause) = source {
        // The resolver's own.
        if let Some(code) = cause.downcast_ref::<RemoteImageError>() {
            return *code;
        }
        source = cause.source();
    }
    if error.is_timeout() {
        TOO_SLOW
    } else if error.is_builder() {
        ADDRESS_REFUSED
    } else {
        UNREACHABLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(address: &str) -> Result<(), RemoteImageError> {
        check(&Url::parse(address).expect(address))
    }

    /// Not through `fetch`: the client would connect to them.
    #[test]
    fn a_public_ip_is_accepted_as_a_host() {
        for address in ["https://8.8.8.8/a.png", "https://[2606:4700::1111]/a.png"] {
            assert_eq!(checked(address), Ok(()), "{address}");
        }
    }

    /// Not through `fetch`: the client would refuse it too.
    #[test]
    fn http_is_refused_even_on_the_https_port() {
        let refused = checked("http://images.test:443/a.png");
        assert_eq!(refused, Err(ADDRESS_REFUSED));
    }

    #[test]
    fn the_delays_are_those_of_the_spec() {
        assert_eq!(DELAYS.connect, Duration::from_secs(5));
        assert_eq!(DELAYS.total, Duration::from_secs(15));
    }
}
