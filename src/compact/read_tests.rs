//! Every read and walk of a compact parse of a document against the same read
//! of its mutable parse: the arms have to give the node at the same place.

use std::borrow::Cow;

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
            self.view_text(xot.view(c)),
            self.view_text(xot.view(m)),
            "view {doc}"
        );
        assert_eq!(xot.text_str(c), xot.text_str(m), "text {doc}");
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

    /// Each read of the value of a node, and the maps of its attributes and
    /// namespaces.
    fn check_value_reads(&self, m: Node, c: Node, doc: &str) {
        let xot = self.xot;
        assert_eq!(xot.value_type(c), xot.value_type(m), "{doc}");
        assert_eq!(xot.element(c), xot.element(m), "{doc}");
        if xot.is_element(m) {
            assert_eq!(xot.get_element_name(c), xot.get_element_name(m), "{doc}");
        }
        assert_eq!(xot.comment_str(c), xot.comment_str(m), "{doc}");
        assert_eq!(
            format!("{:?}", xot.processing_instruction(c)),
            format!("{:?}", xot.processing_instruction(m)),
            "{doc}"
        );
        assert_eq!(
            format!("{:?}", xot.namespace_node(c)),
            format!("{:?}", xot.namespace_node(m)),
            "{doc}"
        );
        assert_eq!(
            format!("{:?}", xot.attribute_node(c)),
            format!("{:?}", xot.attribute_node(m)),
            "{doc}"
        );
        assert_eq!(xot.string_value(c), xot.string_value(m), "{doc}");
        assert_eq!(xot.node_name(c), xot.node_name(m), "{doc}");
        assert_eq!(xot.is_document(c), xot.is_document(m), "{doc}");
        assert_eq!(xot.is_element(c), xot.is_element(m), "{doc}");
        assert_eq!(xot.is_text(c), xot.is_text(m), "{doc}");
        assert_eq!(xot.is_comment(c), xot.is_comment(m), "{doc}");
        assert_eq!(
            xot.is_processing_instruction(c),
            xot.is_processing_instruction(m),
            "{doc}"
        );
        assert_eq!(xot.is_namespace_node(c), xot.is_namespace_node(m), "{doc}");
        assert_eq!(xot.is_attribute_node(c), xot.is_attribute_node(m), "{doc}");
        assert_eq!(xot.text_content_str(c), xot.text_content_str(m), "{doc}");
        assert_eq!(
            xot.has_document_parent(c),
            xot.has_document_parent(m),
            "{doc}"
        );
        assert_eq!(
            xot.is_document_element(c),
            xot.is_document_element(m),
            "{doc}"
        );
        assert_eq!(
            self.parsed_of(xot.top_element(c)),
            xot.top_element(m),
            "{doc}"
        );
        assert_eq!(
            xot.document_element(c)
                .ok()
                .map(|node| self.parsed_of(node)),
            xot.document_element(m).ok(),
            "{doc}"
        );
        assert_eq!(
            xot.validate_well_formed_document(c).is_ok(),
            xot.validate_well_formed_document(m).is_ok(),
            "{doc}"
        );
        assert_eq!(
            xot.node_name_ref(c).is_ok(),
            xot.node_name_ref(m).is_ok(),
            "{doc}"
        );
        assert_eq!(
            format!("{:?}", xot.namespaces_in_scope(c).collect::<Vec<_>>()),
            format!("{:?}", xot.namespaces_in_scope(m).collect::<Vec<_>>()),
            "{doc}"
        );

        // the map of attributes
        let (a, b) = (xot.attributes(c), xot.attributes(m));
        assert_eq!(a.len(), b.len(), "{doc}");
        assert_eq!(a.is_empty(), b.is_empty(), "{doc}");
        assert_eq!(
            a.iter().collect::<Vec<_>>(),
            b.iter().collect::<Vec<_>>(),
            "{doc}"
        );
        assert_eq!(
            a.keys().collect::<Vec<_>>(),
            b.keys().collect::<Vec<_>>(),
            "{doc}"
        );
        assert_eq!(
            a.values().collect::<Vec<_>>(),
            b.values().collect::<Vec<_>>(),
            "{doc}"
        );
        assert_eq!(a.to_vec(), b.to_vec(), "{doc}");
        assert_eq!(a.to_hashmap(), b.to_hashmap(), "{doc}");
        assert_eq!(self.all(a.nodes()), b.nodes().collect::<Vec<_>>(), "{doc}");
        for key in b.keys() {
            assert!(a.contains_key(key), "{doc}");
            assert_eq!(a.get(key), b.get(key), "{doc}");
            assert_eq!(self.one(a.get_node(key)), b.get_node(key), "{doc}");
        }
        let unknown = xot.xml_space_name();
        assert_eq!(a.contains_key(unknown), b.contains_key(unknown), "{doc}");
        assert_eq!(a.get(unknown), b.get(unknown), "{doc}");
        assert_eq!(self.one(a.get_node(unknown)), b.get_node(unknown), "{doc}");

        // the map of namespaces
        let (a, b) = (xot.namespaces(c), xot.namespaces(m));
        assert_eq!(a.len(), b.len(), "{doc}");
        assert_eq!(a.is_empty(), b.is_empty(), "{doc}");
        assert_eq!(
            a.iter().collect::<Vec<_>>(),
            b.iter().collect::<Vec<_>>(),
            "{doc}"
        );
        assert_eq!(
            a.keys().collect::<Vec<_>>(),
            b.keys().collect::<Vec<_>>(),
            "{doc}"
        );
        assert_eq!(
            a.values().collect::<Vec<_>>(),
            b.values().collect::<Vec<_>>(),
            "{doc}"
        );
        assert_eq!(a.to_vec(), b.to_vec(), "{doc}");
        assert_eq!(a.to_hashmap(), b.to_hashmap(), "{doc}");
        assert_eq!(self.all(a.nodes()), b.nodes().collect::<Vec<_>>(), "{doc}");
        for key in b.keys() {
            assert!(a.contains_key(key), "{doc}");
            assert_eq!(a.get(key), b.get(key), "{doc}");
            assert_eq!(self.one(a.get_node(key)), b.get_node(key), "{doc}");
        }

        // comparisons, across the forms
        assert!(xot.shallow_equal(c, m), "{doc}");
        assert!(xot.deep_equal(c, m), "{doc}");
        assert!(xot.deep_equal(m, c), "{doc}");
        assert_eq!(
            xot.deep_equal_xpath(c, m, |a, b| a == b),
            xot.deep_equal_xpath(m, m, |a, b| a == b),
            "{doc}"
        );
    }

    /// What the serializers give from a node.
    fn check_outputs(&self, m: Node, c: Node, doc: &str) {
        let xot = self.xot;
        let outputs = |outputs: Vec<(Node, crate::output::Output<'_>)>, to_parse: bool| {
            outputs
                .into_iter()
                .map(|(node, output)| {
                    let node = if to_parse { self.parsed_of(node) } else { node };
                    format!("{node:?} {output:?}")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            outputs(xot.outputs(c).collect(), true),
            outputs(xot.outputs(m).collect(), false),
            "outputs {doc}"
        );
        assert_eq!(xot.to_string(c).ok(), xot.to_string(m).ok(), "{doc}");
        let parameters = || crate::output::TokenSerializeParameters::default();
        let tokens = |node: Node| {
            xot.tokens(node, parameters(), crate::output::NoopNormalizer)
                .map(|(_, output, token)| (format!("{output:?}"), token.space, token.text))
                .collect::<Vec<_>>()
        };
        assert_eq!(tokens(c), tokens(m), "tokens {doc}");
        let pretty = |node: Node| {
            xot.pretty_tokens(node, parameters(), &[], crate::output::NoopNormalizer)
                .map(|(_, output, token)| (format!("{output:?}"), token.text))
                .collect::<Vec<_>>()
        };
        assert_eq!(pretty(c), pretty(m), "pretty_tokens {doc}");
        let written = |node: Node, indentation: bool| {
            let parameters = crate::output::xml::Parameters {
                indentation: indentation.then(Default::default),
                ..Default::default()
            };
            xot.serialize_xml_string(parameters, node).ok()
        };
        assert_eq!(written(c, false), written(m, false), "{doc}");
        assert_eq!(written(c, true), written(m, true), "{doc}");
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
    let copy = xot.parse_compact(doc).unwrap();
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
        forms.check_value_reads(m, c, label);
        if i % walk_every == 0 || i + 1 == nodes.len() {
            forms.check_walks(m, c, label);
            forms.check_traverse_steps(m, c, label);
            forms.check_outputs(m, c, label);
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
    let copy = xot.parse_compact(&doc).unwrap();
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
    let first = xot.parse_compact("<a><b/></a>").unwrap();
    let second = xot.parse_compact("<a><b/></a>").unwrap();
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
fn parsed_trees_order_mutable_parses_as_parsed_and_compact_trees_after() {
    let mut xot = Xot::new();
    let first = xot.parse("<a><b/><c/></a>").unwrap();
    let second = xot.parse("<a/>").unwrap();
    let big = xot.parse_compact("<a><b/><c/><d/></a>").unwrap();
    let small = xot.parse_compact("<a/>").unwrap();
    let [first, second, big, small] =
        [first, second, big, small].map(|root| xot.parsed_tree(root).unwrap());
    assert!(first < second);
    assert!(second < small);
    // compact trees order by their size, not by when they were parsed
    assert!(small < big);
    // a compact tree is always kept, so its tree stays the same
    let third = xot.parse("<a/>").unwrap();
    assert!(xot.parsed_tree(third).unwrap() > second);
    assert_eq!(xot.parsed_tree(big.root()), Some(big));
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
    let copy = xot.parse_compact("<a/>").unwrap();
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
    let copy = xot.parse_compact("<a/>").unwrap();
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
    let copy = xot.parse_compact("<a><b/></a>").unwrap();
    assert!(!xot.is_removed(copy));
    xot.remove(copy).unwrap();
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
    let again = xot.parse_compact("<a><b/></a>").unwrap();
    assert_eq!(again.get().index1(), copy.get().index1());
    assert_ne!(again, copy);
    assert!(xot.is_removed(copy));
    assert!(!xot.is_removed(again));
    assert_eq!(xot.children(again).count(), 1);
}

/// The panic of each read by value of `node`.
fn read_panics(xot: &Xot, node: Node) -> Vec<String> {
    vec![
        panic_message(|| {
            xot.view(node);
        }),
        panic_message(|| {
            xot.value_type(node);
        }),
        panic_message(|| {
            xot.text_str(node);
        }),
        panic_message(|| {
            xot.element(node);
        }),
        panic_message(|| {
            xot.comment_str(node);
        }),
        panic_message(|| {
            xot.processing_instruction(node);
        }),
        panic_message(|| {
            xot.namespace_node(node);
        }),
        panic_message(|| {
            xot.attribute_node(node);
        }),
        panic_message(|| {
            xot.node_name(node);
        }),
        panic_message(|| {
            xot.string_value(node);
        }),
    ]
}

#[test]
fn a_read_by_value_of_a_removed_node_names_its_panic() {
    // a node without a live slot takes one branch in these reads, which
    // tells a removed node of a mutable tree from a node of a compact tree
    let mut xot = Xot::new();
    let root = xot.parse("<a><b x='1'>t</b><!--c--><?p d?></a>").unwrap();
    let a = xot.document_element(root).unwrap();
    let nodes = xot.all_descendants(a).skip(1).collect::<Vec<_>>();
    assert_eq!(nodes.len(), 5);
    for &node in &nodes {
        let mut xot = xot.clone();
        let removed = if xot.is_attribute_node(node) {
            xot.parent(node).unwrap()
        } else {
            node
        };
        xot.remove(removed).unwrap();
        for message in read_panics(&xot, node) {
            assert!(message.contains("Try to access a freed node"), "{message}");
        }
    }
    let copy = xot
        .parse_compact("<a><b x='1'>t</b><!--c--><?p d?></a>")
        .unwrap();
    let nodes = xot.all_descendants(copy).collect::<Vec<_>>();
    xot.remove(copy).unwrap();
    for node in nodes {
        for message in read_panics(&xot, node) {
            assert_eq!(message, "a node of a removed compact tree");
        }
    }
}

#[test]
fn the_string_value_as_a_reader_of_views_and_texts_gets_it() {
    // what a reader outside this crate does for a string value through these
    let doc = business_document(5);
    let mut xot = Xot::new();
    let parsed = xot.parse(&doc).unwrap();
    let copy = xot.parse_compact(&doc).unwrap();
    let joined = |node: Node| {
        xot.descendants(node)
            .filter_map(|node| xot.text_str(node))
            .collect::<String>()
    };
    assert_eq!(joined(copy), joined(parsed));
    assert_eq!(joined(copy), xot.string_value(parsed));
}

/// The clone of each node of `doc` from either form.
fn check_clones(doc: &str) {
    let mut xot = Xot::new();
    let parsed = xot.parse(doc).unwrap();
    let copy = xot.parse_compact(doc).unwrap();
    let tree = xot.parsed_tree(copy).unwrap();
    let parsed_tree = xot.parsed_tree(parsed).unwrap();
    for i in 0..tree.node_count() {
        let (m, c) = (parsed_tree.node(i).unwrap(), tree.node(i).unwrap());
        for prefixes in [false, true] {
            let (from_m, from_c) = if prefixes {
                (xot.clone_with_prefixes(m), xot.clone_with_prefixes(c))
            } else {
                (xot.clone_node(m), xot.clone_node(c))
            };
            assert!(!xot.is_compact(from_c), "a clone is a mutable tree");
            assert_ne!(from_c, c);
            assert_eq!(xot.parent(from_c), None);
            assert_eq!(
                xot.to_string(from_c).ok(),
                xot.to_string(from_m).ok(),
                "{doc}"
            );
            let views = |xot: &Xot, node: Node| {
                xot.all_descendants(node)
                    .map(|node| {
                        (
                            format!("{:?}", xot.view(node)),
                            xot.parent(node).is_some(),
                            xot.all_children(node).count(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(views(&xot, from_c), views(&xot, from_m), "{doc}");
            assert!(xot.deep_equal(from_c, c), "{doc}");
            // a clone can change
            if xot.is_element(from_c) {
                let text = xot.new_text("x");
                xot.append(from_c, text).unwrap();
                assert!(!xot.deep_equal(from_c, c), "{doc}");
            }
            xot.remove(from_m).unwrap();
            xot.remove(from_c).unwrap();
        }
    }
}

#[test]
fn a_clone_of_a_compact_node_is_the_clone_of_a_mutable_node() {
    for doc in EDGE_DOCUMENTS {
        check_clones(doc);
    }
    check_clones(&business_document(3));
}

#[test]
fn the_maps_of_a_node_without_any() {
    // a map of a node with no room for one is empty, on either form
    let doc = r#"<a xmlns:p="urn:example:p" p:x="1" y="2">t<!--c--><?p d?><b/></a>"#;
    check_document(doc, 1);
}

#[test]
fn a_document_in_many_chunks_reads_alike() {
    // long values of every kind, so that the buffers have many chunks
    let mut doc = String::from("<a>");
    for i in 0..2000 {
        let long = "v".repeat(i % 100);
        doc.push_str(&format!(
            "<b x=\"{long}\" y=\"{i}\">{long}<!--{long}-->{i}<?p {long}?>{long}</b>"
        ));
    }
    doc.push_str("</a>");
    check_document(&doc, 997);
}

#[test]
fn the_html_writer_gives_what_it_gives_for_a_mutable_parse() {
    let doc = r#"<html><head><title>t</title></head><body x="1"><!--c--><p>one<br/>two</p></body></html>"#;
    let mut xot = Xot::new();
    let parsed = xot.parse(doc).unwrap();
    let copy = xot.parse_compact(doc).unwrap();
    let html = xot.html5();
    let written = html.to_string(parsed).unwrap();
    assert_eq!(html.to_string(copy).unwrap(), written);
    assert!(written.starts_with("<!DOCTYPE html><html>"));
}

/// Each read and walk of a reader against the same read of the `Xot`.
fn check_reader(doc: &str) {
    let mut xot = Xot::new();
    let copy = xot.parse_compact(doc).unwrap();
    let reader = xot.compact_reader(copy).unwrap();
    let tree = xot.parsed_tree(copy).unwrap();
    assert_eq!(reader.node_count() as usize, tree.node_count());
    let places = |nodes: &mut dyn Iterator<Item = Node>| {
        nodes
            .map(|node| reader.place(node).unwrap())
            .collect::<Vec<_>>()
    };
    for place in 0..reader.node_count() {
        let node = reader.node(place);
        assert_eq!(tree.node(place as usize), Some(node));
        assert_eq!(reader.place(node), Some(place));
        assert_eq!(reader.value_type(place), xot.value_type(node));
        assert_eq!(
            format!("{:?}", reader.view(place)),
            format!("{:?}", xot.view(node))
        );
        assert_eq!(reader.is_element(place), xot.is_element(node));
        assert_eq!(reader.is_text(place), xot.is_text(node));
        assert_eq!(reader.is_document(place), xot.is_document(node));
        assert_eq!(
            reader.is_normal(place),
            !xot.is_attribute_node(node) && !xot.is_namespace_node(node)
        );
        assert_eq!(reader.node_name(place), xot.node_name(node));
        if let Some(name) = xot.node_name(node) {
            assert_eq!(reader.is_element_named(place, name), xot.is_element(node));
            assert_eq!(
                reader.is_attribute_named(place, name),
                xot.is_attribute_node(node)
            );
        }
        let other = xot.xml_space_name();
        assert_eq!(
            reader.is_element_named(place, other),
            xot.is_element(node) && xot.node_name(node) == Some(other)
        );
        assert_eq!(reader.text_str(place), xot.text_str(node));
        assert_eq!(reader.string_value(place), xot.string_value(node));
        let value = reader.node_string_value(place);
        if xot.is_element(node) || xot.is_document(node) {
            assert_eq!(value, "");
        } else {
            assert_eq!(value, xot.string_value(node));
        }
        let one = |found: Option<Node>| found.map(|node| reader.place(node).unwrap());
        assert_eq!(reader.parent(place), one(xot.parent(node)));
        assert_eq!(reader.first_child(place), one(xot.first_child(node)));
        assert_eq!(reader.last_child(place), one(xot.last_child(node)));
        assert_eq!(reader.next_sibling(place), one(xot.next_sibling(node)));
        assert_eq!(
            reader.previous_sibling(place),
            one(xot.previous_sibling(node))
        );
        assert_eq!(
            reader.children(place).collect::<Vec<_>>(),
            places(&mut xot.children(node))
        );
        assert_eq!(
            reader.reverse_children(place).collect::<Vec<_>>(),
            places(&mut xot.reverse_children(node))
        );
        assert_eq!(
            reader.attributes(place).collect::<Vec<_>>(),
            places(&mut xot.attribute_nodes(node))
        );
        assert_eq!(
            reader.namespaces(place).collect::<Vec<_>>(),
            places(&mut xot.namespaces(node).nodes())
        );
        assert_eq!(
            reader.descendants(place).collect::<Vec<_>>(),
            places(&mut xot.descendants(node))
        );
        assert_eq!(
            reader.all_descendants(place).collect::<Vec<_>>(),
            places(&mut xot.all_descendants(node))
        );
        for name in [xot.xml_space_name(), xot.name("record").unwrap_or(other)] {
            assert_eq!(
                reader.elements_named(place, name).collect::<Vec<_>>(),
                reader
                    .descendants(place)
                    .filter(|&node| reader.is_element_named(node, name))
                    .collect::<Vec<_>>()
            );
        }
        if let Some(name) = xot.element(node).map(|element| element.name()) {
            assert_eq!(
                reader.elements_named(place, name).collect::<Vec<_>>(),
                reader
                    .descendants(place)
                    .filter(|&node| reader.is_element_named(node, name))
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(
            reader.ancestors(place).collect::<Vec<_>>(),
            places(&mut xot.ancestors(node))
        );
        assert_eq!(
            reader.following_siblings(place).collect::<Vec<_>>(),
            places(&mut xot.following_siblings(node))
        );
        assert_eq!(
            reader.preceding_siblings(place).collect::<Vec<_>>(),
            places(&mut xot.preceding_siblings(node))
        );
    }
}

#[test]
fn a_reader_reads_as_the_xot_does() {
    for doc in EDGE_DOCUMENTS {
        check_reader(doc);
    }
    check_reader(&business_document(8));
}

#[test]
fn a_scan_for_a_name_goes_over_boxes() {
    let doc = business_document(4000);
    let mut xot = Xot::new();
    let copy = xot.parse_compact(&doc).unwrap();
    let reader = xot.compact_reader(copy).unwrap();
    assert!(reader.node_count() > 1 << 16);
    let name = xot.name("urn:example:none").unwrap_or(xot.xml_space_name());
    assert_eq!(reader.elements_named(0, name).count(), 0);
    let ns = xot.namespace("urn:example:a").unwrap();
    let row = xot.name_ns("row", ns).unwrap();
    let all: Vec<u32> = reader
        .descendants(0)
        .filter(|&node| reader.is_element_named(node, row))
        .collect();
    assert!(all.len() > 8000);
    assert_eq!(reader.elements_named(0, row).collect::<Vec<_>>(), all);
    // from a node in the middle: only its subtree
    let root = reader
        .children(0)
        .find(|&child| reader.is_element(child))
        .unwrap();
    let middle = reader.children(root).nth(5000).unwrap();
    let some: Vec<u32> = reader
        .descendants(middle)
        .filter(|&node| reader.is_element_named(node, row))
        .collect();
    assert_eq!(reader.elements_named(middle, row).collect::<Vec<_>>(), some);
}

#[test]
fn a_walk_along_following_siblings_goes_over_boxes() {
    let doc = business_document(4000);
    let mut xot = Xot::new();
    let parsed = xot.parse(&doc).unwrap();
    let copy = xot.parse_compact(&doc).unwrap();
    let reader = xot.compact_reader(copy).unwrap();
    let parsed_tree = xot.parsed_tree(parsed).unwrap();
    let root = reader
        .children(0)
        .find(|&child| reader.is_element(child))
        .unwrap();
    let children: Vec<u32> = reader.children(root).collect();
    // the children of the root are in both boxes
    assert!(children.first().unwrap() >> 16 == 0 && children.last().unwrap() >> 16 > 0);
    let boundary = children.iter().position(|&child| child >> 16 > 0).unwrap();
    for start in [0, boundary - 2, boundary - 1, boundary, children.len() - 1] {
        let place = children[start];
        let walk: Vec<u32> = reader.following_siblings(place).collect();
        assert_eq!(walk, children[start..]);
        // as the walks of a Xot give them, on the compact tree and on the
        // mutable parse
        let node = reader.node(place);
        assert_eq!(
            walk,
            xot.following_siblings(node)
                .map(|node| reader.place(node).unwrap())
                .collect::<Vec<_>>()
        );
        let mutable = parsed_tree.node(place as usize).unwrap();
        assert_eq!(
            walk,
            xot.following_siblings(mutable)
                .map(|node| parsed_tree.index(node).unwrap() as u32)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn a_reader_is_for_a_compact_tree_only() {
    let mut xot = Xot::new();
    let parsed = xot.parse("<a/>").unwrap();
    assert!(xot.compact_reader(parsed).is_none());
    let copy = xot.parse_compact("<a/>").unwrap();
    let other = xot.parse_compact("<b><c/></b>").unwrap();
    let reader = xot.compact_reader(copy).unwrap();
    assert_eq!(reader.place(parsed), None);
    assert_eq!(reader.place(other), None, "a node of another tree");
    assert_eq!(
        panic_message(|| {
            reader.node(reader.node_count());
        }),
        "a place in the compact tree"
    );
    xot.remove(copy).unwrap();
    assert_eq!(
        panic_message(|| {
            xot.compact_reader(copy);
        }),
        "a node of a removed compact tree"
    );
}

#[test]
fn a_string_value_is_a_slice_within_a_chunk_and_joined_across_chunks() {
    let mut doc = String::from("<a><!--c--><b/>");
    let mut expected = String::new();
    for i in 0..4000 {
        let text = format!("text {i};");
        doc.push_str(&format!("<c x=\"{i}\"><!--n-->{text}<?p q?></c>"));
        expected.push_str(&text);
    }
    doc.push_str("</a>");
    let mut xot = Xot::new();
    let copy = xot.parse_compact(&doc).unwrap();
    let reader = xot.compact_reader(copy).unwrap();
    assert_eq!(reader.string_value(0), expected);
    assert_eq!(xot.string_value(copy), expected);
    assert!(matches!(reader.string_value(0), Cow::Owned(_)));
    let a = reader.first_child(0).unwrap();
    let b = reader.children(a).nth(1).unwrap();
    assert!(matches!(reader.string_value(b), Cow::Borrowed("")));
    let first = reader.children(a).nth(2).unwrap();
    assert!(matches!(
        reader.string_value(first),
        Cow::Borrowed("text 0;")
    ));
    let (mut slices, mut joined) = (0, 0);
    for place in reader
        .descendants(0)
        .filter(|&place| reader.is_element(place))
    {
        match reader.string_value(place) {
            Cow::Borrowed(_) => slices += 1,
            Cow::Owned(_) => joined += 1,
        }
    }
    assert_eq!(joined, 1, "the elements with the text of several chunks");
    assert!(slices >= 4000);
}

#[test]
fn a_string_value_with_text_that_moved_to_a_larger_chunk() {
    // a text that grew past its chunk leaves nothing behind in it
    let long = "w".repeat(700);
    let doc = format!("<a><b>x</b><c>{long}<![CDATA[{long}]]>{long}</c><d>y</d></a>");
    let mut xot = Xot::new();
    let parsed = xot.parse(&doc).unwrap();
    let copy = xot.parse_compact(&doc).unwrap();
    assert_eq!(xot.string_value(copy), xot.string_value(parsed));
    let reader = xot.compact_reader(copy).unwrap();
    assert_eq!(reader.string_value(0), xot.string_value(parsed));
}

/// A document with `count` items under its element, each a little deep.
fn items_document(count: usize) -> String {
    let mut doc = String::from("<a x=\"1\" xmlns:p=\"urn:example:p\">");
    for i in 0..count {
        doc.push_str(&format!("<item n=\"{i}\"><f0><row>{i}</row></f0></item> "));
    }
    doc.push_str("</a>");
    doc
}

#[test]
fn single_reads_never_make_the_array_of_previous_siblings() {
    let doc = items_document(300);
    let mut xot = Xot::new();
    let copy = xot.parse_compact(&doc).unwrap();
    let reader = xot.compact_reader(copy).unwrap();
    for place in 0..reader.node_count() {
        let node = reader.node(place);
        xot.previous_sibling(node);
        xot.last_child(node);
        xot.next_sibling(node);
        reader.previous_sibling(place);
        reader.last_child(place);
        reader.next_sibling(place);
        // the sibling probes of a walk that stops soon
        xot.preceding_siblings(node).nth(3);
        reader.preceding_siblings(place).nth(3);
        xot.reverse_children(node).nth(3);
        reader.reverse_children(place).nth(3);
    }
    assert!(!reader.has_previous_sibling_array());
}

#[test]
fn a_long_walk_back_makes_the_array_once_and_reads_the_same() {
    let doc = items_document(300);
    let walks: [fn(&Xot, Node) -> Vec<u32>; 4] = [
        |xot, a| {
            let reader = xot.compact_reader(a).unwrap();
            let last = xot.last_child(a).unwrap();
            reader
                .preceding_siblings(reader.place(last).unwrap())
                .collect()
        },
        |xot, a| {
            let reader = xot.compact_reader(a).unwrap();
            reader.reverse_children(reader.place(a).unwrap()).collect()
        },
        |xot, a| {
            let reader = xot.compact_reader(a).unwrap();
            xot.preceding_siblings(xot.last_child(a).unwrap())
                .map(|node| reader.place(node).unwrap())
                .collect()
        },
        |xot, a| {
            let reader = xot.compact_reader(a).unwrap();
            xot.reverse_children(a)
                .map(|node| reader.place(node).unwrap())
                .collect()
        },
    ];
    for walk in walks {
        let mut xot = Xot::new();
        let copy = xot.parse_compact(&doc).unwrap();
        let a = xot.first_child(copy).unwrap();
        let before = walk(&xot, a);
        assert_eq!(before.len(), 600);
        let reader = xot.compact_reader(copy).unwrap();
        assert!(reader.has_previous_sibling_array());
        // with the array in place the walks and the single reads are the same
        assert_eq!(walk(&xot, a), before);
        let tree = xot.arena.compact().tree(copy.get().generation());
        for place in 0..reader.node_count() {
            assert_eq!(
                tree.previous_in_walk(place, 1000),
                tree.previous_sibling(place)
            );
        }
        for &place in &before {
            let node = reader.node(place);
            assert_eq!(
                xot.previous_sibling(node)
                    .map(|node| reader.place(node).unwrap()),
                reader.previous_sibling(place)
            );
        }
    }
}

#[test]
fn a_walk_of_exactly_the_steps_before_the_array_does_not_make_it() {
    let mut xot = Xot::new();
    let copy = xot.parse_compact(&items_document(200)).unwrap();
    let reader = xot.compact_reader(copy).unwrap();
    let a = reader.first_child(0).unwrap();
    let last = reader.last_child(a).unwrap();
    assert_eq!(reader.preceding_siblings(last).take(64).count(), 64);
    assert!(!reader.has_previous_sibling_array());
    assert_eq!(reader.preceding_siblings(last).take(65).count(), 65);
    assert!(reader.has_previous_sibling_array());
}

#[test]
fn the_array_is_shared_between_threads() {
    let mut xot = Xot::new();
    let copy = xot.parse_compact(&items_document(300)).unwrap();
    let a = xot.first_child(copy).unwrap();
    let xot = &xot;
    let counts: Vec<usize> = std::thread::scope(|scope| {
        let walks: Vec<_> = (0..4)
            .map(|_| scope.spawn(move || xot.reverse_children(a).count()))
            .collect();
        walks.into_iter().map(|walk| walk.join().unwrap()).collect()
    });
    assert_eq!(counts, [600; 4]);
}
