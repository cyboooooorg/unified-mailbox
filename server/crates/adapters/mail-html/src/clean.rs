//! The allow-list, applied by ammonia.

use std::collections::{HashMap, HashSet};

use ammonia::Builder;

/// Text, tables and images, the older presentation tags of mails, and
/// `style`. Any other tag is removed and its content kept.
const TAGS: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "big",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "font",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "mark",
    "nav",
    "ol",
    "p",
    "pre",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strike",
    "strong",
    "style",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
    "wbr",
];

/// Removed with their content.
const REMOVED: &[&str] = &[
    "script", "noscript", "template", "title", "iframe", "frame", "frameset", "noframes", "object",
    "applet", "noembed", "svg", "math", "audio", "video",
];

const ATTRIBUTES: &[&str] = &[
    "style",
    "class",
    "id",
    "align",
    "valign",
    "bgcolor",
    "color",
    "width",
    "height",
    "border",
    "cellpadding",
    "cellspacing",
    "colspan",
    "rowspan",
    "face",
    "size",
    "dir",
    "lang",
];

/// Well-formed HTML of these tags and attributes only. The addresses are
/// left to `rewrite`: ammonia lets a relative one through.
pub fn clean(html: &str) -> String {
    Builder::empty()
        .tags(HashSet::from_iter(TAGS.iter().copied()))
        .clean_content_tags(HashSet::from_iter(REMOVED.iter().copied()))
        .generic_attributes(HashSet::from_iter(ATTRIBUTES.iter().copied()))
        .tag_attributes(HashMap::from([
            ("a", HashSet::from(["href"])),
            ("img", HashSet::from(["src", "alt"])),
            // Without it, rules meant for a phone, or for a dark screen,
            // would apply everywhere.
            ("style", HashSet::from(["media"])),
        ]))
        .url_schemes(HashSet::from(["http", "https", "mailto", "cid", "data"]))
        .link_rel(None)
        .clean(html)
        .to_string()
}
