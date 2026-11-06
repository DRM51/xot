//! Compact trees: documents stored read-only, a record for each node in
//! document order, outside the slots of the arena.
//!
//! A compact tree holds one record of 16 bytes for each node, in the order of
//! [`Xot::all_descendants`](crate::Xot::all_descendants) of its document
//! node: the document node, then each element followed by its namespace
//! nodes, its attribute nodes and its content. The place of a node in that
//! order is the place of its record. So the descendants of a node come right
//! after its record, up to the end of its subtree, which the record holds, and
//! a tree needs no link to a child or a sibling.
//!
//! A [`Registry`], in the arena, holds the compact trees of a `Xot`.
//! It finds a tree from a key in O(1): 20 bits for a slot of the registry and
//! 12 for the number of times that slot has been used, starting at 1. A key
//! is never 0, and a key of a removed tree finds nothing: the count of the
//! slot went up, or the slot holds no tree. A slot retires after 4,095 trees,
//! so a registry holds at most 2^20 trees at once and about 2^32 over its
//! life.
use std::fmt;

#[cfg(any(test, feature = "compact-copy"))]
use ahash::HashMap;

use crate::arena::{NodeEdge, NodeId, FIRST, NEXT, PARENT, PREVIOUS};
use crate::parsedtree::ParsedTree;
#[cfg(any(test, feature = "compact-copy"))]
use crate::{
    id::IdIndex,
    xmlvalue::{NodeView, Value},
    xotdata::{Node, Xot},
    NameId, NamespaceId, PrefixId,
};

/// The bits of [`Record::end_kind`] below the kind.
pub(crate) const KIND_SHIFT: u32 = 29;
/// The mask of the place of the end of the subtree in [`Record::end_kind`].
pub(crate) const END_MASK: u32 = (1 << KIND_SHIFT) - 1;
/// The most nodes in a compact tree: the place of a record fits next to the
/// kind in [`Record::end_kind`].
pub(crate) const MAX_NODES: u32 = 1 << KIND_SHIFT;
/// [`Record::parent`] of the document node.
pub(crate) const NO_PARENT: u32 = u32::MAX;
/// [`Record::b`] of a processing instruction without data.
pub(crate) const NO_DATA: u32 = u32::MAX;
/// The position plus one of the first node of a compact tree.
pub(crate) const FIRST_INDEX1: u32 = (1 << 31) + 1;

/// The children of a node that a walk gives: all of them, those that are not
/// namespace or attribute nodes, those that are, or the attribute nodes.
pub(crate) const SUBSET_ALL: u8 = 0;
pub(crate) const SUBSET_NORMAL: u8 = 1;
pub(crate) const SUBSET_ABNORMAL: u8 = 2;
pub(crate) const SUBSET_ATTRIBUTES: u8 = 3;

/// The position plus one of the node at `place` of a compact tree.
#[inline(always)]
const fn index1_of(place: u32) -> u32 {
    FIRST_INDEX1 + place
}

/// The place in its tree of the node of a compact tree at a position plus one.
#[inline(always)]
const fn place_of(index1: u32) -> u32 {
    index1.wrapping_sub(FIRST_INDEX1)
}

pub(crate) const KIND_DOCUMENT: u32 = 0;
pub(crate) const KIND_ELEMENT: u32 = 1;
pub(crate) const KIND_TEXT: u32 = 2;
pub(crate) const KIND_ATTRIBUTE: u32 = 3;
pub(crate) const KIND_NAMESPACE: u32 = 4;
pub(crate) const KIND_COMMENT: u32 = 5;
pub(crate) const KIND_PROCESSING_INSTRUCTION: u32 = 6;

/// The record of a node.
///
/// | kind | `a` | `b` |
/// |---|---|---|
/// | document | 0 | 0 |
/// | element | name id | number of namespace and attribute nodes it has |
/// | text | place in the text buffer | length |
/// | attribute | name id | place of the value in the value buffer |
/// | namespace | prefix id | namespace id |
/// | comment | place of the text in the value buffer | 0 |
/// | processing instruction | target name id | place of the data in the value buffer, or `u32::MAX` |
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct Record {
    /// The place of the parent, [`NO_PARENT`] for the document node.
    pub(crate) parent: u32,
    /// The kind in the top 3 bits, and the place of the last record of the
    /// subtree of the node.
    pub(crate) end_kind: u32,
    pub(crate) a: u32,
    pub(crate) b: u32,
}

const _: () = assert!(std::mem::size_of::<Record>() == 16);

impl Record {
    #[inline(always)]
    pub(crate) fn new(parent: u32, kind: u32, end: u32, a: u32, b: u32) -> Self {
        debug_assert!(kind <= KIND_PROCESSING_INSTRUCTION && end <= END_MASK);
        Record {
            parent,
            end_kind: (kind << KIND_SHIFT) | end,
            a,
            b,
        }
    }

    #[inline(always)]
    pub(crate) fn kind(&self) -> u32 {
        self.end_kind >> KIND_SHIFT
    }

    #[inline(always)]
    pub(crate) fn end(&self) -> u32 {
        self.end_kind & END_MASK
    }

    /// The number of namespace and attribute nodes after this node: [`Record::b`]
    /// of an element, 0 for the others.
    #[inline(always)]
    fn b_of_element(&self) -> u32 {
        if self.kind() == KIND_ELEMENT {
            self.b
        } else {
            0
        }
    }
}

/// A box holds 2^`BOX_BITS` of the record of a tree, but for the last box.
const BOX_BITS: u32 = 16;
const BOX_LEN: usize = 1 << BOX_BITS;
const BOX_MASK: u32 = (1 << BOX_BITS) - 1;

/// The storage of a compact tree.
#[derive(Clone)]
pub(crate) struct CompactTree {
    /// The record at place `p` is `boxes[p >> BOX_BITS][p & BOX_MASK]`. Each
    /// box has room for 2^16 but the last, which is sized to fit, so that a
    /// small tree stays small.
    boxes: Vec<Box<[Record]>>,
    /// The number of nodes.
    len: u32,
    /// The text of the text nodes in document order.
    texts: String,
    /// The attribute values, comments and processing instruction data, each
    /// with its length before it.
    values: String,
}

impl fmt::Debug for CompactTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CompactTree {{ {} nodes }}", self.len)
    }
}

impl CompactTree {
    /// The tree with the record of each node in `nodes`, in document order,
    /// and the buffers `texts` and `values`. There are at most [`MAX_NODES`]
    /// nodes.
    pub(crate) fn with_buffers(nodes: Vec<Record>, texts: String, values: String) -> Self {
        let len = u32::try_from(nodes.len()).expect("too many nodes");
        assert!(len <= MAX_NODES, "too many nodes");
        let mut boxes = Vec::with_capacity(nodes.len().div_ceil(BOX_LEN));
        if nodes.len() <= BOX_LEN {
            if !nodes.is_empty() {
                boxes.push(nodes.into_boxed_slice());
            }
        } else {
            for part in nodes.chunks(BOX_LEN) {
                boxes.push(Box::from(part));
            }
        }
        CompactTree {
            boxes,
            len,
            texts,
            values,
        }
    }

    /// The number of nodes.
    #[inline(always)]
    pub(crate) fn len(&self) -> u32 {
        self.len
    }

    /// The record at `place`.
    #[inline(always)]
    pub(crate) fn record(&self, place: u32) -> &Record {
        &self.boxes[(place >> BOX_BITS) as usize][(place & BOX_MASK) as usize]
    }

    /// The [`ParsedTree`] of this tree, with `key`.
    #[inline(always)]
    fn parsed_tree(&self, key: u32) -> ParsedTree {
        ParsedTree::compact(index1_of(0), index1_of(self.len - 1), key)
    }
}

const SLOT_BITS: u32 = 20;
const COUNT_BITS: u32 = 12;
const COUNT_MASK: u32 = (1 << COUNT_BITS) - 1;
/// The slots of a registry.
const MAX_SLOTS: usize = 1 << SLOT_BITS;
/// The number of trees a slot holds before it retires.
const MAX_COUNT: u32 = COUNT_MASK;

/// A slot of a [`Registry`].
#[derive(Clone, Debug)]
struct Entry {
    /// The tree in the slot, `None` for a slot without one.
    tree: Option<Box<CompactTree>>,
    /// The count in the key of the tree in the slot, or of the last tree in
    /// the slot; a slot that has this at [`MAX_COUNT`] and no tree is retired.
    count: u32,
    /// The slot plus one that is free after this one, 0 for none.
    next_free: u32,
}

/// The compact trees of an arena.
#[derive(Clone, Debug, Default)]
pub(crate) struct Registry {
    entries: Vec<Entry>,
    /// The first free slot plus one that can take a tree, 0 for none.
    first_free: u32,
}

impl Registry {
    /// Give `tree` a slot, and return its key: a free slot if there is one,
    /// else a new one. `None` if the registry has no room, with 2^20 slots
    /// that are in use or retired.
    pub(crate) fn add(&mut self, tree: CompactTree) -> Option<u32> {
        let tree = Some(Box::new(tree));
        if let Some(first_free) = self.first_free.checked_sub(1) {
            let entry = &mut self.entries[first_free as usize];
            debug_assert!(entry.tree.is_none() && entry.count < MAX_COUNT);
            entry.tree = tree;
            entry.count += 1;
            let count = entry.count;
            self.first_free = entry.next_free;
            return Some((first_free << COUNT_BITS) | count);
        }
        if self.entries.len() == MAX_SLOTS {
            return None;
        }
        let slot = self.entries.len() as u32;
        self.entries.push(Entry {
            tree,
            count: 1,
            next_free: 0,
        });
        Some((slot << COUNT_BITS) | 1)
    }

    /// Drop the tree with `key`, and free its slot; a slot that has held
    /// 4,095 trees retires instead. `false` if `key` finds no tree.
    pub(crate) fn remove(&mut self, key: u32) -> bool {
        let slot = key >> COUNT_BITS;
        let Some(entry) = self.entries.get_mut(slot as usize) else {
            return false;
        };
        if entry.count != key & COUNT_MASK || entry.tree.take().is_none() {
            return false;
        }
        if entry.count < MAX_COUNT {
            entry.next_free = self.first_free;
            self.first_free = slot + 1;
        }
        true
    }

    /// The tree with `key`, `None` if there is no such tree any more.
    #[inline(always)]
    pub(crate) fn get(&self, key: u32) -> Option<&CompactTree> {
        let entry = self.entries.get((key >> COUNT_BITS) as usize)?;
        if entry.count == key & COUNT_MASK {
            entry.tree.as_deref()
        } else {
            None
        }
    }

    /// The tree with `key`.
    ///
    /// Panics if there is no such tree any more.
    #[inline(always)]
    pub(crate) fn tree(&self, key: u32) -> &CompactTree {
        match self.get(key) {
            Some(tree) => tree,
            None => removed_tree(),
        }
    }

    /// The number of slots, retired ones included.
    pub(crate) fn slots(&self) -> usize {
        self.entries.len()
    }

    /// The number of trees.
    pub(crate) fn trees(&self) -> usize {
        self.entries.iter().filter(|e| e.tree.is_some()).count()
    }
}

// ---------------------------------------------------------------------------
// Reads of a tree by place.

#[inline(always)]
const fn is_abnormal(kind: u32) -> bool {
    kind == KIND_ATTRIBUTE || kind == KIND_NAMESPACE
}

#[inline(always)]
const fn has_children(kind: u32) -> bool {
    kind == KIND_DOCUMENT || kind == KIND_ELEMENT
}

/// The value read from a place of a buffer: a length of 6 bits to a byte, in
/// which bit 6 says that more follow, and then the text. So the buffer stays
/// a `String`, and a slice of it needs no check beyond its own.
fn push_value(buffer: &mut String, value: &str) -> u32 {
    let place = u32::try_from(buffer.len()).expect("the value buffer has room for 4 GiB");
    let mut length = value.len();
    loop {
        let low = (length & 0x3f) as u8;
        length >>= 6;
        if length == 0 {
            buffer.push(char::from(low));
            break;
        }
        buffer.push(char::from(low | 0x40));
    }
    buffer.push_str(value);
    place
}

impl CompactTree {
    /// The kind of the node at `place`.
    #[inline(always)]
    fn kind(&self, place: u32) -> u32 {
        self.record(place).kind()
    }

    /// The first child at `place`, namespace and attribute nodes included.
    #[inline(always)]
    fn first_child(&self, place: u32) -> Option<u32> {
        let record = self.record(place);
        (has_children(record.kind()) && place < record.end()).then_some(place + 1)
    }

    /// The first child of the node at `place` that is not a namespace or an
    /// attribute node. The record of a document holds 0 for these.
    #[inline(always)]
    fn first_normal_child(&self, place: u32) -> Option<u32> {
        let record = self.record(place);
        if !has_children(record.kind()) {
            return None;
        }
        let first = place + 1 + record.b;
        (first <= record.end()).then_some(first)
    }

    /// The last child at `place`, namespace and attribute nodes included: up
    /// from the end of the subtree of the node, in as many steps as it is
    /// deep.
    #[inline(always)]
    fn last_child(&self, place: u32) -> Option<u32> {
        self.first_child(place)?;
        let mut last = self.record(place).end();
        loop {
            let parent = self.record(last).parent;
            if parent == place {
                return Some(last);
            }
            last = parent;
        }
    }

    /// The next sibling of the node at `place`, namespace and attribute nodes
    /// included.
    #[inline(always)]
    fn next_sibling(&self, place: u32) -> Option<u32> {
        let record = self.record(place);
        if record.parent == NO_PARENT {
            return None;
        }
        let next = record.end() + 1;
        (next <= self.record(record.parent).end()).then_some(next)
    }

    /// The previous sibling of the node at `place`, namespace and attribute
    /// nodes included: up from the node before it, in as many steps as that
    /// sibling is deep.
    #[inline(always)]
    fn previous_sibling(&self, place: u32) -> Option<u32> {
        let parent = self.record(place).parent;
        if parent == NO_PARENT || place == parent + 1 {
            return None;
        }
        let mut previous = place - 1;
        loop {
            let up = self.record(previous).parent;
            if up == parent {
                return Some(previous);
            }
            previous = up;
        }
    }

    /// The node that entry `K` of the fields of a slot would refer to.
    #[inline(always)]
    fn link<const K: usize>(&self, place: u32) -> Option<u32> {
        match K {
            PARENT => {
                let parent = self.record(place).parent;
                (parent != NO_PARENT).then_some(parent)
            }
            PREVIOUS => self.previous_sibling(place),
            NEXT => self.next_sibling(place),
            FIRST => self.first_child(place),
            _ => self.last_child(place),
        }
    }

    /// The edge after the start of the node at `place` in a traversal: the
    /// start of its first child, without the namespace and attribute nodes
    /// if `NORMAL`, else its end. An edge is a place, and `true` for an end.
    #[inline(always)]
    fn edge_after_start<const NORMAL: bool>(&self, place: u32) -> (u32, bool) {
        let first = if NORMAL {
            self.first_normal_child(place)
        } else {
            self.first_child(place)
        };
        match first {
            Some(first) => (first, false),
            None => (place, true),
        }
    }

    /// The edge after the end of the node at `place` in a traversal of the
    /// node at `root`: the start of its next sibling, else the end of its
    /// parent, or none after the end of the root.
    #[inline(always)]
    fn edge_after_end(&self, place: u32, root: u32) -> Option<(u32, bool)> {
        if place == root {
            return None;
        }
        match self.next_sibling(place) {
            Some(next) => Some((next, false)),
            None => Some((self.record(place).parent, true)),
        }
    }

    /// The edge after the end of the node at `place` in a reverse traversal:
    /// the end of its last child, without the namespace and attribute nodes
    /// if `NORMAL`, else its start.
    #[inline(always)]
    fn reverse_edge_after_end<const NORMAL: bool>(&self, place: u32) -> (u32, bool) {
        let last = if NORMAL {
            self.last_normal_child(place)
        } else {
            self.last_child(place)
        };
        match last {
            Some(last) => (last, true),
            None => (place, false),
        }
    }

    /// The edge after the start of the node at `place` in a reverse traversal
    /// of the node at `root`: the end of its previous sibling, without the
    /// namespace and attribute nodes if `NORMAL`, else the start of its
    /// parent, or none after the start of the root.
    #[inline(always)]
    fn reverse_edge_after_start<const NORMAL: bool>(
        &self,
        place: u32,
        root: u32,
    ) -> Option<(u32, bool)> {
        if place == root {
            return None;
        }
        match self.previous_sibling(place) {
            Some(previous) if !NORMAL || !is_abnormal(self.kind(previous)) => {
                Some((previous, true))
            }
            _ => Some((self.record(place).parent, false)),
        }
    }

    /// The last child at `place` that is not a namespace or an attribute node.
    #[inline(always)]
    fn last_normal_child(&self, place: u32) -> Option<u32> {
        let last = self.last_child(place)?;
        (!is_abnormal(self.kind(last))).then_some(last)
    }

    /// The first node at `place` or after it, up to the end of the tree, that
    /// is not a namespace or an attribute node.
    #[inline(always)]
    fn normal_from(&self, mut place: u32) -> Option<u32> {
        while place < self.len {
            if !is_abnormal(self.kind(place)) {
                return Some(place);
            }
            place += 1;
        }
        None
    }

    /// The last node before `place` that is not a namespace or an attribute
    /// node.
    #[inline(always)]
    fn normal_before(&self, mut place: u32) -> Option<u32> {
        loop {
            place = place.checked_sub(1)?;
            if !is_abnormal(self.kind(place)) {
                return Some(place);
            }
        }
    }

    /// The text of a text node with `record`.
    #[inline(always)]
    fn text(&self, record: &Record) -> &str {
        let start = record.a as usize;
        &self.texts[start..start + record.b as usize]
    }

    /// The value at `place` in the value buffer.
    #[inline(always)]
    fn value(&self, place: u32) -> &str {
        let bytes = self.values.as_bytes();
        let mut at = place as usize;
        let mut length = 0usize;
        let mut shift = 0;
        loop {
            let byte = bytes[at];
            at += 1;
            length |= usize::from(byte & 0x3f) << shift;
            if byte & 0x40 == 0 {
                break;
            }
            shift += 6;
        }
        &self.values[at..at + length]
    }
}

// ---------------------------------------------------------------------------
// The arms: where a read of the arena finds no chunk for the position of a
// handle, which holds exactly for a node of a compact tree, it calls one of
// these. Each is out of line and cold, and takes the registry, the key of the
// tree and at most two positions, by value, with the direction or the subset
// as a const parameter; each gives at most two words back. So the read of a
// slot keeps its shape: the check of the chunk table it makes anyway leads
// here instead of to its panic. An arm never takes a reference to an iterator
// or to a part of one: that would keep the state of the walk in memory on the
// steps through slots too.

/// With the feature `compact-arm-count`, count a call of an arm.
macro_rules! arm_called {
    () => {
        #[cfg(feature = "compact-arm-count")]
        ARM_CALLS.with(|calls| calls.set(calls.get() + 1));
    };
}

#[cfg(feature = "compact-arm-count")]
thread_local! {
    /// The calls of the arms so far on this thread.
    static ARM_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The panic of a read of a node whose tree was removed.
#[cold]
#[inline(never)]
fn removed_tree() -> ! {
    panic!("a node of a removed compact tree")
}

/// The panic of a read that needs a stored value, which a node of a compact
/// tree does not have.
#[cold]
#[inline(never)]
pub(crate) fn no_stored_value() -> ! {
    panic!("a node of a compact tree has no stored value")
}

/// A read of the stored value of a node of the tree with `key`.
#[cold]
#[inline(never)]
pub(crate) fn no_value_arm(registry: &Registry, key: u32) -> ! {
    if registry.get(key).is_none() {
        removed_tree();
    }
    no_stored_value()
}

/// Whether the tree with `key` was removed.
#[cold]
#[inline(never)]
pub(crate) fn is_removed_arm(registry: &Registry, key: u32) -> bool {
    arm_called!();
    registry.get(key).is_none()
}

/// The node that entry `K` of the fields of a slot would refer to, as a
/// position plus one, 0 for none.
#[cold]
#[inline(never)]
pub(crate) fn link_arm<const K: usize>(registry: &Registry, key: u32, index1: u32) -> u32 {
    arm_called!();
    index1_or_0(registry.tree(key).link::<K>(place_of(index1)))
}

/// The next (`K` is `NEXT`) or the previous sibling of a node, if it is of the
/// same category as the node: both or neither are namespace or attribute
/// nodes, and these two do not mix.
#[cold]
#[inline(never)]
pub(crate) fn same_category_arm<const K: usize>(registry: &Registry, key: u32, index1: u32) -> u32 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    let sibling = tree.link::<K>(place);
    index1_or_0(sibling.filter(|&sibling| {
        let (a, b) = (tree.kind(place), tree.kind(sibling));
        a == b || !(is_abnormal(a) || is_abnormal(b))
    }))
}

/// The first child that is not a namespace or an attribute node.
#[cold]
#[inline(never)]
pub(crate) fn first_normal_child_arm(registry: &Registry, key: u32, index1: u32) -> u32 {
    arm_called!();
    index1_or_0(registry.tree(key).first_normal_child(place_of(index1)))
}

/// The last child that is not a namespace or an attribute node.
#[cold]
#[inline(never)]
pub(crate) fn last_normal_child_arm(registry: &Registry, key: u32, index1: u32) -> u32 {
    arm_called!();
    index1_or_0(registry.tree(key).last_normal_child(place_of(index1)))
}

/// Whether a node is neither a namespace nor an attribute node.
#[cold]
#[inline(never)]
pub(crate) fn is_normal_arm(registry: &Registry, key: u32, index1: u32) -> bool {
    arm_called!();
    !is_abnormal(registry.tree(key).kind(place_of(index1)))
}

/// The children of a node in `SUBSET` as the head and the tail of a walk along
/// siblings: the first in the low word and the place where the walk ends in
/// the high word, each a position plus one; the low word is 0 for none.
#[cold]
#[inline(never)]
pub(crate) fn children_bounds_arm<const SUBSET: u8>(
    registry: &Registry,
    key: u32,
    index1: u32,
) -> u64 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    let record = tree.record(place);
    if !has_children(record.kind()) {
        return 0;
    }
    let first = place + 1;
    let first_normal = first + record.b;
    let (head, tail) = match SUBSET {
        SUBSET_NORMAL => (first_normal, record.end()),
        SUBSET_ABNORMAL => (first, first_normal.wrapping_sub(1)),
        SUBSET_ATTRIBUTES => {
            let mut head = first;
            while head < first_normal && tree.kind(head) == KIND_NAMESPACE {
                head += 1;
            }
            (head, first_normal.wrapping_sub(1))
        }
        _ => (first, record.end()),
    };
    let end = if SUBSET == SUBSET_ABNORMAL || SUBSET == SUBSET_ATTRIBUTES {
        first_normal
    } else {
        record.end() + 1
    };
    if head >= end {
        return 0;
    }
    pack(index1_of(head), index1_of(tail))
}

/// Where a walk along siblings from a node ends, among the nodes of its
/// category: the last place that can hold a sibling when `K` is `NEXT`, the
/// first sibling otherwise, as a position plus one; 0 without a parent.
#[cold]
#[inline(never)]
pub(crate) fn sibling_tail_arm<const K: usize>(registry: &Registry, key: u32, index1: u32) -> u32 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    let record = tree.record(place);
    if record.parent == NO_PARENT {
        return 0;
    }
    let parent = tree.record(record.parent);
    let kind = record.kind();
    let first_normal = record.parent + 1 + parent.b;
    let tail = if K == NEXT {
        if is_abnormal(kind) {
            let mut tail = place;
            while tail + 1 < first_normal && tree.kind(tail + 1) == kind {
                tail += 1;
            }
            tail
        } else {
            parent.end()
        }
    } else if is_abnormal(kind) {
        let mut tail = place;
        while tail - 1 > record.parent && tree.kind(tail - 1) == kind {
            tail -= 1;
        }
        tail
    } else {
        first_normal
    };
    index1_of(tail)
}

/// A step along siblings from the node `head`, in the walk that ends at
/// `tail` (see [`sibling_tail_arm`]): the next `head`, 0 at the end.
#[cold]
#[inline(never)]
pub(crate) fn siblings_step_arm<const K: usize>(
    registry: &Registry,
    key: u32,
    head: u32,
    tail: u32,
) -> u32 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(head);
    if K == NEXT {
        let next = index1_of(tree.record(place).end() + 1);
        if next <= tail {
            next
        } else {
            0
        }
    } else if head == tail {
        0
    } else {
        index1_or_0(tree.previous_sibling(place))
    }
}

/// The first node after a node and its descendants, without namespace and
/// attribute nodes if `NORMAL`.
#[cold]
#[inline(never)]
pub(crate) fn following_start_arm<const NORMAL: bool>(
    registry: &Registry,
    key: u32,
    index1: u32,
) -> u32 {
    arm_called!();
    let tree = registry.tree(key);
    let after = tree.record(place_of(index1)).end() + 1;
    index1_or_0(if NORMAL {
        tree.normal_from(after)
    } else {
        (after < tree.len).then_some(after)
    })
}

/// The node after a node in document order, without namespace and attribute
/// nodes if `NORMAL`.
#[cold]
#[inline(never)]
pub(crate) fn following_step_arm<const NORMAL: bool>(
    registry: &Registry,
    key: u32,
    index1: u32,
) -> u32 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    let after = if NORMAL {
        place + 1 + tree.record(place).b_of_element()
    } else {
        place + 1
    };
    index1_or_0((after < tree.len).then_some(after))
}

/// The node where a reverse preorder walk without namespace and attribute
/// nodes starts from a node: the node itself, or the last such node before it.
#[cold]
#[inline(never)]
pub(crate) fn reverse_preorder_start_arm(registry: &Registry, key: u32, index1: u32) -> u32 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    if is_abnormal(tree.kind(place)) {
        index1_or_0(tree.normal_before(place))
    } else {
        index1
    }
}

/// The node before a node in document order, without namespace and attribute
/// nodes if `NORMAL`.
#[cold]
#[inline(never)]
pub(crate) fn reverse_preorder_step_arm<const NORMAL: bool>(
    registry: &Registry,
    key: u32,
    index1: u32,
) -> u32 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    index1_or_0(if NORMAL {
        tree.normal_before(place)
    } else {
        place.checked_sub(1)
    })
}

/// The edge after an edge of a traversal from `root`, of all nodes: a position
/// plus one, with bit 32 set for an end, 0 at the end of the traversal.
#[cold]
#[inline(never)]
pub(crate) fn traverse_step_arm<const END: bool>(
    registry: &Registry,
    key: u32,
    index1: u32,
    root: u32,
) -> u64 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    pack_edge(if END {
        tree.edge_after_end(place, place_of(root))
    } else {
        Some(tree.edge_after_start::<false>(place))
    })
}

/// The edge after an edge of a reverse traversal from `root`, as
/// [`traverse_step_arm`] gives an edge.
#[cold]
#[inline(never)]
pub(crate) fn reverse_traverse_step_arm<const NORMAL: bool, const END: bool>(
    registry: &Registry,
    key: u32,
    index1: u32,
    root: u32,
) -> u64 {
    arm_called!();
    let tree = registry.tree(key);
    let place = place_of(index1);
    pack_edge(if END {
        Some(tree.reverse_edge_after_end::<NORMAL>(place))
    } else {
        tree.reverse_edge_after_start::<NORMAL>(place, place_of(root))
    })
}

/// The tree of a node, for [`Xot::parsed_tree`](crate::Xot::parsed_tree).
#[cold]
#[inline(never)]
pub(crate) fn parsed_tree_arm(registry: &Registry, key: u32) -> ParsedTree {
    arm_called!();
    registry.tree(key).parsed_tree(key)
}

#[inline(always)]
const fn pack(low: u32, high: u32) -> u64 {
    low as u64 | (high as u64) << 32
}

#[inline(always)]
fn pack_edge(edge: Option<(u32, bool)>) -> u64 {
    match edge {
        Some((place, end)) => pack(index1_of(place), end as u32),
        None => 0,
    }
}

#[inline(always)]
fn index1_or_0(place: Option<u32>) -> u32 {
    match place {
        Some(place) => index1_of(place),
        None => 0,
    }
}

// ---------------------------------------------------------------------------
// The walks that a descendant walk and a traversal hold in the box they keep
// for a root that is not current: the steps through slots have no compact
// branch at all, and the tree is found once per walk.

/// The nodes of [`crate::arena::Descendants`] from a root in a compact tree.
#[derive(Clone, Copy)]
pub(crate) struct DescendantWalk<'a> {
    tree: &'a CompactTree,
    key: u32,
    /// The place of the next node.
    next: u32,
    /// The place of the last node of the subtree of the root.
    end: u32,
    /// Whether the walk leaves out namespace and attribute nodes.
    normal: bool,
}

impl<'a> DescendantWalk<'a> {
    pub(crate) fn new(registry: &'a Registry, key: u32, index1: u32, normal: bool) -> Self {
        let tree = registry.tree(key);
        let place = place_of(index1);
        let record = tree.record(place);
        DescendantWalk {
            tree,
            key,
            // a root without a place in the walk: nothing to give
            next: if normal && is_abnormal(record.kind()) {
                record.end() + 1
            } else {
                place
            },
            end: record.end(),
            normal,
        }
    }

    /// The next node.
    #[inline(always)]
    pub(crate) fn step(&mut self) -> Option<NodeId> {
        arm_called!();
        let place = self.next;
        if place > self.end {
            return None;
        }
        self.next = if self.normal {
            place + 1 + self.tree.record(place).b_of_element()
        } else {
            place + 1
        };
        Some(handle(place, self.key))
    }
}

/// The edges of [`crate::arena::Traverse`] from a root in a compact tree.
#[derive(Clone, Copy)]
pub(crate) struct TraverseWalk<'a> {
    tree: &'a CompactTree,
    key: u32,
    /// The next edge.
    next: Option<(u32, bool)>,
    /// The place of the root.
    root: u32,
    /// Whether the walk leaves out namespace and attribute nodes.
    normal: bool,
}

impl<'a> TraverseWalk<'a> {
    pub(crate) fn new(registry: &'a Registry, key: u32, index1: u32, normal: bool) -> Self {
        let tree = registry.tree(key);
        let place = place_of(index1);
        TraverseWalk {
            tree,
            key,
            next: (!normal || !is_abnormal(tree.kind(place))).then_some((place, false)),
            root: place,
            normal,
        }
    }

    /// The next edge.
    #[inline(always)]
    pub(crate) fn step(&mut self) -> Option<NodeEdge> {
        arm_called!();
        let (place, end) = self.next?;
        let node_id = handle(place, self.key);
        if end {
            self.next = self.tree.edge_after_end(place, self.root);
            Some(NodeEdge::End(node_id))
        } else {
            self.next = Some(if self.normal {
                self.tree.edge_after_start::<true>(place)
            } else {
                self.tree.edge_after_start::<false>(place)
            });
            Some(NodeEdge::Start(node_id))
        }
    }
}

/// The handle of the node at `place` of the tree with `key`.
#[inline(always)]
fn handle(place: u32, key: u32) -> NodeId {
    NodeId::compact(index1_of(place), key)
}

/// The node of a position plus one from an arm, 0 for none, of the tree with
/// `key`.
#[inline(always)]
pub(crate) fn node_or_none(index1: u32, key: u32) -> Option<NodeId> {
    (index1 != 0).then(|| NodeId::compact(index1, key))
}

// ---------------------------------------------------------------------------
// A copy of a parsed document as a compact tree, for the tests of this crate
// and for measurements of the reads, until a parse can make such a tree.

/// A read of a node by value, through the arms where it has no slot.
#[cfg(any(test, feature = "compact-copy"))]
#[cold]
#[inline(never)]
fn view_arm<'a>(registry: &'a Registry, key: u32, index1: u32) -> NodeView<'a> {
    arm_called!();
    let tree = registry.tree(key);
    let record = tree.record(place_of(index1));
    match record.kind() {
        KIND_DOCUMENT => NodeView::Document,
        KIND_ELEMENT => NodeView::Element(NameId(record.a)),
        KIND_TEXT => NodeView::Text(tree.text(record)),
        KIND_ATTRIBUTE => NodeView::Attribute(NameId(record.a), tree.value(record.b)),
        KIND_NAMESPACE => NodeView::Namespace(
            PrefixId::to_id(record.a as usize),
            NamespaceId::to_id(record.b as usize),
        ),
        KIND_COMMENT => NodeView::Comment(tree.value(record.a)),
        _ => NodeView::ProcessingInstruction(
            NameId(record.a),
            (record.b != NO_DATA).then(|| tree.value(record.b)),
        ),
    }
}

/// The text of a text node, through the arms where it has no slot.
#[cfg(any(test, feature = "compact-copy"))]
#[cold]
#[inline(never)]
fn text_arm(registry: &Registry, key: u32, index1: u32) -> Option<&str> {
    arm_called!();
    let tree = registry.tree(key);
    let record = tree.record(place_of(index1));
    (record.kind() == KIND_TEXT).then(|| tree.text(record))
}

#[cfg(any(test, feature = "compact-copy"))]
impl Xot {
    /// A compact copy of the document `root`, whose nodes have the places
    /// that the nodes of `root` have in document order. Only for the tests of
    /// this crate and for measurements; it goes away with the feature
    /// `compact-copy` once a parse can make a compact tree.
    pub fn compact_copy(&mut self, root: Node) -> Node {
        let nodes: Vec<Node> = self.all_descendants(root).collect();
        let places: HashMap<Node, u32> = nodes
            .iter()
            .enumerate()
            .map(|(place, &node)| (node, place as u32))
            .collect();
        let mut list = Vec::with_capacity(nodes.len());
        let (mut texts, mut values) = (String::new(), String::new());
        for (place, &node) in nodes.iter().enumerate() {
            let parent = if place == 0 {
                NO_PARENT
            } else {
                places[&self.parent(node).unwrap()]
            };
            let (kind, a, b) = match self.view(node) {
                NodeView::Document => (KIND_DOCUMENT, 0, 0),
                NodeView::Element(name) => (
                    KIND_ELEMENT,
                    name.0,
                    self.abnormal_children(node).count() as u32,
                ),
                NodeView::Text(text) => {
                    let start = texts.len() as u32;
                    texts.push_str(text);
                    (KIND_TEXT, start, text.len() as u32)
                }
                NodeView::Comment(text) => (KIND_COMMENT, push_value(&mut values, text), 0),
                NodeView::ProcessingInstruction(target, data) => (
                    KIND_PROCESSING_INSTRUCTION,
                    target.0,
                    match data {
                        Some(data) => push_value(&mut values, data),
                        None => NO_DATA,
                    },
                ),
                NodeView::Attribute(name, value) => {
                    (KIND_ATTRIBUTE, name.0, push_value(&mut values, value))
                }
                NodeView::Namespace(prefix, namespace) => (
                    KIND_NAMESPACE,
                    PrefixId::from_id(prefix) as u32,
                    NamespaceId::from_id(namespace) as u32,
                ),
            };
            list.push(Record::new(parent, kind, place as u32, a, b));
        }
        // the end of each subtree, from the last node up
        for place in (1..list.len()).rev() {
            let record: Record = list[place];
            let parent: &mut Record = &mut list[record.parent as usize];
            if record.end() > parent.end() {
                *parent = Record::new(
                    parent.parent,
                    parent.kind(),
                    record.end(),
                    parent.a,
                    parent.b,
                );
            }
        }
        let tree = CompactTree::with_buffers(list, texts, values);
        Node::new(self.arena.add_compact(tree))
    }

    /// What [`Xot::view`] gives for a node with a slot, and the same for a
    /// node of a compact tree, through the arms. See [`Xot::compact_copy`].
    #[inline]
    pub fn view_any(&self, node: Node) -> NodeView<'_> {
        let node_id = node.get();
        match self.arena.try_get(node_id) {
            Some(value) => value.view(),
            None => view_arm(self.arena.compact(), node_id.generation(), node_id.index1()),
        }
    }

    /// What [`Xot::text_str`] gives for a node with a slot, and the same for
    /// a node of a compact tree, through the arms. See [`Xot::compact_copy`].
    #[inline]
    pub fn text_str_any(&self, node: Node) -> Option<&str> {
        let node_id = node.get();
        match self.arena.try_get(node_id) {
            Some(Value::Text(text)) => Some(text.get()),
            Some(_) => None,
            None => text_arm(self.arena.compact(), node_id.generation(), node_id.index1()),
        }
    }

    /// The calls of the arms so far on this thread.
    #[cfg(feature = "compact-arm-count")]
    pub fn compact_arm_calls() -> u64 {
        ARM_CALLS.with(|calls| calls.get())
    }
}

#[cfg(test)]
mod read_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree of `len` nodes: a document node with text children.
    fn tree(len: u32) -> CompactTree {
        let mut nodes = vec![Record::new(NO_PARENT, KIND_DOCUMENT, len - 1, 0, 0)];
        nodes.extend((1..len).map(|place| Record::new(0, KIND_TEXT, place, place, 1)));
        CompactTree::with_buffers(nodes, String::new(), String::new())
    }

    #[test]
    fn a_record_holds_its_kind_and_the_end_of_its_subtree() {
        for kind in [
            KIND_DOCUMENT,
            KIND_ELEMENT,
            KIND_TEXT,
            KIND_ATTRIBUTE,
            KIND_NAMESPACE,
            KIND_COMMENT,
            KIND_PROCESSING_INSTRUCTION,
        ] {
            for end in [0, 1, MAX_NODES - 1] {
                let record = Record::new(5, kind, end, 6, 7);
                assert_eq!((record.kind(), record.end()), (kind, end));
                assert_eq!((record.parent, record.a, record.b), (5, 6, 7));
            }
        }
    }

    #[test]
    fn a_record_is_read_back_across_boxes() {
        for len in [
            1,
            2,
            BOX_LEN as u32 - 1,
            BOX_LEN as u32,
            BOX_LEN as u32 + 1,
            2 * BOX_LEN as u32 + 5,
        ] {
            let tree = tree(len);
            assert_eq!(tree.len(), len);
            for place in [1, len / 2, len - 1] {
                if place != 0 && place < len {
                    assert_eq!(tree.record(place).a, place);
                }
            }
            assert_eq!(tree.record(0).end(), len - 1);
        }
    }

    #[test]
    fn the_last_box_is_sized_to_fit() {
        let small = tree(3);
        assert_eq!(small.boxes.len(), 1);
        assert_eq!(small.boxes[0].len(), 3);
        let large = tree(BOX_LEN as u32 + 7);
        assert_eq!(large.boxes.len(), 2);
        assert_eq!(large.boxes[0].len(), BOX_LEN);
        assert_eq!(large.boxes[1].len(), 7);
    }

    #[test]
    fn add_gives_keys_that_find_the_tree() {
        let mut registry = Registry::default();
        let a = registry.add(tree(2)).unwrap();
        let b = registry.add(tree(3)).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, 0, "a key is never 0");
        assert_ne!(b, 0, "a key is never 0");
        assert_eq!(registry.get(a).unwrap().len(), 2);
        assert_eq!(registry.get(b).unwrap().len(), 3);
        assert_eq!((registry.slots(), registry.trees()), (2, 2));
    }

    #[test]
    fn a_key_that_was_never_given_finds_nothing() {
        let mut registry = Registry::default();
        assert!(registry.get(0).is_none());
        assert!(registry.get(1).is_none());
        let key = registry.add(tree(1)).unwrap();
        assert!(registry.get(key + 1).is_none(), "another count");
        assert!(
            registry.get(key + (1 << COUNT_BITS)).is_none(),
            "another slot"
        );
        assert!(!registry.remove(key + 1));
        assert!(!registry.remove(key + (1 << COUNT_BITS)));
        assert!(registry.get(key).is_some());
    }

    #[test]
    fn remove_drops_the_tree_and_the_key_finds_nothing() {
        let mut registry = Registry::default();
        let key = registry.add(tree(2)).unwrap();
        assert!(registry.remove(key));
        assert!(registry.get(key).is_none());
        assert!(!registry.remove(key), "removed once");
        assert_eq!((registry.slots(), registry.trees()), (1, 0));
    }

    #[test]
    fn a_free_slot_is_reused_with_a_new_key() {
        let mut registry = Registry::default();
        let a = registry.add(tree(2)).unwrap();
        let b = registry.add(tree(2)).unwrap();
        assert!(registry.remove(a));
        let c = registry.add(tree(4)).unwrap();
        assert_eq!(registry.slots(), 2, "the slot of the removed tree");
        assert_eq!(c >> COUNT_BITS, a >> COUNT_BITS);
        assert_eq!(c & COUNT_MASK, 2);
        assert!(registry.get(a).is_none(), "the old key finds nothing");
        assert!(!registry.remove(a), "and removes nothing");
        assert_eq!(registry.get(c).unwrap().len(), 4);
        assert_eq!(registry.get(b).unwrap().len(), 2);
    }

    #[test]
    fn a_slot_retires_after_4095_trees() {
        let mut registry = Registry::default();
        let mut keys = Vec::new();
        for _ in 0..4095 {
            let key = registry.add(tree(1)).unwrap();
            assert_eq!(key >> COUNT_BITS, 0);
            keys.push(key);
            assert!(registry.remove(key));
        }
        assert_eq!(keys.last().unwrap() & COUNT_MASK, 4095);
        assert_eq!(registry.slots(), 1);
        // the slot is retired, and the next tree takes a new one
        let key = registry.add(tree(1)).unwrap();
        assert_eq!(key >> COUNT_BITS, 1);
        assert_eq!(key & COUNT_MASK, 1);
        assert_eq!(registry.slots(), 2);
        for key in keys {
            assert!(registry.get(key).is_none(), "no old key finds a tree");
        }
    }

    #[test]
    fn a_full_registry_has_no_room() {
        // a registry at its full size, without 2^20 trees
        let empty = Entry {
            tree: None,
            count: MAX_COUNT,
            next_free: 0,
        };
        let mut registry = Registry {
            entries: vec![empty; MAX_SLOTS - 1],
            first_free: 0,
        };
        let key = registry.add(tree(1)).unwrap();
        assert_eq!(key >> COUNT_BITS, MAX_SLOTS as u32 - 1);
        assert!(registry.add(tree(1)).is_none());
        assert!(registry.get(key).is_some());
        // a freed slot takes the next tree again
        assert!(registry.remove(key));
        let again = registry.add(tree(2)).unwrap();
        assert_eq!(again >> COUNT_BITS, MAX_SLOTS as u32 - 1);
        assert_eq!(again & COUNT_MASK, 2);
    }

    #[test]
    fn the_largest_key_is_a_valid_key() {
        // slot 2^20 - 1 and count 4095 fit in a u32 and stay apart from
        // every other key
        let key = ((MAX_SLOTS as u32 - 1) << COUNT_BITS) | MAX_COUNT;
        assert_eq!(key, u32::MAX);
        let mut registry = Registry {
            entries: vec![
                Entry {
                    tree: None,
                    count: MAX_COUNT,
                    next_free: 0,
                };
                MAX_SLOTS - 1
            ],
            first_free: 0,
        };
        registry.entries.push(Entry {
            tree: Some(Box::new(tree(1))),
            count: MAX_COUNT,
            next_free: 0,
        });
        assert!(registry.get(key).is_some());
        assert!(registry.remove(key));
        assert!(registry.get(key).is_none());
        assert!(registry.add(tree(1)).is_none(), "retired");
    }

    #[test]
    fn a_clone_keeps_the_trees_and_their_keys() {
        let mut registry = Registry::default();
        let a = registry.add(tree(2)).unwrap();
        let b = registry.add(tree(3)).unwrap();
        registry.remove(a);
        let copy = registry.clone();
        assert!(copy.get(a).is_none());
        assert_eq!(copy.get(b).unwrap().len(), 3);
    }

    #[test]
    fn the_registry_can_be_shared_between_threads() {
        fn check<T: Send + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>(_: &T) {}
        let mut registry = Registry::default();
        let key = registry.add(tree(2)).unwrap();
        check(&registry);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| registry.get(key).unwrap().len());
            assert_eq!(reader.join().unwrap(), 2);
        });
    }
}
