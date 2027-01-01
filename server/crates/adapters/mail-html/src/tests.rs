use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use domain::{AttachmentId, ImageKind};
use ports::{InlineImage, ViewImage};

use super::*;

/// The start of a PNG, its size left to add.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

fn mail(html: impl Into<String>) -> MailHtml {
    MailHtml {
        html: html.into(),
        images: vec![],
        complete: true,
    }
}

fn clean(html: &str) -> CleanMail {
    sanitize(&mail(html)).unwrap_or_else(|| panic!("nothing left of {html}"))
}

/// The HTML left, `[n]` where the source of image `n` goes.
fn joined(mail: &CleanMail) -> String {
    assert_eq!(mail.pieces.len(), mail.slots.len() + 1);
    let mut html = mail.pieces[0].clone();
    for (slot, piece) in mail.slots.iter().zip(&mail.pieces[1..]) {
        html += &format!("[{slot}]{piece}");
    }
    html
}

fn shown(html: &str) -> String {
    joined(&clean(html))
}

fn links(html: &str) -> Vec<(String, String)> {
    let links = clean(html).links.into_iter();
    links.map(|link| (link.text, link.url)).collect()
}

fn link(text: &str, url: &str) -> (String, String) {
    (text.to_owned(), url.to_owned())
}

/// A PNG of `size` bytes, 24 at least, and one pixel, as far as its header
/// tells.
fn png(size: usize) -> Vec<u8> {
    let mut bytes = png_of(1, 1);
    bytes.resize(size, 0);
    bytes
}

fn png_of(width: u32, height: u32) -> Vec<u8> {
    [PNG, &width.to_be_bytes(), &height.to_be_bytes()].concat()
}

fn data_uri(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

fn inline(id: &str, bytes: Vec<u8>) -> InlineImage {
    InlineImage {
        content_id: id.to_owned(),
        file: AttachmentId::new(format!("file of {id}")).ok(),
        kind: ImageKind::Png,
        bytes,
    }
}

fn remote(url: &str) -> ViewImage {
    ViewImage::Remote {
        url: url.to_owned(),
    }
}

/// The cases of Mailbot's `tests/test_html_sanitizer.py`, in its order.
mod mailbot {
    use super::*;

    /// `html` followed by a text, without any of `banned`, in any case.
    fn loses(html: &str, banned: &[&str]) {
        let left = shown(&format!("{html}<p>Kept text</p>"));
        assert!(left.contains("<p>Kept text</p>"), "{left}");
        for word in banned {
            let found = left.to_lowercase().contains(&word.to_lowercase());
            assert!(!found, "{word} in {left}");
        }
    }

    #[test]
    fn a_redirection_and_a_base_go() {
        loses(
            r#"<html><head><meta http-equiv="refresh" content="0;url=https://evil.example">
               <base href="https://evil.example/"></head><body>"#,
            &["<meta", "http-equiv", "<base", "evil.example"],
        );
    }

    #[test]
    fn a_script_goes_with_its_content() {
        loses("<script>alert(1)</script>", &["<script", "alert"]);
    }

    #[test]
    fn the_title_of_the_page_goes_with_its_content() {
        loses("<head><title>Page title</title></head>", &["page title"]);
    }

    #[test]
    fn event_handlers_go() {
        loses(
            r#"<body onload="alert(2)"><img src="https://ex.example/p.png" onerror="alert(3)">"#,
            &["onload", "onerror", "alert"],
        );
    }

    #[test]
    fn a_srcset_goes() {
        loses(
            r#"<img src="https://ex.example/p.png" srcset="https://evil.example/a.png 2x">"#,
            &["srcset", "evil.example"],
        );
    }

    #[test]
    fn a_javascript_link_keeps_its_text_only() {
        let html = r#"<a href="javascript:alert(4)">click</a>"#;
        assert_eq!(shown(html), "<a>click</a>");
        assert_eq!(links(html), []);
    }

    #[test]
    fn a_link_cannot_be_clicked_and_shows_its_address() {
        assert_eq!(
            shown(r#"<a href="https://site.example/track?id=1">link</a>"#),
            r#"<a title="https://site.example/track?id=1">link</a>"#
        );
    }

    #[test]
    fn frames_and_embedded_objects_go() {
        loses(
            r#"<iframe src="https://evil.example"></iframe><object data="x.swf"></object>
               <embed src="x">"#,
            &["<iframe", "<object", "<embed", "evil.example"],
        );
    }

    /// `frame` has no end tag: what follows it stays.
    #[test]
    fn an_applet_and_a_frameset_go_with_their_content() {
        loses("<applet code=x>hidden</applet>", &["applet", "hidden"]);
        loses(
            "<frameset cols=50%><frame src='https://evil.example'>\
             <noframes><p>hidden</p></noframes></frameset><frame src=x>",
            &["<frame", "noframes", "hidden", "evil.example"],
        );
    }

    #[test]
    fn a_template_a_sound_and_a_film_go_with_their_content() {
        for tag in ["template", "audio", "video"] {
            loses(
                &format!("<{tag} src='https://evil.example'><p>hidden</p></{tag}>"),
                &[tag, "hidden", "evil.example"],
            );
        }
    }

    #[test]
    fn a_form_goes() {
        loses(
            r#"<form action="https://evil.example"><input name="pw">
               <button formaction="https://evil.example">ok</button></form>"#,
            &["<form", "<input", "<button", "formaction", "evil.example"],
        );
    }

    #[test]
    fn svg_and_math_go_with_their_content() {
        loses(
            "<svg><script>alert(5)</script></svg><math><mi>hidden</mi></math>",
            &["<svg", "<math", "alert", "hidden"],
        );
    }

    #[test]
    fn an_image_that_is_not_one_has_no_source() {
        loses(
            r#"<img src="javascript:alert(6)">
               <img src="data:text/html;base64,PHNjcmlwdD4=">"#,
            &["src", "javascript", "data:"],
        );
    }

    /// Mailbot drops the whole attribute. Here CSS is kept: no browser runs
    /// it, and the policy stops what it loads.
    #[test]
    fn a_block_with_a_script_in_its_css_keeps_its_text() {
        let left = shown(r#"<div style="background:url(javascript:alert(7))">text</div>"#);
        assert!(left.ends_with(">text</div>"), "{left}");
    }

    #[test]
    fn a_style_sheet_stays() {
        assert_eq!(
            shown("<style>p { color: red }</style><style></style><p>a</p>"),
            "<style>p { color: red }</style><style></style><p>a</p>"
        );
    }

    #[test]
    fn a_remote_image_is_kept_apart() {
        let mail = clean(r#"<img src="https://ex.example/p.png">"#);
        assert_eq!(mail.images, [remote("https://ex.example/p.png")]);
        assert_eq!(joined(&mail), "<img[0]>");
    }
}

mod links {
    use super::*;

    #[test]
    fn the_title_of_the_mail_never_survives() {
        assert_eq!(
            shown(
                r#"<a href="https://real.test/" title="https://bank.test/">x</a><p title="y">z</p>"#
            ),
            r#"<a title="https://real.test/">x</a><p>z</p>"#
        );
    }

    #[test]
    fn a_host_shows_in_ascii() {
        let html = "<a href='https://exämple.test/'>x</a>";
        assert_eq!(links(html), [link("x", "https://xn--exmple-cua.test/")]);
        assert!(shown(html).contains(r#"title="https://xn--exmple-cua.test/""#));
    }

    #[test]
    fn only_web_and_mail_addresses_are_links() {
        for href in [
            "javascript:alert(1)",
            "java\nscript:alert(1)",
            "data:text/html,x",
            "/api/v1/mails",
            "//host.test/x",
            "x.html",
            "#top",
            "ftp://host.test/",
            "cid:a",
            "",
        ] {
            let html = format!("<a href='{href}'>x</a>");
            assert_eq!(shown(&html), "<a>x</a>", "{href}");
            assert_eq!(links(&html), [], "{href}");
        }
        for (href, url) in [
            ("HTTP://host.test", "http://host.test/"),
            (
                " https://host.test/a?b=1&amp;c=2 ",
                "https://host.test/a?b=1&c=2",
            ),
            ("MailTo:ann@example.test", "mailto:ann@example.test"),
        ] {
            assert_eq!(links(&format!("<a href='{href}'>x</a>")), [link("x", url)]);
        }
    }

    #[test]
    fn an_address_cannot_leave_its_title() {
        let html = r#"<a href='mailto:a"onclick="b<c>&amp;quot;'>x</a>"#;
        let left = shown(html);
        assert_eq!(left.matches('"').count(), 2, "{left}");
        assert_eq!(left.matches('<').count(), 2, "{left}");
        assert!(left.contains("&amp;quot;"), "{left}");
    }

    #[test]
    fn the_text_of_a_link_is_plain() {
        for (inside, text) in [
            ("l<b>i</b>nk", "link"),
            ("  two \n\t  words&nbsp; ", "two words"),
            ("<div>one</div><div>two</div>a<br>b", "one two a b"),
            ("a &amp;lt; b &lt;i&gt;", "a &lt; b <i>"),
            (
                "<img src='http://x.test/' alt='Our &quot;shop&quot;'>",
                "Our \"shop\"",
            ),
            ("<style>p{}</style>", ""),
        ] {
            let html = format!("<a href='https://a.test/'>{inside}</a>.");
            assert_eq!(links(&html), [link(text, "https://a.test/")], "{inside}");
        }
    }

    /// Taking the images out of the text never changes what is shown.
    #[test]
    fn an_address_that_holds_a_data_image_shows_whole() {
        let hidden = "data:image/png;base64,QUJD/evil/login";
        for url in [
            format!("https://shop.test/r?u={hidden}"),
            format!("https://shop.test/r?src={hidden}"),
        ] {
            // Beside an image taken out.
            let image = data_uri("image/png", &png(24));
            let html = format!("<img src='{image}'><a href='{url}'>src={hidden}</a>");
            assert_eq!(links(&html), [link(&format!("src={hidden}"), &url)]);
            let left = shown(&html);
            assert!(left.contains(&format!("title=\"{url}\"")), "{left}");
            assert!(left.contains(&format!(">src={hidden}<")), "{left}");
        }
    }

    #[test]
    fn a_link_inside_another_keeps_its_own_text() {
        assert_eq!(
            links(
                "<a href='https://a.test/'>a<table><tr><td>\
                 <a href='https://b.test/'>b</a></table>c</a>d"
            )[..2],
            [link("a c", "https://a.test/"), link("b", "https://b.test/")]
        );
    }

    #[test]
    fn the_same_link_is_listed_once() {
        let one = "<a href='https://a.test/'>x</a>";
        let other_text = "<a href='https://a.test/'>y</a>";
        let other_url = "<a href='https://b.test/'>x</a>";
        assert_eq!(
            links(&format!("{one}{other_text}{one}{other_url}{one}")),
            [
                link("x", "https://a.test/"),
                link("y", "https://a.test/"),
                link("x", "https://b.test/")
            ]
        );
    }

    #[test]
    fn two_hundred_links_are_listed() {
        let html = |count| -> String {
            (0..count)
                .map(|n| format!("<a href='https://a.test/{n}'>x</a>"))
                .collect()
        };
        assert_eq!(links(&html(200)).len(), 200);
        let listed = links(&html(201));
        assert_eq!(listed.len(), 200);
        assert_eq!(listed[199].1, "https://a.test/199");
    }
}

mod images {
    use super::*;

    fn uri(size: usize) -> String {
        data_uri("image/png", &png(size))
    }

    /// The mail with these inline images.
    fn view(html: &str, images: Vec<InlineImage>) -> CleanMail {
        let mail = MailHtml {
            images,
            ..mail(html)
        };
        sanitize(&mail).unwrap()
    }

    fn kept(bytes: Vec<u8>) -> ViewImage {
        ViewImage::Inline {
            kind: ImageKind::Png,
            bytes,
        }
    }

    #[test]
    fn a_cid_image_is_kept_apart_from_the_text() {
        for src in ["cid:logo@x", "CID:logo@x", "cid:logo%40x", " cid:logo@x "] {
            let html = format!("<img src='{src}' alt=a>");
            let view = view(&html, vec![inline("logo@x", png(24))]);
            assert_eq!(view.pieces, [r#"<img alt="a""#, ">"], "{src}");
            assert_eq!(view.slots, [0], "{src}");
            assert_eq!(view.images, [kept(png(24))], "{src}");
        }
    }

    #[test]
    fn an_unknown_cid_leaves_its_alt() {
        let view = view("<img src='cid:other' alt=a>", vec![inline("x", png(24))]);
        assert_eq!(view.pieces, [r#"<img alt="a">"#]);
        assert!(view.images.is_empty());
    }

    #[test]
    fn a_data_image_is_told_by_its_bytes() {
        // The type is the one found, whatever is declared.
        for mime in ["image/png", "image/x-odd"] {
            let mail = clean(&format!("<img src='{}'>", data_uri(mime, &png(24))));
            assert_eq!(joined(&mail), "<img[0]>", "{mime}");
            assert_eq!(mail.images, [kept(png(24))], "{mime}");
        }
        for uri in [
            data_uri("image/svg+xml", b"<svg onload='x'/>"),
            data_uri("image/png", b"<svg onload='x'/>"),
            "data:image/svg+xml,%3Csvg/%3E".to_owned(),
            "data:image/png;base64,".to_owned(),
        ] {
            let mail = clean(&format!("<img src='{uri}' alt=a>"));
            assert_eq!(joined(&mail), r#"<img alt="a">"#, "{uri}");
            assert!(mail.images.is_empty(), "{uri}");
        }
    }

    #[test]
    fn a_placeholder_the_mail_writes_gives_nothing_more() {
        for src in ["data:um,0", "data:um,7", "data:um,"] {
            let html = format!("<img src='{src}' alt=a>");
            assert_eq!(shown(&html), r#"<img alt="a">"#, "{src}");
        }
        for forged in ["<img src='data:um,0x' alt=a>", "<p>data:um,0</p>"] {
            let mail = clean(&format!("<img src='{}'>{forged}", uri(24)));
            assert_eq!(mail.slots, [0], "{forged}");
            assert_eq!(mail.images, [kept(png(24))], "{forged}");
        }
        assert_eq!(shown("<p>data:um,0</p>"), "<p>data:um,0</p>");
    }

    #[test]
    fn one_image_has_a_limit() {
        for (size, count) in [(3_000_000, 1), (3_000_001, 0)] {
            let data = clean(&format!("<img src='{}' alt=a>", uri(size)));
            assert_eq!(data.images.len(), count, "data: {size}");
            let cid = view("<img src='cid:x' alt=a>", vec![inline("x", png(size))]);
            assert_eq!(cid.images.len(), count, "cid: {size}");
        }
    }

    /// Both kinds together, one used twice counted once.
    #[test]
    fn the_images_of_a_mail_have_a_limit_together() {
        for (last, slots) in [(2_000_000, 5), (2_000_001, 4)] {
            let html = format!(
                "<img src='cid:x'><img src='{}'><img src='{}'><img src='cid:x'><img src='{}'>",
                uri(2_000_002),
                uri(1_999_998),
                uri(last)
            );
            let view = view(&html, vec![inline("x", png(2_000_000))]);
            assert_eq!(view.slots.len(), slots, "{last}");
        }
    }

    fn sized(width: u32, height: u32) -> String {
        let uri = data_uri("image/png", &png_of(width, height));
        format!("<img src='{uri}' alt=a>")
    }

    /// A few kilobytes can hold more pixels than a page can draw.
    #[test]
    fn one_image_has_a_limit_of_pixels() {
        for (width, height, count) in [
            (50_000, 1_000, 1),
            (1_000, 50_001, 0),
            (u32::MAX, u32::MAX, 0),
            (0, 10, 0),
            (10, 0, 0),
        ] {
            let mail = clean(&sized(width, height));
            assert_eq!(mail.images.len(), count, "{width}x{height}");
        }
        // Its size cannot be read.
        let cut = data_uri("image/png", &png_of(1, 1)[..20]);
        assert!(clean(&format!("<img src='{cut}' alt=a>")).images.is_empty());
    }

    #[test]
    fn the_images_of_a_mail_have_a_limit_of_pixels_together() {
        let (half, rest) = (sized(5_000, 10_000), sized(49_999_999, 1));
        let html = format!("{half}{rest}{half}{}{}", sized(1, 2), sized(1, 1));
        let mail = clean(&html);
        // One used twice counts once; the one that passes the limit is left
        // out, not those after it.
        assert_eq!(mail.slots, [0, 1, 0, 2]);
        assert_eq!(mail.images[2], kept(png_of(1, 1)));
    }

    #[test]
    fn the_same_image_is_kept_once_whatever_its_source() {
        let one = format!("<img src='{}'>", uri(24));
        let html = format!("<img src='cid:x'><img src='cid:y'>{one}{one}<img src='cid:x'>");
        let view = view(&html, vec![inline("x", png(24)), inline("y", png(24))]);
        assert_eq!(view.images, [kept(png(24))]);
        assert_eq!(view.slots, [0; 5]);
    }

    #[test]
    fn a_hundred_inline_images_are_kept_beside_the_remote_ones() {
        let html: String = (0..101)
            .map(|n| format!("<img src='{}'>", uri(24 + n)))
            .collect();
        let mail = clean(&format!("{html}<img src='https://a.test/'>"));
        assert_eq!(mail.images.len(), 101);
        assert_eq!(mail.slots.len(), 101);
        assert!(matches!(mail.images[100], ViewImage::Remote { .. }));
    }

    /// The files the view of `html` shows, when the mail has these images.
    fn shown_files(html: &str, images: Vec<InlineImage>) -> Vec<String> {
        let files = view(html, images).shown_files.into_iter();
        files.map(|file| file.as_str().to_owned()).collect()
    }

    #[test]
    fn the_view_names_the_files_it_shows() {
        let images = || ["y", "x", "z"].map(|id| inline(id, png(24))).to_vec();
        // In the order of the mail; the same bytes are still two files.
        let html = "<img src='cid:x'><img src='cid:y'><img src='cid:x'>";
        assert_eq!(shown_files(html, images()), ["file of y", "file of x"]);
        assert!(shown_files("<p>a</p>", images()).is_empty());
        // One the style hides has its place all the same.
        let hidden = "<p>a</p><img style='display:none' src='cid:x'>";
        assert_eq!(shown_files(hidden, images()), ["file of x"]);
        let mut unnamed = inline("x", png(24));
        unnamed.file = None;
        assert!(shown_files("<img src='cid:x'>", vec![unnamed]).is_empty());
    }

    #[test]
    fn a_file_the_view_does_not_show_is_not_named() {
        for html in [
            "<a href='cid:x'>see</a>",
            "<p style='background:url(cid:x)'>a</p>",
            "<table background='cid:x'><tr><td>a</td></tr></table>",
            "<p>cid:x</p>",
        ] {
            let files = shown_files(html, vec![inline("x", png(24))]);
            assert!(files.is_empty(), "{html}");
        }
        let html = "<p>a</p><img src='cid:x'>";
        for bytes in [png_of(10_000, 5_001), png(3_000_001), b"ftypheic".to_vec()] {
            assert!(shown_files(html, vec![inline("x", bytes)]).is_empty());
        }
        let past_the_cut = format!("<p>{}</p><img src='cid:x'>", "a".repeat(CHARS_MAX));
        assert!(shown_files(&past_the_cut, vec![inline("x", png(24))]).is_empty());
        // The images written in the text take the place of the last one.
        let [a, b, c] = [3_000_000, 2_999_999, 2_000_001].map(uri);
        let html = format!("<img src='{a}'><img src='{b}'><img src='{c}'><img src='cid:x'>");
        assert!(shown_files(&html, vec![inline("x", png(24))]).is_empty());
    }

    /// The first pass gives up for the text, the second reads the images
    /// where they are.
    #[test]
    fn an_image_beside_a_text_that_looks_like_one_still_shows() {
        let html = format!("<img src='{}'><p>src={}</p>", uri(24), uri(30));
        let mail = clean(&html);
        assert_eq!(mail.images, [kept(png(24))]);
        assert_eq!(joined(&mail), format!("<img[0]><p>src={}</p>", uri(30)));
    }

    #[test]
    fn a_remote_address_that_holds_a_data_image_is_whole() {
        let url = "https://a.test/?src=data:image/png;base64,QUJD/x";
        assert_eq!(clean(&format!("<img src='{url}'>")).images, [remote(url)]);
    }

    #[test]
    fn what_is_not_https_never_loads_and_leaves_its_alt() {
        for src in [
            "http://host.test/x.png",
            "//host.test/x.png",
            "/api/v1/x",
            "x.png",
            "",
            "ftp://host.test/x.png",
            "blob:https://host.test/x",
        ] {
            let mail = clean(&format!("<img src='{src}' alt=a>"));
            assert_eq!(joined(&mail), r#"<img alt="a">"#, "{src}");
            assert!(mail.images.is_empty(), "{src}");
        }
    }

    #[test]
    fn an_address_used_twice_is_one_image() {
        let mail = clean(
            "<img src='https://a.test/1'><img src='https://a.test/2'>\
             <img src='HTTPS://A.test/1' alt=x>",
        );
        assert_eq!(
            mail.images,
            [remote("https://a.test/1"), remote("https://a.test/2")]
        );
        assert_eq!(mail.slots, [0, 1, 0]);
        assert_eq!(mail.pieces, ["<img", "><img", r#"><img alt="x""#, ">"]);
    }

    #[test]
    fn a_hundred_remote_images_are_kept() {
        let html: String = (0..101)
            .map(|n| format!("<img src='https://a.test/{n}' alt=a>"))
            .collect();
        let mail = clean(&format!("{html}<img src='https://a.test/0'>"));
        assert_eq!(mail.images.len(), 100);
        assert_eq!(mail.images[99], remote("https://a.test/99"));
        // The 101st has no slot; one already known still does.
        assert_eq!(mail.slots.len(), 101);
        assert_eq!(mail.slots[100], 0);
    }

    #[test]
    fn a_mail_cannot_write_the_mark_of_an_image() {
        for forged in [
            "<img um-src='\0 0\0' alt=a>",
            "<p>\0 0\0</p>",
            "<p>&#0;0&#0;</p>",
            "<img alt='\0 0\0'>",
            "<img alt=' um-src=\"&#0;0&#0;\"'>",
            "<style>\0 0\0</style>x",
            "<p class='\0 0\0'>x</p>",
        ] {
            let mail = clean(&format!("{forged}<img src='https://a.test/'>"));
            assert_eq!(mail.slots, [0], "{forged:?}");
            assert_eq!(mail.pieces[1], ">", "{forged:?}");
            assert!(!joined(&mail).contains('\0'));
        }
    }
}

/// `rewrite` alone, on what ammonia should never give it.
#[test]
fn the_last_pass_does_not_rely_on_the_one_before() {
    let html = "<p title='https://bank.test/' href='/x' src='/api/v1/x'>a\0 0\0</p>\
                <img title=b src='//h.test/x'><img um-src=\"\0 0\0\">";
    let mail = rewrite::rewrite(html, &[], &vec![]).unwrap().unwrap();
    assert_eq!(mail.slots, []);
    assert_eq!(mail.pieces, ["<p>a 0</p><img><img um-src=\" 0\">"]);
}

mod limits {
    use super::*;

    #[test]
    fn a_long_mail_is_cut() {
        for (length, truncated) in [(2_000_000, false), (2_000_001, true)] {
            // Two bytes each: characters are counted.
            let mail = clean(&"é".repeat(length));
            assert_eq!(mail.truncated, truncated, "{length}");
            assert_eq!(mail.pieces[0].chars().count(), 2_000_000);
        }
    }

    #[test]
    fn a_mail_its_mailbox_cut_is_truncated() {
        let mail = MailHtml {
            complete: false,
            ..mail("<p>x</p>")
        };
        assert!(sanitize(&mail).unwrap().truncated);
    }

    #[test]
    fn a_cut_in_a_tag_leaves_no_half_of_it() {
        let text = "x".repeat(CHARS_MAX - 10);
        let mail = clean(&format!("{text}<img alt='never closed' src='x'>"));
        assert!(mail.truncated);
        assert_eq!(mail.pieces, [text]);
    }

    #[test]
    fn the_data_images_do_not_count_in_the_length() {
        let uri = data_uri("image/png", &png(1_875_000));
        assert_eq!(uri.len(), 2_500_022);
        let mail = clean(&format!("<img src='{uri}'><p>after</p>"));
        assert!(!mail.truncated);
        assert_eq!(joined(&mail), "<img[0]><p>after</p>");
    }

    #[test]
    fn a_mail_nested_too_deep_shows_nothing() {
        let nested = |levels| format!("{}x", "<div>".repeat(levels));
        assert!(sanitize(&mail(nested(900))).is_some());
        assert_eq!(depth::probe(&nested(1_001)), Err(depth::TooMuch::Depth));
        assert!(sanitize(&mail(nested(1_001))).is_none());
    }

    /// The time is wide: this runs unoptimized, beside other tests. Without
    /// the probe these take minutes.
    #[test]
    fn hostile_shapes_are_answered_quickly() {
        for html in [
            "<div>".repeat(400_000),
            "<ul><li>".repeat(250_000),
            "<b></p>".repeat(285_000),
            "<i><div></i>".repeat(166_000),
            "<span></div>".repeat(166_000),
        ] {
            let started = Instant::now();
            let shape: String = html.chars().take(12).collect();
            assert_eq!(sanitize(&mail(html)), None, "{shape}");
            let took = started.elapsed();
            assert!(took < Duration::from_secs(10), "{shape}: {took:?}");
        }
    }
}

mod rest {
    use super::*;

    #[test]
    fn nothing_to_see_is_none() {
        for html in [
            "",
            " \n&nbsp;",
            "<p></p><br>",
            "<title>never closed <p>lost",
            "<style>p{} <p>lost",
            "<style>p{}</style>",
            "<svg><g>never closed",
            "<noscript><p>never closed",
            "<!-- comment -->",
            "<img src='http://a.test/'>",
            "<img alt=' '>",
        ] {
            assert_eq!(sanitize(&mail(html)), None, "{html}");
        }
    }

    #[test]
    fn an_image_alone_is_something_to_see() {
        let uri = data_uri("image/png", &png(24));
        for src in ["https://a.test/", &uri] {
            assert!(sanitize(&mail(format!("<img src='{src}'>"))).is_some());
        }
        assert!(sanitize(&mail("<img src='http://a.test/' alt='Sale'>")).is_some());
    }

    #[test]
    fn a_style_sheet_keeps_its_media_queries() {
        let html = "<style media=\"print\">@media (max-width: 600px) { a > b { color: red } }\
                    </style>x";
        assert_eq!(shown(html), html);
    }

    #[test]
    fn dark_mode_never_applies() {
        for name in [
            "prefers-color-scheme",
            "Prefers-COLOR-scheme",
            r"\70 refers-color-scheme",
            r"prefers\-color-s\000063heme",
        ] {
            assert_eq!(
                shown(&format!(
                    "<style>@media ({name}: dark) {{ p {{}} }}</style>x"
                )),
                "<style>@media (no-color-scheme: dark) { p {} }</style>x",
                "{name}"
            );
            assert_eq!(
                shown(&format!("<style media='({name}: dark)'>p{{}}</style>x")),
                r#"<style media="(no-color-scheme: dark)">p{}</style>x"#,
                "{name}"
            );
        }
        // Nor in a sheet that comes after a text.
        let after = shown("x<style>@media (prefers-color-scheme: dark) {}</style>");
        assert_eq!(after, "x<style>@media (no-color-scheme: dark) {}</style>");
        // Anything else with an escape stays as it is.
        let other = r#"<style>p::before { content: "\201C\"é"; padding: 0\9 }</style>x"#;
        assert_eq!(shown(other), other);
    }

    /// `light-dark()` and `CanvasText` follow the `color-scheme` property.
    #[test]
    fn the_mail_cannot_choose_a_dark_color_scheme() {
        for name in [
            "color-scheme",
            "COLOR-Scheme",
            r"\63 olor-scheme",
            r"color\-sch\000065me",
        ] {
            assert_eq!(
                shown(&format!(
                    "<style>:root{{{name}:dark}}p{{a:b;{name} : light dark}}</style>\
                     <p style='{name}:dark;color:CanvasText'>x</p>"
                )),
                "<style>:root{no-scheme:dark}p{a:b;no-scheme : light dark}</style>\
                 <p style=\"no-scheme:dark;color:CanvasText\">x</p>",
                "{name}"
            );
        }
        // A longer name is not the property.
        let other = "<style>.my-color-scheme,.color-scheme-a,.é-color-scheme{a:b}</style>x";
        assert_eq!(shown(other), other);
    }

    /// The frame is as tall as its content: a height made of the frame's
    /// would grow without end.
    #[test]
    fn a_length_never_follows_the_height_of_the_frame() {
        // Inline units too: they follow the height in a vertical writing mode.
        for unit in [
            "vh", "svh", "lvh", "dvh", "vb", "svb", "lvb", "dvb", "vmin", "svmin", "lvmin",
            "dvmin", "vmax", "svmax", "lvmax", "dvmax", "cqh", "cqb", "cqmin", "cqmax", "vi",
            "svi", "lvi", "dvi", "cqi",
        ] {
            let css = format!("a:100{unit};b:calc(1px + 2{unit})");
            assert_eq!(
                shown(&format!("<p style=\"{css}\">x</p>")),
                "<p style=\"a:100vw;b:calc(1px + 2vw)\">x</p>",
                "{unit}"
            );
        }
        for (css, left) in [
            ("a:100VH", "a:100vw"),
            (r"a:100\76h", "a:100vw"),
            (r"a:100v\000048 ;b:c", "a:100vw;b:c"),
            ("a:.5vh 1.5vh", "a:.5vw 1.5vw"),
            ("a:-50vh;b:+5vh;c:-.5vh", "a:-50vw;b:+5vw;c:-.5vw"),
            ("a:1e2vh;b:1E-2vh;c:1e+2vh", "a:1e2vw;b:1e-2vw;c:1e+2vw"),
            ("margin:0 0 10vh", "margin:0 0 10vw"),
        ] {
            assert_eq!(
                shown(&format!("<p style=\"{css}\">x</p>")),
                format!("<p style=\"{left}\">x</p>"),
                "{css}"
            );
        }
        assert_eq!(
            shown("<style>@media (min-height:50vh){p{min-height:100vh}}</style>x"),
            "<style>@media (min-height:50vw){p{min-height:100vw}}</style>x"
        );
        // Not a number with such a unit, though they end the same way.
        for same in [
            "a:vh;b:dvh",
            "a:col-100vh;b:a1vh",
            "--x-2vh:a",
            "a:#1vh",
            "a:#a0vmin",
            "a:@5vh",
            r"a:\31 00vh",
            "a:100vhs;b:100vw;c:100cqw;d:100px;e:1em",
            "a:100e vh",
            "content:'100vh'",
            "/* 100vh */a:b",
            "a:100 vh",
        ] {
            let html = format!("<p style=\"{same}\">x</p>");
            assert_eq!(shown(&html), html);
        }
    }

    /// An animation could move the layout at every frame, for as long as the
    /// mail is open.
    #[test]
    fn the_mail_animates_nothing() {
        for name in [
            "keyframes",
            "KeyFrames",
            r"\6b eyframes",
            "-webkit-keyframes",
            "-moz-keyframes",
        ] {
            assert_eq!(
                shown(&format!(
                    "<style>@{name} grow{{to{{width:9px}}}}p{{animation:grow 1s}}</style>x"
                )),
                "<style>@no-keyframes grow{to{width:9px}}p{animation:grow 1s}</style>x",
                "{name}"
            );
        }
        // Only as an at-rule.
        let other = "<style>.keyframes,keyframes{a:b}@keyframesx{}</style>x";
        assert_eq!(shown(other), other);
    }

    /// One request to our own server for each would starve the app.
    #[test]
    fn no_address_of_the_css_is_left() {
        for (css, left) in [
            ("a:url(/x)", "a:none"),
            ("a:URL( '/x' )", "a:none"),
            (r"a:u\52 l(/x)", "a:none"),
            (r"a:\75\72\6c(/x)", "a:none"),
            ("a:src('/x')", "a:none"),
            ("a:src(var(--x))", "a:none"),
            ("a:image('/x')", "a:none"),
            ("a:image-set('/x' 1x,url(/y) 2x)", "a:none"),
            ("a:-webkit-image-set(url('/x') 1x)", "a:none"),
            ("--x:url(/x);a:var(--x)", "--x:none;a:var(--x)"),
            // Names the browser reads right after another token.
            ("a:<!--url(/x)", "a:<!--none"),
            ("a:1%url(/x)", "a:1%none"),
            ("a:é()url(/x)", "a:é()none"),
        ] {
            assert_eq!(
                shown(&format!("<style>p{{{css}}}</style>x")),
                format!("<style>p{{{left}}}</style>x"),
                "{css}"
            );
            assert_eq!(
                shown(&format!("<p style=\"{css}\">x</p>")),
                format!("<p style=\"{}\">x</p>", left.replace('<', "&lt;")),
                "{css}"
            );
        }
        for name in ["import", "IMPORT", r"\69mport"] {
            assert_eq!(
                shown(&format!(
                    "<style>@{name} '/x';@{name} url(/x) print;</style>x"
                )),
                "<style>@no-import '/x';@no-import none print;</style>x"
            );
        }
    }

    #[test]
    fn the_css_around_an_address_is_the_same() {
        for (css, left) in [
            (
                "background:#eee url(/x) no-repeat;color:red",
                "background:#eee none no-repeat;color:red",
            ),
            // Unquoted, it is one token: it ends at the first `)` that is not
            // escaped, and holds neither comment, string nor block.
            ("a:url(/*);b:c", "a:none;b:c"),
            ("a:url(x'y);b:c", "a:none;b:c"),
            ("a:url(x{;[);b:c", "a:none;b:c"),
            (r"a:url(x\)y);b:c", "a:none;b:c"),
            (r"a:url(x\29 y);b:c", "a:none;b:c"),
            // Quoted, it is a function.
            ("a:url('/*)');b:c", "a:none;b:c"),
            (r"a:url('x\')');b:c", "a:none;b:c"),
            ("a:url('x' f([)] {)} /*)*/ url(/*) ));b:c", "a:none;b:c"),
            ("a:url(x)b", "a:none/**/b"),
            ("a:url(x)url(y)", "a:none/**/none"),
            // Never closed.
            ("a:url(x;b:c", "a:none"),
            ("a:url('x;b:c", "a:none"),
        ] {
            let shown = shown(&format!("<p style=\"{css}\">x</p>"));
            assert_eq!(shown, format!("<p style=\"{left}\">x</p>"), "{css}");
        }
        // Neither an address nor `color-scheme` in a string, a comment or a
        // longer name.
        for same in [
            "content:'url(';a:b",
            r"content:'\'url(x';a:b",
            "/* url( color-scheme */a:b",
            "a:url;url:b",
            "a:url (x)",
            "a:url/**/(x)",
            r"a:url\(x)",
            "a:urls(x)",
            "a:linear-gradient(red,blue)",
            r"a:b\",
        ] {
            let html = format!("<p style=\"{same}\">x</p>");
            assert_eq!(shown(&html), html);
        }
        // A string ends with its line.
        assert_eq!(
            shown("<style>a{b:'x\nurl(y)}c{d:'x\\\nurl(y)'}</style>x"),
            "<style>a{b:'x\nnone}c{d:'x\\\nurl(y)'}</style>x"
        );
    }

    #[test]
    fn a_style_sheet_cannot_let_markup_out() {
        for html in [
            "<style></sty</style><img src=x onerror=alert(1)></style>x",
            "<style><!--</style><img src=q onerror=alert(1)>--></style>x",
            "<style><url(x)/style><img src=q onerror=alert(1)></style>x",
            "<style></\0style><img src=q onerror=alert(1)></style>x",
            "<svg><style><img src=x onerror=alert(1)></style></svg>x",
            "<math><mtext><style><img src=x onerror=alert(1)></style></mtext></math>x",
        ] {
            let left = shown(html);
            let outside: String = left
                .split("<style>")
                .map(|part| part.split_once("</style>").map_or(part, |(_, after)| after))
                .collect();
            assert!(!outside.contains("onerror"), "{html:?}: {left:?}");
        }
    }

    #[test]
    fn presentation_stays_and_any_other_attribute_goes() {
        let html = r##"<table align="center" bgcolor="#fff" border="0" cellpadding="1" cellspacing="2" class="c" height="4" id="i" width="3"><tbody><tr><td colspan="2" dir="rtl" lang="ar" rowspan="1" style="color:red" valign="top"><font color="red" face="x" size="2">x</font></td></tr></tbody></table>"##;
        let left = shown(html);
        for attribute in html.split(' ').filter(|word| word.contains('=')) {
            let attribute = attribute.split('>').next().unwrap();
            assert!(left.contains(attribute), "{attribute} not in {left}");
        }
        assert_eq!(
            shown("<p data-x=1 target=_blank ping=x background=y aria-label=z>x</p>"),
            "<p>x</p>"
        );
    }

    #[test]
    fn the_content_of_an_unknown_tag_stays() {
        assert_eq!(
            shown("<o:p>a</o:p><details><summary>b</summary>c</details><!--[if mso]>d<![endif]-->"),
            "abc"
        );
    }

    /// The depth is measured with the parser that `ammonia` cleans with: two
    /// versions could read the same mail differently.
    #[test]
    fn one_html_parser_for_ammonia_and_us() {
        let lock = include_str!("../../../../Cargo.lock");
        assert_eq!(lock.matches("name = \"html5ever\"").count(), 1);
    }

    #[tokio::test]
    async fn the_port_cleans_a_mail() {
        let sanitizer = HtmlSanitizer::new();
        let cleaned = sanitizer.clean(mail("<p>x</p><script>y</script>")).await;
        assert_eq!(joined(&cleaned.unwrap()), "<p>x</p>");
        assert_eq!(sanitizer.clean(mail("<script>y</script>")).await, None);
    }

    /// Two at once; the third waits for one of them.
    #[tokio::test]
    async fn a_third_mail_waits() {
        let sanitizer = HtmlSanitizer::new();
        let first = sanitizer.0.clone().acquire_owned().await.unwrap();
        let _second = sanitizer.0.clone().acquire_owned().await.unwrap();
        let mut third = Box::pin(sanitizer.clean(mail("<p>x</p>")));
        let waited = tokio::time::timeout(Duration::from_millis(50), &mut third).await;
        assert!(waited.is_err());
        drop(first);
        assert!(third.await.is_some());
    }
}
