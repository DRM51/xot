//! The sink of a parse into a compact tree.
//!
//! [`crate::parse`]'s builder makes all the checks and normalizations of a
//! document, for both kinds of tree, and hands over the nodes in document
//! order. This sink appends a record for each. It touches nothing of the `Xot`
//! but the registry at the very end, so a parse that fails leaves nothing
//! behind but the names it looked up, as any parse does.
use std::borrow::Cow;

use ahash::{HashMap, HashMapExt};

use super::{
    index1_of, most_nodes, place_of, Buffer, CompactTree, Record, BOX_BITS, BOX_LEN, BOX_MASK,
    KIND_ATTRIBUTE, KIND_COMMENT, KIND_DOCUMENT, KIND_ELEMENT, KIND_NAMESPACE,
    KIND_PROCESSING_INSTRUCTION, KIND_TEXT, NO_DATA, NO_PARENT,
};
use crate::arena::NodeId;
use crate::id::{IdIndex, NameId, NamespaceId, PrefixId};
use crate::parse::TreeSink;
use crate::xotdata::{Node, Xot};

/// The nodes the sink gives have this key, until the tree has its own. Only
/// the document node leaves the parse, with its own key.
const NO_KEY: u32 = 0;

/// The tree that a parse is making.
pub(crate) struct CompactSink {
    /// The boxes that are full.
    boxes: Vec<Box<[Record]>>,
    /// The box that takes the next record. It grows as a vector while the
    /// tree fits in one box, so that a small tree takes little; after that it
    /// has the room of a box from the start.
    last: Vec<Record>,
    /// The number of nodes so far.
    len: u32,
    /// The most nodes this tree can have.
    most: u32,
    texts: Buffer,
    values: Buffer,
    /// Whether the document turned out too large for a compact tree: the
    /// sink stops storing, and the parse goes on for its errors.
    too_large: bool,
}

impl CompactSink {
    pub(crate) fn new() -> Self {
        CompactSink {
            boxes: Vec::new(),
            last: Vec::new(),
            len: 0,
            most: most_nodes(),
            texts: Buffer::new(),
            values: Buffer::new(),
            too_large: false,
        }
    }

    /// Add the record of a node at the next place, whose subtree ends there
    /// so far, and give its handle.
    #[inline(always)]
    fn add(&mut self, parent: u32, kind: u32, a: u32, b: u32) -> NodeId {
        if self.len == self.most {
            return self.give_up();
        }
        let place = self.len;
        if self.last.len() == BOX_LEN {
            self.next_box();
        }
        self.last.push(Record::new(parent, kind, place, a, b));
        self.len = place + 1;
        NodeId::compact(index1_of(place), NO_KEY)
    }

    /// Start the next box.
    #[cold]
    #[inline(never)]
    fn next_box(&mut self) {
        let full = std::mem::replace(&mut self.last, Vec::with_capacity(BOX_LEN));
        self.boxes.push(full.into_boxed_slice());
    }

    /// The document does not fit in a compact tree. The handle is that of a
    /// node other than the document node, which is all the builder asks of
    /// it now.
    #[cold]
    #[inline(never)]
    fn give_up(&mut self) -> NodeId {
        self.too_large = true;
        self.most = self.len;
        NodeId::compact(index1_of(1), NO_KEY)
    }

    /// The record at `place`.
    #[inline(always)]
    fn record_mut(&mut self, place: u32) -> &mut Record {
        let (full, at) = ((place >> BOX_BITS) as usize, (place & BOX_MASK) as usize);
        if full == self.boxes.len() {
            &mut self.last[at]
        } else {
            &mut self.boxes[full][at]
        }
    }

    /// `value` in the value buffer, and its place.
    #[inline]
    fn value(&mut self, value: &str) -> u32 {
        match self.values.push_value(value) {
            Some(place) => place,
            None => {
                self.give_up();
                0
            }
        }
    }

    /// The tree: its last box is sized to fit, and the buffers too.
    fn take_tree(&mut self, ids: HashMap<String, NodeId>) -> CompactTree {
        let len = self.len;
        self.record_mut(0).set_end(len - 1);
        let mut boxes = std::mem::take(&mut self.boxes);
        boxes.push(std::mem::take(&mut self.last).into_boxed_slice());
        boxes.shrink_to_fit();
        let mut texts = std::mem::replace(&mut self.texts, Buffer::new());
        let mut values = std::mem::replace(&mut self.values, Buffer::new());
        texts.shrink();
        values.shrink();
        let ids = (!ids.is_empty()).then(|| {
            let mut places = HashMap::with_capacity(ids.len());
            for (id, node_id) in ids {
                places.insert(id.into_boxed_str(), place_of(node_id.index1()));
            }
            Box::new(places)
        });
        CompactTree {
            boxes,
            len,
            texts,
            values,
            ids,
            previous: Default::default(),
        }
    }
}

impl TreeSink for CompactSink {
    /// The document node, `None` if the document does not fit in a compact
    /// tree or the registry has no room for it.
    type Done = Option<Node>;

    #[inline(always)]
    fn document(&mut self, _xot: &mut Xot) -> NodeId {
        self.add(NO_PARENT, KIND_DOCUMENT, 0, 0)
    }

    #[inline(always)]
    fn element(&mut self, _xot: &mut Xot, parent: NodeId, name_id: NameId) -> NodeId {
        self.add(place_of(parent.index1()), KIND_ELEMENT, name_id.0, 0)
    }

    #[inline(always)]
    fn namespace(
        &mut self,
        _xot: &mut Xot,
        element: NodeId,
        prefix_id: PrefixId,
        namespace_id: NamespaceId,
    ) {
        let parent = place_of(element.index1());
        self.add(
            parent,
            KIND_NAMESPACE,
            PrefixId::from_id(prefix_id) as u32,
            NamespaceId::from_id(namespace_id) as u32,
        );
        if !self.too_large {
            self.record_mut(parent).b += 1;
        }
    }

    #[inline(always)]
    fn attribute(&mut self, _xot: &mut Xot, element: NodeId, name_id: NameId, value: Cow<'_, str>) {
        let parent = place_of(element.index1());
        let value = self.value(&value);
        self.add(parent, KIND_ATTRIBUTE, name_id.0, value);
        if !self.too_large {
            self.record_mut(parent).b += 1;
        }
    }

    #[inline(always)]
    fn text(&mut self, _xot: &mut Xot, parent: NodeId, content: Cow<'_, str>) -> NodeId {
        let Some(place) = self.texts.push(&content) else {
            return self.give_up();
        };
        self.add(
            place_of(parent.index1()),
            KIND_TEXT,
            place,
            content.len() as u32,
        )
    }

    #[inline(always)]
    fn append_text(&mut self, _xot: &mut Xot, text: NodeId, content: &str) {
        if self.too_large {
            return;
        }
        let record = *self.record_mut(place_of(text.index1()));
        debug_assert_eq!(record.kind(), KIND_TEXT);
        match self.texts.extend(record.a, record.b, content) {
            Some(place) => {
                let record = self.record_mut(place_of(text.index1()));
                record.a = place;
                record.b += content.len() as u32;
            }
            None => {
                self.give_up();
            }
        }
    }

    #[inline(always)]
    fn comment(&mut self, _xot: &mut Xot, parent: NodeId, content: Cow<'_, str>) -> NodeId {
        let value = self.value(&content);
        self.add(place_of(parent.index1()), KIND_COMMENT, value, 0)
    }

    #[inline(always)]
    fn processing_instruction(
        &mut self,
        _xot: &mut Xot,
        parent: NodeId,
        target: NameId,
        content: Option<Cow<'_, str>>,
    ) -> NodeId {
        let value = match content {
            Some(content) => self.value(&content),
            None => NO_DATA,
        };
        self.add(
            place_of(parent.index1()),
            KIND_PROCESSING_INSTRUCTION,
            target.0,
            value,
        )
    }

    #[inline(always)]
    fn close_element(&mut self, _xot: &mut Xot, element: NodeId) {
        if !self.too_large {
            let last = self.len - 1;
            self.record_mut(place_of(element.index1())).set_end(last);
        }
    }

    fn complete(
        &mut self,
        xot: &mut Xot,
        _document: NodeId,
        id_nodes: HashMap<String, NodeId>,
    ) -> Option<Node> {
        if self.too_large {
            return None;
        }
        let tree = self.take_tree(id_nodes);
        xot.arena.add_compact(tree).map(Node::new)
    }

    /// What the sink made goes with it; the registry never saw it.
    #[inline(always)]
    fn abandon(&mut self, _xot: &mut Xot) {}
}
