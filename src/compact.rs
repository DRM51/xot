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
//! The text of the text nodes sits in one [`Buffer`], in document order; the
//! attribute values, comments and processing instruction data in another.
//! [`sink::CompactSink`] builds a tree during a parse.
//!
//! A [`Registry`], in the arena, holds the compact trees of a `Xot`.
//! It finds a tree from a key in O(1): 20 bits for a slot of the registry and
//! 12 for the number of times that slot has been used, starting at 1. A key
//! is never 0, and a key of a removed tree finds nothing: the count of the
//! slot went up, or the slot holds no tree. A slot retires after 4,095 trees,
//! so a registry holds at most 2^20 trees at once and about 2^32 over its
//! life.
use std::borrow::Cow;
use std::fmt;
use std::sync::OnceLock;

use ahash::HashMap;

use crate::arena::{NodeEdge, NodeId, FIRST, NEXT, PARENT, PREVIOUS};
use crate::id::IdIndex;
use crate::parsedtree::ParsedTree;
use crate::xmlvalue::{Namespace, NodeView, ValueType};
use crate::xotdata::XmlArena;
use crate::{NameId, NamespaceId, PrefixId};

pub mod reader;
mod sink;
mod walk;

pub use reader::CompactReader;
pub(crate) use sink::CompactSink;
pub(crate) use walk::CompactOutputWalk;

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
/// namespace or attribute nodes, those that are, the attribute nodes, or the
/// namespace nodes.
pub(crate) const SUBSET_ALL: u8 = 0;
pub(crate) const SUBSET_NORMAL: u8 = 1;
pub(crate) const SUBSET_ABNORMAL: u8 = 2;
pub(crate) const SUBSET_ATTRIBUTES: u8 = 3;
/// The namespace nodes among the children of a node.
pub(crate) const SUBSET_NAMESPACES: u8 = 4;

/// The position plus one of the node at `place` of a compact tree.
#[inline(always)]
const fn index1_of(place: u32) -> u32 {
    FIRST_INDEX1 + place
}

/// The place in its tree of the node of a compact tree at a position plus one.
#[inline(always)]
pub(crate) const fn place_of(index1: u32) -> u32 {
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

    /// The subtree of the node ends at `end`.
    #[inline(always)]
    fn set_end(&mut self, end: u32) {
        self.end_kind = (self.end_kind & !END_MASK) | end;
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

/// The first two chunks of a [`Buffer`] hold 2^`CHUNK_BITS` bytes each.
const CHUNK_BITS: u32 = 10;
/// The chunks of a [`Buffer`] when each of its places is in use.
const MAX_CHUNKS: usize = (32 - CHUNK_BITS) as usize + 1;

/// The room of the chunk `chunk` of a [`Buffer`]: each chunk has the room
/// that those before it have together, from the second on, so places of 32
/// bits reach them all.
#[inline(always)]
const fn chunk_size(chunk: usize) -> usize {
    1usize << (CHUNK_BITS as usize + chunk.saturating_sub(1))
}

/// The place in a [`Buffer`] of the first byte of the chunk `chunk`.
#[inline(always)]
const fn chunk_start(chunk: usize) -> u32 {
    if chunk == 0 {
        0
    } else {
        1 << (CHUNK_BITS as usize + chunk - 1)
    }
}

/// The chunk of a place of a [`Buffer`], and where the place is in that chunk.
#[inline(always)]
const fn chunk_of(place: u32) -> (usize, usize) {
    let chunk = 32 - (place >> CHUNK_BITS).leading_zeros();
    let at = place & ((1 << (CHUNK_BITS + chunk.saturating_sub(1))) - 1);
    (chunk as usize, at as usize)
}

/// Text in chunks, each at least the size of the one before it.
///
/// A chunk never moves, so that growth copies nothing and never holds two
/// copies. A piece of text that does not fit in what is left of a chunk starts
/// the next chunk that it fits in: so a piece never straddles two chunks, and
/// is one slice. A place of 32 bits tells both the chunk and the place in it,
/// and places grow in the order the pieces came. The last byte of a chunk
/// stays free: so the place after the last piece is still in its chunk, an
/// empty piece has a place like any other, and no place is [`NO_DATA`].
#[derive(Clone)]
struct Buffer {
    /// One at least, and the last one takes what comes. A chunk that was
    /// left out is empty and takes no memory.
    chunks: Vec<String>,
}

impl Buffer {
    fn new() -> Self {
        Buffer {
            chunks: vec![String::new()],
        }
    }

    /// The place that a piece gets if it fits in the last chunk.
    #[inline(always)]
    fn next_place(&self) -> u32 {
        let last = self.chunks.len() - 1;
        chunk_start(last) + self.chunks[last].len() as u32
    }

    /// Whether `len` more bytes fit in the last chunk.
    #[inline(always)]
    fn fits(&self, len: usize) -> bool {
        let last = self.chunks.len() - 1;
        self.chunks[last].len() + len < chunk_size(last)
    }

    /// Start the first chunk after the last one that holds `len` bytes;
    /// `None` if there is none, with all 2^32 places taken.
    #[cold]
    #[inline(never)]
    fn next_chunk(&mut self, len: usize) -> Option<()> {
        let mut next = self.chunks.len();
        while next < MAX_CHUNKS && chunk_size(next) <= len {
            next += 1;
        }
        if next == MAX_CHUNKS {
            return None;
        }
        self.chunks.resize(next, String::new());
        self.chunks.push(String::with_capacity(chunk_size(next)));
        Some(())
    }

    /// Add `piece`, and give its place; `None` if it does not fit in the
    /// places of a buffer.
    #[inline]
    fn push(&mut self, piece: &str) -> Option<u32> {
        if !self.fits(piece.len()) {
            self.next_chunk(piece.len())?;
        }
        let place = self.next_place();
        let last = self.chunks.len() - 1;
        self.chunks[last].push_str(piece);
        Some(place)
    }

    /// Add `more` to the piece of `len` bytes at `place`, which came last,
    /// and give its place: that place, or a new one if the piece no longer
    /// fits in its chunk. `None` if it does not fit in the places of a buffer.
    fn extend(&mut self, place: u32, len: u32, more: &str) -> Option<u32> {
        if self.fits(more.len()) {
            let last = self.chunks.len() - 1;
            self.chunks[last].push_str(more);
            return Some(place);
        }
        let len = len as usize;
        self.next_chunk(len + more.len())?;
        let new_place = self.next_place();
        let (chunk, at) = chunk_of(place);
        let at_last = self.chunks.len() - 1;
        let (before, last) = self.chunks.split_at_mut(at_last);
        last[0].push_str(&before[chunk][at..at + len]);
        last[0].push_str(more);
        before[chunk].truncate(at);
        Some(new_place)
    }

    /// Give back the room that nothing uses.
    fn shrink(&mut self) {
        for chunk in &mut self.chunks {
            chunk.shrink_to_fit();
        }
        self.chunks.shrink_to_fit();
    }

    /// The text from `start` to the end of the `last_len` bytes at `last`:
    /// one slice if they are in one chunk, else joined. All that is in the
    /// chunks between is part of it, in order, with nothing else in between.
    fn range(&self, start: u32, last: u32, last_len: u32) -> Cow<'_, str> {
        let (first_chunk, first_at) = chunk_of(start);
        let (last_chunk, last_at) = chunk_of(last);
        let last_end = last_at + last_len as usize;
        if first_chunk == last_chunk {
            return Cow::Borrowed(&self.chunks[first_chunk][first_at..last_end]);
        }
        let first = &self.chunks[first_chunk][first_at..];
        let middle = &self.chunks[first_chunk + 1..last_chunk];
        let end = &self.chunks[last_chunk][..last_end];
        let len = first.len() + middle.iter().map(String::len).sum::<usize>() + end.len();
        let mut joined = String::with_capacity(len);
        joined.push_str(first);
        for chunk in middle {
            joined.push_str(chunk);
        }
        joined.push_str(end);
        Cow::Owned(joined)
    }

    /// The `len` bytes at `place`, all in one chunk.
    #[inline(always)]
    fn get(&self, place: u32, len: u32) -> &str {
        let (chunk, at) = chunk_of(place);
        &self.chunks[chunk][at..at + len as usize]
    }

    /// The bytes that memory holds for this buffer.
    #[cfg(test)]
    fn heap_bytes(&self) -> usize {
        self.chunks.iter().map(String::capacity).sum::<usize>()
            + self.chunks.capacity() * std::mem::size_of::<String>()
    }
}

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
    texts: Buffer,
    /// The attribute values, comments and processing instruction data, each
    /// with its length before it.
    values: Buffer,
    /// The place of the element with each `xml:id` value, if there are any.
    ids: Option<Box<HashMap<Box<str>, u32>>>,
    /// For each place, the place of the previous sibling, [`NO_PARENT`] for
    /// none. A walk back along siblings makes this after
    /// [`STEPS_BEFORE_ARRAY`] steps; a single read of a previous sibling never
    /// does.
    previous: OnceLock<Box<[u32]>>,
}

/// The steps along siblings that a walk back climbs, before it makes the
/// array of the previous sibling of each node.
const STEPS_BEFORE_ARRAY: u32 = 64;

impl fmt::Debug for CompactTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CompactTree {{ {} nodes }}", self.len)
    }
}

impl CompactTree {
    /// The number of nodes.
    #[cfg(test)]
    pub(crate) fn len(&self) -> u32 {
        self.len
    }

    /// The record at `place`.
    #[inline(always)]
    pub(crate) fn record(&self, place: u32) -> &Record {
        &self.boxes[(place >> BOX_BITS) as usize][(place & BOX_MASK) as usize]
    }

    /// The position plus one of the last node of this tree: with the key,
    /// all that its [`ParsedTree`] needs, as every compact tree starts at
    /// [`FIRST_INDEX1`].
    #[inline(always)]
    fn last_index1(&self) -> u32 {
        index1_of(self.len - 1)
    }
}

const SLOT_BITS: u32 = 20;
const COUNT_BITS: u32 = 12;
const COUNT_MASK: u32 = (1 << COUNT_BITS) - 1;
/// The slots of a registry.
const MAX_SLOTS: usize = 1 << SLOT_BITS;
/// The number of trees a slot holds before it retires.
const MAX_COUNT: u32 = COUNT_MASK;

#[cfg(test)]
thread_local! {
    /// Tests lower these two numbers, so that small documents reach them.
    pub(crate) static TEST_MOST_SLOTS: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_SLOTS) };
    pub(crate) static TEST_MOST_NODES: std::cell::Cell<u32> = const { std::cell::Cell::new(MAX_NODES) };
}

/// `value` set in `most` for the time of `call`; the value before is set back
/// after it, also when `call` panics.
#[cfg(test)]
pub(crate) fn with_most<T: Copy + 'static, R>(
    most: &'static std::thread::LocalKey<std::cell::Cell<T>>,
    value: T,
    call: impl FnOnce() -> R,
) -> R {
    struct Restore<T: Copy + 'static>(&'static std::thread::LocalKey<std::cell::Cell<T>>, T);
    impl<T: Copy + 'static> Drop for Restore<T> {
        fn drop(&mut self) {
            let before = self.1;
            self.0.with(|most| most.set(before));
        }
    }
    let before = most.with(|most| most.replace(value));
    let _restore = Restore(most, before);
    call()
}

/// The most slots of a registry.
#[inline(always)]
fn most_slots() -> usize {
    #[cfg(test)]
    return TEST_MOST_SLOTS.with(std::cell::Cell::get);
    #[cfg(not(test))]
    MAX_SLOTS
}

/// The most nodes of a compact tree.
#[inline(always)]
fn most_nodes() -> u32 {
    #[cfg(test)]
    return TEST_MOST_NODES.with(std::cell::Cell::get);
    #[cfg(not(test))]
    MAX_NODES
}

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
    /// The documents that were asked for as compact trees and parsed mutable.
    fallbacks: u64,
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
        if !self.has_room() {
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

    /// Whether [`Registry::add`] can take a tree.
    #[inline]
    pub(crate) fn has_room(&self) -> bool {
        self.first_free != 0 || self.entries.len() < most_slots()
    }

    /// A document that was asked for as a compact tree was parsed mutable.
    pub(crate) fn count_fallback(&mut self) {
        self.fallbacks += 1;
    }

    /// The documents that were asked for as compact trees and parsed mutable.
    pub(crate) fn fallbacks(&self) -> u64 {
        self.fallbacks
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

impl Buffer {
    /// Add `value` with its length before it, and give its place: a length
    /// of 6 bits to a byte, in which bit 6 says that more follow, and then the
    /// text. So the chunk stays a `String`, and a slice of it needs no check
    /// beyond its own. `None` if it does not fit in the places of a buffer.
    #[inline]
    fn push_value(&mut self, value: &str) -> Option<u32> {
        let mut prefix = 1;
        let mut more = value.len() >> 6;
        while more != 0 {
            prefix += 1;
            more >>= 6;
        }
        if !self.fits(prefix + value.len()) {
            self.next_chunk(prefix + value.len())?;
        }
        let place = self.next_place();
        let last = self.chunks.len() - 1;
        let chunk = &mut self.chunks[last];
        let mut length = value.len();
        loop {
            let low = (length & 0x3f) as u8;
            length >>= 6;
            if length == 0 {
                chunk.push(char::from(low));
                break;
            }
            chunk.push(char::from(low | 0x40));
        }
        chunk.push_str(value);
        Some(place)
    }

    /// The value at `place` that [`Buffer::push_value`] gave.
    #[inline(always)]
    fn value(&self, place: u32) -> &str {
        let (chunk, mut at) = chunk_of(place);
        let chunk = &self.chunks[chunk];
        let bytes = chunk.as_bytes();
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
        &chunk[at..at + length]
    }
}

impl CompactTree {
    /// The kind of the node at `place`.
    #[inline(always)]
    fn kind(&self, place: u32) -> u32 {
        self.record(place).kind()
    }

    /// How many of the nodes at the places from `first` up to `past`, which
    /// are the namespace and attribute nodes of an element, are namespace
    /// nodes: they come first.
    #[inline(always)]
    fn namespace_count(&self, first: u32, past: u32) -> u32 {
        let mut place = first;
        while place < past && self.kind(place) == KIND_NAMESPACE {
            place += 1;
        }
        place - first
    }

    /// The text of the subtree from `place`, whose last record is at `end`:
    /// the text buffer holds it in document order, from its first text node to
    /// its last one, and nothing else.
    #[inline(always)]
    fn subtree_text(&self, place: u32, end: u32) -> Cow<'_, str> {
        let mut first = place + 1;
        loop {
            if first > end {
                return Cow::Borrowed("");
            }
            if self.kind(first) == KIND_TEXT {
                break;
            }
            first += 1;
        }
        let mut last = end;
        while self.kind(last) != KIND_TEXT {
            last -= 1;
        }
        let (start, last) = (self.record(first).a, self.record(last));
        if start == last.a {
            return Cow::Borrowed(self.text(last));
        }
        self.texts.range(start, last.a, last.b)
    }

    /// The previous sibling of the node at `place`, namespace and attribute
    /// nodes included, in a walk back along siblings that took `steps` steps:
    /// from the array if there is one or if it is time to make it.
    #[inline(always)]
    fn previous_in_walk(&self, place: u32, steps: u32) -> Option<u32> {
        let previous = match self.previous.get() {
            Some(previous) => previous,
            None if steps > STEPS_BEFORE_ARRAY => self.previous_array(),
            None => return self.previous_sibling(place),
        };
        let previous = previous[place as usize];
        (previous != NO_PARENT).then_some(previous)
    }

    /// The array of the previous sibling of each node, made if it is not
    /// there yet.
    #[inline]
    fn previous_array(&self) -> &[u32] {
        if self.previous.get().is_none() {
            // two threads can come here at once: one keeps its array
            let _ = self.previous.set(self.make_previous_array());
        }
        self.previous.get().expect("the array is there now")
    }

    /// The array of the previous sibling of each node, in one pass over the
    /// nodes in document order: at any node, the open nodes are those with a
    /// child so far on the path to it, each with its last child so far.
    #[cold]
    #[inline(never)]
    fn make_previous_array(&self) -> Box<[u32]> {
        let mut previous = vec![NO_PARENT; self.len as usize].into_boxed_slice();
        let mut open: Vec<(u32, u32)> = Vec::new();
        let mut place = 0;
        for nodes in &self.boxes {
            for record in nodes.iter() {
                let parent = record.parent;
                while open
                    .last()
                    .is_some_and(|&(open_node, _)| open_node > parent)
                {
                    open.pop();
                }
                match open.last_mut() {
                    Some((open_node, last)) if *open_node == parent => {
                        previous[place as usize] = *last;
                        *last = place;
                    }
                    _ if parent != NO_PARENT => open.push((parent, place)),
                    _ => {}
                }
                place += 1;
            }
        }
        previous
    }

    /// Where a walk along siblings from a node ends, among the nodes of its
    /// category: the last place that can hold a sibling when `K` is `NEXT`,
    /// the first sibling otherwise; `None` without a parent.
    #[inline(always)]
    fn sibling_tail<const K: usize>(&self, place: u32) -> Option<u32> {
        let record = self.record(place);
        if record.parent == NO_PARENT {
            return None;
        }
        let parent = self.record(record.parent);
        let kind = record.kind();
        let first_normal = record.parent + 1 + parent.b;
        Some(if K == NEXT {
            if is_abnormal(kind) {
                let mut tail = place;
                while tail + 1 < first_normal && self.kind(tail + 1) == kind {
                    tail += 1;
                }
                tail
            } else {
                parent.end()
            }
        } else if is_abnormal(kind) {
            let mut tail = place;
            while tail - 1 > record.parent && self.kind(tail - 1) == kind {
                tail -= 1;
            }
            tail
        } else {
            first_normal
        })
    }

    /// The node at `place`, by value.
    #[inline(always)]
    pub(crate) fn view(&self, place: u32) -> NodeView<'_> {
        let record = self.record(place);
        match record.kind() {
            KIND_DOCUMENT => NodeView::Document,
            KIND_ELEMENT => NodeView::Element(NameId(record.a)),
            KIND_TEXT => NodeView::Text(self.text(record)),
            KIND_ATTRIBUTE => NodeView::Attribute(NameId(record.a), self.value(record.b)),
            KIND_NAMESPACE => NodeView::Namespace(
                PrefixId::to_id(record.a as usize),
                NamespaceId::to_id(record.b as usize),
            ),
            KIND_COMMENT => NodeView::Comment(self.value(record.a)),
            _ => NodeView::ProcessingInstruction(
                NameId(record.a),
                (record.b != NO_DATA).then(|| self.value(record.b)),
            ),
        }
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
        self.texts.get(record.a, record.b)
    }

    /// The value at `place` in the value buffer.
    #[inline(always)]
    fn value(&self, place: u32) -> &str {
        self.values.value(place)
    }

    /// The place of the element with the `xml:id` value `id`.
    #[inline]
    pub(crate) fn xml_id(&self, id: &str) -> Option<u32> {
        self.ids.as_ref()?.get(id).copied()
    }
}

// ---------------------------------------------------------------------------
// The arms: where a read of the arena finds no chunk for the position of a
// handle, which holds exactly for a node of a compact tree, it calls one of
// these. Each is out of line and cold, and takes the registry, the key of the
// tree and at most two positions, by value, with the direction or the subset
// as a const parameter; each gives at most two words back, in registers. So
// the read of a slot keeps its shape: the check of the chunk table it makes
// anyway leads here instead of to its panic. An arm never takes a reference
// to an iterator or to a part of one: that would keep the state of the walk
// in memory on the steps through slots too.
//
// Three arms give more, as what they read does not fit in two words: a name
// and a string (`attribute_arm`, `processing_instruction_arm`) and a whole
// node by value (`view_arm`). The ABI returns their results through memory, in
// a place the caller sets aside for the arm, from which the read copies or
// converts what it gives; the read of a node with a slot never shares it.

/// The panic of a read of a node whose tree was removed.
#[cold]
#[inline(never)]
pub(crate) fn removed_tree() -> ! {
    panic!("a node of a removed compact tree")
}

/// The panic of a read that needs a stored value, which a node of a compact
/// tree does not have.
#[cold]
#[inline(never)]
pub(crate) fn no_stored_value() -> ! {
    panic!("a node of a compact tree has no stored value")
}

/// The panic of a change that has no `Result` to give the read-only error in.
#[cold]
#[inline(never)]
pub(crate) fn read_only() -> ! {
    panic!("a node of a compact tree cannot be changed")
}

/// A change of a node of the tree with `key` that has no `Result` to give the
/// read-only error in: the panic of a removed tree if the tree was removed,
/// as for a read, and else the read-only panic.
#[cold]
#[inline(never)]
pub(crate) fn read_only_arm(registry: &Registry, key: u32) -> ! {
    check_tree(registry, key);
    read_only()
}

/// The check that the tree with `key` is there, for
/// [`Xot::remove`](crate::Xot::remove) of a node of it: it panics, as a read
/// does, if the tree was removed.
#[cold]
#[inline(never)]
pub(crate) fn check_tree(registry: &Registry, key: u32) {
    if registry.get(key).is_none() {
        removed_tree();
    }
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
    registry.get(key).is_none()
}

/// The node that entry `K` of the fields of a slot would refer to, as a
/// position plus one, 0 for none.
#[cold]
#[inline(never)]
pub(crate) fn link_arm<const K: usize>(registry: &Registry, key: u32, index1: u32) -> u32 {
    index1_or_0(registry.tree(key).link::<K>(place_of(index1)))
}

/// The next (`K` is `NEXT`) or the previous sibling of a node, if it is of the
/// same category as the node: both or neither are namespace or attribute
/// nodes, and these two do not mix.
#[cold]
#[inline(never)]
pub(crate) fn same_category_arm<const K: usize>(registry: &Registry, key: u32, index1: u32) -> u32 {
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
    index1_or_0(registry.tree(key).first_normal_child(place_of(index1)))
}

/// The last child that is not a namespace or an attribute node.
#[cold]
#[inline(never)]
pub(crate) fn last_normal_child_arm(registry: &Registry, key: u32, index1: u32) -> u32 {
    index1_or_0(registry.tree(key).last_normal_child(place_of(index1)))
}

/// Whether a node is neither a namespace nor an attribute node.
#[cold]
#[inline(never)]
pub(crate) fn is_normal_arm(registry: &Registry, key: u32, index1: u32) -> bool {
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
    let tree = registry.tree(key);
    let place = place_of(index1);
    let record = tree.record(place);
    if !has_children(record.kind()) {
        return 0;
    }
    let first = place + 1;
    let first_normal = first + record.b;
    // the first node of the subset, and the place after its last
    let (head, past) = match SUBSET {
        SUBSET_NORMAL => (first_normal, record.end() + 1),
        SUBSET_ABNORMAL => (first, first_normal),
        SUBSET_ATTRIBUTES => (
            first + tree.namespace_count(first, first_normal),
            first_normal,
        ),
        SUBSET_NAMESPACES => (first, first + tree.namespace_count(first, first_normal)),
        _ => (first, record.end() + 1),
    };
    if head >= past {
        return 0;
    }
    pack(index1_of(head), index1_of(past - 1))
}

/// Where a walk along siblings from a node ends, among the nodes of its
/// category: the last place that can hold a sibling when `K` is `NEXT`, the
/// first sibling otherwise, as a position plus one; 0 without a parent.
#[cold]
#[inline(never)]
pub(crate) fn sibling_tail_arm<const K: usize>(registry: &Registry, key: u32, index1: u32) -> u32 {
    index1_or_0(registry.tree(key).sibling_tail::<K>(place_of(index1)))
}

/// A step along siblings from the node `head`, in the walk that ends at the
/// low word of `tail_steps` (see [`sibling_tail_arm`]), and took as many steps
/// as its high word says: the next `head`, 0 at the end.
#[cold]
#[inline(never)]
pub(crate) fn siblings_step_arm<const K: usize>(
    registry: &Registry,
    key: u32,
    head: u32,
    tail_steps: u64,
) -> u32 {
    let tree = registry.tree(key);
    let place = place_of(head);
    let tail = tail_steps as u32;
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
        index1_or_0(tree.previous_in_walk(place, (tail_steps >> 32) as u32))
    }
}

/// The previous sibling of a node in a walk back that took `steps` steps, as a
/// position plus one, 0 for none.
#[cold]
#[inline(never)]
pub(crate) fn previous_in_walk_arm(registry: &Registry, key: u32, index1: u32, steps: u32) -> u32 {
    index1_or_0(registry.tree(key).previous_in_walk(place_of(index1), steps))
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
    let tree = registry.tree(key);
    let place = place_of(index1);
    pack_edge(if END {
        Some(tree.reverse_edge_after_end::<NORMAL>(place))
    } else {
        tree.reverse_edge_after_start::<NORMAL>(place, place_of(root))
    })
}

/// The element with the `xml:id` value `id` of the tree of the node
/// `document`, if that is the document node of the tree: the tree keeps its
/// own map, which goes with it.
#[cold]
#[inline(never)]
pub(crate) fn xml_id_arm(registry: &Registry, document: NodeId, id: &str) -> Option<NodeId> {
    let key = document.generation();
    let tree = registry.tree(key);
    if document.index1() != FIRST_INDEX1 {
        return None;
    }
    tree.xml_id(id).map(|place| handle(place, key))
}

/// The tree of a node, for [`Xot::parsed_tree`](crate::Xot::parsed_tree):
/// the position plus one of its last node, which [`parsed_tree_of`] makes the
/// [`ParsedTree`] from. A `ParsedTree` takes three words, which would come
/// back through memory.
#[cold]
#[inline(never)]
pub(crate) fn parsed_tree_arm(registry: &Registry, key: u32) -> u32 {
    registry.tree(key).last_index1()
}

/// The [`ParsedTree`] of the compact tree with `key`, whose last node is at
/// the position plus one `last`, as [`parsed_tree_arm`] gives it.
#[inline(always)]
pub(crate) fn parsed_tree_of(last: u32, key: u32) -> ParsedTree {
    ParsedTree::compact(FIRST_INDEX1, last, key)
}

/// What [`view_arm`] gives: a node by value, in a type of its own. The read
/// that calls the arm copies the view out of it, so that the arm writes into a
/// place of its own and never into the result that the read of a node with a
/// slot gives in registers.
pub(crate) struct ArmView<'a>(pub(crate) NodeView<'a>);

/// A node by value.
#[cold]
#[inline(never)]
pub(crate) fn view_arm(arena: &XmlArena, node_id: NodeId) -> ArmView<'_> {
    let (registry, key, index1) = arena.compact_node(node_id);
    ArmView(registry.tree(key).view(place_of(index1)))
}

/// The type of a node.
#[cold]
#[inline(never)]
pub(crate) fn value_type_arm(arena: &XmlArena, node_id: NodeId) -> ValueType {
    let (registry, key, index1) = arena.compact_node(node_id);
    value_type_of(registry.tree(key).kind(place_of(index1)))
}

/// The type of a node of a kind.
#[inline(always)]
const fn value_type_of(kind: u32) -> ValueType {
    match kind {
        KIND_DOCUMENT => ValueType::Document,
        KIND_ELEMENT => ValueType::Element,
        KIND_TEXT => ValueType::Text,
        KIND_ATTRIBUTE => ValueType::Attribute,
        KIND_NAMESPACE => ValueType::Namespace,
        KIND_COMMENT => ValueType::Comment,
        _ => ValueType::ProcessingInstruction,
    }
}

/// The text of a text node.
#[cold]
#[inline(never)]
pub(crate) fn text_arm(arena: &XmlArena, node_id: NodeId) -> Option<&str> {
    let (registry, key, index1) = arena.compact_node(node_id);
    let tree = registry.tree(key);
    let record = tree.record(place_of(index1));
    (record.kind() == KIND_TEXT).then(|| tree.text(record))
}

/// The text of a comment.
#[cold]
#[inline(never)]
pub(crate) fn comment_arm(arena: &XmlArena, node_id: NodeId) -> Option<&str> {
    let (registry, key, index1) = arena.compact_node(node_id);
    let tree = registry.tree(key);
    let record = tree.record(place_of(index1));
    (record.kind() == KIND_COMMENT).then(|| tree.value(record.a))
}

/// The name of an element.
#[cold]
#[inline(never)]
pub(crate) fn element_name_arm(arena: &XmlArena, node_id: NodeId) -> Option<NameId> {
    let (registry, key, index1) = arena.compact_node(node_id);
    let record = registry.tree(key).record(place_of(index1));
    (record.kind() == KIND_ELEMENT).then_some(NameId(record.a))
}

/// The name of an element or an attribute, or the target of a processing
/// instruction.
#[cold]
#[inline(never)]
pub(crate) fn node_name_arm(arena: &XmlArena, node_id: NodeId) -> Option<NameId> {
    let (registry, key, index1) = arena.compact_node(node_id);
    let record = registry.tree(key).record(place_of(index1));
    matches!(
        record.kind(),
        KIND_ELEMENT | KIND_ATTRIBUTE | KIND_PROCESSING_INSTRUCTION
    )
    .then_some(NameId(record.a))
}

/// A namespace node: its prefix and its namespace in one word, which
/// [`namespace_of`] takes apart. An `Option<Namespace>` takes three words,
/// which would come back through memory.
#[cold]
#[inline(never)]
pub(crate) fn namespace_arm(arena: &XmlArena, node_id: NodeId) -> Option<u64> {
    let (registry, key, index1) = arena.compact_node(node_id);
    match registry.tree(key).view(place_of(index1)) {
        NodeView::Namespace(prefix_id, namespace_id) => Some(pack(
            PrefixId::from_id(prefix_id) as u32,
            NamespaceId::from_id(namespace_id) as u32,
        )),
        _ => None,
    }
}

/// The namespace node that [`namespace_arm`] gives.
#[inline(always)]
pub(crate) fn namespace_of(packed: u64) -> Namespace {
    Namespace {
        prefix_id: PrefixId::to_id(packed as u32 as usize),
        namespace_id: NamespaceId::to_id((packed >> 32) as usize),
    }
}

/// An attribute node: its name and value.
#[cold]
#[inline(never)]
pub(crate) fn attribute_arm(arena: &XmlArena, node_id: NodeId) -> Option<(NameId, &str)> {
    let (registry, key, index1) = arena.compact_node(node_id);
    match registry.tree(key).view(place_of(index1)) {
        NodeView::Attribute(name_id, value) => Some((name_id, value)),
        _ => None,
    }
}

/// A processing instruction: its target and data.
#[cold]
#[inline(never)]
pub(crate) fn processing_instruction_arm(
    arena: &XmlArena,
    node_id: NodeId,
) -> Option<(NameId, Option<&str>)> {
    let (registry, key, index1) = arena.compact_node(node_id);
    match registry.tree(key).view(place_of(index1)) {
        NodeView::ProcessingInstruction(target, data) => Some((target, data)),
        _ => None,
    }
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

#[cfg(test)]
mod diff_tests;
#[cfg(test)]
mod parse_tests;
#[cfg(test)]
mod read_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lowered_most_is_set_back_after_a_panic() {
        let result = std::panic::catch_unwind(|| {
            with_most(&TEST_MOST_NODES, 3, || {
                assert_eq!(most_nodes(), 3);
                panic!("in the call");
            })
        });
        assert!(result.is_err());
        assert_eq!(most_nodes(), MAX_NODES);
        assert_eq!(with_most(&TEST_MOST_SLOTS, 2, most_slots), 2);
        assert_eq!(most_slots(), MAX_SLOTS);
    }

    /// A tree of `len` nodes: a document node with text children.
    fn tree(len: u32) -> CompactTree {
        let mut nodes = vec![Record::new(NO_PARENT, KIND_DOCUMENT, len - 1, 0, 0)];
        nodes.extend((1..len).map(|place| Record::new(0, KIND_TEXT, place, place, 1)));
        let mut boxes = Vec::new();
        for part in nodes.chunks(BOX_LEN) {
            boxes.push(Box::from(part));
        }
        CompactTree {
            boxes,
            len,
            texts: Buffer::new(),
            values: Buffer::new(),
            ids: None,
            previous: OnceLock::new(),
        }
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
            fallbacks: 0,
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
            fallbacks: 0,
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
