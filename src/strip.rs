//! Whitespace stripping while a tree is made: a parse, or a copy of a
//! document, leaves out the text nodes of whitespace only under the elements
//! that a [`WhitespaceStripping`] names.

use std::borrow::Cow;

use ahash::{HashMap, RandomState};

use crate::arena::{NodeEdge, NodeId};
use crate::id::{NameId, NamespaceId, PrefixId};
use crate::parse::TreeSink;
use crate::xmlvalue::NodeView;
use crate::xotdata::{Node, Xot};

/// Which elements lose their text nodes of whitespace only, as
/// [`Xot::parse_with_stripping`], [`Xot::parse_bytes_with_stripping`] and
/// [`Xot::copy_with_stripping`] ask it.
///
/// A text node is left out if it is a child of an element that
/// [`WhitespaceStripping::strips`] names, and every character of it is a
/// space, a tab, a carriage return or a newline, and no `xml:space`
/// attribute with the value `preserve` is on that element or on an element
/// around it, unless an `xml:space` attribute with the value `default` is on
/// an element closer to it. An `xml:space` attribute with another value
/// changes nothing. The text node is the one the tree would have: the text,
/// the CDATA sections and the references next to each other, as one.
///
/// It is asked once per name for each tree that is made, so what it says has
/// to depend on the name only.
///
/// ```rust
/// use xot::{ParseOptions, WhitespaceStripping, Xot};
///
/// struct All;
///
/// impl WhitespaceStripping for All {
///     fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
///         true
///     }
/// }
///
/// let mut xot = Xot::new();
/// let xml = "<a>\n  <b> </b>\n  <c xml:space='preserve'> </c>\n</a>";
/// let document = xot.parse_with_stripping(xml, ParseOptions::new(), &All)?;
/// assert_eq!(
///     xot.to_string(document)?,
///     "<a><b/><c xml:space=\"preserve\"> </c></a>"
/// );
/// # Ok::<(), xot::Error>(())
/// ```
pub trait WhitespaceStripping {
    /// Whether the text nodes of whitespace only that are children of an
    /// element with this name are left out: `namespace` is its namespace URI,
    /// empty for no namespace, and `local_name` its local name.
    fn strips(&self, namespace: &str, local_name: &str) -> bool;

    /// Whether the text nodes of whitespace only that are children of the
    /// document node of a fragment are left out. A document has none.
    fn strips_fragment_root(&self) -> bool {
        false
    }
}

/// What a tree that is being made does with text of whitespace only: a parse
/// without stripping keeps it all, with no cost ([`KeepText`]), and a parse
/// or a copy with stripping asks a [`StripText`].
pub(crate) trait TextFilter {
    /// Whether text can be left out at all; when not, the other methods are
    /// never called.
    const STRIPS: bool;

    /// An element named `name_id` was opened, with an `xml:space` attribute
    /// of the value `preserve` (`Some(true)`), `default` (`Some(false)`), or
    /// none or another value (`None`).
    fn open(&mut self, xot: &Xot, name_id: NameId, space: Option<bool>);

    /// The element that was opened last is closed.
    fn close(&mut self);

    /// Whether text of whitespace only in the element that was opened last,
    /// or in the document node, is left out.
    fn strips_here(&self) -> bool;
}

/// Keeps every text node.
pub(crate) struct KeepText;

impl TextFilter for KeepText {
    const STRIPS: bool = false;

    #[inline(always)]
    fn open(&mut self, _xot: &Xot, _name_id: NameId, _space: Option<bool>) {}

    #[inline(always)]
    fn close(&mut self) {}

    #[inline(always)]
    fn strips_here(&self) -> bool {
        false
    }
}

/// Leaves out text of whitespace only where a [`WhitespaceStripping`] says.
pub(crate) struct StripText<'s> {
    stripping: &'s dyn WhitespaceStripping,
    /// What `stripping` said for each name id seen so far: 0 not asked yet,
    /// 1 keeps, 2 strips.
    decisions: Vec<u8>,
    /// For the document node and each open element, the innermost last:
    /// whether its text of whitespace only is left out, and whether
    /// `xml:space` says `preserve` there.
    open: Vec<(bool, bool)>,
}

impl<'s> StripText<'s> {
    /// The filter of a tree whose document node is the root of a fragment
    /// (`fragment`) or of a document.
    pub(crate) fn new(stripping: &'s dyn WhitespaceStripping, fragment: bool) -> Self {
        let root = fragment && stripping.strips_fragment_root();
        StripText {
            stripping,
            decisions: Vec::new(),
            open: vec![(root, false)],
        }
    }

    fn decide(&mut self, xot: &Xot, name_id: NameId) -> bool {
        let index = name_id.0 as usize;
        if index >= self.decisions.len() {
            self.decisions.resize(index + 1, 0);
        }
        match self.decisions[index] {
            0 => {
                let (local_name, namespace) = xot.name_ns_str(name_id);
                let strips = self.stripping.strips(namespace, local_name);
                self.decisions[index] = if strips { 2 } else { 1 };
                strips
            }
            decision => decision == 2,
        }
    }
}

impl TextFilter for StripText<'_> {
    const STRIPS: bool = true;

    fn open(&mut self, xot: &Xot, name_id: NameId, space: Option<bool>) {
        let preserve = match space {
            Some(preserve) => preserve,
            None => self.open.last().is_some_and(|&(_, preserve)| preserve),
        };
        let strips = !preserve && self.decide(xot, name_id);
        self.open.push((strips, preserve));
    }

    fn close(&mut self) {
        self.open.pop();
    }

    #[inline]
    fn strips_here(&self) -> bool {
        self.open.last().is_some_and(|&(strips, _)| strips)
    }
}

/// The value of an `xml:space` attribute as [`TextFilter::open`] takes it.
#[inline]
pub(crate) fn xml_space(value: &str) -> Option<bool> {
    match value {
        "preserve" => Some(true),
        "default" => Some(false),
        _ => None,
    }
}

/// Whether `text` is whitespace only: spaces, tabs, carriage returns and
/// newlines (<https://www.w3.org/TR/xml/#NT-S>).
#[inline]
pub(crate) fn is_whitespace(text: &str) -> bool {
    text.bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

/// The seeds of the hash map of the `xml:id` values of a copy: fixed, so that
/// a copy takes no seed from the process-wide source and leaves the order of
/// the hash maps made after it as it was.
const ID_SEEDS: [u64; 4] = [1, 2, 3, 4];

impl Xot {
    /// The copy of the tree of `document`, a document node, into `sink`, with
    /// `filter` on its text, for [`Xot::copy_with_stripping`]: the nodes go to
    /// the sink in document order, as a parse gives them, and text nodes next
    /// to each other go as one.
    pub(crate) fn copy_into<S: TreeSink>(
        &mut self,
        document: Node,
        mut sink: S,
        mut filter: StripText<'_>,
    ) -> S::Done {
        let top = sink.document(self);
        // the copies of the open elements, the innermost last
        let mut open: Vec<NodeId> = Vec::new();
        // the text of the text nodes in a row so far, whether there is one
        // (a text node can be empty), and a value read from the source, each
        // kept from one node to the next
        let mut text = String::new();
        let mut has_text = false;
        let mut value = String::new();
        let mut id_nodes = HashMap::with_hasher(RandomState::with_seeds(
            ID_SEEDS[0],
            ID_SEEDS[1],
            ID_SEEDS[2],
            ID_SEEDS[3],
        ));
        let (xml_id_id, xml_space_id) = (self.xml_id_id, self.xml_space_id);
        // a walk that holds no borrow of the arena, so that the sink can make
        // nodes between two steps; they take no slot of the source
        let mut edges = self.arena.traverse_start(document.get());
        while let Some((edge, _)) = self.arena.traverse_step(&mut edges) {
            let node = Node::new(edge.node_id());
            let parent = open.last().copied().unwrap_or(top);
            // what the node is, with its text in `text` or `value`, read
            // before the sink takes the `Xot`
            let start = matches!(edge, NodeEdge::Start(_));
            let event = match self.view(node) {
                NodeView::Text(content) => {
                    if start {
                        text.push_str(content);
                        has_text = true;
                    }
                    continue;
                }
                NodeView::Document => Event::Document,
                NodeView::Element(name_id) => Event::Element(name_id),
                NodeView::Namespace(prefix_id, namespace_id) => {
                    Event::Namespace(prefix_id, namespace_id)
                }
                NodeView::Attribute(name_id, content) => {
                    value.clear();
                    value.push_str(content);
                    Event::Attribute(name_id)
                }
                NodeView::Comment(content) => {
                    value.clear();
                    value.push_str(content);
                    Event::Comment
                }
                NodeView::ProcessingInstruction(target, content) => {
                    value.clear();
                    if let Some(content) = content {
                        value.push_str(content);
                    }
                    Event::ProcessingInstruction(target, content.is_some())
                }
            };
            if !start {
                if let Event::Element(_) | Event::Document = event {
                    flush_text(self, &mut sink, &filter, parent, &mut text, &mut has_text);
                    if let Event::Element(_) = event {
                        sink.close_element(self, parent);
                        filter.close();
                        open.pop();
                    }
                }
                continue;
            }
            match event {
                Event::Document => {}
                Event::Element(name_id) => {
                    flush_text(self, &mut sink, &filter, parent, &mut text, &mut has_text);
                    let space = self.get_attribute(node, xml_space_id).and_then(xml_space);
                    let element = sink.element(self, parent, name_id);
                    filter.open(self, name_id, space);
                    open.push(element);
                }
                Event::Namespace(prefix_id, namespace_id) => {
                    sink.namespace(self, parent, prefix_id, namespace_id);
                }
                Event::Attribute(name_id) => {
                    if name_id == xml_id_id {
                        id_nodes.entry(value.clone()).or_insert(parent);
                    }
                    sink.attribute(self, parent, name_id, Cow::Borrowed(&value));
                }
                Event::Comment => {
                    flush_text(self, &mut sink, &filter, parent, &mut text, &mut has_text);
                    sink.comment(self, parent, Cow::Borrowed(&value));
                }
                Event::ProcessingInstruction(target, has_content) => {
                    flush_text(self, &mut sink, &filter, parent, &mut text, &mut has_text);
                    let content = has_content.then_some(Cow::Borrowed(value.as_str()));
                    sink.processing_instruction(self, parent, target, content);
                }
            }
        }
        sink.complete(self, top, id_nodes)
    }
}

/// A node of the source of a copy, but for a text node, without the borrow
/// of its `Xot`.
enum Event {
    Document,
    Element(NameId),
    Namespace(PrefixId, NamespaceId),
    Attribute(NameId),
    Comment,
    /// Its target, and whether it has content.
    ProcessingInstruction(NameId, bool),
}

/// The text of the text nodes in a row that ends here, as one text node of
/// `parent` in `sink`, unless `filter` leaves it out; `text` is empty and
/// `has_text` false after.
fn flush_text<S: TreeSink>(
    xot: &mut Xot,
    sink: &mut S,
    filter: &StripText<'_>,
    parent: NodeId,
    text: &mut String,
    has_text: &mut bool,
) {
    if !*has_text {
        return;
    }
    *has_text = false;
    if !(filter.strips_here() && is_whitespace(text)) {
        sink.text(xot, parent, Cow::Borrowed(text.as_str()));
    }
    text.clear();
}
