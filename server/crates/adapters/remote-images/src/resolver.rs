//! The resolver of the HTTP client: the addresses of a name, only if all of
//! them are public. The client connects to what it returns and asks nobody
//! else, so a name that changes its answer afterwards gains nothing.

#[cfg(test)]
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use domain::is_public_address;
use ports::RemoteImageError;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use crate::fetch::{HTTPS_PORT, NAME_NOT_FOUND, NETWORK_REFUSED};

/// Looks a name up, without judging the answer.
#[async_trait]
pub(crate) trait Lookup: Send + Sync {
    async fn addresses(&self, name: &str) -> io::Result<Vec<IpAddr>>;
}

/// The system's own lookup.
pub(crate) struct SystemLookup;

#[async_trait]
impl Lookup for SystemLookup {
    async fn addresses(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((name, HTTPS_PORT)).await?;
        Ok(found.map(|socket| socket.ip()).collect())
    }
}

pub(crate) struct PublicResolver {
    lookup: Arc<dyn Lookup>,
    /// Local servers that stand for public addresses, applied after the
    /// check. `None` hands over the addresses as they are.
    #[cfg(test)]
    pub(crate) stand_ins: Option<HashMap<IpAddr, SocketAddr>>,
}

impl PublicResolver {
    pub(crate) fn new(lookup: Arc<dyn Lookup>) -> Self {
        Self {
            lookup,
            #[cfg(test)]
            stand_ins: None,
        }
    }
}

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.lookup.clone();
        #[cfg(test)]
        let stand_ins = self.stand_ins.clone();
        Box::pin(async move {
            let found = checked(lookup.addresses(name.as_str()).await)?;
            let sockets: Vec<_> = found
                .into_iter()
                .map(|address| SocketAddr::new(address, HTTPS_PORT))
                .collect();
            #[cfg(test)]
            let sockets = match stand_ins {
                Some(table) => sockets.iter().map(|s| table[&s.ip()]).collect(),
                None => sockets,
            };
            Ok(Box::new(sockets.into_iter()) as Addrs)
        })
    }
}

/// The whole answer, or nothing if one address is not public.
fn checked(answer: io::Result<Vec<IpAddr>>) -> Result<Vec<IpAddr>, RemoteImageError> {
    let addresses = answer.unwrap_or_default();
    if addresses.is_empty() {
        return Err(NAME_NOT_FOUND);
    }
    if !addresses.iter().copied().all(is_public_address) {
        return Err(NETWORK_REFUSED);
    }
    Ok(addresses)
}
