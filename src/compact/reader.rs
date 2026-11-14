//! Reads of a compact tree that go straight to its nodes.
use std::borrow::Cow;
use std::ops::Range;
use std::slice;

use super::{
    handle, has_children, is_abnormal, place_of, CompactTree, Record, BOX_BITS, BOX_MASK,
    FIRST_INDEX1, KIND_ATTRIBUTE, KIND_DOCUMENT, KIND_ELEMENT, KIND_SHIFT, KIND_TEXT, NO_PARENT,
    PREVIOUS, STEPS_BEFORE_ARRAY,
};
use crate::xmlvalue::{NodeView, ValueType};
use crate::xotdata::{Node, Xot};
use crate::NameId;

/// A view of one compact tree, whose reads go straight to its nodes.
///
/// Every read of a [`Xot`] works for a node of a compact tree, but each goes
/// through one out-of-line call, to read a record that the call has to find
/// first. This view finds the tree once, and its reads are inline: a walk
/// through it is faster than the same walk through a [`Xot`], over this tree
/// or over a mutable tree of the same document. How much faster depends on
/// the walk.
///
/// You get it from [`Xot::compact_reader`]. It names a node by its *place*:
/// its number in the document order of the tree, 0 for the document node, the
/// value of [`ParsedTree::index`](crate::ParsedTree::index). The namespace
/// nodes and then the attribute nodes of an element come right after it.
/// [`CompactReader::place`] and [`CompactReader::node`] go from a [`Node`] to
/// a place and back. A place is that of a node of this tree, or the read
/// panics.
///
/// The reads give what the read of the same name of a [`Xot`] gives, for the
/// node at the place. A walk gives places, in the order of the walk of the same
/// name of a [`Xot`], and costs no allocation.
///
/// ```rust
/// use std::borrow::Cow;
/// use xot::Xot;
///
/// let mut xot = Xot::new();
/// let document = xot.parse_compact(r#"<doc><p n="1">one</p><q/><p>two</p></doc>"#)?;
/// let p = xot.name("p").unwrap();
/// let n = xot.name("n").unwrap();
///
/// let reader = xot.compact_reader(document).unwrap();
/// let doc = reader.first_child(0).unwrap();
///
/// // a name test on the record, with no call per node
/// let ps: Vec<u32> = reader
///     .children(doc)
///     .filter(|&child| reader.is_element_named(child, p))
///     .collect();
/// assert_eq!(ps.len(), 2);
///
/// // the attributes of an element come right after it
/// let attribute = reader.attributes(ps[0]).next().unwrap();
/// assert!(reader.is_attribute_named(attribute, n));
/// assert_eq!(reader.node_string_value(attribute), "1");
///
/// // the string value of an element is a slice of the text of the tree
/// assert!(matches!(reader.string_value(doc), Cow::Borrowed("onetwo")));
///
/// // from a place to a node, for anything else that a Xot can tell
/// let node = reader.node(ps[1]);
/// assert_eq!(xot.string_value(node), "two");
/// assert_eq!(reader.place(node), Some(ps[1]));
/// # Ok::<(), xot::Error>(())
/// ```
///
/// A compact tree has an array of the previous sibling of each node only when
/// a walk asks for it: [`Xot::previous_sibling`], [`Xot::last_child`],
/// [`CompactReader::previous_sibling`] and [`CompactReader::last_child`] climb
/// from a later node, in as many steps as the tree is deep there. A walk back
/// along siblings ([`CompactReader::preceding_siblings`],
/// [`CompactReader::reverse_children`], and the same walks of a [`Xot`]) climbs
/// too, and makes the array after 64 steps: it takes 4 bytes for each node of
/// the tree, until the tree goes.
#[derive(Clone, Copy)]
pub struct CompactReader<'a> {
    xot: &'a Xot,
    tree: &'a CompactTree,
    key: u32,
}

impl std::fmt::Debug for CompactReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CompactReader {{ {:?} }}", self.tree)
    }
}

impl Xot {
    /// A view of the compact tree of `node`, whose reads go straight to its
    /// nodes; `None` if `node` is not in a compact tree.
    ///
    /// See [`CompactReader`]. Panics if the tree of the node was removed.
    #[inline]
    pub fn compact_reader(&self, node: Node) -> Option<CompactReader<'_>> {
        let node_id = node.get();
        if !node_id.is_compact() {
            return None;
        }
        let key = node_id.generation();
        Some(CompactReader {
            xot: self,
            tree: self.arena.compact().tree(key),
            key,
        })
    }
}

impl<'a> CompactReader<'a> {
    /// The number of nodes of the tree, namespace and attribute nodes
    /// included.
    #[inline(always)]
    pub fn node_count(self) -> u32 {
        self.tree.len
    }

    /// The node at `place`. Panics if the tree has no such place.
    #[inline(always)]
    pub fn node(self, place: u32) -> Node {
        assert!(place < self.tree.len, "a place in the compact tree");
        Node::new(handle(place, self.key))
    }

    /// The place of `node`, `None` if it is not a node of this tree.
    #[inline(always)]
    pub fn place(self, node: Node) -> Option<u32> {
        let node_id = node.get();
        let place = place_of(node_id.index1());
        (node_id.generation() == self.key
            && node_id.index1() >= FIRST_INDEX1
            && place < self.tree.len)
            .then_some(place)
    }

    /// The type of the node at `place`.
    #[inline(always)]
    pub fn value_type(self, place: u32) -> ValueType {
        super::value_type_of(self.tree.kind(place))
    }

    /// The node at `place` by value, as [`Xot::view`] gives it.
    #[inline(always)]
    pub fn view(self, place: u32) -> NodeView<'a> {
        self.tree.view(place)
    }

    /// Whether the node at `place` is an element.
    #[inline(always)]
    pub fn is_element(self, place: u32) -> bool {
        self.tree.kind(place) == KIND_ELEMENT
    }

    /// Whether the node at `place` is a text node.
    #[inline(always)]
    pub fn is_text(self, place: u32) -> bool {
        self.tree.kind(place) == KIND_TEXT
    }

    /// Whether the node at `place` is the document node.
    #[inline(always)]
    pub fn is_document(self, place: u32) -> bool {
        self.tree.kind(place) == KIND_DOCUMENT
    }

    /// Whether the node at `place` is neither a namespace nor an attribute
    /// node.
    #[inline(always)]
    pub fn is_normal(self, place: u32) -> bool {
        !is_abnormal(self.tree.kind(place))
    }

    /// Whether the node at `place` is an element with the name `name`.
    #[inline(always)]
    pub fn is_element_named(self, place: u32, name: NameId) -> bool {
        let record = self.tree.record(place);
        record.kind() == KIND_ELEMENT && record.a == name.0
    }

    /// Whether the node at `place` is an attribute with the name `name`.
    #[inline(always)]
    pub fn is_attribute_named(self, place: u32, name: NameId) -> bool {
        let record = self.tree.record(place);
        record.kind() == KIND_ATTRIBUTE && record.a == name.0
    }

    /// The name of the node at `place`, as [`Xot::node_name`] gives it.
    #[inline(always)]
    pub fn node_name(self, place: u32) -> Option<NameId> {
        let record = self.tree.record(place);
        matches!(
            record.kind(),
            KIND_ELEMENT | KIND_ATTRIBUTE | super::KIND_PROCESSING_INSTRUCTION
        )
        .then_some(NameId(record.a))
    }

    /// The text of the text node at `place`, as [`Xot::text_str`] gives it.
    #[inline(always)]
    pub fn text_str(self, place: u32) -> Option<&'a str> {
        let record = self.tree.record(place);
        (record.kind() == KIND_TEXT).then(|| self.tree.text(record))
    }

    /// The string value of the node at `place`, as [`Xot::string_value`] gives
    /// it, without a copy where it can: for an element or a document, a slice of
    /// the text of the tree, unless its texts cross a chunk of that text, which
    /// holds for few of the nodes of a large tree.
    #[inline(always)]
    pub fn string_value(self, place: u32) -> Cow<'a, str> {
        let record = self.tree.record(place);
        if has_children(record.kind()) {
            self.tree.subtree_text(place, record.end())
        } else {
            Cow::Borrowed(self.node_string_value(place))
        }
    }

    /// The string value of the node at `place`, if it is not an element or a
    /// document, which have none of their own; for those, the empty string.
    #[inline(always)]
    pub fn node_string_value(self, place: u32) -> &'a str {
        match self.tree.view(place) {
            NodeView::Document | NodeView::Element(_) => "",
            NodeView::Text(text) | NodeView::Comment(text) | NodeView::Attribute(_, text) => text,
            NodeView::ProcessingInstruction(_, data) => data.unwrap_or(""),
            NodeView::Namespace(_, namespace_id) => self.xot.namespace_str(namespace_id),
        }
    }

    /// The place of the parent of the node at `place`.
    #[inline(always)]
    pub fn parent(self, place: u32) -> Option<u32> {
        let parent = self.tree.record(place).parent;
        (parent != NO_PARENT).then_some(parent)
    }

    /// The first child of the node at `place` that is not a namespace or an
    /// attribute node, as [`Xot::first_child`] gives it.
    #[inline(always)]
    pub fn first_child(self, place: u32) -> Option<u32> {
        self.tree.first_normal_child(place)
    }

    /// The last child of the node at `place` that is not a namespace or an
    /// attribute node, as [`Xot::last_child`] gives it: in as many steps as
    /// the tree is deep at the end of its subtree.
    #[inline(always)]
    pub fn last_child(self, place: u32) -> Option<u32> {
        self.tree.last_normal_child(place)
    }

    /// The next sibling of the node at `place`, as [`Xot::next_sibling`] gives
    /// it.
    #[inline(always)]
    pub fn next_sibling(self, place: u32) -> Option<u32> {
        let sibling = self.tree.next_sibling(place)?;
        self.same_category(place, sibling).then_some(sibling)
    }

    /// The previous sibling of the node at `place`, as
    /// [`Xot::previous_sibling`] gives it: in as many steps as that sibling is
    /// deep.
    #[inline(always)]
    pub fn previous_sibling(self, place: u32) -> Option<u32> {
        let sibling = self.tree.previous_sibling(place)?;
        self.same_category(place, sibling).then_some(sibling)
    }

    /// Whether two siblings are both normal, or both namespace nodes, or both
    /// attribute nodes.
    #[inline(always)]
    fn same_category(self, a: u32, b: u32) -> bool {
        let (a, b) = (self.tree.kind(a), self.tree.kind(b));
        a == b || !(is_abnormal(a) || is_abnormal(b))
    }

    /// The children of the node at `place`, as [`Xot::children`] gives them.
    #[inline(always)]
    pub fn children(self, place: u32) -> Children<'a> {
        let record = self.tree.record(place);
        if !has_children(record.kind()) {
            return Children {
                tree: self.tree,
                next: 1,
                end: 0,
            };
        }
        Children {
            tree: self.tree,
            next: place + 1 + record.b,
            end: record.end(),
        }
    }

    /// The namespace nodes of the node at `place`.
    #[inline(always)]
    pub fn namespaces(self, place: u32) -> Range<u32> {
        let (first, past) = self.leading(place);
        first..first + self.tree.namespace_count(first, past)
    }

    /// The attribute nodes of the node at `place`, as
    /// [`Xot::attribute_nodes`] gives them.
    #[inline(always)]
    pub fn attributes(self, place: u32) -> Range<u32> {
        let (first, past) = self.leading(place);
        first + self.tree.namespace_count(first, past)..past
    }

    /// The places of the namespace and attribute nodes of an element.
    #[inline(always)]
    fn leading(self, place: u32) -> (u32, u32) {
        let record = self.tree.record(place);
        let first = place + 1;
        (first, first + record.b_of_element())
    }

    /// The node at `place` and its descendants without namespace and
    /// attribute nodes, as [`Xot::descendants`] gives them.
    #[inline(always)]
    pub fn descendants(self, place: u32) -> Descendants<'a> {
        let record = self.tree.record(place);
        Descendants {
            tree: self.tree,
            next: if is_abnormal(record.kind()) {
                record.end() + 1
            } else {
                place
            },
            end: record.end(),
        }
    }

    /// The elements with the name `name` among the node at `place` and its
    /// descendants, in document order: what
    /// `descendants(place).filter(|&node| is_element_named(node, name))` gives,
    /// and faster, as it reads each node once and goes on along the nodes in
    /// memory.
    #[inline(always)]
    pub fn elements_named(self, place: u32, name: NameId) -> ElementsNamed<'a> {
        ElementsNamed {
            tree: self.tree,
            name: name.0,
            nodes: [].iter(),
            next: place,
            end: self.tree.record(place).end(),
        }
    }

    /// The node at `place` and its descendants with their namespace and
    /// attribute nodes, as [`Xot::all_descendants`] gives them.
    #[inline(always)]
    pub fn all_descendants(self, place: u32) -> Range<u32> {
        place..self.tree.record(place).end() + 1
    }

    /// The node at `place` and its ancestors, as [`Xot::ancestors`] gives
    /// them.
    #[inline(always)]
    pub fn ancestors(self, place: u32) -> Ancestors<'a> {
        Ancestors {
            tree: self.tree,
            next: place,
        }
    }

    /// The node at `place` and its following siblings, as
    /// [`Xot::following_siblings`] gives them.
    #[inline(always)]
    pub fn following_siblings(self, place: u32) -> FollowingSiblings<'a> {
        FollowingSiblings {
            tree: self.tree,
            nodes: BoxOfLast::NONE,
            next: place,
            tail: self
                .tree
                .sibling_tail::<{ super::NEXT }>(place)
                .unwrap_or(place),
        }
    }

    /// The node at `place` and its preceding siblings, as
    /// [`Xot::preceding_siblings`] gives them.
    #[inline(always)]
    pub fn preceding_siblings(self, place: u32) -> PrecedingSiblings<'a> {
        let tail = self.tree.sibling_tail::<PREVIOUS>(place).unwrap_or(place);
        PrecedingSiblings::new(self.tree, place, tail)
    }

    /// The children of the node at `place` from the last back to the first,
    /// as [`Xot::reverse_children`] gives them.
    #[inline(always)]
    pub fn reverse_children(self, place: u32) -> PrecedingSiblings<'a> {
        let record = self.tree.record(place);
        let (first, last) = if has_children(record.kind()) {
            (place + 1 + record.b, self.tree.last_normal_child(place))
        } else {
            (0, None)
        };
        PrecedingSiblings::new(self.tree, last.unwrap_or(NO_PARENT), first)
    }

    /// Whether a walk back along siblings has made the array of previous
    /// siblings of this tree, which takes 4 bytes for each node of the tree
    /// until the tree goes (see [`CompactReader`]). It tells what a tree
    /// costs in memory; no read needs it.
    #[inline]
    pub fn has_previous_sibling_array(self) -> bool {
        self.tree.previous.get().is_some()
    }
}

/// The box of the node that [`FollowingSiblings`] read last. The next
/// sibling is mostly in the same box, and a step then waits for the read of
/// one node, not for the read of its box first. (A walk through the children
/// of a node is mostly short, and is faster without it: its first step would
/// read the box out of line.)
#[derive(Clone, Copy)]
struct BoxOfLast<'a> {
    /// The nodes of the box, none before the first step.
    nodes: &'a [Record],
    /// The place of the first node of `nodes`.
    first: u32,
}

impl std::fmt::Debug for BoxOfLast<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BoxOfLast {{ first: {} }}", self.first)
    }
}

impl<'a> BoxOfLast<'a> {
    const NONE: BoxOfLast<'static> = BoxOfLast {
        nodes: &[],
        first: 0,
    };

    /// The node at `place` of `tree`.
    #[inline(always)]
    fn record(&mut self, tree: &'a CompactTree, place: u32) -> &'a Record {
        match self.nodes.get(place.wrapping_sub(self.first) as usize) {
            Some(record) => record,
            None => {
                self.nodes = box_of(tree, place);
                self.first = place & !BOX_MASK;
                &self.nodes[(place & BOX_MASK) as usize]
            }
        }
    }
}

/// The box of the node at `place`, for a walk that keeps the box it reads.
#[cold]
#[inline(never)]
fn box_of(tree: &CompactTree, place: u32) -> &[Record] {
    &tree.boxes[(place >> BOX_BITS) as usize]
}

/// See [`CompactReader::children`].
#[derive(Clone, Debug)]
pub struct Children<'a> {
    tree: &'a CompactTree,
    next: u32,
    end: u32,
}

impl Iterator for Children<'_> {
    type Item = u32;

    #[inline(always)]
    fn next(&mut self) -> Option<u32> {
        let place = self.next;
        if place > self.end {
            return None;
        }
        self.next = self.tree.record(place).end() + 1;
        Some(place)
    }
}

/// See [`CompactReader::descendants`].
#[derive(Clone, Debug)]
pub struct Descendants<'a> {
    tree: &'a CompactTree,
    next: u32,
    end: u32,
}

impl Iterator for Descendants<'_> {
    type Item = u32;

    #[inline(always)]
    fn next(&mut self) -> Option<u32> {
        let place = self.next;
        if place > self.end {
            return None;
        }
        self.next = place + 1 + self.tree.record(place).b_of_element();
        Some(place)
    }
}

/// See [`CompactReader::ancestors`].
#[derive(Clone, Debug)]
pub struct Ancestors<'a> {
    tree: &'a CompactTree,
    next: u32,
}

impl Iterator for Ancestors<'_> {
    type Item = u32;

    #[inline(always)]
    fn next(&mut self) -> Option<u32> {
        let place = self.next;
        if place == NO_PARENT {
            return None;
        }
        self.next = self.tree.record(place).parent;
        Some(place)
    }
}

/// See [`CompactReader::following_siblings`].
#[derive(Clone, Debug)]
pub struct FollowingSiblings<'a> {
    tree: &'a CompactTree,
    nodes: BoxOfLast<'a>,
    next: u32,
    tail: u32,
}

impl Iterator for FollowingSiblings<'_> {
    type Item = u32;

    #[inline(always)]
    fn next(&mut self) -> Option<u32> {
        let place = self.next;
        if place > self.tail {
            return None;
        }
        self.next = self.nodes.record(self.tree, place).end() + 1;
        Some(place)
    }
}

/// See [`CompactReader::preceding_siblings`] and
/// [`CompactReader::reverse_children`].
#[derive(Clone, Debug)]
pub struct PrecedingSiblings<'a> {
    tree: &'a CompactTree,
    /// The next node, [`NO_PARENT`] at the end.
    next: u32,
    /// The sibling where the walk ends.
    tail: u32,
    /// The steps so far, which tell when to make the array.
    steps: u32,
    /// The array of previous siblings, once there is one.
    previous: Option<&'a [u32]>,
}

impl<'a> PrecedingSiblings<'a> {
    #[inline(always)]
    fn new(tree: &'a CompactTree, next: u32, tail: u32) -> Self {
        PrecedingSiblings {
            tree,
            next,
            tail,
            steps: 0,
            previous: tree.previous.get().map(|previous| &**previous),
        }
    }

    /// A step without the array, up to the step that makes it.
    #[inline]
    fn climb(&mut self, place: u32) -> u32 {
        self.steps += 1;
        if self.steps > STEPS_BEFORE_ARRAY {
            let previous = self.tree.previous_array();
            self.previous = Some(previous);
            return previous[place as usize];
        }
        self.tree.previous_sibling(place).unwrap_or(NO_PARENT)
    }
}

impl Iterator for PrecedingSiblings<'_> {
    type Item = u32;

    #[inline(always)]
    fn next(&mut self) -> Option<u32> {
        let place = self.next;
        if place == NO_PARENT {
            return None;
        }
        self.next = if place == self.tail {
            NO_PARENT
        } else if let Some(previous) = self.previous {
            previous[place as usize]
        } else {
            self.climb(place)
        };
        Some(place)
    }
}

/// See [`CompactReader::elements_named`].
#[derive(Clone, Debug)]
pub struct ElementsNamed<'a> {
    tree: &'a CompactTree,
    name: u32,
    /// The nodes in memory from `next` on, in one box.
    nodes: slice::Iter<'a, Record>,
    next: u32,
    end: u32,
}

impl Iterator for ElementsNamed<'_> {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<u32> {
        loop {
            for record in &mut self.nodes {
                let place = self.next;
                self.next += 1;
                if record.end_kind >> KIND_SHIFT == KIND_ELEMENT && record.a == self.name {
                    return Some(place);
                }
            }
            if self.next > self.end {
                return None;
            }
            let in_box = (self.next & BOX_MASK) as usize;
            let nodes = &self.tree.boxes[(self.next >> BOX_BITS) as usize][in_box..];
            let left = (self.end - self.next) as usize + 1;
            self.nodes = nodes[..nodes.len().min(left)].iter();
        }
    }
}
