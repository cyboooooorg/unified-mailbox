//! Whether a mail can be parsed in a reasonable time, asked before ammonia
//! parses it.
//!
//! The time of an HTML parser grows with the square of the nesting, and a
//! few bytes can make it create any number of elements: formatting tags left
//! open (`<b><i>…`) are created again in each block that follows. Counting
//! tags in the text would not tell: comments, `<title>` or `<svg>` hide
//! them. So the same parser runs here first, on a tree that keeps only the
//! depth of each node, and stops at the first limit passed.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, ExpandedName, ParseOpts, QualName, local_name, ns, parse_fragment};

/// The deepest nesting shown.
pub const DEPTH_MAX: usize = 1_000;
/// The most the elements of a mail may weigh: [`NODE_WEIGHT`] for each one
/// and each of its attributes, plus the text of the attributes. A quarter of
/// a million plain elements.
const WEIGHT_MAX: usize = 16 * 1024 * 1024;
const NODE_WEIGHT: usize = 64;
/// The most work to write the text and the attributes back: the serializer
/// of `html5ever` reads all that follows in the text for each `&` or no-break
/// space. In bytes read; about half a second. A million `&` took 43 seconds.
const ESCAPING_MAX: u64 = 20_000_000_000;
/// The longest the probe may take: for what neither limit sees, such as a
/// tag with 100,000 attributes, each compared with all the others.
/// Twenty times more for an unoptimized build, slower by as much.
const TIME_MAX: Duration = Duration::from_secs(if cfg!(debug_assertions) { 20 } else { 1 });
/// How much is parsed between two looks at the limits.
const CHUNK: usize = 4 * 1024;

/// A limit the mail passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooMuch {
    Depth,
    Weight,
    Escaping,
    Time,
}

pub fn probe(html: &str) -> Result<(), TooMuch> {
    probe_within(html, TIME_MAX)
}

fn probe_within(html: &str, time: Duration) -> Result<(), TooMuch> {
    let started = Instant::now();
    // As ammonia parses: a fragment, in a `div`.
    let mut parser = parse_fragment(
        Depths::default(),
        ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("div")),
        vec![],
        false,
    );
    let mut rest = html;
    while !rest.is_empty() {
        let (chunk, after) = rest.split_at(rest.floor_char_boundary(CHUNK));
        rest = after;
        parser.process(StrTendril::from_slice(chunk));
        parser.tokenizer.sink.sink.check()?;
        if started.elapsed() > time {
            return Err(TooMuch::Time);
        }
    }
    // The parser holds back the text of a table to its end.
    parser.finish().check()
}

struct Node {
    name: QualName,
    depth: Cell<usize>,
    has_parent: Cell<bool>,
    /// The annotation of a formula that holds HTML.
    holds_html: bool,
    template: OnceCell<Rc<Node>>,
    /// The text its children end with, or the one before it when a table
    /// moves text there.
    text: Cell<Text>,
}

/// A run of text, by its bytes and those the serializer stops at.
#[derive(Clone, Copy, Default)]
struct Text {
    bytes: u64,
    stops: u64,
}

impl Text {
    fn of(text: &str) -> Text {
        // 0xC2 starts a no-break space, and the serializer stops at each.
        let stops = text.bytes().filter(|b| matches!(b, b'&' | 0xC2)).count();
        Text {
            bytes: text.len() as u64,
            stops: stops as u64,
        }
    }

    fn escaping(self) -> u64 {
        self.bytes * self.stops
    }
}

impl Node {
    fn new(name: QualName, holds_html: bool) -> Rc<Node> {
        Rc::new(Node {
            name,
            depth: Cell::new(0),
            has_parent: Cell::new(false),
            holds_html,
            template: OnceCell::new(),
            text: Cell::default(),
        })
    }

    /// For what has no name: a comment, the document.
    fn unnamed() -> Rc<Node> {
        Node::new(QualName::new(None, ns!(), local_name!("")), false)
    }
}

/// A tree without children, attributes nor text, only their sizes. What the parser moves with
/// its descendants keeps their depth: a formatting tag closed out of order
/// shifts them by one or so.
struct Depths {
    document: Rc<Node>,
    deepest: Cell<usize>,
    weight: Cell<usize>,
    escaping: Cell<u64>,
}

impl Default for Depths {
    fn default() -> Self {
        Depths {
            document: Node::unnamed(),
            deepest: Cell::new(0),
            weight: Cell::new(0),
            escaping: Cell::new(0),
        }
    }
}

impl Depths {
    fn check(&self) -> Result<(), TooMuch> {
        // The parser puts the mail in an `html` element of its own.
        if self.deepest.get() > DEPTH_MAX + 1 {
            Err(TooMuch::Depth)
        } else if self.weight.get() > WEIGHT_MAX {
            Err(TooMuch::Weight)
        } else if self.escaping.get() > ESCAPING_MAX {
            Err(TooMuch::Escaping)
        } else {
            Ok(())
        }
    }

    fn weigh(&self, bytes: usize) {
        self.weight
            .set(self.weight.get().saturating_add(NODE_WEIGHT + bytes));
    }

    fn weigh_attributes(&self, attributes: &[Attribute]) {
        for attribute in attributes {
            self.weigh(attribute.value.len());
            self.escape(Text::of(&attribute.value).escaping());
        }
    }

    fn escape(&self, work: u64) {
        self.escaping.set(self.escaping.get().saturating_add(work));
    }

    /// `beside` holds the run of text that ends where `child` goes.
    fn put(&self, child: NodeOrText<Rc<Node>>, depth: usize, beside: &Node) {
        match child {
            NodeOrText::AppendNode(node) => {
                node.depth.set(depth);
                node.has_parent.set(true);
                self.deepest.set(self.deepest.get().max(depth));
                beside.text.set(Text::default());
            }
            NodeOrText::AppendText(text) => {
                let (before, added) = (beside.text.get(), Text::of(&text));
                let now = Text {
                    bytes: before.bytes + added.bytes,
                    stops: before.stops + added.stops,
                };
                beside.text.set(now);
                self.escape(now.escaping() - before.escaping());
            }
        }
    }
}

impl TreeSink for Depths {
    type Handle = Rc<Node>;
    type Output = Self;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _: Cow<'static, str>) {}

    fn get_document(&self) -> Rc<Node> {
        self.document.clone()
    }

    fn elem_name<'a>(&'a self, target: &'a Rc<Node>) -> ExpandedName<'a> {
        target.name.expanded()
    }

    fn create_element(
        &self,
        name: QualName,
        attributes: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Rc<Node> {
        self.weigh(0);
        self.weigh_attributes(&attributes);
        Node::new(name, flags.mathml_annotation_xml_integration_point)
    }

    fn create_comment(&self, _: StrTendril) -> Rc<Node> {
        self.weigh(0);
        Node::unnamed()
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Rc<Node> {
        self.weigh(0);
        Node::unnamed()
    }

    fn append(&self, parent: &Rc<Node>, child: NodeOrText<Rc<Node>>) {
        self.put(child, parent.depth.get() + 1, parent);
    }

    fn append_based_on_parent_node(
        &self,
        element: &Rc<Node>,
        previous: &Rc<Node>,
        child: NodeOrText<Rc<Node>>,
    ) {
        if element.has_parent.get() {
            self.append_before_sibling(element, child);
        } else {
            self.append(previous, child);
        }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &Rc<Node>) -> Rc<Node> {
        let contents = target.template.get_or_init(Node::unnamed);
        contents.depth.set(target.depth.get());
        contents.clone()
    }

    fn same_node(&self, x: &Rc<Node>, y: &Rc<Node>) -> bool {
        Rc::ptr_eq(x, y)
    }

    fn set_quirks_mode(&self, _: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Rc<Node>, child: NodeOrText<Rc<Node>>) {
        self.put(child, sibling.depth.get(), sibling);
    }

    fn add_attrs_if_missing(&self, _: &Rc<Node>, attributes: Vec<Attribute>) {
        self.weigh_attributes(&attributes);
    }

    fn remove_from_parent(&self, target: &Rc<Node>) {
        target.has_parent.set(false);
    }

    fn reparent_children(&self, _: &Rc<Node>, _: &Rc<Node>) {}

    fn is_mathml_annotation_xml_integration_point(&self, target: &Rc<Node>) -> bool {
        target.holds_html
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `shape` repeated to about 2 MB, the most a mail may hold.
    fn repeated(shape: &str) -> String {
        shape.repeat(2_000_000 / shape.len())
    }

    #[test]
    fn nesting_is_counted_up_to_the_limit() {
        assert_eq!(probe(&"<div>".repeat(900)), Ok(()));
        assert_eq!(probe(&"<div>".repeat(DEPTH_MAX)), Ok(()));
        assert_eq!(probe(&"<div>".repeat(DEPTH_MAX + 1)), Err(TooMuch::Depth));
        // Closed, the same number is not nested.
        assert_eq!(probe(&"<div></div>".repeat(10_000)), Ok(()));
    }

    #[test]
    fn badly_closed_tags_that_nest_stop_the_probe() {
        for shape in [
            "<div>",
            "<ul><li>",
            "<b></p>",
            "<i><div></i>",
            "<span></div>",
            "<table><tr><td>",
            "<template>",
            "<svg><g>",
            "<b><i><u>",
        ] {
            assert_eq!(probe(&repeated(shape)), Err(TooMuch::Depth), "{shape}");
        }
        // Stays flat, but each table creates the links again.
        assert_eq!(probe(&repeated("<a href=x><table>")), Err(TooMuch::Weight));
    }

    #[test]
    fn what_only_looks_nested_is_not() {
        let tags = "<div>".repeat(5_000);
        for hidden in [
            format!("<!-- {tags} -->"),
            format!("<title>{tags}</title>"),
            format!("<style>{tags}</style>"),
            format!("<p title='{tags}'>"),
        ] {
            assert_eq!(probe(&hidden), Ok(()));
        }
        // And a comment does not hide what follows it.
        assert_eq!(probe(&format!("<!-->{tags}")), Err(TooMuch::Depth));
    }

    /// Under 1,000 levels, yet each `<div>x</div>` creates 900 elements.
    #[test]
    fn formatting_created_again_in_each_block_is_weighed() {
        let open: String = (0..900).map(|n| format!("<b id={n}>")).collect();
        let html = format!("<div>{open}</div>{}", "<div>x</div>".repeat(100_000));
        assert_eq!(probe(&html), Err(TooMuch::Weight));
    }

    #[test]
    fn attributes_are_weighed_with_their_element() {
        let long = "y".repeat(20_000);
        let open: String = (0..90).map(|n| format!("<b id={n}{long}>")).collect();
        let html = format!("<div>{open}</div>{}", "<div>x</div>".repeat(100));
        assert_eq!(probe(&html), Err(TooMuch::Weight));
    }

    #[test]
    fn a_long_text_full_of_entities_stops_the_probe() {
        let entities = "&amp;a&nbsp;".repeat(100_000);
        for html in [
            entities.clone(),
            format!("<table>{entities}"),
            format!("<p class='{entities}'>"),
        ] {
            assert_eq!(probe(&html), Err(TooMuch::Escaping));
        }
        // As many in short texts are nothing.
        assert_eq!(probe(&"<br>&amp;a&nbsp;".repeat(100_000)), Ok(()));
    }

    #[test]
    fn a_slow_mail_stops_at_the_time_limit() {
        let attributes: String = (0..250_000).map(|n| format!(" a{n}")).collect();
        assert_eq!(
            probe_within(&format!("<p{attributes}>x"), Duration::from_millis(200)),
            Err(TooMuch::Time)
        );
    }

    #[test]
    fn a_character_across_two_chunks_is_whole() {
        for shift in 0..4 {
            let html = format!("{}{}", "x".repeat(shift), "\u{1f600}".repeat(3_000));
            assert_eq!(probe(&html), Ok(()));
        }
    }

    #[test]
    fn a_formula_that_holds_html_and_a_foster_parent_are_parsed() {
        let html = "<math><annotation-xml encoding='text/html'><div>x</div></annotation-xml>\
                    </math><table>a<b>c<tr><td>d</table><template><p>e</template>";
        assert_eq!(probe(html), Ok(()));
    }
}
