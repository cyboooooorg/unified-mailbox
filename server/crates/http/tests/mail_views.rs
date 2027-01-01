mod common;

use std::time::Duration;

use chrono::TimeDelta;
use common::{
    HtmlMailbox, assert_refused, harness, headers, html_mailbox, json, pair, send, send_auth,
    send_with, text,
};
use domain::{AttachmentId, EmailAddress, ImageKind, ImageSize};
use http_body_util::BodyExt;
use ports::{InlineImage, MailProviderError, RemoteImage};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
async fn a_view_gives_its_document_and_the_links() {
    let m = html_mailbox().await;
    let res = m.open().await;
    assert_eq!(res.status(), 200);
    let body = json(res).await;
    let url = body["document"]["url"].as_str().unwrap();
    let token = url.strip_prefix("/api/v1/mail-views/document?t=").unwrap();
    assert_eq!(token.len(), 43);
    assert_eq!(
        body,
        json!({
            "document": {
                "url": url,
                "url_with_images": format!("{url}&images=1"),
                "expires_at": "2026-01-01T00:10:00Z",
            },
            "load_images": false,
            "remote_images": 1,
            "shown_images": [],
            "links": [{"text": "you", "url": "https://real.test/a"}],
            "truncated": false,
        })
    );
}

#[tokio::test]
async fn a_mail_without_html_has_no_document() {
    let m = html_mailbox().await;
    m.provider.clear_html("m1");
    let res = m.open().await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        json(res).await,
        json!({
            "document": null,
            "load_images": false,
            "remote_images": 0,
            "shown_images": [],
            "links": [],
            "truncated": false,
        })
    );
}

/// Those left out are then files of the list.
#[tokio::test]
async fn the_view_names_the_files_its_document_shows() {
    let m = html_mailbox().await;
    let image = |file: &str, bytes: &[u8]| InlineImage {
        content_id: file.to_owned(),
        file: AttachmentId::new(file).ok(),
        kind: ImageKind::Png,
        bytes: bytes.to_vec(),
    };
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01";
    let images = vec![image("1.2", png), image("1.3", b"ftypheic")];
    let html = "<img src='cid:1.2'><img src='cid:1.3'>";
    m.provider.set_html_with_images("m1", html, images);
    assert_eq!(json(m.open().await).await["shown_images"], json!(["1.2"]));
    // The same view, asked for again.
    assert_eq!(json(m.open().await).await["shown_images"], json!(["1.2"]));
}

#[tokio::test]
async fn a_mail_without_remote_images_has_no_document_with_them() {
    let m = html_mailbox().await;
    m.provider.set_html("m1", &format!("<img src='{PNG_URI}'>"));
    let body = json(m.open().await).await;
    assert_eq!(body["document"]["url_with_images"], json!(null));
    assert_eq!(body["remote_images"], 0);
}

#[tokio::test]
async fn images_load_at_once_when_the_sender_is_trusted_and_authenticated() {
    let m = html_mailbox().await;
    let bearer = format!("Bearer {}", m.token);
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    let body = json!({"pattern": "shop.example"}).to_string();
    let uri = "/api/v1/trusted-senders";
    let res = send_with(&m.h.router, "POST", uri, &headers, body).await;
    assert!(res.status().is_success(), "{}", res.status());
    for authenticated in [false, true] {
        m.h.mail_queries.edit_detail(m.id, |detail| {
            detail.mail.sender = Some(EmailAddress::parse("a@shop.example").unwrap());
            detail.authenticated = authenticated;
        });
        assert_eq!(json(m.open().await).await["load_images"], authenticated);
    }
}

/// The whole list: a header added or changed is a decision to take here.
#[tokio::test]
async fn the_document_has_the_headers_of_the_design() {
    let m = html_mailbox().await;
    // No bearer token: an iframe sends none.
    let res = m.get(&m.url().await).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        headers(&res),
        [
            ("cache-control", "no-store"),
            (
                "content-security-policy",
                "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; \
                 base-uri 'none'; form-action 'none'; frame-ancestors 'self'; \
                 sandbox allow-same-origin"
            ),
            ("content-type", "text/html; charset=utf-8"),
            ("cross-origin-resource-policy", "same-origin"),
            ("referrer-policy", "no-referrer"),
            ("x-content-type-options", "nosniff"),
        ]
    );
}

/// `allow-same-origin` with `allow-scripts` would let the mail act as the
/// app, and a remote source would let it reach its sender. A `data:` one
/// would let it draw an SVG, which can freeze the app.
#[tokio::test]
async fn the_policy_never_allows_a_script_nor_a_remote_source() {
    let m = html_mailbox().await;
    let url = m.url().await;
    let res = m.get(&url).await;
    let policy = res.headers()["content-security-policy"].to_str().unwrap();
    for banned in [
        "allow-scripts",
        "script-src",
        "https:",
        "http:",
        "data:",
        "*",
    ] {
        assert!(!policy.contains(banned), "{banned} in {policy}");
    }
    // The same headers with the remote images.
    let with_images = m.get(&format!("{url}&images=1")).await;
    assert_eq!(headers(&with_images), headers(&res));
}

#[tokio::test]
async fn the_document_holds_the_sanitized_mail_between_our_tags() {
    let m = html_mailbox().await;
    let html = text(m.get(&m.url().await).await).await;
    let (head, body) = html.split_once("<body>").unwrap();
    assert!(head.starts_with("<!doctype html><html><head><meta charset=\"utf-8\"><style>"));
    // Ours: the mail stays on white, its images no wider than the page.
    for rule in [
        "html{background:#fff;color-scheme:only light}",
        "img{max-width:100%",
    ] {
        assert!(head.contains(rule), "{rule} not in {head}");
    }
    assert_eq!(
        body,
        "<p>Hello <a title=\"https://real.test/a\">you</a></p><img alt=\"Sale\"></body></html>"
    );
}

#[tokio::test]
async fn every_refusal_of_a_document_is_the_same() {
    let m = html_mailbox().await;
    let url = m.url().await;
    let token = url.split_once("t=").unwrap().1;
    let path = "/api/v1/mail-views/document";
    for query in [
        String::new(),
        "?".to_owned(),
        "?t=".to_owned(),
        "?t=unknown".to_owned(),
        format!("?t={token}&t={token}"),
        format!("?T={token}"),
        format!("?t={token}x"),
    ] {
        assert_refused(m.get(&format!("{path}{query}")).await, &query).await;
    }

    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = true);
    assert_refused(m.get(&url).await, "phishing").await;
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = false);
    assert_eq!(m.get(&url).await.status(), 200);

    m.h.clock.advance(TimeDelta::minutes(10));
    assert_refused(m.get(&url).await, "expired").await;
}

#[tokio::test]
async fn a_revoked_device_loses_its_views() {
    let m = html_mailbox().await;
    let (laptop, token) = pair(&m.h, "Laptop").await;
    let uri = format!("/api/v1/mails/{}/view", m.id.get());
    let body = json(send_auth(&m.h.router, "POST", &uri, &token).await).await;
    let url = body["document"]["url"].as_str().unwrap();
    assert_eq!(m.get(url).await.status(), 200);
    let uri = format!("/api/v1/devices/{laptop}");
    let res = send_auth(&m.h.router, "DELETE", &uri, &m.token).await;
    assert_eq!(res.status(), 204);
    assert_refused(m.get(url).await, "revoked").await;
    assert_refused(m.get(&image(url, "0")).await, "image, revoked").await;
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01invented";
/// A `data:` address of `PNG`.
const PNG_URI: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABaW52ZW50ZWQ=";

/// The address of image `n` of the view whose document is at `url`.
fn image(url: &str, n: &str) -> String {
    let token = url.split_once("t=").unwrap().1;
    format!("/api/v1/mail-views/image?t={token}&n={n}")
}

/// A mail with a remote image, number 0, and one it holds, number 1.
async fn with_images() -> HtmlMailbox {
    let m = html_mailbox().await;
    let html = format!("<img src='https://host.test/x.png'><img src='{PNG_URI}'>");
    m.provider.set_html("m1", &html);
    m
}

#[tokio::test]
async fn an_image_of_the_mail_has_the_address_its_document_names() {
    let m = with_images().await;
    let url = m.url().await;
    let html = text(m.get(&url).await).await;
    let address = image(&url, "1");
    let escaped = address.replace('&', "&amp;");
    assert!(
        html.contains(&format!("<body><img><img src=\"{escaped}\"></body>")),
        "{html}"
    );

    // No bearer token either.
    let res = m.get(&address).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        headers(&res),
        [
            ("cache-control", "no-store"),
            ("content-security-policy", "default-src 'none'; sandbox"),
            ("content-type", "image/png"),
            ("cross-origin-resource-policy", "same-origin"),
            ("referrer-policy", "no-referrer"),
            ("x-content-type-options", "nosniff"),
        ]
    );
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(bytes, PNG);
}

#[tokio::test]
async fn every_refusal_of_an_image_is_the_one_of_the_document() {
    let m = with_images().await;
    let url = m.url().await;
    // The remote one, one past the end, and what is not a number.
    for n in [
        "0",
        "2",
        "-1",
        "+1",
        "1x",
        "",
        "99999999999999999999999",
        "1&n=1",
    ] {
        assert_refused(m.get(&image(&url, n)).await, n).await;
    }
    let good = image(&url, "1");
    let (path, query) = good.split_once('?').unwrap();
    let (token, number) = query.split_once('&').unwrap();
    for query in [
        "",
        token,
        number,
        "t=unknown&n=1",
        &format!("{token}&{query}"),
    ] {
        assert_refused(m.get(&format!("{path}?{query}")).await, query).await;
    }

    let flag = |on| {
        m.h.mail_queries
            .edit_detail(m.id, |detail| detail.mail.is_phishing = on);
    };
    flag(true);
    assert_refused(m.get(&good).await, "phishing").await;
    flag(false);
    assert_eq!(m.get(&good).await.status(), 200);
    m.h.clock.advance(TimeDelta::minutes(10));
    assert_refused(m.get(&good).await, "expired").await;
}

const REMOTE: &str = "https://host.test/x.png";

fn remote_image(kind: ImageKind, bytes: Vec<u8>, width: u32) -> RemoteImage {
    let size = ImageSize { width, height: 1 };
    RemoteImage { kind, size, bytes }
}

/// `with_images`, whose remote image can be had.
async fn with_remote_image() -> HtmlMailbox {
    let m = with_images().await;
    let bytes = b"GIF89a invented".to_vec();
    let kind = ImageKind::Gif;
    m.h.remote.serve(REMOTE, remote_image(kind, bytes, 1));
    m
}

#[tokio::test]
async fn the_document_names_its_remote_images_only_when_asked() {
    let m = with_remote_image().await;
    let url = m.url().await;
    let source = |n| format!("<img src=\"{}\">", image(&url, n).replace('&', "&amp;"));
    for query in [
        "",
        "&images=0",
        "&images=",
        "&images=1&images=1",
        "&images=true",
    ] {
        let html = text(m.get(&format!("{url}{query}")).await).await;
        let expected = format!("<body><img>{}</body>", source("1"));
        assert!(html.contains(&expected), "{query}: {html}");
    }
    let html = text(m.get(&format!("{url}&images=1")).await).await;
    let expected = format!("<body>{}{}</body>", source("0"), source("1"));
    assert!(html.contains(&expected), "{html}");
    assert!(!html.contains("host.test"), "{html}");
    // Naming them fetches nothing.
    assert!(m.h.remote.asked().is_empty());
}

#[tokio::test]
async fn a_remote_image_is_fetched_by_the_server_and_sent_like_the_others() {
    let m = with_remote_image().await;
    let res = m.get(&image(&m.url().await, "0")).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        headers(&res),
        [
            ("cache-control", "no-store"),
            ("content-security-policy", "default-src 'none'; sandbox"),
            ("content-type", "image/gif"),
            ("cross-origin-resource-policy", "same-origin"),
            ("referrer-policy", "no-referrer"),
            ("x-content-type-options", "nosniff"),
        ]
    );
    assert_eq!(text(res).await, "GIF89a invented");
    assert_eq!(m.h.remote.asked(), [REMOTE]);
}

#[tokio::test]
async fn nothing_is_fetched_for_a_view_that_is_refused() {
    let m = with_remote_image().await;
    let (laptop, token) = pair(&m.h, "Laptop").await;
    let uri = format!("/api/v1/mails/{}/view", m.id.get());
    let body = json(send_auth(&m.h.router, "POST", &uri, &token).await).await;
    let revoked = image(body["document"]["url"].as_str().unwrap(), "0");
    let uri = format!("/api/v1/devices/{laptop}");
    send_auth(&m.h.router, "DELETE", &uri, &m.token).await;
    assert_refused(m.get(&revoked).await, "revoked").await;

    let address = image(&m.url().await, "0");
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = true);
    assert_refused(m.get(&address).await, "phishing").await;
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = false);
    m.h.clock.advance(TimeDelta::minutes(10));
    assert_refused(m.get(&address).await, "expired").await;
    assert!(m.h.remote.asked().is_empty());
}

#[tokio::test(start_paused = true)]
async fn remote_images_have_twenty_seconds_and_the_others_do_not_count() {
    let m = with_remote_image().await;
    m.h.remote.hang(REMOTE);
    let url = m.url().await;
    let (remote, held) = (image(&url, "0"), image(&url, "1"));
    // One the mail holds does not start the time.
    assert_eq!(m.get(&held).await.status(), 200);
    tokio::time::sleep(Duration::from_secs(60)).await;
    let started = tokio::time::Instant::now();
    assert_refused(m.get(&remote).await, "too slow").await;
    // Tokio's clock counts in milliseconds.
    let waited = started.elapsed().as_millis();
    assert!((20_000..=20_001).contains(&waited), "{waited}");

    let bytes = PNG.to_vec();
    let kind = ImageKind::Png;
    m.h.remote.serve(REMOTE, remote_image(kind, bytes, 1));
    assert_refused(m.get(&remote).await, "too late").await;
    assert_eq!(m.h.remote.asked().len(), 1);
    assert_eq!(m.get(&held).await.status(), 200);
    // The reader opens the mail again: the same view, and time again.
    assert_eq!(m.url().await, url);
    assert_eq!(m.get(&remote).await.status(), 200);
}

/// Waits until `count` requests are at their senders.
async fn at_the_senders(m: &HtmlMailbox, count: usize) {
    let reached = async {
        while m.h.remote.running() != count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let limit = Duration::from_secs(10);
    tokio::time::timeout(limit, reached).await.unwrap();
}

#[tokio::test]
async fn an_image_that_comes_once_its_mail_may_not_show_is_not_given() {
    for revoked in [false, true] {
        let m = with_remote_image().await;
        m.h.remote.hang(REMOTE);
        let (laptop, token) = pair(&m.h, "Laptop").await;
        let uri = format!("/api/v1/mails/{}/view", m.id.get());
        let body = json(send_auth(&m.h.router, "POST", &uri, &token).await).await;
        let address = image(body["document"]["url"].as_str().unwrap(), "0");
        let meanwhile = async {
            at_the_senders(&m, 1).await;
            if revoked {
                let uri = format!("/api/v1/devices/{laptop}");
                send_auth(&m.h.router, "DELETE", &uri, &m.token).await;
            } else {
                m.h.mail_queries
                    .edit_detail(m.id, |detail| detail.mail.is_phishing = true);
            }
            let bytes = PNG.to_vec();
            m.h.remote
                .serve(REMOTE, remote_image(ImageKind::Png, bytes, 1));
            m.h.remote.release(1);
        };
        let (res, ()) = tokio::join!(m.get(&address), meanwhile);
        assert_refused(res, &format!("revoked: {revoked}")).await;
    }
}

/// Three images like `half` come together: two pass, whichever they are, and
/// no more when the reader comes back.
async fn assert_two_pass(half: RemoteImage) {
    let m = html_mailbox().await;
    let addresses = ["a", "b", "c"].map(|n| format!("https://host.test/{n}.png"));
    let html: String = addresses
        .iter()
        .map(|address| format!("<img src='{address}'>"))
        .collect();
    m.provider.set_html("m1", &html);
    let url = m.url().await;
    for address in &addresses {
        m.h.remote.hang(address);
    }
    let meanwhile = async {
        at_the_senders(&m, 3).await;
        for address in &addresses {
            m.h.remote.serve(address, half.clone());
        }
        m.h.remote.release(3);
    };
    let urls = ["0", "1", "2"].map(|n| image(&url, n));
    let (a, b, c, ()) = tokio::join!(m.get(&urls[0]), m.get(&urls[1]), m.get(&urls[2]), meanwhile);
    let first = [a.status(), b.status(), c.status()].map(|status| status.as_u16());
    assert_eq!(first.iter().filter(|status| **status == 200).count(), 2);
    assert_eq!(first.iter().filter(|status| **status == 404).count(), 1);

    // The reader comes back: the time starts again, not the count.
    assert_eq!(m.url().await, url);
    for (address, status) in urls.iter().zip(first) {
        assert_eq!(m.get(address).await.status(), status);
    }
}

#[tokio::test]
async fn the_remote_images_of_a_view_have_a_limit_of_pixels_together() {
    assert_two_pass(remote_image(ImageKind::Png, PNG.to_vec(), 50_000_000)).await;
}

#[tokio::test]
async fn the_remote_images_of_a_view_have_a_limit_of_bytes_together() {
    assert_two_pass(remote_image(ImageKind::Png, vec![0; 15_000_000], 1)).await;
}

#[tokio::test]
async fn an_image_that_comes_once_its_mail_is_flagged_takes_nothing_from_the_totals() {
    let m = html_mailbox().await;
    let addresses = ["https://host.test/a.png", "https://host.test/b.png"];
    let html = addresses.map(|address| format!("<img src='{address}'>"));
    m.provider.set_html("m1", &html.concat());
    m.h.remote.hang(addresses[0]);
    let url = m.url().await;
    let flag = |on| {
        m.h.mail_queries
            .edit_detail(m.id, |detail| detail.mail.is_phishing = on);
    };
    // Each takes all the pixels and all the bytes of a view.
    let whole = remote_image(ImageKind::Png, vec![0; 30_000_000], 100_000_000);
    let meanwhile = async {
        at_the_senders(&m, 1).await;
        flag(true);
        m.h.remote.serve(addresses[0], whole.clone());
        m.h.remote.release(1);
    };
    let (first, second) = (image(&url, "0"), image(&url, "1"));
    let (res, ()) = tokio::join!(m.get(&first), meanwhile);
    assert_refused(res, "flagged").await;
    flag(false);
    m.h.remote.serve(addresses[1], whole.clone());
    assert_eq!(m.get(&second).await.status(), 200);
    assert_refused(m.get(&first).await, "nothing left").await;
}

/// Over a real connection: the browser drops the images of a mail it leaves.
#[tokio::test]
async fn a_client_that_leaves_ends_the_request_to_the_sender() {
    let m = with_remote_image().await;
    m.h.remote.hang(REMOTE);
    let address = image(&m.url().await, "0");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = listener.local_addr().unwrap();
    let router = m.h.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await });
    let mut client = TcpStream::connect(server).await.unwrap();
    let request = format!("GET {address} HTTP/1.1\r\nHost: localhost\r\n\r\n");
    client.write_all(request.as_bytes()).await.unwrap();
    at_the_senders(&m, 1).await;
    drop(client);
    at_the_senders(&m, 0).await;
}

#[tokio::test]
async fn the_view_of_an_account_being_removed_is_gone() {
    let m = with_images().await;
    let url = m.url().await;
    m.h.mail_queries.clear_details();
    assert_refused(m.get(&url).await, "document").await;
    assert_refused(m.get(&image(&url, "1")).await, "image").await;
}

#[tokio::test]
async fn a_storage_error_refuses_the_document_and_fails_the_opening() {
    let m = with_images().await;
    let url = m.url().await;
    m.h.mail_queries.fail_details();
    assert_refused(m.get(&url).await, "document").await;
    assert_refused(m.get(&image(&url, "1")).await, "image").await;
    assert_eq!(m.code(500).await, "internal");
}

#[tokio::test]
async fn a_mail_cut_says_so() {
    let m = html_mailbox().await;
    m.provider.set_html("m1", &"x".repeat(2_000_001));
    assert_eq!(json(m.open().await).await["truncated"], true);
}

/// Each `use` draws the one below ten times: 10^9 shapes froze the app, the
/// iframe sharing its thread. Written with escapes, the address passes any
/// filter that looks for `data:`.
#[tokio::test]
async fn nothing_can_draw_an_svg_hidden_in_a_mail() {
    let m = html_mailbox().await;
    let mut svg = "%3Csvg xmlns=%27http://www.w3.org/2000/svg%27%3E%3Cg id=%27a0%27/%3E".to_owned();
    for level in 1..10 {
        let uses = format!("%3Cuse href=%27%23a{}%27/%3E", level - 1).repeat(10);
        svg += &format!("%3Cg id=%27a{level}%27%3E{uses}%3C/g%3E");
    }
    svg += "%3C/svg%3E";
    let plain = format!("data:image/svg+xml,{svg}");
    let escaped = format!(r"\64 ata:image/svg+xml,{svg}");
    m.provider.set_html(
        "m1",
        &format!(
            "<style>p{{background:url(\"{escaped}\")}}</style>\
             <p style='background:url(\"{escaped}\")'>x</p>\
             <img src=\"{plain}\"><svg><use href='#a9'/></svg>"
        ),
    );
    let res = m.get(&m.url().await).await;
    let policy = res.headers()["content-security-policy"].to_str().unwrap();
    let images = policy.split("; ").find(|rule| rule.starts_with("img-src"));
    assert_eq!(images, Some("img-src 'self'"));
    let html = text(res).await;
    let body = html.split_once("<body>").unwrap().1;
    assert_eq!(
        body,
        "<style>p{background:none}</style><p style=\"background:none\">x</p><img></body></html>"
    );
}

#[tokio::test]
async fn opening_a_view_requires_a_bearer_token() {
    let m = html_mailbox().await;
    let uri = format!("/api/v1/mails/{}/view", m.id.get());
    assert_eq!(send(&m.h.router, "POST", &uri).await.status(), 401);
    // The token of a view is not one.
    let url = m.url().await;
    let view = url.split_once("t=").unwrap().1;
    let res = send_auth(&m.h.router, "POST", &uri, view).await;
    assert_eq!(res.status(), 401);
    let res = send(&m.h.router, "POST", &format!("{uri}?t={view}")).await;
    assert_eq!(res.status(), 401);
}

#[tokio::test]
async fn each_failure_has_its_code() {
    let m = html_mailbox().await;
    m.provider.fail_next(MailProviderError::Unavailable {
        detail: "invented".to_owned(),
        retry_at: None,
    });
    assert_eq!(m.code(503).await, "provider_unavailable");
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.gone = true);
    assert_eq!(m.code(409).await, "mail_missing");
    m.h.mail_queries
        .edit_detail(m.id, |detail| detail.mail.is_phishing = true);
    assert_eq!(m.code(403).await, "formatted_view_refused");

    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for id in ["999", "word"] {
        let uri = format!("/api/v1/mails/{id}/view");
        let res = send_auth(&h.router, "POST", &uri, &token).await;
        assert_eq!(res.status(), 404, "{id}");
        assert_eq!(json(res).await["error"]["code"], "not_found");
    }
}

#[tokio::test(start_paused = true)]
async fn a_mailbox_that_never_answers_is_unavailable_after_thirty_seconds() {
    let m = html_mailbox().await;
    m.provider.html_hangs();
    let started = tokio::time::Instant::now();
    assert_eq!(m.code(503).await, "provider_unavailable");
    // Tokio's clock counts in milliseconds.
    let waited = started.elapsed().as_millis();
    assert!((30_000..=30_001).contains(&waited), "{waited}");
}
