//! A copy of a document with whitespace stripping: it is the tree that a
//! parse with the same stripping makes, in the form asked for, from a source
//! of either form, which it leaves as it was.

use xot::{Error, Node, NodeEdge, ParseOptions, WhitespaceStripping, Xot};

/// Both kinds of tree.
const FORMS: [bool; 2] = [false, true];

/// Strips under every element and at the root of a fragment.
struct All;

impl WhitespaceStripping for All {
    fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
        true
    }

    fn strips_fragment_root(&self) -> bool {
        true
    }
}

/// Strips nowhere.
struct Nothing;

impl WhitespaceStripping for Nothing {
    fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
        false
    }
}

/// Strips under the elements named `a` in no namespace.
struct OnlyA;

impl WhitespaceStripping for OnlyA {
    fn strips(&self, namespace: &str, local_name: &str) -> bool {
        namespace.is_empty() && local_name == "a"
    }
}

fn options(compact: bool, fragment: bool) -> ParseOptions {
    ParseOptions::new().compact(compact).fragment(fragment)
}

/// Every node of the tree of `node` in document order, its attributes and
/// namespace nodes included, with each start and end.
fn dump(xot: &Xot, node: Node) -> Vec<String> {
    xot.all_traverse(node)
        .map(|edge| match edge {
            NodeEdge::Start(node) => format!("start {:?}", xot.view(node)),
            NodeEdge::End(node) => format!("end {:?}", xot.view(node)),
        })
        .collect()
}

/// Documents and fragments with whitespace of every kind.
const SAMPLES: [(&str, bool); 11] = [
    ("<r/>", false),
    ("<r><![CDATA[]]></r>", false),
    (
        "<a xml:space='preserve'><![CDATA[]]><b/><![CDATA[]]>x</a>",
        false,
    ),
    (
        "<r>\n  <a> </a>\n  <b xml:space='preserve'> x <a> </a></b>\n</r>",
        false,
    ),
    (
        "<r xmlns='urn:example:d' xmlns:p='urn:example:p'> <p:a p:x='1'> </p:a> <a/> </r>",
        false,
    ),
    (
        "<a> <![CDATA[ ]]>&#32; <!--c--> <?pi d?> <?pi?>x </a>",
        false,
    ),
    (
        "<?xml version='1.0'?>\n<!--c-->\n<r>\n</r>\n<?pi?>\n",
        false,
    ),
    (
        "<a xml:space='preserve'> <a xml:space='default'> <b xml:id='i'/> </a></a>",
        false,
    ),
    (" <a> </a> text <b/> ", true),
    ("", true),
    ("\n<!--c-->\n", true),
];

#[test]
fn a_copy_is_the_tree_of_a_parse_with_the_same_stripping() {
    let strippings: [&dyn WhitespaceStripping; 3] = [&All, &Nothing, &OnlyA];
    for (xml, fragment) in SAMPLES {
        for stripping in strippings {
            for source_form in FORMS {
                for target_form in FORMS {
                    let mut xot = Xot::new();
                    let source = xot
                        .parse_with_options(xml, options(source_form, fragment))
                        .unwrap();
                    let before = dump(&xot, source);
                    let options = options(target_form, fragment);
                    let copy = xot.copy_with_stripping(source, options, stripping).unwrap();
                    let parsed = xot.parse_with_stripping(xml, options, stripping).unwrap();
                    assert_eq!(xot.is_compact(copy), target_form);
                    assert_eq!(
                        dump(&xot, copy),
                        dump(&xot, parsed),
                        "{} from compact {} to compact {}",
                        xml,
                        source_form,
                        target_form
                    );
                    // the source is as it was
                    assert_eq!(dump(&xot, source), before);
                    assert_eq!(xot.is_compact(source), source_form);
                }
            }
        }
    }
}

#[test]
fn a_copy_that_strips_nothing_is_the_tree_of_its_source() {
    for (xml, fragment) in SAMPLES {
        for source_form in FORMS {
            for target_form in FORMS {
                let mut xot = Xot::new();
                let source = xot
                    .parse_with_options(xml, options(source_form, fragment))
                    .unwrap();
                let copy = xot
                    .copy_with_stripping(source, options(target_form, fragment), &Nothing)
                    .unwrap();
                assert_eq!(xot.is_compact(copy), target_form);
                assert_eq!(dump(&xot, copy), dump(&xot, source), "{}", xml);
                assert_eq!(xot.to_string(copy).unwrap(), xot.to_string(source).unwrap());
            }
        }
    }
}

#[test]
fn a_copy_has_the_xml_ids_of_its_elements() {
    let xml = "<r>\n  <a xml:id='one'> </a>\n  <b xml:id='two'>x</b>\n</r>";
    for source_form in FORMS {
        for target_form in FORMS {
            let mut xot = Xot::new();
            let source = xot
                .parse_with_options(xml, options(source_form, false))
                .unwrap();
            let copy = xot
                .copy_with_stripping(source, options(target_form, false), &All)
                .unwrap();
            let r = xot.document_element(copy).unwrap();
            let a = xot.first_child(r).unwrap();
            let b = xot.next_sibling(a).unwrap();
            assert_eq!(xot.xml_id_node(copy, "one"), Some(a));
            assert_eq!(xot.xml_id_node(copy, "two"), Some(b));
            assert!(xot.next_sibling(b).is_none());
            assert!(xot.first_child(a).is_none());
        }
    }
}

#[test]
fn text_nodes_in_a_row_are_copied_as_one() {
    let mut xot = Xot::new();
    let document = xot.parse("<r><a/><b/></r>").unwrap();
    let r = xot.document_element(document).unwrap();
    let a = xot.first_child(r).unwrap();
    let b = xot.next_sibling(a).unwrap();
    // two text nodes of whitespace that become one when `a` is gone, and a
    // text of whitespace in front of other text
    let one = xot.new_text(" ");
    let two = xot.new_text("\n");
    xot.insert_before(a, one).unwrap();
    xot.insert_after(a, two).unwrap();
    xot.remove(a).unwrap();
    let three = xot.new_text(" ");
    xot.append(b, three).unwrap();
    let last = xot.new_text("x");
    xot.append(b, last).unwrap();
    for compact in FORMS {
        let copy = xot
            .copy_with_stripping(document, options(compact, false), &All)
            .unwrap();
        assert_eq!(xot.to_string(copy).unwrap(), "<r><b> x</b></r>");
    }
}

#[test]
fn only_a_document_node_is_copied() {
    for compact in FORMS {
        let mut xot = Xot::new();
        let document = xot
            .parse_with_options("<r><a/></r>", options(compact, false))
            .unwrap();
        let r = xot.document_element(document).unwrap();
        let error = xot
            .copy_with_stripping(r, options(false, false), &All)
            .unwrap_err();
        assert!(matches!(error, Error::NotDocument(node) if node == r));
    }
}
