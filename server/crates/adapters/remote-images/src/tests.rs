//! `fetch` against a local TLS server that stands for public addresses. No
//! test reaches the network: a name leads where [`Names`] says, and the
//! resolver swaps the address for the local server's once it is checked.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use domain::{ImageKind, ImageSize};
use ports::{RemoteImage, RemoteImages};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use reqwest::dns::Resolve;
use reqwest::{Certificate, Client};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use crate::fetch::{Delays, HttpRemoteImages, MAX_AT_ONCE, MAX_BYTES};
use crate::resolver::{Lookup, PublicResolver};

/// Of one pixel, as far as its header tells.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01";
const GIF: &[u8] = b"GIF89a\x01\0\x01\0\0\0\0";
const PUBLIC: &str = "8.8.8.8";
const PUBLIC_V6: &str = "2606:4700::1111";

/// Long enough never to be reached.
const PATIENT: Delays = Delays {
    connect: Duration::from_secs(30),
    total: Duration::from_secs(60),
};

/// What the server answers to a path.
#[derive(Clone)]
enum Reply {
    /// These bytes, then the end of the connection.
    Once(Vec<u8>),
    /// These bytes, then the next request on the same connection.
    Kept(Vec<u8>),
    /// `Once`, after a delay.
    After(Duration, Vec<u8>),
    /// A head, then this chunk again and again, at this pace.
    Endless(Vec<u8>, Vec<u8>, Duration),
    /// Nothing, until the client leaves.
    Never,
}

fn head(status: &str, headers: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\n{headers}\r\n").into_bytes()
}

/// A 200 that announces its length.
fn image(body: &[u8]) -> Reply {
    let length = format!("Content-Length: {}\r\n", body.len());
    Reply::Once([&head("200 OK", &length), body].concat())
}

/// A 200 whose end is the end of the connection.
fn unannounced(body: &[u8]) -> Reply {
    Reply::Once([&head("200 OK", ""), body].concat())
}

fn redirect(status: &str, location: &str) -> Reply {
    Reply::Once(head(
        status,
        &format!("Location: {location}\r\nSet-Cookie: a=b\r\nContent-Length: 0\r\n"),
    ))
}

/// A PNG of this size.
fn png_of(size: usize) -> Vec<u8> {
    let mut bytes = PNG.to_vec();
    bytes.resize(size, 0);
    bytes
}

/// An acceptor with an invented certificate, and this certificate.
fn tls(protocols: &[&[u8]]) -> (TlsAcceptor, CertificateDer<'static>) {
    let names = ["images.test".into(), "other.test".into()];
    let CertifiedKey { cert, signing_key } = generate_simple_self_signed(names).unwrap();
    let key = PrivateKeyDer::try_from(signing_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key)
        .unwrap();
    config.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    (acceptor, cert.der().clone())
}

/// A TLS server for the names in `.test`, and the requests it received.
struct Server {
    address: SocketAddr,
    certificate: CertificateDer<'static>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start<const N: usize>(replies: [(&str, Reply); N]) -> Self {
        let (acceptor, certificate) = tls(&[]);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            address: listener.local_addr().unwrap(),
            certificate,
            requests: Arc::default(),
        };
        let replies: HashMap<String, Reply> =
            replies.map(|(path, reply)| (path.into(), reply)).into();
        let requests = server.requests.clone();
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let (acceptor, replies) = (acceptor.clone(), replies.clone());
                let requests = requests.clone();
                tokio::spawn(async move {
                    if let Ok(tls) = acceptor.accept(tcp).await {
                        // The client may leave before the end.
                        let _ = answer(tls, &replies, &requests).await;
                    }
                });
            }
        });
        server
    }

    /// The same over HTTP/2 only: `/a.png` is a PNG, any other path a body
    /// without an end. A request is its path and the names of its headers.
    async fn start_http2() -> Self {
        let (acceptor, certificate) = tls(&[b"h2"]);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            address: listener.local_addr().unwrap(),
            certificate,
            requests: Arc::default(),
        };
        let requests = server.requests.clone();
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let tls = acceptor.accept(tcp).await.unwrap();
                let requests = requests.clone();
                tokio::spawn(async move {
                    // The client may leave before the end.
                    let _ = answer_http2(tls, &requests).await;
                });
            }
        });
        server
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Fetches from this server, reached through the names of [`names`].
    async fn fetch(&self, url: &str) -> Result<RemoteImage, &'static str> {
        self.fetcher(names(), PATIENT)
            .fetch(url)
            .await
            .map_err(|e| e.0)
    }

    fn fetcher(&self, names: Arc<Names>, delays: Delays) -> HttpRemoteImages {
        fetcher(self.address, &self.certificate, names, delays)
    }
}

fn fetcher(
    server: SocketAddr,
    trusted: &CertificateDer<'static>,
    names: Arc<Names>,
    delays: Delays,
) -> HttpRemoteImages {
    let public = [PUBLIC, PUBLIC_V6].map(|ip| (ip.parse().unwrap(), server));
    let mut resolver = PublicResolver::new(names);
    resolver.stand_ins = Some(public.into());
    let certificate = Certificate::from_der(trusted).unwrap();
    let builder = Client::builder().tls_certs_only([certificate]);
    HttpRemoteImages::build(resolver, delays, builder).unwrap()
}

async fn answer(
    mut tls: TlsStream<TcpStream>,
    replies: &HashMap<String, Reply>,
    requests: &Mutex<Vec<String>>,
) -> io::Result<()> {
    loop {
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(tls.read_u8().await?);
        }
        let request = String::from_utf8(request).unwrap();
        let path = request.split(' ').nth(1).unwrap().to_owned();
        requests.lock().unwrap().push(request);
        match replies
            .get(&path)
            .unwrap_or(&Reply::Once(head("404 Not Found", "")))
        {
            Reply::Kept(bytes) => {
                tls.write_all(bytes).await?;
                tls.flush().await?;
                continue;
            }
            Reply::Once(bytes) => tls.write_all(bytes).await?,
            Reply::After(delay, bytes) => {
                tokio::time::sleep(*delay).await;
                tls.write_all(bytes).await?;
            }
            Reply::Endless(head, chunk, pace) => {
                tls.write_all(head).await?;
                loop {
                    tls.write_all(chunk).await?;
                    tls.flush().await?;
                    tokio::time::sleep(*pace).await;
                }
            }
            Reply::Never => {
                tls.read_u8().await?;
            }
        }
        return tls.shutdown().await;
    }
}

async fn answer_http2(
    tls: TlsStream<TcpStream>,
    requests: &Mutex<Vec<String>>,
) -> Result<(), h2::Error> {
    let builder = h2::server::Builder::new();
    let mut connection = builder.handshake::<_, io::Cursor<Vec<u8>>>(tls).await?;
    while let Some(request) = connection.accept().await {
        let (request, mut respond) = request?;
        let path = request.uri().path().to_owned();
        let mut names: Vec<_> = request.headers().keys().map(|n| n.as_str()).collect();
        names.sort_unstable();
        let line = format!("{path} {}", names.join(" "));
        requests.lock().unwrap().push(line);
        let mut body = respond.send_response(http::Response::new(()), false)?;
        if path == "/a.png" {
            body.send_data(io::Cursor::new(PNG.to_vec()), true)?;
            continue;
        }
        // Apart: `accept` is what moves the connection on.
        tokio::spawn(async move {
            loop {
                body.reserve_capacity(100_000);
                let room = std::future::poll_fn(|cx| body.poll_capacity(cx)).await;
                let Some(Ok(room)) = room else { return };
                let chunk = io::Cursor::new(vec![0; room]);
                if body.send_data(chunk, false).is_err() {
                    return;
                }
            }
        });
    }
    Ok(())
}

/// A fake lookup: the answers of each name, the last one repeated.
struct Names {
    answers: HashMap<&'static str, Vec<Vec<IpAddr>>>,
    asked: AtomicUsize,
}

impl Names {
    fn new<const N: usize>(answers: [(&'static str, &[&[&str]]); N]) -> Arc<Self> {
        let parse = |ips: &&[&str]| ips.iter().map(|ip| ip.parse().unwrap()).collect();
        Arc::new(Self {
            answers: answers
                .map(|(name, answers)| (name, answers.iter().map(parse).collect()))
                .into(),
            asked: AtomicUsize::new(0),
        })
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Lookup for Names {
    async fn addresses(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        let asked = self.asked.fetch_add(1, Ordering::SeqCst);
        let answers = self.answers.get(name).ok_or(io::ErrorKind::NotFound)?;
        Ok(answers[asked.min(answers.len() - 1)].clone())
    }
}

fn names() -> Arc<Names> {
    Names::new([
        ("images.test", &[&[PUBLIC]]),
        ("other.test", &[&[PUBLIC_V6, PUBLIC]]),
        ("private.test", &[&["192.168.1.10"]]),
        ("tailnet.test", &[&["100.100.100.100"]]),
        ("mixed.test", &[&[PUBLIC, "10.0.0.1"]]),
        ("mixed6.test", &[&["fd7a:115c:a1e0::1", PUBLIC]]),
        ("localhost", &[&["127.0.0.1"]]),
        ("localhost.", &[&["127.0.0.1"]]),
        ("empty.test", &[&[]]),
    ])
}

#[tokio::test]
async fn each_kind_of_image_is_fetched() {
    let images: [(&[u8], ImageKind); 5] = [
        (PNG, ImageKind::Png),
        (GIF, ImageKind::Gif),
        (b"\xff\xd8\xff\xc0\0\x0b\x08\0\x01\0\x01", ImageKind::Jpeg),
        (b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f\0\0\0\0", ImageKind::Webp),
        (
            b"BM\0\0\0\0\0\0\0\0\0\0\0\0\x0c\0\0\0\x01\0\x01\0",
            ImageKind::Bmp,
        ),
    ];
    for (bytes, kind) in images {
        let server = Server::start([("/a", image(bytes))]).await;
        for url in ["https://images.test/a", "https://other.test:443/a"] {
            let bytes = bytes.to_vec();
            let size = ImageSize {
                width: 1,
                height: 1,
            };
            assert_eq!(
                server.fetch(url).await,
                Ok(RemoteImage { kind, size, bytes })
            );
        }
    }
}

#[tokio::test]
async fn the_bytes_tell_the_type_not_the_header() {
    let typed = |mime: &str, body: &[u8]| {
        let headers = format!("Content-Type: {mime}\r\nContent-Length: {}\r\n", body.len());
        Reply::Once([&head("200 OK", &headers), body].concat())
    };
    let server = Server::start([
        ("/gif", typed("image/png", GIF)),
        ("/as-html", typed("text/html", PNG)),
        (
            "/svg",
            typed("image/png", b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
        ),
        ("/html", typed("image/png", b"<!doctype html><p>x</p>")),
        ("/empty", typed("image/png", b"")),
    ])
    .await;
    let kind = async |path: &str| {
        let fetched = server.fetch(&format!("https://images.test{path}")).await;
        fetched.map(|image| image.kind)
    };
    assert_eq!(kind("/gif").await, Ok(ImageKind::Gif));
    assert_eq!(kind("/as-html").await, Ok(ImageKind::Png));
    for path in ["/svg", "/html", "/empty"] {
        assert_eq!(kind(path).await, Err("not_an_image"), "{path}");
    }
}

#[tokio::test]
async fn only_plain_https_addresses_are_accepted() {
    let server = Server::start([("/a.png", image(PNG))]).await;
    let names = names();
    let fetcher = server.fetcher(names.clone(), PATIENT);
    let addresses = [
        "http://images.test/a.png",
        "http://images.test:443/a.png",
        "ftp://images.test/a.png",
        "file:///etc/passwd",
        "data:image/png;base64,iVBORw0KGgo=",
        "https://images.test:8443/a.png",
        "https://images.test:80/a.png",
        "https://user@images.test/a.png",
        "https://:password@images.test/a.png",
        "https://user:password@images.test/a.png",
        "//images.test/a.png",
        "images.test/a.png",
        "https://",
        "https://1.2.3.4.5/a.png",
        "",
    ];
    for address in addresses {
        let refused = fetcher.fetch(address).await.unwrap_err();
        assert_eq!(refused.0, "address_refused", "{address}");
    }
    // Longer than the HTTP client can send.
    let long = format!("https://images.test/{}", "a".repeat(70_000));
    assert_eq!(fetcher.fetch(&long).await.unwrap_err().0, "address_refused");
    assert_eq!(names.asked(), 0);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn an_ip_that_is_not_public_is_refused_however_it_is_written() {
    let server = Server::start([]).await;
    let addresses = [
        "https://127.0.0.1/",
        "https://127.1/",
        "https://127.0.0.1./",
        "https://0x7f000001/",
        "https://2130706433/",
        "https://0177.0.0.1/",
        "https://%31%32%37.0.0.1/",
        "https://0/",
        "https://10.0.0.1/",
        "https://100.100.100.100/",
        "https://169.254.169.254/latest/meta-data/",
        "https://[::1]/",
        "https://[::]/",
        "https://[::ffff:10.0.0.1]/",
        "https://[::ffff:8.8.8.8]/",
        "https://[64:ff9b::a00:1]/",
        "https://[fd7a:115c:a1e0::1]/",
        "https://[fe80::1]/",
    ];
    for address in addresses {
        let refused = server.fetch(address).await;
        assert_eq!(refused, Err("network_refused"), "{address}");
    }
}

#[tokio::test]
async fn a_name_is_refused_if_any_of_its_addresses_is_not_public() {
    let server = Server::start([("/a.png", image(PNG))]).await;
    let hosts = [
        "private.test",
        "tailnet.test",
        "mixed.test",
        "mixed6.test",
        "localhost",
        "localhost.",
    ];
    for host in hosts {
        let refused = server.fetch(&format!("https://{host}/a.png")).await;
        assert_eq!(refused, Err("network_refused"), "{host}");
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_name_that_leads_nowhere_is_told_apart() {
    let server = Server::start([]).await;
    for host in ["unknown.test", "empty.test"] {
        let refused = server.fetch(&format!("https://{host}/a.png")).await;
        assert_eq!(refused, Err("not_found_name"), "{host}");
    }
}

#[tokio::test]
async fn the_connection_goes_to_the_address_that_was_checked() {
    // The server would take the next request on the same connection.
    let Reply::Once(answer) = image(PNG) else {
        unreachable!()
    };
    let server = Server::start([("/a.png", Reply::Kept(answer))]).await;
    let names = Names::new([("images.test", &[&[PUBLIC], &["10.0.0.1"]])]);
    let fetcher = server.fetcher(names.clone(), PATIENT);
    assert!(fetcher.fetch("https://images.test/a.png").await.is_ok());
    assert_eq!(names.asked(), 1);
    // Time for the client to keep the connection, if it did.
    tokio::time::sleep(Duration::from_millis(50)).await;
    // The next image asks again, and is checked again.
    let refused = fetcher.fetch("https://images.test/a.png").await;
    assert_eq!(refused.unwrap_err().0, "network_refused");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn the_client_gets_exactly_the_addresses_of_the_name_on_the_https_port() {
    let resolver = PublicResolver::new(names());
    let resolved = resolver.resolve("other.test".parse().unwrap()).await;
    let expected = [PUBLIC_V6, PUBLIC].map(|ip| SocketAddr::new(ip.parse().unwrap(), 443));
    assert!(resolved.ok().unwrap().eq(expected));
}

#[tokio::test]
async fn redirects_are_followed_three_times_at_most() {
    let server = Server::start([
        ("/4", redirect("301 Moved Permanently", "/3")),
        ("/3", redirect("302 Found", "https://other.test/dir/2")),
        ("/dir/2", redirect("307 Temporary Redirect", "1?x=1")),
        (
            "/dir/1?x=1",
            redirect("308 Permanent Redirect", "//images.test/a.png"),
        ),
        ("/see", redirect("303 See Other", "/a.png")),
        ("/a.png", image(PNG)),
    ])
    .await;
    assert!(server.fetch("https://images.test/see").await.is_ok());
    assert!(server.fetch("https://images.test/3").await.is_ok());
    let before = server.requests().len();
    let refused = server.fetch("https://images.test/4").await;
    assert_eq!(refused, Err("too_many_redirects"));
    assert_eq!(server.requests().len(), before + 4);
}

#[tokio::test]
async fn each_redirect_is_checked_from_the_start() {
    let targets = [
        ("http://images.test/a.png", "address_refused"),
        ("https://images.test:8443/a.png", "address_refused"),
        ("https://user@images.test/a.png", "address_refused"),
        ("file:///etc/passwd", "address_refused"),
        ("https://[", "address_refused"),
        ("https://\u{e9}\u{ff}:x/", "address_refused"),
        ("https://100.100.100.100/", "network_refused"),
        ("https://127.1/", "network_refused"),
        ("//10.0.0.1/a.png", "network_refused"),
        ("https://[::ffff:10.0.0.1]/", "network_refused"),
        ("https://private.test/a.png", "network_refused"),
        ("https://mixed.test/a.png", "network_refused"),
        ("https://unknown.test/a.png", "not_found_name"),
    ];
    for (location, code) in targets {
        let server = Server::start([
            ("/r", redirect("302 Found", location)),
            ("/a.png", image(PNG)),
        ])
        .await;
        let refused = server.fetch("https://images.test/r").await;
        assert_eq!(refused, Err(code), "{location}");
        assert_eq!(server.requests().len(), 1, "{location}");
    }
}

#[tokio::test]
async fn a_redirect_that_is_not_utf8_is_refused() {
    let location = b"Location: https://images.test/\xff\r\n\r\n";
    let reply = Reply::Once([&b"HTTP/1.1 302 Found\r\n"[..], location].concat());
    let server = Server::start([("/r", reply)]).await;
    let refused = server.fetch("https://images.test/r").await;
    assert_eq!(refused, Err("address_refused"));
}

#[tokio::test]
async fn a_status_without_an_image_is_refused() {
    let statuses = [
        "300 Multiple Choices",
        "302 Found",
        "304 Not Modified",
        "404 Not Found",
        "500 Internal Server Error",
    ];
    for status in statuses {
        // An image all the same, and no `Location`.
        let reply = Reply::Once([&head(status, ""), PNG].concat());
        let server = Server::start([("/a.png", reply)]).await;
        let refused = server.fetch("https://images.test/a.png").await;
        assert_eq!(refused, Err("http_status"), "{status}");
    }
}

#[tokio::test]
async fn an_image_holds_five_megabytes_at_most() {
    assert_eq!(MAX_BYTES, 5_000_000);
    let (most, more) = (png_of(5_000_000), png_of(5_000_001));
    let server = Server::start([
        ("/most", image(&most)),
        ("/most-unannounced", unannounced(&most)),
        ("/more", image(&more)),
        ("/more-unannounced", unannounced(&more)),
    ])
    .await;
    for path in ["/most", "/most-unannounced"] {
        let fetched = server.fetch(&format!("https://images.test{path}")).await;
        assert_eq!(fetched.map(|image| image.bytes.len()), Ok(5_000_000));
    }
    for path in ["/more", "/more-unannounced"] {
        let refused = server.fetch(&format!("https://images.test{path}")).await;
        assert_eq!(refused, Err("too_large"), "{path}");
    }
}

/// A PNG of these dimensions, as far as its header tells.
fn png_sized(width: u32, height: u32) -> Vec<u8> {
    [&PNG[..16], &width.to_be_bytes(), &height.to_be_bytes()].concat()
}

/// A few kilobytes can hold more pixels than a page can draw.
#[tokio::test]
async fn an_image_holds_fifty_million_pixels_at_most() {
    let server = Server::start([
        ("/most", image(&png_sized(10_000, 5_000))),
        ("/more", image(&png_sized(50_000_001, 1))),
        ("/largest", image(&png_sized(u32::MAX, u32::MAX))),
        ("/empty", image(&png_sized(0, 5))),
        ("/unreadable", image(&PNG[..20])),
    ])
    .await;
    let most = server.fetch("https://images.test/most").await.unwrap();
    assert_eq!(most.size.pixels(), 50_000_000);
    for path in ["/more", "/largest", "/empty", "/unreadable"] {
        let refused = server.fetch(&format!("https://images.test{path}")).await;
        assert_eq!(refused, Err("pixels_refused"), "{path}");
    }
}

#[tokio::test]
async fn an_announced_size_is_refused_before_the_body() {
    // The body never comes: reading it would end as `too_slow`.
    let head = head("200 OK", "Content-Length: 5000001\r\n");
    let server = Server::start([(
        "/a.png",
        Reply::Endless(head, Vec::new(), Duration::from_secs(60)),
    )])
    .await;
    let delays = Delays {
        total: Duration::from_secs(5),
        ..PATIENT
    };
    let refused = server
        .fetcher(names(), delays)
        .fetch("https://images.test/a.png")
        .await;
    assert_eq!(refused.unwrap_err().0, "too_large");
}

#[tokio::test]
async fn a_body_without_an_end_is_refused() {
    let endless = |headers, chunk| Reply::Endless(head("200 OK", headers), chunk, Duration::ZERO);
    let server = Server::start([
        ("/plain", endless("", png_of(100_000))),
        (
            "/chunked",
            endless(
                "Transfer-Encoding: chunked\r\n",
                [b"186a0\r\n", &png_of(100_000)[..], b"\r\n"].concat(),
            ),
        ),
    ])
    .await;
    for path in ["/plain", "/chunked"] {
        let refused = server.fetch(&format!("https://images.test{path}")).await;
        assert_eq!(refused, Err("too_large"), "{path}");
    }
}

/// Most senders speak it.
#[tokio::test]
async fn http2_gives_an_image_and_refuses_a_body_without_an_end() {
    let server = Server::start_http2().await;
    let fetched = server.fetch("https://images.test/a.png").await.unwrap();
    assert_eq!(fetched.bytes, PNG);
    let refused = server.fetch("https://images.test/endless").await;
    assert_eq!(refused, Err("too_large"));
    let headers = "accept user-agent";
    assert_eq!(
        server.requests(),
        [format!("/a.png {headers}"), format!("/endless {headers}")]
    );
}

#[tokio::test]
async fn a_body_stops_at_the_size_announced() {
    let announced = format!("Content-Length: {}\r\n", PNG.len());
    let body = png_of(6_000_000);
    let reply = Reply::Once([&head("200 OK", &announced), &body[..]].concat());
    let server = Server::start([("/a.png", reply)]).await;
    let fetched = server.fetch("https://images.test/a.png").await.unwrap();
    assert_eq!(fetched.bytes, PNG);
}

/// Fetches with a short total delay, and checks that it was what ended it.
async fn assert_too_slow(server: &Server, path: &str) {
    let delays = Delays {
        total: Duration::from_millis(500),
        ..PATIENT
    };
    let fetcher = server.fetcher(names(), delays);
    let start = Instant::now();
    let refused = fetcher.fetch(&format!("https://images.test{path}")).await;
    assert_eq!(refused.unwrap_err().0, "too_slow", "{path}");
    assert!(start.elapsed() >= delays.total, "{path}");
    assert!(start.elapsed() < Duration::from_secs(10), "{path}");
}

#[tokio::test]
async fn one_delay_covers_the_answer_the_body_and_the_redirects() {
    let slow = |location| {
        let Reply::Once(bytes) = redirect("302 Found", location) else {
            unreachable!()
        };
        Reply::After(Duration::from_millis(300), bytes)
    };
    let drip = |head| Reply::Endless(head, PNG[..1].to_vec(), Duration::from_millis(50));
    let server = Server::start([
        ("/silent", Reply::Never),
        ("/drip", drip(head("200 OK", "Content-Length: 1000\r\n"))),
        ("/drip-unannounced", drip(head("200 OK", ""))),
        // Each answers in time, not both.
        ("/hop1", slow("/hop2")),
        ("/hop2", slow("/a.png")),
        ("/a.png", image(PNG)),
    ])
    .await;
    tokio::join!(
        assert_too_slow(&server, "/silent"),
        assert_too_slow(&server, "/drip"),
        assert_too_slow(&server, "/drip-unannounced"),
        assert_too_slow(&server, "/hop1"),
    );
}

#[tokio::test]
async fn a_connection_has_its_own_delay() {
    // Accepts the connection, then says nothing.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trusted = Server::start([]).await.certificate;
    let delays = Delays {
        connect: Duration::from_millis(200),
        ..PATIENT
    };
    let fetcher = fetcher(silent.local_addr().unwrap(), &trusted, names(), delays);
    let start = Instant::now();
    let refused = fetcher.fetch("https://images.test/a.png").await;
    assert_eq!(refused.unwrap_err().0, "too_slow");
    assert!(start.elapsed() < Duration::from_secs(10));
}

struct SilentLookup;

#[async_trait]
impl Lookup for SilentLookup {
    async fn addresses(&self, _: &str) -> io::Result<Vec<IpAddr>> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn both_delays_cover_the_wait_for_the_name() {
    let short = Duration::from_millis(200);
    let connect = Delays {
        connect: short,
        ..PATIENT
    };
    let total = Delays {
        total: short,
        ..PATIENT
    };
    for delays in [connect, total] {
        let resolver = PublicResolver::new(Arc::new(SilentLookup));
        let fetcher = HttpRemoteImages::build(resolver, delays, Client::builder()).unwrap();
        let start = Instant::now();
        let refused = fetcher.fetch("https://images.test/a.png").await;
        assert_eq!(refused.unwrap_err().0, "too_slow");
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}

#[tokio::test]
async fn the_seventeenth_request_waits_and_its_wait_does_not_count() {
    assert_eq!(MAX_AT_ONCE, 16);
    let server = Server::start([("/silent", Reply::Never), ("/a.png", image(PNG))]).await;
    let delays = Delays {
        total: Duration::from_secs(4),
        ..PATIENT
    };
    let fetcher = Arc::new(server.fetcher(names(), delays));
    let start = |path: &'static str| {
        let fetcher = fetcher.clone();
        let url = format!("https://images.test{path}");
        tokio::spawn(async move { fetcher.fetch(&url).await.map_err(|e| e.0) })
    };
    // Two rounds that each last the whole delay: a wait that counted would
    // leave nothing to the last one.
    let silent: Vec<_> = (0..32).map(|_| start("/silent")).collect();
    tokio::task::yield_now().await;
    let last = start("/a.png");
    while server.requests().len() < 16 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.requests().len(), 16);
    for fetch in silent {
        assert_eq!(fetch.await.unwrap(), Err("too_slow"));
    }
    assert!(last.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_request_says_nothing_of_the_mail_the_device_or_the_project() {
    let server = Server::start([
        ("/r?id=1", redirect("302 Found", "https://other.test/a.png")),
        ("/a.png", image(PNG)),
    ])
    .await;
    let fetched = server.fetch("https://images.test/r?id=1#part").await;
    assert!(fetched.is_ok());
    let expected = |path: &str, host: &str| {
        format!(
            "GET {path} HTTP/1.1\r\naccept: */*\r\n\
             user-agent: Mozilla/5.0 (compatible; ImageProxy)\r\nhost: {host}\r\n\r\n"
        )
    };
    // No cookie either, though the redirect set one.
    assert_eq!(
        server.requests(),
        [
            expected("/r?id=1", "images.test"),
            expected("/a.png", "other.test"),
        ]
    );
}

/// The environment cannot be changed inside a test: it runs itself again.
#[tokio::test]
async fn the_proxy_of_the_environment_is_ignored() {
    const NAME: &str = "tests::the_proxy_of_the_environment_is_ignored";
    const AGAIN: &str = "REMOTE_IMAGES_TEST_WITH_PROXY";
    if std::env::var_os(AGAIN).is_none() {
        let mut test = Command::new(std::env::current_exe().unwrap());
        test.args(["--exact", NAME]).env(AGAIN, "1");
        for name in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
            // Nothing listens there: going through it fails.
            test.env(name, "http://127.0.0.1:1");
        }
        test.env_remove("NO_PROXY").env_remove("no_proxy");
        let output = test.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(text.contains("1 passed"), "{text}");
        return;
    }
    let server = Server::start([("/a.png", image(PNG))]).await;
    assert!(server.fetch("https://images.test/a.png").await.is_ok());
}

#[tokio::test]
async fn an_untrusted_certificate_is_refused() {
    let server = Server::start([("/a.png", image(PNG))]).await;
    let other = Server::start([]).await.certificate;
    let fetcher = fetcher(server.address, &other, names(), PATIENT);
    let refused = fetcher.fetch("https://images.test/a.png").await;
    assert_eq!(refused.unwrap_err().0, "unreachable");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_server_that_refuses_or_leaves_is_unreachable() {
    let cut = Reply::Once([&head("200 OK", "Content-Length: 1000\r\n"), PNG].concat());
    let server = Server::start([("/cut", cut)]).await;
    let refused = server.fetch("https://images.test/cut").await;
    assert_eq!(refused, Err("unreachable"));

    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = closed.local_addr().unwrap();
    drop(closed);
    let fetcher = fetcher(address, &server.certificate, names(), PATIENT);
    let refused = fetcher.fetch("https://images.test/a.png").await;
    assert_eq!(refused.unwrap_err().0, "unreachable");
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn neither_a_log_nor_an_error_holds_the_address() {
    let logs = Buffer::default();
    let writer = logs.clone();
    // For the whole process, `log` records included: the HTTP client also
    // works in tasks of its own.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .init();
    let names = Names::new([
        ("secret-ok.test", &[&[PUBLIC]]),
        ("secret-private.test", &[&["10.0.0.1"]]),
    ]);
    let server = Server::start([("/secret-path?secret", image(PNG))]).await;
    let fetcher = server.fetcher(names, PATIENT);
    let addresses = [
        // Refused by the certificate, which does not hold this name.
        "https://secret-ok.test/secret-path",
        "https://secret-private.test/secret-path",
        "https://secret-unknown.test/secret-path",
        "http://secret-ok.test/secret-path",
        "https://10.0.0.1/secret-path",
        "https://secret-ok.test:x/secret-path",
    ];
    for address in addresses {
        let error = fetcher.fetch(address).await.unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("secret"), "{shown}");
    }
    let fetched = server.fetch("https://images.test/secret-path?secret").await;
    assert!(fetched.is_ok());
    tracing::info!("the logs are kept");
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("the logs are kept"));
    let leaks: Vec<_> = logs
        .lines()
        .filter(|line| line.contains("secret"))
        .collect();
    assert!(leaks.is_empty(), "{leaks:#?}");
}
