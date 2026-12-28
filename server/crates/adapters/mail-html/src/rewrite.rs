//! The pass over ammonia's output: addresses, links, images and CSS.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ammonia::Url;
use domain::{ImageKind, ImageSize, cid_names};
use lol_html::html_content::{ContentType, Element, TextChunk, TextType};
use lol_html::{HandlerResult, RewriteStrSettings, doc_text, element, rewrite_str};
use ports::{
    CleanMail, INLINE_IMAGE_MAX_BYTES, INLINE_IMAGES_MAX_BYTES, InlineImage, MailLink, ViewImage,
};

use crate::data_uris::{DataImages, PLACEHOLDER, image_bytes, placeholder};

const LINKS_MAX: usize = 200;
const REMOTE_IMAGES_MAX: usize = 100;
/// Each is a request of the browser.
const INLINE_IMAGES_MAX: usize = 100;
/// The pixels of an inline image, and of all those of a mail: a browser
/// decodes them whole, and a few kilobytes can hold any number.
const PIXELS_MAX: u64 = 50_000_000;
const ALL_PIXELS_MAX: u64 = 100_000_000;

/// The attribute that marks an image, its value between two NUL. No
/// NUL is left in the mail by then, so it cannot write one.
const MARK: &str = "um-src";

/// Elements that end the word before them and the last one in them, in the text of a link.
const BREAKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "caption",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// A placeholder sits elsewhere than in the `src` of an image: what it
/// stands for was not an image, and must show as written.
#[derive(Debug, PartialEq, Eq)]
pub struct Misplaced;

/// `None` when nothing is left to see, or when the HTML is not what ammonia
/// should have given.
pub fn rewrite(
    html: &str,
    images: &[InlineImage],
    data: &DataImages,
) -> Result<Option<CleanMail>, Misplaced> {
    let html = html.replace('\0', "");
    let state = RefCell::new(State::new(images, data));
    let marked = match rewrite_str(
        &html,
        RewriteStrSettings {
            element_content_handlers: vec![element!("*", |el| element(
                el,
                &mut state.borrow_mut()
            ))],
            document_content_handlers: vec![doc_text!(|chunk| {
                state.borrow_mut().text(chunk);
                Ok(())
            })],
            ..RewriteStrSettings::new()
        },
    ) {
        Ok(marked) => marked,
        Err(_) => return Ok(None),
    };
    let state = state.into_inner();
    if !data.is_empty() && html.matches(PLACEHOLDER).count() != state.placeholders {
        return Err(Misplaced);
    }
    if !state.visible {
        return Ok(None);
    }
    Ok(split(&marked).map(|(pieces, slots)| CleanMail {
        pieces,
        slots,
        images: state.kept,
        links: state.links.take().into_vec(),
        truncated: false,
    }))
}

/// Cuts at the marks.
fn split(marked: &str) -> Option<(Vec<String>, Vec<usize>)> {
    let before = format!(" {MARK}=\"");
    let mut pieces = Vec::new();
    let mut slots = Vec::new();
    let mut parts = marked.split('\0');
    let mut piece = parts.next()?;
    while let Some(slot) = parts.next() {
        pieces.push(piece.strip_suffix(before.as_str())?.to_owned());
        slots.push(slot.parse().ok()?);
        piece = parts.next()?.strip_prefix('"')?;
    }
    pieces.push(piece.to_owned());
    Some((pieces, slots))
}

fn element(el: &mut Element<'_, '_>, state: &mut State<'_>) -> HandlerResult {
    let name = el.tag_name();
    let href = el.get_attribute("href");
    let src = el.get_attribute("src");
    // Never the mail's own: a `title` could show a false address.
    for attribute in ["href", "src", "title"] {
        el.remove_attribute(attribute);
    }
    if let Some(style) = el.get_attribute("style") {
        let css = without_dark_mode(&decode(&style));
        el.set_attribute("style", &encode(&css))?;
    }
    if BREAKS.contains(&name.as_str()) {
        state.links.borrow_mut().add(" ");
        if el.can_have_content() && state.links.borrow().is_open() {
            let links = state.links.clone();
            el.on_end_tag(Box::new(move |_| {
                links.borrow_mut().add(" ");
                Ok(())
            }))?;
        }
    }
    match name.as_str() {
        "style" => {
            if let Some(media) = el.get_attribute("media") {
                el.set_attribute("media", &encode(&without_dark_mode(&decode(&media))))?;
            }
        }
        "img" => {
            if let Some(alt) = el.get_attribute("alt") {
                state.links.borrow_mut().add(&alt);
                state.visible |= !is_blank(&alt);
            }
            match src.and_then(|src| state.image(decode(&src).trim())) {
                Some(index) => el.set_attribute(MARK, &format!("\0{index}\0"))?,
                None => return Ok(()),
            }
            state.visible = true;
        }
        "a" => {
            if let Some(url) = href.and_then(|href| link_url(&decode(&href))) {
                el.set_attribute("title", &encode(&url))?;
                state.links.borrow_mut().open(url);
                let links = state.links.clone();
                el.on_end_tag(Box::new(move |_| {
                    links.borrow_mut().close();
                    Ok(())
                }))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Where an inline image comes from, by its index there.
#[derive(PartialEq, Eq, Hash)]
enum Source {
    Cid(usize),
    Data(usize),
}

struct State<'a> {
    images: &'a [InlineImage],
    data: &'a DataImages,
    /// The images of the view.
    kept: Vec<ViewImage>,
    /// The bytes and the pixels of inline images still allowed.
    left: usize,
    pixels_left: u64,
    /// The index in `kept` of the inline ones, by content, of the remote
    /// ones, by address, and of the sources read, `None` when refused.
    inline: HashMap<Cow<'a, [u8]>, usize>,
    remote: HashMap<String, usize>,
    sources: HashMap<Source, Option<usize>>,
    /// How many images were a placeholder.
    placeholders: usize,
    links: Rc<RefCell<Links>>,
    /// A text or an image was seen.
    visible: bool,
    /// The text node or the style sheet being read, as written.
    node: String,
}

impl<'a> State<'a> {
    fn new(images: &'a [InlineImage], data: &'a DataImages) -> Self {
        State {
            images,
            data,
            kept: Vec::new(),
            left: INLINE_IMAGES_MAX_BYTES,
            pixels_left: ALL_PIXELS_MAX,
            inline: HashMap::new(),
            remote: HashMap::new(),
            sources: HashMap::new(),
            placeholders: 0,
            links: Rc::default(),
            visible: false,
            node: String::new(),
        }
    }

    fn text(&mut self, chunk: &mut TextChunk<'_>) {
        let style = chunk.text_type() == TextType::RawText;
        if !style {
            self.links.borrow_mut().add(chunk.as_str());
        }
        if style || !self.visible {
            self.node.push_str(chunk.as_str());
        }
        if style {
            chunk.remove();
        }
        if chunk.last_in_text_node() {
            let node = std::mem::take(&mut self.node);
            if style {
                // Raw text: nothing `without_dark_mode` writes can close the element.
                chunk.replace(&without_dark_mode(&node), ContentType::Html);
            } else {
                self.visible |= !is_blank(&node);
            }
        }
    }

    /// The index in `kept` of the image `src` names, if it may show.
    fn image(&mut self, src: &str) -> Option<usize> {
        if let Some(number) = placeholder(src) {
            self.placeholders += 1;
            let data = self.data;
            return self.known(Source::Data(number), data.get(number)?);
        }
        let images = self.images;
        let named = images.iter().position(|i| cid_names(src, &i.content_id));
        if let Some(at) = named {
            return self.known(Source::Cid(at), &images[at].bytes);
        }
        if let Some(bytes) = image_bytes(src) {
            return self.inline(Cow::Owned(bytes));
        }
        let url = Url::parse(src).ok().filter(|url| url.scheme() == "https")?;
        let url = String::from(url);
        if let Some(&index) = self.remote.get(&url) {
            return Some(index);
        }
        if self.remote.len() == REMOTE_IMAGES_MAX {
            return None;
        }
        let index = self.kept.len();
        self.kept.push(ViewImage::Remote { url: url.clone() });
        self.remote.insert(url, index);
        Some(index)
    }

    /// Reads the bytes of an image once, however often the mail names it.
    fn known(&mut self, source: Source, bytes: &'a [u8]) -> Option<usize> {
        if let Some(&index) = self.sources.get(&source) {
            return index;
        }
        let index = self.inline(Cow::Borrowed(bytes));
        self.sources.insert(source, index);
        index
    }

    fn inline(&mut self, bytes: Cow<'a, [u8]>) -> Option<usize> {
        let kind = ImageKind::of(&bytes)?;
        if bytes.len() > INLINE_IMAGE_MAX_BYTES {
            return None;
        }
        if let Some(&index) = self.inline.get(&bytes) {
            return Some(index);
        }
        let pixels = ImageSize::of(&bytes)?.pixels();
        if bytes.len() > self.left
            || self.inline.len() == INLINE_IMAGES_MAX
            || pixels > PIXELS_MAX
            || pixels > self.pixels_left
        {
            return None;
        }
        self.left -= bytes.len();
        self.pixels_left -= pixels;
        let index = self.kept.len();
        self.kept.push(ViewImage::Inline {
            kind,
            bytes: bytes.to_vec(),
        });
        self.inline.insert(bytes, index);
        Some(index)
    }
}

/// The links of the mail, in the order they open.
#[derive(Default)]
struct Links {
    /// The text as written, not decoded yet.
    all: Vec<MailLink>,
    /// Those not closed yet: a table lets one hold another.
    open: Vec<usize>,
}

impl Links {
    fn open(&mut self, url: String) {
        self.open.push(self.all.len());
        self.all.push(MailLink {
            text: String::new(),
            url,
        });
    }

    fn close(&mut self) {
        self.open.pop();
    }

    fn is_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// Text goes to the innermost link only, so that it is never copied.
    fn add(&mut self, raw: &str) {
        if let Some(&link) = self.open.last() {
            self.all[link].text.push_str(raw);
        }
    }

    fn into_vec(self) -> Vec<MailLink> {
        let mut seen = HashSet::new();
        self.all
            .into_iter()
            .map(|link| MailLink {
                text: decode(&link.text)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                url: link.url,
            })
            .filter(|link| seen.insert(link.clone()))
            .take(LINKS_MAX)
            .collect()
    }
}

/// The address of a link worth showing, its host in ASCII.
fn link_url(href: &str) -> Option<String> {
    let url = Url::parse(href).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto").then(|| url.into())
}

/// Keeps the mail on white, where it could write in white for a dark device.
/// No rule under a `prefers-color-scheme` condition applies any more, and
/// the `color-scheme` property, which `light-dark()` and `CanvasText`
/// follow, is unknown.
fn without_dark_mode(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut done = 0;
    // Every way to write the names starts with one of these.
    while let Some(next) = css[done..].find(['p', 'P', 'c', 'C', '\\']) {
        let at = done + next;
        out.push_str(&css[done..at]);
        let rest = &css[at..];
        done = at
            + if let Some(length) = css_name(rest, "prefers-color-scheme") {
                out.push_str("no-color-scheme");
                length
            } else if let Some(length) =
                css_name(rest, "color-scheme").filter(|length| is_whole_name(css, at, at + length))
            {
                out.push_str("no-scheme");
                length
            } else {
                out.push_str(&rest[..1]);
                1
            };
    }
    out.push_str(&css[done..]);
    out
}

/// Whether what sits in `css` from `start` to `end` is not part of a longer
/// name, as in `.my-color-scheme`.
fn is_whole_name(css: &str, start: usize, end: usize) -> bool {
    let in_name = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | 0x80..);
    let bytes = css.as_bytes();
    !bytes[..start].last().is_some_and(in_name)
        && !bytes.get(end).is_some_and(|b| in_name(b) || *b == b'\\')
}

/// The length of `name` at the start of `css`, in any case, each letter
/// possibly escaped (`\70` or `\p`).
fn css_name(css: &str, name: &str) -> Option<usize> {
    let bytes = css.as_bytes();
    let mut at = 0;
    for wanted in name.bytes() {
        let mut byte = *bytes.get(at)?;
        at += 1;
        if byte == b'\\' {
            let hex = bytes[at..]
                .iter()
                .take(6)
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            if hex == 0 {
                byte = *bytes.get(at)?;
                at += 1;
            } else {
                byte = u32::from_str_radix(&css[at..at + hex], 16)
                    .ok()?
                    .try_into()
                    .ok()?;
                at += hex;
                if bytes[at..].starts_with(b"\r\n") {
                    at += 2;
                } else if bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                    at += 1;
                }
            }
        }
        if !byte.eq_ignore_ascii_case(&wanted) {
            return None;
        }
    }
    Some(at)
}

fn is_blank(raw: &str) -> bool {
    decode(raw).trim().is_empty()
}

/// The text of what ammonia escaped: it writes these five entities only.
fn decode(raw: &str) -> String {
    const ENTITIES: [(&str, char); 5] = [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&nbsp;", '\u{a0}'),
    ];
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        let (before, after) = rest.split_at(at);
        out.push_str(before);
        let entity = ENTITIES.iter().find(|(name, _)| after.starts_with(name));
        let (length, char) = entity.map_or((1, '&'), |(name, char)| (name.len(), *char));
        out.push(char);
        rest = &after[length..];
    }
    out.push_str(rest);
    out
}

/// A value for a quoted attribute.
fn encode(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
