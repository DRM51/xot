//! Scripts of parses and removals, checked against what each step should
//! leave: slot reuse, nodes of removed trees, the size of the registry, and
//! what a removal leaves alone.

use proptest::prelude::*;

use super::{generate, quiet, share, with_most, REMOVED};
use crate::{Node, ParseOptions, Xot};

#[derive(Debug, Clone)]
pub(super) enum Op {
    ParseCompact(usize),
    ParseMutable(usize),
    RemoveCompact(usize),
    RemoveMutable(usize),
    RemoveInner(usize),
    Fail,
    Clone(usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (0usize..4).prop_map(Op::ParseCompact),
        2 => (0usize..4).prop_map(Op::ParseMutable),
        5 => (0usize..8).prop_map(Op::RemoveCompact),
        1 => (0usize..8).prop_map(Op::RemoveMutable),
        1 => (0usize..8).prop_map(Op::RemoveInner),
        1 => Just(Op::Fail),
        1 => (0usize..8).prop_map(Op::Clone),
    ]
}

struct Live {
    root: Node,
    compact: bool,
    /// What the document serializes to, from a `Xot` of its own.
    expected: String,
    /// Some nodes of it, deeper than the root.
    inner: Vec<Node>,
}

struct Tally {
    xot: Xot,
    live: Vec<Live>,
    /// The roots and the nodes of the compact trees that were removed.
    gone: Vec<Node>,
    /// The documents of the script, and what each serializes to.
    documents: Vec<(String, String)>,
    /// The `dropped_parsed_trees` there should be.
    dropped: usize,
    most_slots: usize,
    fallbacks: u64,
}

impl Tally {
    fn verify(&self) {
        let xot = &self.xot;
        let compact = self.live.iter().filter(|live| live.compact).count();
        let stats = xot.compact_stats();
        assert_eq!(stats.trees, compact);
        assert_eq!(stats.fallbacks, self.fallbacks);
        assert!(stats.slots >= stats.trees);
        assert!(stats.slots <= self.most_slots.max(stats.trees));
        assert_eq!(xot.dropped_parsed_trees().len(), self.dropped);
        for live in &self.live {
            assert!(!xot.is_removed(live.root));
            assert_eq!(xot.is_compact(live.root), live.compact);
            assert_eq!(xot.to_string(live.root).unwrap(), live.expected);
            assert!(xot.parsed_tree(live.root).is_some() || !live.compact);
            for &inner in &live.inner {
                assert!(!xot.is_removed(inner));
            }
            for &old in &self.gone {
                assert_ne!(old, live.root);
                for &inner in &live.inner {
                    assert_ne!(old, inner);
                }
            }
        }
        for (index, live) in self.live.iter().enumerate() {
            for other in &self.live[index + 1..] {
                assert_ne!(live.root, other.root);
            }
        }
        for &old in &self.gone {
            assert!(xot.is_removed(old));
            assert_eq!(quiet(|| xot.parent(old)), Err(REMOVED.to_string()));
            assert_eq!(
                quiet(|| xot.view(old).value_type()),
                Err(REMOVED.to_string())
            );
        }
    }

    fn parse(&mut self, document: usize, compact: bool) {
        let document = document % self.documents.len();
        let (xml, expected) = self.documents[document].clone();
        let slots = self.xot.compact_stats();
        let room = slots.slots > slots.trees || slots.slots < self.most_slots;
        let options = ParseOptions::new().compact(compact);
        let root = with_most(&super::TEST_MOST_SLOTS, self.most_slots, || {
            self.xot.parse_with_options(&xml, options)
        })
        .unwrap();
        let compact_result = self.xot.is_compact(root);
        assert_eq!(compact_result, compact && room);
        if compact && !room {
            self.fallbacks += 1;
        }
        // a compact tree is always kept; a mutable one only when it was
        // parsed in storage order
        let tree = self.xot.parsed_tree(root);
        assert!(tree.is_some() || !compact_result);
        let inner: Vec<Node> = tree
            .map(|tree| {
                (1..tree.node_count())
                    .step_by(3)
                    .map(|place| tree.node(place).unwrap())
                    .collect()
            })
            .unwrap_or_default();
        self.live.push(Live {
            root,
            compact: compact_result,
            expected,
            inner,
        });
    }

    fn run(&mut self, op: &Op) {
        match op {
            Op::ParseCompact(document) => self.parse(*document, true),
            Op::ParseMutable(document) => self.parse(*document, false),
            Op::RemoveCompact(index) | Op::RemoveMutable(index) => {
                let wanted = matches!(op, Op::RemoveCompact(_));
                let candidates: Vec<usize> = (0..self.live.len())
                    .filter(|&i| self.live[i].compact == wanted)
                    .collect();
                if candidates.is_empty() {
                    return;
                }
                let live = self.live.remove(candidates[index % candidates.len()]);
                self.xot.remove(live.root).unwrap();
                if live.compact {
                    // a compact tree is no kept tree that drops
                    self.gone.push(live.root);
                    self.gone.extend(live.inner);
                } else {
                    self.dropped = self.xot.dropped_parsed_trees().len();
                }
            }
            Op::RemoveInner(index) => {
                let Some(live) = self.live.get(index % self.live.len().max(1)) else {
                    return;
                };
                if live.compact {
                    if let Some(&inner) = live.inner.first() {
                        assert!(matches!(
                            self.xot.remove(inner),
                            Err(crate::Error::ReadOnly(_))
                        ));
                    }
                }
            }
            Op::Fail => {
                let before = self.xot.compact_stats();
                assert!(self.xot.parse_compact("<a><b></a>").is_err());
                assert_eq!(self.xot.compact_stats(), before);
            }
            Op::Clone(index) => {
                let Some(live) = self.live.get(index % self.live.len().max(1)) else {
                    return;
                };
                let root = live.root;
                let expected = live.expected.clone();
                let copy = self.xot.clone_node(root);
                assert!(!self.xot.is_compact(copy));
                assert_ne!(copy, root);
                assert_eq!(self.xot.to_string(copy).unwrap(), expected);
                // the clone is a document that does not drop with the source
                self.xot.remove(copy).unwrap();
                self.dropped = self.xot.dropped_parsed_trees().len();
            }
        }
    }
}

fn run(docs: Vec<generate::Doc>, ops: Vec<Op>, most_slots: usize) {
    let mut documents = Vec::new();
    for doc in &docs {
        if doc.fragment {
            continue;
        }
        let (xml, _) = doc.render();
        let mut other = Xot::new();
        if let Ok(document) = other.parse(&xml) {
            documents.push((xml, other.to_string(document).unwrap()));
        }
    }
    if documents.is_empty() {
        documents.push(("<a/>".to_string(), "<a/>".to_string()));
    }
    let mut tally = Tally {
        xot: Xot::new(),
        live: Vec::new(),
        gone: Vec::new(),
        documents,
        dropped: 0,
        most_slots,
        fallbacks: 0,
    };
    for op in &ops {
        tally.run(op);
        tally.verify();
    }
    // what is left goes, and every node is of a removed tree or of a live one, and alone
    while let Some(live) = tally.live.pop() {
        tally.xot.remove(live.root).unwrap();
        if live.compact {
            tally.gone.push(live.root);
        } else {
            tally.dropped = tally.xot.dropped_parsed_trees().len();
        }
        tally.verify();
    }
    assert_eq!(tally.xot.compact_stats().trees, 0);
}

/// Parses and removals in any order: slots are reused, a node of a removed
/// tree is never another tree's node, the registry has no room for more than
/// its slots, and a removal of a compact tree leaves the dropped trees alone.
#[test]
fn parses_and_removals_keep_their_nodes() {
    super::run(
        "scripts",
        share(10),
        (
            prop::collection::vec(generate::doc(), 1..4),
            prop::collection::vec(op(), 1..60),
            prop_oneof![Just(usize::MAX), 1usize..5],
        ),
        |(docs, ops, most_slots)| {
            run(docs, ops, most_slots);
            Ok(())
        },
    );
}
