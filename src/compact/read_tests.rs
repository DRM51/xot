//! Every read and walk of a compact copy of a document against the same read
//! of its parse: the arms have to give the node at the same place.

use crate::{Axis, LevelOrder, Node, NodeEdge, NodeView, Xot};

/// A generated document with the shape of business data: a root with many
/// `record` children with whitespace between them, attributes, namespaces,
/// text in the leaves, and a table of rows at the end.
fn business_document(count: usize) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\"?>\n<!-- head -->\n<a:root xmlns:a=\"urn:example:a\" xmlns:b=\"urn:example:b\" id=\"x\">\n",
    );
    for i in 0..count {
        xml.push_str(&format!(
            "  <a:record b:seq=\"{i}\" kind=\"k{}\">\n    <a:item>value {i}</a:item>\n    <a:tag>t{}</a:tag>\n    <!-- note {i} -->\n    <a:f0><a:row x=\"1\"/><a:row>{}</a:row></a:f0>\n    <?pi data {i}?>\n  </a:record>\n",
            i % 7,
            i % 13,
            i % 3
        ));
    }
    xml.push_str("  <a:table>");
    for i in 0..20 {
        xml.push_str(&format!(
            "<a:row><a:key>k{i}</a:key><a:tag>r{i}</a:tag></a:row>"
        ));
    }
    xml.push_str("</a:table>\n</a:root>\n<!-- tail --><?end?>");
    xml
}

/// Small documents with the shapes at the edges of the reads.
const EDGE_DOCUMENTS: &[&str] = &[
    "<a/>",
    "<a>text</a>",
    r#"<a x="1"/>"#,
    r#"<a x="1" y="2" z="3"/>"#,
    r#"<a xmlns="urn:example:d"/>"#,
    r#"<a xmlns:p="urn:example:p"/>"#,
    r#"<a xmlns:p="urn:example:p" xmlns:q="urn:example:q" x="1" y="2"/>"#,
    r#"<a xmlns:p="urn:example:p" x="1">text</a>"#,
    r#"<a xmlns:p="urn:example:p" x="1"><b/><c/></a>"#,
    r#"<a xmlns:p="urn:example:p" x="1"><b y="2"><c/></b>text<d z="3"/></a>"#,
    "<a><b/><c/><d/></a>",
    "<a><b><c><d><e>deep</e></d></c></b></a>",
    "<a>one<b/>two<c/>three</a>",
    "<a><!--c--><?p d?>t</a>",
    "<!--before--><?p d?><a/><!--after--><?q?>",
    "<a><![CDATA[x<y]]>&amp;z</a>",
    "<a>&lt;&#65;&gt;</a>",
    "<a xml:id=\"i\"><b xml:id=\"j\"/></a>",
    "<a><b><c/></b><d><e/><f><g/></f></d><h/></a>",
    include_str!("../../tests/fixtures/us-ascii.xml"),
];

struct Forms<'a> {
    xot: &'a Xot,
    /// The document node of the parse, and the same in the copy.
    parsed: Node,
    copy: Node,
}

impl Forms<'_> {
    /// The node of the parse at the place of a node of the copy.
    fn parsed_of(&self, node: Node) -> Node {
        let copy = self
            .xot
            .parsed_tree(node)
            .expect("a compact node has a tree");
        let parsed = self
            .xot
            .parsed_tree(self.parsed)
            .expect("the parse is kept");
        parsed.node(copy.index(node).unwrap()).unwrap()
    }

    fn all(&self, nodes: impl Iterator<Item = Node>) -> Vec<Node> {
        nodes.map(|node| self.parsed_of(node)).collect()
    }

    fn edges(&self, edges: impl Iterator<Item = NodeEdge>) -> Vec<NodeEdge> {
        edges
            .map(|edge| match edge {
                NodeEdge::Start(node) => NodeEdge::Start(self.parsed_of(node)),
                NodeEdge::End(node) => NodeEdge::End(self.parsed_of(node)),
            })
            .collect()
    }

    fn one(&self, node: Option<Node>) -> Option<Node> {
        node.map(|node| self.parsed_of(node))
    }

    fn view_text(&self, view: NodeView<'_>) -> String {
        format!("{view:?}")
    }

    /// The reads of a node that take few steps.
    fn check_point_reads(&self, m: Node, c: Node, doc: &str) {
        let xot = self.xot;
        assert!(!xot.is_removed(c));
        assert_eq!(self.parsed_of(c), m, "{doc}");
        assert_eq!(self.one(xot.parent(c)), xot.parent(m), "parent {doc}");
        assert_eq!(
            self.one(xot.first_child(c)),
            xot.first_child(m),
            "first_child {doc}"
        );
        assert_eq!(
            self.one(xot.last_child(c)),
            xot.last_child(m),
            "last_child {doc}"
        );
        assert_eq!(
            self.one(xot.next_sibling(c)),
            xot.next_sibling(m),
            "next_sibling {doc}"
        );
        assert_eq!(
            self.one(xot.previous_sibling(c)),
            xot.previous_sibling(m),
            "previous_sibling {doc}"
        );
        assert_eq!(
            self.view_text(xot.view_any(c)),
            self.view_text(xot.view_any(m)),
            "view {doc}"
        );
        assert_eq!(xot.text_str_any(c), xot.text_str_any(m), "text {doc}");
        assert_eq!(
            self.all(xot.children(c)),
            xot.children(m).collect::<Vec<_>>()
        );
        assert_eq!(
            self.all(xot.attribute_nodes(c)),
            xot.attribute_nodes(m).collect::<Vec<_>>(),
            "attribute_nodes {doc}"
        );
        assert_eq!(
            self.all(xot.all_children(c)),
            xot.all_children(m).collect::<Vec<_>>(),
            "all_children {doc}"
        );
        assert_eq!(
            self.all(xot.abnormal_children(c)),
            xot.abnormal_children(m).collect::<Vec<_>>(),
            "abnormal_children {doc}"
        );
        assert_eq!(
            self.all(xot.ancestors(c)),
            xot.ancestors(m).collect::<Vec<_>>(),
            "ancestors {doc}"
        );
        assert_eq!(self.parsed_of(xot.root(c)), xot.root(m), "root {doc}");
        assert_eq!(
            self.all(xot.reverse_children(c)),
            xot.reverse_children(m).collect::<Vec<_>>(),
            "reverse_children {doc}"
        );
        assert_eq!(
            self.all(xot.following_siblings(c)),
            xot.following_siblings(m).collect::<Vec<_>>(),
            "following_siblings {doc}"
        );
        assert_eq!(
            self.all(xot.preceding_siblings(c)),
            xot.preceding_siblings(m).collect::<Vec<_>>(),
            "preceding_siblings {doc}"
        );
        if let (Some(parent_m), Some(parent_c)) = (xot.parent(m), xot.parent(c)) {
            assert_eq!(xot.child_index(parent_m, m), xot.child_index(parent_c, c));
        }
    }

    /// The walks from a node that take many steps.
    fn check_walks(&self, m: Node, c: Node, doc: &str) {
        let xot = self.xot;
        assert_eq!(
            self.all(xot.descendants(c)),
            xot.descendants(m).collect::<Vec<_>>(),
            "descendants {doc}"
        );
        assert_eq!(
            self.all(xot.all_descendants(c)),
            xot.all_descendants(m).collect::<Vec<_>>(),
            "all_descendants {doc}"
        );
        assert_eq!(
            self.all(xot.reverse_preorder(c)),
            xot.reverse_preorder(m).collect::<Vec<_>>(),
            "reverse_preorder {doc}"
        );
        assert_eq!(
            self.all(xot.all_reverse_preorder(c)),
            xot.all_reverse_preorder(m).collect::<Vec<_>>(),
            "all_reverse_preorder {doc}"
        );
        assert_eq!(
            self.all(xot.following(c)),
            xot.following(m).collect::<Vec<_>>(),
            "following {doc}"
        );
        assert_eq!(
            self.all(xot.all_following(c)),
            xot.all_following(m).collect::<Vec<_>>(),
            "all_following {doc}"
        );
        assert_eq!(
            self.all(xot.preceding(c)),
            xot.preceding(m).collect::<Vec<_>>(),
            "preceding {doc}"
        );
        assert_eq!(
            self.edges(xot.traverse(c)),
            xot.traverse(m).collect::<Vec<_>>(),
            "traverse {doc}"
        );
        assert_eq!(
            self.edges(xot.all_traverse(c)),
            xot.all_traverse(m).collect::<Vec<_>>(),
            "all_traverse {doc}"
        );
        // the same through fold, which takes the end of a leaf with its start
        let fold = |edges: Box<dyn Iterator<Item = NodeEdge> + '_>| {
            edges.fold(Vec::new(), |mut list, edge| {
                list.push(edge);
                list
            })
        };
        assert_eq!(
            self.edges(fold(Box::new(xot.traverse(c))).into_iter()),
            fold(Box::new(xot.traverse(m))),
            "traverse by fold {doc}"
        );
        assert_eq!(
            self.edges(xot.reverse_traverse(c)),
            xot.reverse_traverse(m).collect::<Vec<_>>(),
            "reverse_traverse {doc}"
        );
        assert_eq!(
            self.edges(xot.reverse_all_traverse(c)),
            xot.reverse_all_traverse(m).collect::<Vec<_>>(),
            "reverse_all_traverse {doc}"
        );
        let levels = |node: Node| {
            xot.level_order(node)
                .map(|level| match level {
                    LevelOrder::Node(node) => Some(node),
                    LevelOrder::End => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            levels(c)
                .into_iter()
                .map(|node| self.one(node))
                .collect::<Vec<_>>(),
            levels(m),
            "level_order {doc}"
        );
        for axis in [
            Axis::Child,
            Axis::Descendant,
            Axis::Parent,
            Axis::Ancestor,
            Axis::FollowingSibling,
            Axis::PrecedingSibling,
            Axis::Following,
            Axis::Preceding,
            Axis::Self_,
            Axis::DescendantOrSelf,
            Axis::AncestorOrSelf,
            Axis::Attribute,
        ] {
            assert_eq!(
                self.all(xot.axis(axis, c)),
                xot.axis(axis, m).collect::<Vec<_>>(),
                "axis {axis:?} {doc}"
            );
        }
    }

    /// A walk whose state goes from one step to the next without a borrow.
    fn check_traverse_steps(&self, m: Node, c: Node, doc: &str) {
        let xot = self.xot;
        let steps = |node: Node| {
            let mut state = xot.arena.traverse_start(node.get());
            let mut edges = Vec::new();
            while let Some((edge, _)) = xot.arena.traverse_step(&mut state) {
                edges.push(edge);
            }
            edges
        };
        let index = |tree: Node, node| xot.parsed_tree(tree).unwrap().index(Node::new(node));
        let places = |tree: Node, edges: Vec<crate::arena::NodeEdge>| {
            edges
                .into_iter()
                .map(|edge| match edge {
                    crate::arena::NodeEdge::Start(id) => (index(tree, id), false),
                    crate::arena::NodeEdge::End(id) => (index(tree, id), true),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            places(self.copy, steps(c)),
            places(self.parsed, steps(m)),
            "traverse steps {doc}"
        );
    }
}

/// Every read of every node of `doc`, and the long walks from every
/// `walk_every`-th node and from the first and the last.
fn check_document(doc: &str, walk_every: usize) {
    let mut xot = Xot::new();
    let parsed = xot.parse(doc).unwrap();
    assert!(xot.parsed_tree(parsed).is_some(), "{doc}");
    let copy = xot.compact_copy(parsed);
    let label = if doc.len() < 100 { doc } else { &doc[..100] };

    // the nodes of the two forms
    assert_ne!(parsed, copy, "a copy is not its source");
    assert!(copy.get().is_compact());
    let tree = xot.parsed_tree(copy).unwrap();
    assert_eq!(tree.root(), copy);
    let parsed_tree = xot.parsed_tree(parsed).unwrap();
    assert_eq!(tree.node_count(), parsed_tree.node_count());
    assert_ne!(tree, parsed_tree);

    let forms = Forms {
        xot: &xot,
        parsed,
        copy,
    };
    let nodes: Vec<Node> = xot.all_descendants(parsed).collect();
    assert_eq!(nodes.len(), tree.node_count());
    for (i, &m) in nodes.iter().enumerate() {
        let c = tree.node(i).unwrap();
        assert_eq!(xot.parsed_tree(c), Some(tree));
        assert_eq!(tree.index(c), Some(i));
        // a handle of one form has no place in the other
        assert_eq!(tree.index(m), None);
        assert_eq!(parsed_tree.index(c), None);
        forms.check_point_reads(m, c, label);
        if i % walk_every == 0 || i + 1 == nodes.len() {
            forms.check_walks(m, c, label);
            forms.check_traverse_steps(m, c, label);
        }
    }
}

#[test]
fn every_read_is_equal_on_small_documents() {
    for doc in EDGE_DOCUMENTS {
        check_document(doc, 1);
    }
}

#[test]
fn every_read_is_equal_on_a_generated_document_of_a_thousand_entries() {
    check_document(&business_document(1000), 997);
}

#[test]
fn every_walk_is_equal_on_a_small_generated_document() {
    check_document(&business_document(8), 1);
}

#[test]
fn a_tree_of_more_than_one_box() {
    // more nodes than a box holds: reads across the boundary of two boxes
    let doc = business_document(4000);
    let mut xot = Xot::new();
    let parsed = xot.parse(&doc).unwrap();
    let copy = xot.compact_copy(parsed);
    let tree = xot.parsed_tree(copy).unwrap();
    assert!(tree.node_count() > 1 << 16);
    let forms = Forms {
        xot: &xot,
        parsed,
        copy,
    };
    assert_eq!(
        forms.all(xot.all_descendants(copy)),
        xot.all_descendants(parsed).collect::<Vec<_>>()
    );
    for i in (1 << 16) - 3..(1 << 16) + 3 {
        let parsed_tree = xot.parsed_tree(parsed).unwrap();
        forms.check_point_reads(
            parsed_tree.node(i).unwrap(),
            tree.node(i).unwrap(),
            "across boxes",
        );
    }
}

#[test]
fn two_compact_trees_of_one_size_are_told_apart() {
    let mut xot = Xot::new();
    let parsed = xot.parse("<a><b/></a>").unwrap();
    let first = xot.compact_copy(parsed);
    let second = xot.compact_copy(parsed);
    assert_ne!(first, second);
    let (a, b) = (
        xot.parsed_tree(first).unwrap(),
        xot.parsed_tree(second).unwrap(),
    );
    assert_ne!(a, b);
    assert_eq!(a.node_count(), b.node_count());
    let child = a.node(1).unwrap();
    assert_eq!(a.index(child), Some(1));
    assert_eq!(b.index(child), None);
    assert_eq!(b.node(1).unwrap().get().index1(), child.get().index1());
    assert_ne!(b.node(1).unwrap(), child);
}

#[test]
fn a_mutable_handle_stays_out_of_the_compact_branch() {
    let mut xot = Xot::new();
    let root = xot.parse("<a/>").unwrap();
    assert!(!root.get().is_compact());
    let name = xot.add_name("b");
    let b = xot.new_element(name);
    assert!(!b.get().is_compact());
    assert_eq!(xot.parsed_tree(b), None);
    let copy = xot.compact_copy(root);
    assert_eq!(xot.parsed_tree(b), None);
    assert!(xot.parsed_tree(copy).is_some());
}

/// The message of the panic of `read`.
fn panic_message(read: impl FnOnce()) -> String {
    let cause = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_err();
    match cause.downcast_ref::<&str>() {
        Some(message) => message.to_string(),
        None => cause.downcast_ref::<String>().unwrap().clone(),
    }
}

#[test]
fn a_read_of_a_stored_value_names_its_panic() {
    let mut xot = Xot::new();
    let parsed = xot.parse("<a/>").unwrap();
    let copy = xot.compact_copy(parsed);
    assert_eq!(
        panic_message(|| {
            xot.arena.get(copy.get());
        }),
        "a node of a compact tree has no stored value"
    );
}

#[test]
fn a_node_of_a_removed_tree_is_removed_and_names_its_panic() {
    let mut xot = Xot::new();
    let parsed = xot.parse("<a><b/></a>").unwrap();
    let copy = xot.compact_copy(parsed);
    let key = copy.get().generation();
    assert!(!xot.is_removed(copy));
    assert!(xot.arena.remove_compact(key));
    assert!(xot.is_removed(copy));
    assert_eq!(
        panic_message(|| {
            xot.parent(copy);
        }),
        "a node of a removed compact tree"
    );
    assert_eq!(
        panic_message(|| {
            xot.arena.get(copy.get());
        }),
        "a node of a removed compact tree"
    );
    assert_eq!(
        panic_message(|| {
            xot.children(copy).count();
        }),
        "a node of a removed compact tree"
    );
    // the slot takes another tree, and the old handle stays out of it
    let again = xot.compact_copy(parsed);
    assert_eq!(again.get().index1(), copy.get().index1());
    assert_ne!(again, copy);
    assert!(xot.is_removed(copy));
    assert!(!xot.is_removed(again));
    assert_eq!(xot.children(again).count(), 1);
}

#[test]
fn the_string_value_as_a_reader_of_views_and_texts_gets_it() {
    // what a reader outside this crate does for a string value through these
    let doc = business_document(5);
    let mut xot = Xot::new();
    let parsed = xot.parse(&doc).unwrap();
    let copy = xot.compact_copy(parsed);
    let joined = |node: Node| {
        xot.descendants(node)
            .filter_map(|node| xot.text_str_any(node))
            .collect::<String>()
    };
    assert_eq!(joined(copy), joined(parsed));
    assert_eq!(joined(copy), xot.string_value(parsed));
}
