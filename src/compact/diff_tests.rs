//! The compact tree against the mutable tree.
//!
//! A document is parsed twice into one `Xot`, into a mutable tree and into a
//! compact tree, and everything that can be asked of a node is asked of the
//! node at each place of each: every read of the call table (every public
//! function that takes a node), the maps, the axes and walks, the
//! serializers, the comparisons across the two forms, the clones, the nodes
//! (equality and hashing), the reader, what a change of a compact node gives,
//! and what becomes of the nodes when the tree is removed. The documents
//! are random (namespaces, attributes, comments, processing instructions,
//! CDATA, entities, `xml:id` attributes that are valid, duplicate and invalid,
//! deep and wide shapes, long texts, fragments, documents that do not parse)
//! or files: the files of `tests/fixtures` and those of the directories in
//! the environment variable `COMPACT_DIFF_FILES` (a list separated by `:`).
//! `COMPACT_DIFF_CASES` sets the number of random documents (default 200);
//! the other tests take a share of it. A difference fails the test and
//! proptest shrinks the document.

use std::cell::Cell;
use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

use proptest::prelude::*;
use proptest::test_runner::{TestCaseError, TestRunner};

use super::{TEST_MOST_NODES, TEST_MOST_SLOTS};
use crate::{Node, ParseError, ParseOptions, ParsedTree, Xot};

mod generate;
mod mutations;
mod scripts;
mod table;

const READ_ONLY: &str = "a node of a compact tree cannot be changed";
const REMOVED: &str = "a node of a removed compact tree";

// Reads and documents compared, for the summary lines.
thread_local! {
    static READS: Cell<u64> = const { Cell::new(0) };
    static CASES: Cell<u64> = const { Cell::new(0) };
}

fn add_count(counter: &'static std::thread::LocalKey<Cell<u64>>, by: u64) {
    counter.with(|counter| counter.set(counter.get() + by));
}

fn counted(counter: &'static std::thread::LocalKey<Cell<u64>>) -> u64 {
    counter.with(Cell::get)
}

/// What the nodes of a document give to the reads that take names.
pub(super) struct Probes {
    pub names: Vec<crate::NameId>,
    pub prefixes: Vec<crate::PrefixId>,
    pub namespaces: Vec<crate::NamespaceId>,
    pub ids: Vec<String>,
}

/// One form of a document: its `Xot` and its tree.
pub(super) struct Side<'a> {
    pub xot: &'a Xot,
    pub tree: ParsedTree,
    pub probes: &'a Probes,
}

impl Side<'_> {
    /// The place of a node of this tree, as text.
    pub fn place(&self, node: Node) -> String {
        match self.tree.index(node) {
            Some(place) => place.to_string(),
            None => "outside".to_string(),
        }
    }

    pub fn node(&self, place: usize) -> Node {
        self.tree.node(place).unwrap()
    }
}

thread_local! {
    static SILENT: Cell<bool> = const { Cell::new(false) };
}

/// The result of `call`, or the message of its panic. A panic of `call` does
/// not print.
pub(super) fn quiet<R>(call: impl FnOnce() -> R) -> Result<R, String> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !SILENT.with(Cell::get) {
                before(info);
            }
        }));
    });
    SILENT.with(|silent| silent.set(true));
    let result = catch_unwind(AssertUnwindSafe(call));
    SILENT.with(|silent| silent.set(false));
    result.map_err(|cause| match cause.downcast_ref::<&str>() {
        Some(message) => message.to_string(),
        None => match cause.downcast_ref::<String>() {
            Some(message) => message.clone(),
            None => "a panic without a message".to_string(),
        },
    })
}

fn hash_of(node: Node) -> u64 {
    ahash::RandomState::with_seeds(1, 2, 3, 4).hash_one(node)
}

fn cases() -> u32 {
    std::env::var("COMPACT_DIFF_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(200)
}

/// The number of cases of a test that takes `1/share` of the cases.
fn share(share: u32) -> ProptestConfig {
    ProptestConfig {
        cases: (cases() / share).max(10),
        max_shrink_iters: 400,
        ..ProptestConfig::default()
    }
}

/// How a document comes in.
#[derive(Clone, Copy)]
enum Source<'a> {
    Text(&'a str),
    Bytes(&'a [u8]),
}

fn parse_as(xot: &mut Xot, source: Source<'_>, options: ParseOptions) -> Result<Node, ParseError> {
    match source {
        Source::Text(xml) => xot.parse_with_options(xml, options),
        Source::Bytes(bytes) => xot.parse_bytes_with_options(bytes, options),
    }
}

/// Which of `count` things to look at: all of them up to `most`, else about
/// `most`, the first and the last included.
fn sample(count: usize, most: usize) -> Vec<usize> {
    if count <= most {
        return (0..count).collect();
    }
    let stride = count.div_ceil(most);
    let mut places: Vec<usize> = (0..count).step_by(stride).collect();
    places.push(count - 1);
    places.dedup();
    places
}

// ---------------------------------------------------------------------------
// One document, both forms.

/// How many places of a document of `count` nodes a check that walks the
/// whole subtree of each may look at: about `most` for a small document, a
/// few for a large one.
fn allowance(count: usize, most: usize) -> usize {
    most.min((200_000 / count.max(1)).max(3))
}

/// What a document does to the sizes of the checks.
const LIGHT_NODES: usize = 700;
const HEAVY_NODES: usize = 160;
/// The documents larger than this are not given to the reads that cost more
/// than their subtree.
/// The largest file of the files test, in bytes.
const LARGEST_FILE: u64 = 3_000_000;
const QUADRATIC_NODES: usize = 30_000;

struct Forms {
    xot: Xot,
    /// The document node of the mutable parse, and of the compact parse.
    mutable: Node,
    compact: Node,
    probes: Probes,
}

fn probes(xot: &Xot, mutable: Node, ids: &[String]) -> Probes {
    let mut probes = table::probes_of(xot, mutable);
    probes.ids = ids.to_vec();
    probes.ids.push("missing".to_string());
    probes.ids.push(String::new());
    probes
}

/// Parse `source` as a mutable tree and as a compact tree. `None` when the
/// document does not parse, after trying that both fail alike and that the
/// compact parse left nothing behind.
fn parse_both(source: Source<'_>, fragment: bool, ids: &[String]) -> Option<Forms> {
    let mut xot = Xot::new();
    let options = ParseOptions::new().fragment(fragment);
    let mutable = parse_as(&mut xot, source, options);
    let before = xot.compact_stats();
    let compact = parse_as(&mut xot, source, options.compact(true));
    match (mutable, compact) {
        (Err(mutable), Err(compact)) => {
            assert_eq!(format!("{mutable:?}"), format!("{compact:?}"));
            // a failed parse leaves nothing behind
            assert_eq!(xot.compact_stats(), before);
            assert_eq!(xot.compact_stats().trees, 0);
            assert!(xot.dropped_parsed_trees().is_empty());
            // and names are interned as a mutable parse interns them
            let mut other = Xot::new();
            let _ = parse_as(&mut other, source, options);
            for index in 0..6 {
                for local in [format!("e{index}"), format!("a{index}")] {
                    assert_eq!(xot.name(&local).is_some(), other.name(&local).is_some());
                }
            }
            None
        }
        (Ok(mutable), Ok(compact)) => {
            assert!(!xot.is_compact(mutable));
            assert!(xot.is_compact(compact));
            let probes = probes(&xot, mutable, ids);
            Some(Forms {
                xot,
                mutable,
                compact,
                probes,
            })
        }
        (mutable, compact) => panic!("{mutable:?} and {compact:?}"),
    }
}

impl Forms {
    fn sides(&self) -> (Side<'_>, Side<'_>) {
        let mutable = Side {
            xot: &self.xot,
            tree: self.xot.parsed_tree(self.mutable).unwrap(),
            probes: &self.probes,
        };
        let compact = Side {
            xot: &self.xot,
            tree: self.xot.parsed_tree(self.compact).unwrap(),
            probes: &self.probes,
        };
        (mutable, compact)
    }
}

/// The reads of the table at the places of both forms.
fn check_reads(forms: &Forms, label: &str) {
    let (m, c) = forms.sides();
    let count = m.tree.node_count();
    assert_eq!(count, c.tree.node_count(), "node count {label}");
    assert_ne!(m.tree, c.tree);
    let entries = table::reads(&forms.probes);
    let light = sample(count, LIGHT_NODES);
    let heavy = sample(count, allowance(count, HEAVY_NODES));
    let none = Vec::new();
    let mut compared = 0;
    for entry in &entries {
        let entry_began = std::time::Instant::now();
        let places = if entry.quadratic && count > QUADRATIC_NODES {
            &none
        } else if entry.heavy {
            &heavy
        } else {
            &light
        };
        for &place in places {
            let other = (place * 7 + 3) % count;
            let a = quiet(|| (entry.read)(&m, m.node(place), m.node(other)));
            let b = quiet(|| (entry.read)(&c, c.node(place), c.node(other)));
            compared += 1;
            assert_eq!(
                a, b,
                "{} at place {place} (other {other}) of {label}",
                entry.name
            );
        }
        if entry_began.elapsed().as_secs() >= 2 {
            eprintln!(
                "compact differential: {} took {:?} for {count} nodes",
                entry.name,
                entry_began.elapsed()
            );
        }
    }
    add_count(&READS, compared);
}

/// The nodes of both forms: equality, hashing and the places.
fn check_nodes(forms: &Forms) {
    let (m, c) = forms.sides();
    let count = m.tree.node_count();
    let mut all = HashSet::new();
    for place in sample(count, 4000) {
        let (a, b) = (m.node(place), c.node(place));
        // the same place gives the same handle, with the same hash
        assert_eq!(a, m.node(place));
        assert_eq!(b, c.node(place));
        assert_eq!(hash_of(a), hash_of(m.node(place)));
        assert_eq!(hash_of(b), hash_of(c.node(place)));
        // across the forms, never
        assert_ne!(a, b);
        assert_eq!(m.tree.index(a), Some(place));
        assert_eq!(c.tree.index(b), Some(place));
        assert_eq!(m.tree.index(b), None);
        assert_eq!(c.tree.index(a), None);
        assert!(forms.xot.is_compact(b));
        assert!(!forms.xot.is_compact(a));
        assert!(!forms.xot.is_removed(a));
        assert!(!forms.xot.is_removed(b));
        assert!(all.insert(a));
        assert!(all.insert(b));
        assert_eq!(forms.xot.parsed_tree(b), Some(c.tree));
        assert_eq!(forms.xot.parsed_tree(a), Some(m.tree));
    }
    assert_eq!(m.tree.root(), forms.mutable);
    assert_eq!(c.tree.root(), forms.compact);
    assert!(m.tree.node(count).is_none());
    assert!(c.tree.node(count).is_none());
}

/// Comparisons of nodes across the forms.
fn check_comparisons(forms: &Forms) {
    let (m, c) = forms.sides();
    let count = m.tree.node_count();
    let xot = &forms.xot;
    let places = sample(count, allowance(count, 60));
    for &i in &places {
        for &j in &[0, (i * 5 + 1) % count, count - 1, i] {
            let (m_a, m_b, c_a, c_b) = (m.node(i), m.node(j), c.node(i), c.node(j));
            let expected = (
                xot.deep_equal(m_a, m_b),
                xot.shallow_equal(m_a, m_b),
                xot.deep_equal_children(m_a, m_b),
            );
            for (a, b) in [(c_a, c_b), (c_a, m_b), (m_a, c_b)] {
                assert_eq!(
                    (
                        xot.deep_equal(a, b),
                        xot.shallow_equal(a, b),
                        xot.deep_equal_children(a, b)
                    ),
                    expected,
                    "comparisons of {i} and {j}"
                );
            }
        }
    }
}

/// The serializers that need a `Xot` by mutable reference.
fn check_html(forms: &mut Forms) {
    let (m, c) = forms.sides();
    let count = m.tree.node_count();
    let pairs: Vec<(Node, Node)> = sample(count, allowance(count, 12))
        .into_iter()
        .map(|place| (m.node(place), c.node(place)))
        .collect();
    let html = forms.xot.html5();
    for (a, b) in pairs {
        let (a, b) = (html.to_string(a), html.to_string(b));
        assert_eq!(a.is_ok(), b.is_ok());
        if let (Ok(a), Ok(b)) = (a, b) {
            assert_eq!(a, b);
        }
    }
}

/// `clone_node` and `clone_with_prefixes` of nodes of both forms.
fn check_clones(forms: &mut Forms) {
    let count = forms.sides().0.tree.node_count();
    let places = sample(count, allowance(count, 24));
    for place in places {
        let (m, c) = {
            let (m, c) = forms.sides();
            (m.node(place), c.node(place))
        };
        for prefixes in [false, true] {
            let xot = &mut forms.xot;
            let (from_m, from_c) = if prefixes {
                (xot.clone_with_prefixes(m), xot.clone_with_prefixes(c))
            } else {
                (xot.clone_node(m), xot.clone_node(c))
            };
            // a clone is a new mutable tree, never equal to its source
            assert!(!xot.is_compact(from_c));
            assert!(!xot.is_compact(from_m));
            assert_ne!(from_c, c);
            assert_ne!(from_c, m);
            assert_ne!(from_m, m);
            assert_eq!(xot.parent(from_c), None);
            assert_eq!(xot.to_string(from_c).ok(), xot.to_string(from_m).ok());
            let shape = |xot: &Xot, node: Node| {
                xot.all_descendants(node)
                    .map(|node| {
                        (
                            format!("{:?}", xot.view(node)),
                            xot.parent(node).is_some(),
                            xot.all_children(node).count(),
                            xot.namespaces(node).len(),
                            xot.attributes(node).len(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(shape(xot, from_c), shape(xot, from_m));
            assert!(xot.deep_equal(from_c, c));
            // the nodes of a clone are not the nodes of the source
            let source: HashSet<Node> = xot.all_descendants(c).collect();
            assert!(xot
                .all_descendants(from_c)
                .all(|node| !source.contains(&node)));
            // a clone changes, its source does not
            if xot.is_element(from_c) {
                let before = xot.to_string(c).ok();
                let text = xot.new_text("changed");
                xot.append(from_c, text).unwrap();
                assert!(!xot.deep_equal(from_c, c) || xot.is_document(c));
                assert_eq!(xot.to_string(c).ok(), before);
            }
            xot.remove(from_m).unwrap();
            xot.remove(from_c).unwrap();
        }
    }
}

/// What a change of a node of the compact tree gives, and that nothing
/// changed.
fn check_changes(forms: &mut Forms) {
    let (count, root_text) = {
        let (_, c) = forms.sides();
        (c.tree.node_count(), forms.xot.to_string(forms.compact).ok())
    };
    let args = mutations::Args::new(&mut forms.xot);
    let changes = mutations::changes();
    let panicking = mutations::panicking();
    let mutable = forms.xot.new_element(args.name);
    for place in sample(count, allowance(count, 40)) {
        let (c, d) = {
            let (_, c) = forms.sides();
            (c.node(place), c.node((place * 3 + 1) % count))
        };
        let is_root = place == 0;
        for (name, change) in &changes {
            // the document node of a compact tree is removed by `remove`
            if *name == "remove" && is_root {
                continue;
            }
            let result = quiet(|| change(&mut forms.xot, &args, c, mutable, d));
            match result {
                Ok(Err(crate::Error::ReadOnly(node))) => {
                    assert!(
                        node == c || node == d,
                        "{name}: the node of the error is not a compact node"
                    );
                }
                other => panic!("{name} of place {place}: {other:?}"),
            }
        }
        for (name, change) in &panicking {
            let result = quiet(|| change(&mut forms.xot, &args, c));
            assert_eq!(
                result,
                Err(READ_ONLY.to_string()),
                "{name} of place {place}"
            );
        }
        assert!(forms.xot.children(mutable).next().is_none());
        assert_eq!(forms.xot.parent(mutable), None);
    }
    assert_eq!(forms.xot.to_string(forms.compact).ok(), root_text);
    assert!(forms.xot.is_compact(forms.compact));
}

/// The reader of the compact tree against the reads of the mutable tree.
fn check_reader(forms: &Forms) {
    let (m, c) = forms.sides();
    let xot = &forms.xot;
    let reader = xot.compact_reader(forms.compact).unwrap();
    assert_eq!(reader.node_count() as usize, m.tree.node_count());
    assert!(xot.compact_reader(forms.mutable).is_none());
    let place_of = |node: Node| m.tree.index(node).unwrap() as u32;
    let places = |nodes: &mut dyn Iterator<Item = Node>| nodes.map(place_of).collect::<Vec<_>>();
    for place in sample(m.tree.node_count(), allowance(m.tree.node_count(), 300)) {
        let mn = m.node(place);
        let cn = c.node(place);
        let p = place as u32;
        assert_eq!(reader.place(cn), Some(p));
        assert_eq!(reader.node(p), cn);
        assert_eq!(reader.place(mn), None);
        assert_eq!(reader.parent(p), xot.parent(mn).map(place_of));
        assert_eq!(reader.first_child(p), xot.first_child(mn).map(place_of));
        assert_eq!(reader.last_child(p), xot.last_child(mn).map(place_of));
        assert_eq!(reader.next_sibling(p), xot.next_sibling(mn).map(place_of));
        assert_eq!(
            reader.previous_sibling(p),
            xot.previous_sibling(mn).map(place_of)
        );
        assert_eq!(
            reader.children(p).collect::<Vec<_>>(),
            places(&mut xot.children(mn))
        );
        assert_eq!(
            reader.attributes(p).collect::<Vec<_>>(),
            places(&mut xot.attribute_nodes(mn))
        );
        assert_eq!(
            reader.namespaces(p).collect::<Vec<_>>(),
            places(&mut xot.namespaces(mn).nodes())
        );
        assert_eq!(
            reader.ancestors(p).collect::<Vec<_>>(),
            places(&mut xot.ancestors(mn))
        );
        assert_eq!(
            reader.following_siblings(p).collect::<Vec<_>>(),
            places(&mut xot.following_siblings(mn))
        );
        assert_eq!(
            reader.preceding_siblings(p).collect::<Vec<_>>(),
            places(&mut xot.preceding_siblings(mn))
        );
        assert_eq!(
            reader.reverse_children(p).collect::<Vec<_>>(),
            places(&mut xot.reverse_children(mn))
        );
        assert_eq!(
            reader.descendants(p).collect::<Vec<_>>(),
            places(&mut xot.descendants(mn))
        );
        assert_eq!(
            reader.all_descendants(p).collect::<Vec<_>>(),
            places(&mut xot.all_descendants(mn))
        );
        assert_eq!(
            format!("{:?}", reader.view(p)),
            format!("{:?}", xot.view(mn))
        );
        assert_eq!(reader.value_type(p), xot.value_type(mn));
        assert_eq!(reader.node_name(p), xot.node_name(mn));
        assert_eq!(reader.text_str(p), xot.text_str(mn));
        assert_eq!(reader.is_element(p), xot.is_element(mn));
        assert_eq!(reader.is_text(p), xot.is_text(mn));
        assert_eq!(reader.is_document(p), xot.is_document(mn));
        if xot.is_normal_for_test(mn) {
            assert_eq!(reader.string_value(p), xot.string_value(mn));
        }
        if !xot.is_document(mn) && !xot.is_element(mn) {
            // the value of the node itself
            assert_eq!(reader.node_string_value(p), xot.string_value(mn));
        }
        if let Some(name) = xot.node_name(mn) {
            let named: Vec<u32> = reader.elements_named(p, name).collect();
            let expected: Vec<u32> = xot
                .descendants(mn)
                .filter(|&node| xot.is_element(node) && xot.node_name(node) == Some(name))
                .map(place_of)
                .collect();
            assert_eq!(named, expected);
            assert_eq!(
                reader.is_element_named(p, name),
                xot.is_element(mn) && xot.node_name(mn) == Some(name)
            );
            assert_eq!(
                reader.is_attribute_named(p, name),
                xot.is_attribute_node(mn) && xot.node_name(mn) == Some(name)
            );
        }
    }
}

impl Xot {
    /// Whether a node is a node whose string value is the text of its
    /// subtree rather than its own value.
    fn is_normal_for_test(&self, node: Node) -> bool {
        self.is_document(node) || self.is_element(node) || self.is_text(node)
    }
}

/// The array of previous siblings: single reads and short walks never make
/// it, a long walk makes it and reads the same.
fn check_array(source: Source<'_>, fragment: bool) {
    let mut xot = Xot::new();
    let options = ParseOptions::new().fragment(fragment);
    let Ok(mutable) = parse_as(&mut xot, source, options) else {
        return;
    };
    let compact = parse_as(&mut xot, source, options.compact(true)).unwrap();
    let m = xot.parsed_tree(mutable).unwrap();
    let c = xot.parsed_tree(compact).unwrap();
    let reader = xot.compact_reader(compact).unwrap();
    let count = m.node_count();
    let widest = (0..count)
        .map(|place| xot.children(m.node(place).unwrap()).count())
        .max()
        .unwrap_or(0);
    for place in 0..count {
        let node = c.node(place).unwrap();
        xot.previous_sibling(node);
        xot.last_child(node);
        xot.next_sibling(node);
        reader.previous_sibling(place as u32);
        reader.last_child(place as u32);
        xot.preceding_siblings(node).take(30).count();
        xot.reverse_children(node).take(30).count();
        reader.preceding_siblings(place as u32).take(30).count();
        reader.reverse_children(place as u32).take(30).count();
    }
    assert!(
        !reader.has_previous_sibling_array(),
        "single reads and short walks made the array"
    );
    let places = |nodes: &mut dyn Iterator<Item = Node>, tree: ParsedTree| {
        nodes
            .map(|node| tree.index(node).unwrap())
            .collect::<Vec<_>>()
    };
    for place in 0..count {
        let (a, b) = (m.node(place).unwrap(), c.node(place).unwrap());
        assert_eq!(
            places(&mut xot.reverse_children(b), c),
            places(&mut xot.reverse_children(a), m)
        );
    }
    if widest <= 64 {
        assert!(
            !reader.has_previous_sibling_array(),
            "a walk of at most 64 children made the array"
        );
    }
    if widest >= 67 {
        assert!(
            reader.has_previous_sibling_array(),
            "a walk of {widest} children left the array out"
        );
    }
    // with the array or without it, the walks and single reads are alike
    for place in 0..count {
        let (a, b) = (m.node(place).unwrap(), c.node(place).unwrap());
        assert_eq!(
            places(&mut xot.preceding_siblings(b), c),
            places(&mut xot.preceding_siblings(a), m)
        );
        assert_eq!(
            xot.previous_sibling(b).map(|node| c.index(node).unwrap()),
            xot.previous_sibling(a).map(|node| m.index(node).unwrap())
        );
    }
}

/// The nodes of a removed compact tree.
fn check_removal(forms: &mut Forms) {
    let (m, c) = forms.sides();
    let count = m.tree.node_count();
    let nodes: Vec<Node> = sample(count, 40)
        .into_iter()
        .map(|place| c.node(place))
        .collect();
    let live: Vec<Node> = sample(count, 40)
        .into_iter()
        .map(|place| m.node(place))
        .collect();
    let (m_tree, c_tree) = (m.tree, c.tree);
    let dropped = forms.xot.dropped_parsed_trees().to_vec();
    let trees = forms.xot.compact_stats().trees;
    // a node that is not the root cannot be removed
    if let Some(&inner) = nodes.get(1) {
        assert!(matches!(
            forms.xot.remove(inner),
            Err(crate::Error::ReadOnly(_))
        ));
    }
    forms.xot.remove(forms.compact).unwrap();
    assert_eq!(forms.xot.dropped_parsed_trees(), &dropped[..]);
    assert_eq!(forms.xot.compact_stats().trees, trees - 1);
    let xot = &forms.xot;
    type RemovedRead = fn(&Xot, Node);
    let reads: Vec<(&str, RemovedRead)> = vec![
        ("parent", |x, n| {
            let _ = x.parent(n);
        }),
        ("first_child", |x, n| {
            let _ = x.first_child(n);
        }),
        ("next_sibling", |x, n| {
            let _ = x.next_sibling(n);
        }),
        ("view", |x, n| {
            let _ = x.view(n);
        }),
        ("value_type", |x, n| {
            let _ = x.value_type(n);
        }),
        ("string_value", |x, n| {
            let _ = x.string_value(n);
        }),
        ("children", |x, n| {
            let _ = x.children(n).count();
        }),
        ("descendants", |x, n| {
            let _ = x.descendants(n).count();
        }),
        ("attributes", |x, n| {
            let _ = x.attributes(n).len();
        }),
        ("to_string", |x, n| {
            let _ = x.to_string(n);
        }),
        ("node_name", |x, n| {
            let _ = x.node_name(n);
        }),
        ("text_str", |x, n| {
            let _ = x.text_str(n);
        }),
    ];
    for &handle in &nodes {
        assert!(xot.is_removed(handle));
        assert!(xot.is_compact(handle));
        for (name, read) in &reads {
            assert_eq!(
                quiet(|| read(xot, handle)),
                Err(REMOVED.to_string()),
                "{name} of a removed node"
            );
        }
        assert_eq!(quiet(|| xot.parsed_tree(handle)), Err(REMOVED.to_string()));
        for &other in &live {
            assert_ne!(handle, other);
        }
    }
    // the mutable parse is as it was
    assert_eq!(xot.parsed_tree(forms.mutable), Some(m_tree));
    assert_ne!(Some(m_tree), Some(c_tree));
    for &node in &live {
        assert!(!xot.is_removed(node));
    }
    // a node of the removed tree: `remove` panics as a read of it does, and
    // the other changes with a `Result` give the read-only error, as for a
    // node of a live tree
    let args = mutations::Args::new(&mut forms.xot);
    let mutable = forms.xot.new_element(args.name);
    for (i, &handle) in nodes.iter().enumerate().take(8) {
        let other = nodes[(i * 3 + 1) % nodes.len()];
        for (name, change) in mutations::changes() {
            let result = quiet(|| change(&mut forms.xot, &args, handle, mutable, other));
            match result {
                Err(message) if name == "remove" => {
                    assert_eq!(message, REMOVED, "{name} of a removed node")
                }
                Ok(Err(crate::Error::ReadOnly(node))) if name != "remove" => {
                    assert!(node == handle || node == other, "{name} of a removed node");
                }
                other => panic!("{name} of a removed node: {other:?}"),
            }
        }
        for (name, change) in mutations::panicking() {
            assert_eq!(
                quiet(|| change(&mut forms.xot, &args, handle)),
                Err(REMOVED.to_string()),
                "{name} of a removed node"
            );
        }
    }
    assert!(forms.xot.children(mutable).next().is_none());
}

/// One document through every check. `ids` are the `xml:id` values it holds.
fn check_case(source: Source<'_>, fragment: bool, ids: &[String], label: &str) {
    add_count(&CASES, 1);
    // COMPACT_DIFF_TRACE=1 tells how long each check takes
    let trace = std::env::var_os("COMPACT_DIFF_TRACE").is_some();
    let mut began = std::time::Instant::now();
    let mut step = |what: &str| {
        if trace {
            eprintln!("compact differential: {what} {:?}", began.elapsed());
        }
        began = std::time::Instant::now();
    };
    check_array(source, fragment);
    step("array");
    let Some(mut forms) = parse_both(source, fragment, ids) else {
        return;
    };
    step("parse");
    check_nodes(&forms);
    step("nodes");
    check_reads(&forms, label);
    step("reads");
    check_comparisons(&forms);
    step("comparisons");
    check_reader(&forms);
    step("reader");
    check_html(&mut forms);
    step("html");
    check_clones(&mut forms);
    step("clones");
    check_changes(&mut forms);
    step("changes");
    // the reads again after the clones and the changes
    check_nodes(&forms);
    check_removal(&mut forms);
    step("removal");
}

fn label_of(xml: &str) -> String {
    if xml.len() <= 300 {
        xml.to_string()
    } else {
        format!(
            "{} ... ({} bytes)",
            &xml[..xml.floor_char_boundary(300)],
            xml.len()
        )
    }
}

// ---------------------------------------------------------------------------
// The tests.

/// Run `test` on the values of `strategy`, and say how many documents and
/// reads the run compared.
fn run<S: Strategy>(
    name: &str,
    config: ProptestConfig,
    strategy: S,
    test: impl Fn(S::Value) -> Result<(), TestCaseError>,
) {
    let (cases, reads) = (counted(&CASES), counted(&READS));
    let mut runner = TestRunner::new(config.clone());
    let result = runner.run(&strategy, test);
    eprintln!(
        "compact differential, {name}: {} cases asked, {} documents checked, {} reads compared",
        config.cases,
        counted(&CASES) - cases,
        counted(&READS) - reads,
    );
    if let Err(error) = result {
        panic!("{error}");
    }
}

/// Random documents: every read, walk, serializer, comparison, clone, handle
/// and change of a compact tree against the mutable parse.
#[test]
fn random_documents_read_alike() {
    run("random documents", share(1), generate::doc(), |doc| {
        let (xml, ids) = doc.render();
        check_case(Source::Text(&xml), doc.fragment, &ids, &label_of(&xml));
        Ok(())
    });
}

/// Random documents that are broken in one place: both parses fail alike or
/// succeed alike, and a failure leaves nothing behind.
#[test]
fn broken_documents_fail_alike() {
    run(
        "broken documents",
        share(2),
        (generate::doc(), generate::corruption()),
        |(doc, corruption)| {
            let (xml, ids) = doc.render();
            let broken = corruption.apply(&xml);
            check_case(
                Source::Text(&broken),
                doc.fragment,
                &ids,
                &label_of(&broken),
            );
            Ok(())
        },
    );
}

#[test]
fn tiny_documents_read_alike() {
    let documents = [
        ("<a/>", false),
        ("<a></a>", false),
        ("<a> </a>", false),
        ("<a>x</a>", false),
        ("<a xmlns=\"urn:example:d\"/>", false),
        ("<a x=\"1\"/>", false),
        ("<a xml:id=\"i\"/>", false),
        ("<a xml:id=\"1 2\"/>", false),
        ("<a><b xml:id=\"i\"/><c xml:id=\"i\"/></a>", false),
        ("<!--c--><a/><?p d?>", false),
        ("<?xml version=\"1.0\"?><a/>", false),
        ("<a><![CDATA[]]></a>", false),
        ("<a><![CDATA[x]]>y&amp;z</a>", false),
        ("", false),
        ("", true),
        ("x", true),
        ("<!--c-->", true),
        ("<?p?>", true),
        (" ", true),
        ("a<b/>c<d/>", true),
        ("<a/><b/>", true),
        ("<a/><b/>", false),
        ("text", false),
        ("<a", false),
    ];
    for (xml, fragment) in documents {
        let ids: Vec<String> = ["i", "1 2"].iter().map(|id| id.to_string()).collect();
        check_case(Source::Text(xml), fragment, &ids, xml);
    }
}

/// The files of the directories in `COMPACT_DIFF_FILES`, and `tests/fixtures`.
/// A path among them that cannot be read fails the test.
fn files() -> Vec<std::path::PathBuf> {
    let mut directories = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures"
    ))];
    if let Ok(list) = std::env::var("COMPACT_DIFF_FILES") {
        directories.extend(list.split(':').filter(|d| !d.is_empty()).map(Into::into));
    }
    let mut files = Vec::new();
    let mut to_visit = directories;
    while let Some(path) = to_visit.pop() {
        let metadata =
            std::fs::metadata(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        if metadata.is_dir() {
            let entries = std::fs::read_dir(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let mut entries: Vec<_> = entries
                .map(|entry| entry.unwrap_or_else(|error| panic!("{}: {error}", path.display())))
                .map(|entry| entry.path())
                .collect();
            entries.sort();
            to_visit.extend(entries);
        } else if path.extension().is_some_and(|extension| extension == "xml") {
            files.push(path);
        }
    }
    files.sort();
    files
}

#[test]
fn files_read_alike() {
    let files = files();
    assert!(!files.is_empty());
    let mut parsed = 0;
    let mut too_large = 0;
    for path in &files {
        // the larger files take minutes each; the tree of a document of
        // that size is built by the same code as that of the largest here
        let metadata =
            std::fs::metadata(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        if metadata.len() > LARGEST_FILE {
            too_large += 1;
            continue;
        }
        let bytes =
            std::fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        // the large files get the walks from a few nodes only
        let ids = Vec::new();
        let began = std::time::Instant::now();
        check_case(
            Source::Bytes(&bytes),
            false,
            &ids,
            &path.display().to_string(),
        );
        parsed += 1;
        if began.elapsed().as_secs() >= 5 {
            eprintln!(
                "compact differential: {:?} for {} bytes: {}",
                began.elapsed(),
                bytes.len(),
                path.display()
            );
        }
    }
    eprintln!("compact differential: {parsed} files, {too_large} too large to check");
    assert!(parsed > 0, "every file is larger than {LARGEST_FILE} bytes");
}

/// A document at the limits: the document with `count` nodes parses compact
/// with room for `count` nodes and mutable with room for fewer, and counts
/// the fallback.
fn with_most<T: Copy, R>(
    most: &'static std::thread::LocalKey<Cell<T>>,
    value: T,
    call: impl FnOnce() -> R,
) -> R {
    struct Restore<T: Copy + 'static>(&'static std::thread::LocalKey<Cell<T>>, T);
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

/// A document with more nodes than a compact tree may have parses mutable,
/// and the fallback is counted; one with as many stays compact.
#[test]
fn a_document_beyond_the_most_nodes_falls_back() {
    run(
        "most nodes",
        share(4),
        (generate::doc(), 0usize..4),
        |(doc, extra)| {
            let (xml, _) = doc.render();
            let options = ParseOptions::new().fragment(doc.fragment);
            let mut direct = Xot::new();
            let Ok(parsed) = direct.parse_with_options(&xml, options) else {
                return Ok(());
            };
            add_count(&CASES, 1);
            let count = direct.all_descendants(parsed).count();
            // the bound is below, at or above the number of nodes
            let most = (count + extra).saturating_sub(2).max(1) as u32;
            let fits = count as u32 <= most;
            let mut xot = Xot::new();
            let document = with_most(&TEST_MOST_NODES, most, || {
                xot.parse_with_options(&xml, options.compact(true))
            })
            .unwrap();
            prop_assert_eq!(xot.is_compact(document), fits);
            let stats = xot.compact_stats();
            prop_assert_eq!(stats.fallbacks, u64::from(!fits));
            prop_assert_eq!(stats.trees, usize::from(fits));
            // either way, the tree reads as the mutable parse reads
            let tree = xot.parsed_tree(document).unwrap();
            prop_assert_eq!(tree.node_count(), count);
            prop_assert_eq!(xot.to_string(document).ok(), direct.to_string(parsed).ok());
            let views: Vec<String> = xot
                .all_descendants(document)
                .map(|node| format!("{:?}", xot.view(node)))
                .collect();
            let expected: Vec<String> = direct
                .all_descendants(parsed)
                .map(|node| format!("{:?}", direct.view(node)))
                .collect();
            prop_assert_eq!(views, expected);
            // a fallback is a mutable tree that can change
            if !fits && xot.is_document(document) {
                let name = xot.add_name("x");
                let element = xot.new_element(name);
                prop_assert!(xot.append(document, element).is_ok());
            }
            Ok(())
        },
    );
}

#[test]
fn the_registry_with_no_room_parses_mutable() {
    for most in [1usize, 2, 3] {
        let mut xot = Xot::new();
        let mut live = Vec::new();
        with_most(&TEST_MOST_SLOTS, most, || {
            for index in 0..most + 3 {
                let document = xot.parse_compact("<a><b/></a>").unwrap();
                let compact = xot.is_compact(document);
                assert_eq!(compact, index < most, "parse {index} with room for {most}");
                live.push((document, compact));
            }
            let stats = xot.compact_stats();
            assert_eq!(stats.trees, most);
            assert_eq!(stats.slots, most);
            assert_eq!(stats.fallbacks, 3);
            // a removal makes room, for exactly one tree
            let (document, _) = live[0];
            xot.remove(document).unwrap();
            let again = xot.parse_compact("<a><b/></a>").unwrap();
            assert!(xot.is_compact(again));
            let after = xot.parse_compact("<a><b/></a>").unwrap();
            assert!(!xot.is_compact(after));
            assert_eq!(xot.compact_stats().fallbacks, 4);
            // the old handle of the slot is not the new tree's
            assert!(xot.is_removed(document));
            assert_ne!(document, again);
            // every tree, compact or not, reads alike
            for &(document, _) in live.iter().skip(1) {
                assert_eq!(xot.to_string(document).unwrap(), "<a><b/></a>");
            }
            // a document that does not parse, with no room, is counted: the
            // count is made before the mutable parse
            let fallbacks = xot.compact_stats().fallbacks;
            assert!(xot.parse_compact("<a>").is_err());
            assert_eq!(xot.compact_stats().fallbacks, fallbacks + 1);
        });
    }
}

#[test]
fn a_slot_retires_after_its_reuses_and_removed_nodes_stay_removed() {
    let mut xot = Xot::new();
    let mut gone: Vec<Node> = Vec::new();
    // a second tree stays, so that a retired slot is not the only one
    let keep = xot.parse_compact("<keep/>").unwrap();
    for round in 0..4200 {
        let document = xot.parse_compact("<a><b/></a>").unwrap();
        assert!(xot.is_compact(document));
        let element = xot.first_child(document).unwrap();
        assert_eq!(xot.to_string(element).unwrap(), "<a><b/></a>");
        for &old in &gone {
            assert_ne!(old, document);
            assert_ne!(old, element);
        }
        xot.remove(document).unwrap();
        gone.push(document);
        gone.push(element);
        if round % 500 == 0 || round > 4085 {
            for &old in &gone {
                assert!(xot.is_removed(old));
                assert_eq!(quiet(|| xot.first_child(old)), Err(REMOVED.to_string()));
            }
        }
    }
    let stats = xot.compact_stats();
    assert_eq!(stats.trees, 1);
    // the slot of the loop retired after 4,095 trees: a second one took over
    assert!(stats.slots >= 3 && stats.slots <= 4, "{stats:?}");
    assert_eq!(stats.fallbacks, 0);
    assert_eq!(xot.to_string(keep).unwrap(), "<keep/>");
    assert!(xot.dropped_parsed_trees().is_empty());
}

// ---------------------------------------------------------------------------
// The table is complete.

/// The names of the public functions in `source` that take a `Node`.
fn functions_that_take_a_node(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut others = source;
    while let Some(at) = others.find("pub fn ") {
        others = &others[at + "pub fn ".len()..];
        let name: String = others
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        // the parameters: from the first `(` to the `)` that closes it
        let Some(open) = others.find('(') else {
            break;
        };
        let mut depth = 0;
        let mut close = open;
        for (distance, c) in others[open..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = open + distance;
                        break;
                    }
                }
                _ => {}
            }
        }
        let parameters = &others[open..close];
        if parameters
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == "Node")
        {
            names.push(name);
        }
    }
    names
}

/// The public functions that take a node and that the table does not call by
/// that name, with where they are called instead.
const CALLED_ELSEWHERE: &[(&str, &str)] = &[
    ("index", "ParsedTree::index: every check of the nodes"),
    ("is_compact", "check_nodes, check_removal"),
    ("clone_node", "check_clones"),
    ("clone_with_prefixes", "check_clones"),
    ("text", "the XML writer, in the read of start_element"),
    ("comment", "the XML writer, in the read of start_element"),
    (
        "serialize_write",
        "the HTML 5 serializer, in check_html (to_string)",
    ),
    ("serialize_string", "the HTML 5 serializer, in check_html"),
    (
        "serialize_string_with_normalizer",
        "the HTML 5 serializer, in check_html",
    ),
    (
        "serialize_write_with_normalizer",
        "the HTML 5 serializer, in check_html",
    ),
    ("compact_reader", "check_reader"),
    ("place", "check_reader: CompactReader::place"),
];

/// The names that the table calls and that are not public functions that
/// take a node, with what they are.
const NOT_PUBLIC: &[(&str, &str)] = &[(
    "all_children",
    "the crate's walk over the children with the attribute and namespace nodes",
)];

/// The sources of the crate: every `.rs` file under `src`, apart from the
/// tests (`tests.rs`, the files named `*_tests.rs` and those of their
/// directories), which hold no public function.
fn sources() -> Vec<(std::path::PathBuf, String)> {
    let mut sources = Vec::new();
    let mut to_visit = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src"
    ))];
    while let Some(path) = to_visit.pop() {
        let name = path
            .file_stem()
            .map_or(String::new(), |stem| stem.to_string_lossy().into_owned());
        if name == "tests" || name.ends_with("_tests") {
            continue;
        }
        if path.is_dir() {
            let entries = std::fs::read_dir(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            to_visit.extend(entries.map(|entry| entry.unwrap().path()));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            sources.push((path, source));
        }
    }
    sources.sort();
    sources
}

#[test]
fn every_public_function_that_takes_a_node_is_called() {
    let sources = sources();
    // the files of the reads and changes are there, the tests are not
    let has = |file: &str| sources.iter().any(|(path, _)| path.ends_with(file));
    for file in [
        "access.rs",
        "manipulation.rs",
        "valueaccess.rs",
        "reader.rs",
    ] {
        assert!(has(file), "{file}");
    }
    for file in ["diff_tests.rs", "parse_tests.rs", "tests.rs", "table.rs"] {
        assert!(!has(file), "{file}");
    }
    let probes = Probes {
        names: Vec::new(),
        prefixes: Vec::new(),
        namespaces: Vec::new(),
        ids: Vec::new(),
    };
    let mut called: HashSet<&str> = HashSet::new();
    let reads = table::reads(&probes);
    called.extend(reads.iter().map(|entry| entry.name));
    let changes = mutations::changes();
    called.extend(changes.iter().map(|(name, _)| *name));
    let panicking = mutations::panicking();
    called.extend(panicking.iter().map(|(name, _)| *name));
    let called: HashSet<&str> = called
        .into_iter()
        .map(|name| name.split('#').next().unwrap())
        .collect();
    let elsewhere: HashSet<&str> = CALLED_ELSEWHERE.iter().map(|(name, _)| *name).collect();
    let not_public: HashSet<&str> = NOT_PUBLIC.iter().map(|(name, _)| *name).collect();
    let mut all = HashSet::new();
    let mut missing = Vec::new();
    let mut files = 0;
    for (_, source) in &sources {
        let names = functions_that_take_a_node(source);
        files += usize::from(!names.is_empty());
        for name in names {
            if !called.contains(name.as_str()) && !elsewhere.contains(name.as_str()) {
                missing.push(name.clone());
            }
            all.insert(name);
        }
    }
    missing.sort();
    missing.dedup();
    assert!(missing.is_empty(), "not in the table: {missing:?}");
    // the table has no name that no function has
    let mut surplus: Vec<&str> = called
        .iter()
        .chain(elsewhere.iter())
        .filter(|name| !all.contains(**name) && !not_public.contains(**name))
        .copied()
        .collect();
    surplus.sort();
    assert!(surplus.is_empty(), "names of nothing: {surplus:?}");
    // and each name that is not public is called and is not public
    for name in &not_public {
        assert!(called.contains(name), "not called: {name}");
        assert!(!all.contains(*name), "public: {name}");
    }
    eprintln!(
        "compact differential: {} functions that take a node in {files} of {} files, {} reads, {} changes with a result, {} that panic",
        all.len(),
        sources.len(),
        reads.len(),
        changes.len(),
        panicking.len()
    );
}
