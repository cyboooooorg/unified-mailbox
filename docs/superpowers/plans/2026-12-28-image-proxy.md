# Image Proxy Implementation Plan

> **For agentic workers:** steps use checkbox (`- [ ]`) syntax for tracking.
> Tests first. No review after each task: the end-of-branch agents review the
> whole branch (`CLAUDE.md`).

**Goal:** Show the remote images of a mail through the server, on demand, or at
once for a trusted sender whose mail passed DMARC, without the server ever
reaching the owner's network.

**Architecture:** A pure rule in `domain` says which addresses are public. A new
adapter, `remote-images`, resolves, checks, connects to the address it checked,
and reads a bounded answer. Task 2 joins it to the mail views: the route takes a
token and a number, never an address.

**Tech Stack:** Rust, reqwest 0.13 (its `Resolve` trait), axum; `rcgen` and
`tokio-rustls` for the test server.

**Spec:** `docs/superpowers/specs/2026-12-27-mail-reader-design.md`, sections
"The image proxy" and "The view".

**Needs:** `feat/mail-view` for task 2 only.

## Global Constraints

- `https:` only, port 443 only, no user name nor password in the address.
- Refused if **any** address of the name is not public. The connection goes to
  an address that was checked, never to a second resolution.
- 3 redirects at most, each checked from the start.
- PNG, GIF, JPEG, WebP or BMP, told by the first bytes; 5 MB (5,000,000
  bytes), counted while reading; 5 seconds to connect, 15 in all, redirects
  included; 16 requests at once, the others wait.
- No environment proxy, cookie, `Referer` nor device header; a generic
  `User-Agent` that names neither the project nor the owner.
- The address of an image is never logged nor put in an error: it often
  identifies the recipient. A code says why it failed.
- The check cannot be turned off in the built server: what the tests need to
  reach a local server exists under `cfg(test)` only.
- No test reaches the network.

## Review Focus

- An address written in an unusual way: `https://127.1/`, `https://0x7f000001/`,
  `https://2130706433/`, `https://[::ffff:10.0.0.1]/`, `https://localhost./`
  (Task 1).
- A name with one public address and one private (Task 1).
- A server that sends one byte per second, or a body with no end (Task 1).
- A public server that redirects to `https://100.100.100.100/` (Task 1).
- Twenty slow images on HTTP/1.1: the rest of the app answers again after 20
  seconds at most (Task 2).

---

### Task 1: The fetcher

**Files:** create `server/crates/domain/src/address.rs`,
`server/crates/ports/src/remote_images.rs`,
`server/crates/adapters/remote-images/` (`Cargo.toml`, `README.md`,
`src/lib.rs`, `src/resolver.rs`, `src/fetch.rs`, tests inside `src/`); modify
both `lib.rs`, the workspace `Cargo.toml`, the layering test if it lists the
crates.

**Produces:**

```rust
// domain
/// Whether an address belongs to the public internet. An IPv6 address that
/// holds an IPv4 one is never public.
pub fn is_public_address(address: IpAddr) -> bool;

// ports
pub struct RemoteImage { pub kind: ImageKind, pub bytes: Vec<u8> }
/// A code, never the address.
#[derive(thiserror::Error)] #[error("{0}")]
pub struct RemoteImageError(pub &'static str);
#[async_trait]
pub trait RemoteImages: Send + Sync {
    async fn fetch(&self, url: &str) -> Result<RemoteImage, RemoteImageError>;
}

// adapter
impl HttpRemoteImages { pub fn new() -> Result<Self, …>; }
```

Codes: `address_refused` (scheme, port, credentials, unreadable),
`network_refused`, `not_found_name`, `unreachable`, `too_slow`,
`too_many_redirects`, `http_status`, `too_large`, `not_an_image`.

`is_public_address` refuses, for IPv4: `0.0.0.0/8`, `10.0.0.0/8`,
`100.64.0.0/10`, `127.0.0.0/8`, `169.254.0.0/16`, `172.16.0.0/12`,
`192.0.0.0/24`, `192.0.2.0/24`, `192.88.99.0/24`, `192.168.0.0/16`,
`198.18.0.0/15`, `198.51.100.0/24`, `203.0.113.0/24`, `224.0.0.0/4`,
`240.0.0.0/4`. For IPv6 only `2000::/3` can be public, less `2001::/23` (Teredo
included), `2001:db8::/32`, `2002::/16` and `3fff::/20`; mapped addresses,
NAT64 (`64:ff9b::/96`, `64:ff9b:1::/48`), `fc00::/7` and `fe80::/10` fall outside
by themselves. Check the list against the IANA special-purpose registries.

**How:** one `reqwest` client with `redirect(Policy::none())`, `no_proxy()`,
`https_only(true)`, `referer(false)`, no idle connection kept, and our `Resolve`.
The resolver looks the name up, refuses the whole answer if one address is not
public, and hands over exactly those addresses. reqwest does not call it for an
address written as an IP: check `Url::host()` before each request, first and
redirected alike. Redirects: 301, 302, 303, 307 and 308, `Location` joined to
the current address. Refuse on `Content-Length` when it is already too large,
and count the bytes anyway. One deadline covers the wait for the name, every hop
and the body; the wait for a free place among the 16 does not count in it.

For the tests, under `cfg(test)`: a fake lookup (name to addresses, able to
change its answer), a table from a checked public address to the local server,
applied **after** the check, and the local server's root certificate.

- [ ] Address tests: the first and last address of each range and their
  neighbours; Tailscale's `100.100.100.100` and `fd7a:115c:a1e0::1`;
  `169.254.169.254`; `::1`, `::`, `::ffff:8.8.8.8`, `64:ff9b::a00:1`; `8.8.8.8`,
  `1.1.1.1` and `2606:4700::1111` are public.
- [ ] Fetch tests: each accepted type; every line of "Global Constraints" and of
  "Review Focus" has its test; SVG and HTML under `image/png`; a type that
  disagrees with an image's bytes; 5,000,000 bytes and one more, with and
  without `Content-Length`; a redirect to `http:`, to a private address, to a
  name that resolves to one, relative, the 3rd and the 4th; a name that answers
  public then private is connected to the public address it gave, once looked up;
  the headers received by the server, whole; `HTTPS_PROXY` ignored; an untrusted
  certificate; the 17th request waits; no log or error holds the address.
- [ ] See them fail, implement, see them pass; README of the crate.
- [ ] `mise run ci:server`.
- [ ] Commits: `feat(domain): tell the public addresses`, then
  `feat(server): fetch a remote image safely`.

### Task 2: The images of a view

**Files:** modify `application/src/mails/open_view.rs`,
`application/src/mails/views.rs`, `http/src/mail_views.rs`, `app` (wiring),
`http/tests/`, the repository `README.md`. Regenerate the contract and the
schema.

`feat/mail-view` already has the image route, its headers and its checks, for the
inline images, and `ViewImage::Remote` without a source. The policy does not
change: `img-src 'self'`, with or without remote images.

- The answer of `POST /api/v1/mails/{id}/view` gains `document.url_with_images`
  (null without a remote image), `load_images` and `remote_images`.
  `load_images` is `SenderStanding.trusted` **and** `authenticated`.
- `GET /api/v1/mail-views/document?t=…&images=1` fills the slots of the remote
  images too. Without `images=1` nothing changes.
- The image route fetches a `Remote` image through `RemoteImages`; any failure is
  its empty 404, the code logged without the address.
- One mail asks for 4 remote images at once, the others wait, so that it does not
  take the 16 places. 20 seconds after the first one of a view is asked for,
  those not received yet fail, and later ones fail at once; a new view starts
  again. A request that waits and whose client has left takes no place.

- [ ] Tests: trusted and authenticated, each alone, neither; the exact headers;
  numbers past the end, negative, not a number; an expired token, a revoked
  device, a mail flagged meanwhile; the 20 seconds (paused time); the document
  without images holds no source for a remote image; an inline image does not
  count in the 20 seconds; neither token nor address in the logs.
- [ ] See them fail, implement, see them pass.
- [ ] Regenerate; `mise run ci`.
- [ ] Commit: `feat(server): show the remote images of a mail on demand`.
