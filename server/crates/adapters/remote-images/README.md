# remote-images

Fetches the images a mail points to on the internet. It implements
`ports::RemoteImages`.

The address of an image is written by a stranger, and the server sits on the
owner's private network and on Tailscale. This crate is what keeps such an
address from reaching them.

## Prerequisites

None: no configuration file, no environment variable. The certificates are
checked against the system's trusted ones. The caller provides a Tokio runtime
with its I/O and time drivers.

## Usage

```rust
use ports::RemoteImages;
use remote_images::HttpRemoteImages;

let images = HttpRemoteImages::new()?;
let image = images.fetch("https://images.example.com/logo.png").await?;
assert_eq!(image.kind.mime(), "image/png");
```

Build one and share it: the limit on requests at once is its own.

## What is refused

| Rule | Code |
| --- | --- |
| `https:` on port 443, without a user name or password | `address_refused` |
| every address of the name is public (`domain::is_public_address`) | `network_refused` |
| the name exists | `not_found_name` |
| the server answers, with a valid certificate | `unreachable` |
| 5 seconds to connect, 15 in all | `too_slow` |
| 3 redirects at most | `too_many_redirects` |
| a 2xx status | `http_status` |
| 5,000,000 bytes at most, counted while reading | `too_large` |
| PNG, GIF, JPEG, WebP or BMP, told by the first bytes | `not_an_image` |
| 50 million pixels at most, read from the headers | `pixels_refused` |

16 images are fetched at once; the others wait, and their wait does not count
in the 15 seconds.

## How the network is kept out of reach

- The HTTP client resolves names through `PublicResolver` only. It refuses the
  whole answer if one address is not public, and the client connects to the
  addresses it returns: a name that changes its answer afterwards (DNS
  rebinding) gains nothing.
- The client does not call its resolver for an address written as an IP, so
  the host is checked before each request.
- Redirects are followed by hand: each address goes through the same checks.
- The proxy of the environment is ignored, since it would resolve the names
  itself.
- The lookup of a name cannot be cancelled: its thread may outlive the delays
  of the request.

None of this can be turned off: what the tests need to reach a local server
exists under `cfg(test)` only.

A public address that leads back to the owner's own network cannot be told
apart (issue #221).

## Privacy

The request holds no cookie, no `Referer` and nothing of the device; its
`User-Agent` is generic. The address of an image often identifies the
recipient, so it is in no error, and the logs of the HTTP client are silenced
during a fetch, whatever `RUST_LOG` says.

## Tests

`cargo test -p remote-images`, without the network: a fake lookup gives the
addresses, and a local TLS server stands for the public ones.
