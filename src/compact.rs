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

/// The bits of [`Record::end_kind`] below the kind.
pub(crate) const KIND_SHIFT: u32 = 29;
/// The mask of the place of the end of the subtree in [`Record::end_kind`].
pub(crate) const END_MASK: u32 = (1 << KIND_SHIFT) - 1;
/// The most nodes in a compact tree: the place of a record fits next to the
/// kind in [`Record::end_kind`].
pub(crate) const MAX_NODES: u32 = 1 << KIND_SHIFT;
/// [`Record::parent`] of the document node.
pub(crate) const NO_PARENT: u32 = u32::MAX;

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
}

impl fmt::Debug for CompactTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CompactTree {{ {} nodes }}", self.len)
    }
}

impl CompactTree {
    /// The tree with the record of each node in `nodes`, in document order.
    /// There are at most [`MAX_NODES`] of them.
    pub(crate) fn new(nodes: Vec<Record>) -> Self {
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
        CompactTree { boxes, len }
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

    /// The number of slots, retired ones included.
    pub(crate) fn slots(&self) -> usize {
        self.entries.len()
    }

    /// The number of trees.
    pub(crate) fn trees(&self) -> usize {
        self.entries.iter().filter(|e| e.tree.is_some()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree of `len` nodes: a document node with text children.
    fn tree(len: u32) -> CompactTree {
        let mut nodes = vec![Record::new(NO_PARENT, KIND_DOCUMENT, len - 1, 0, 0)];
        nodes.extend((1..len).map(|place| Record::new(0, KIND_TEXT, place, place, 1)));
        CompactTree::new(nodes)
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
