//! Whitespace stripping while parsing: which text nodes are left out, by the
//! name of their parent, `xml:space`, and what makes the text of a node; and
//! a parse that strips nothing makes the tree of a parse without stripping.

use std::cell::RefCell;

use xot::{Node, NodeEdge, ParseError, ParseOptions, WhitespaceStripping, Xot};

/// Both kinds of tree.
const FORMS: [bool; 2] = [false, true];

/// Strips under every element.
struct All;

impl WhitespaceStripping for All {
    fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
        true
    }
}

/// Strips nowhere, the root of a fragment included.
struct Nothing;

impl WhitespaceStripping for Nothing {
    fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
        false
    }
}

/// Strips under the elements with one of these names (namespace, local
/// name), and under the root of a fragment if `root`; it notes each name it
/// is asked about.
struct Names {
    names: &'static [(&'static str, &'static str)],
    root: bool,
    asked: RefCell<Vec<(String, String)>>,
}

impl Names {
    fn new(names: &'static [(&'static str, &'static str)], root: bool) -> Self {
        Names {
            names,
            root,
            asked: RefCell::new(Vec::new()),
        }
    }
}

impl WhitespaceStripping for Names {
    fn strips(&self, namespace: &str, local_name: &str) -> bool {
        self.asked
            .borrow_mut()
            .push((namespace.to_string(), local_name.to_string()));
        self.names.contains(&(namespace, local_name))
    }

    fn strips_fragment_root(&self) -> bool {
        self.root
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

/// Parse `xml` with `stripping` into a tree of each form, and check that both
/// serialize to `expected`.
fn check(xml: &str, fragment: bool, stripping: &dyn WhitespaceStripping, expected: &str) {
    for compact in FORMS {
        let mut xot = Xot::new();
        let document = xot
            .parse_with_stripping(xml, options(compact, fragment), stripping)
            .unwrap();
        assert_eq!(xot.is_compact(document), compact);
        assert_eq!(
            xot.to_string(document).unwrap(),
            expected,
            "{} (compact: {})",
            xml,
            compact
        );
    }
}

#[test]
fn strips_under_the_names_that_the_predicate_gives() {
    let xml = concat!(
        "<r xmlns:n='urn:example:n'>",
        "<a> </a><n:a> </n:a><b> </b><a>\n\t<a/>\r\n</a>",
        "</r>"
    );
    let expected = concat!(
        "<r xmlns:n=\"urn:example:n\">",
        "<a/><n:a> </n:a><b> </b><a><a/></a>",
        "</r>"
    );
    check(xml, false, &Names::new(&[("", "a")], false), expected);
    let expected = concat!(
        "<r xmlns:n=\"urn:example:n\">",
        "<a> </a><n:a/><b> </b><a>\n\t<a/>\n</a>",
        "</r>"
    );
    check(
        xml,
        false,
        &Names::new(&[("urn:example:n", "a")], false),
        expected,
    );
}

#[test]
fn asks_once_for_each_name() {
    let xml = "<r><a> </a><b> </b><a> </a><a><b/></a></r>";
    for compact in FORMS {
        let names = Names::new(&[("", "a")], true);
        let mut xot = Xot::new();
        xot.parse_with_stripping(xml, options(compact, false), &names)
            .unwrap();
        let mut asked = names.asked.borrow().clone();
        asked.sort();
        let expected: Vec<(String, String)> = ["a", "b", "r"]
            .iter()
            .map(|name| (String::new(), name.to_string()))
            .collect();
        assert_eq!(asked, expected);
    }
}

#[test]
fn xml_space_preserve_and_default_nest() {
    let xml = concat!(
        "<r> <p xml:space='preserve'> <q> </q>",
        "<d xml:space='default'> <e> </e></d>",
        "<o xml:space='other'> </o></p> ",
        "<o xml:space='other'> </o>",
        "<x xml:space=' preserve'> </x></r>"
    );
    let expected = concat!(
        "<r><p xml:space=\"preserve\"> <q> </q>",
        "<d xml:space=\"default\"><e/></d>",
        "<o xml:space=\"other\"> </o></p>",
        "<o xml:space=\"other\"/>",
        "<x xml:space=\" preserve\"/></r>"
    );
    check(xml, false, &All, expected);
}

#[test]
fn xml_space_preserve_keeps_text_under_names_that_strip() {
    let xml = "<a xml:space='preserve'> <b> </b><a xml:space='default'> </a></a>";
    let expected = concat!(
        "<a xml:space=\"preserve\"> <b> </b>",
        "<a xml:space=\"default\"/></a>"
    );
    check(xml, false, &Names::new(&[("", "a")], false), expected);
}

#[test]
fn text_made_of_cdata_and_references_is_whitespace_too() {
    check(
        "<r> <![CDATA[ \t]]>&#x20;&#9;&#10;&#13;</r>",
        false,
        &All,
        "<r/>",
    );
    check("<r><![CDATA[\n]]></r>", false, &All, "<r/>");
    check("<r>&#32;</r>", false, &All, "<r/>");
}

#[test]
fn whitespace_before_other_text_stays_with_it() {
    // the text node is everything up to the next node that is not text
    check("<r> <![CDATA[x]]> </r>", false, &All, "<r> x </r>");
    check("<r> &amp; </r>", false, &All, "<r> &amp; </r>");
    check("<r>\n&#x20;y</r>", false, &All, "<r>\n y</r>");
    // a no-break space is not whitespace in XML
    check("<r> &#xA0; </r>", false, &All, "<r> \u{a0} </r>");
}

#[test]
fn mixed_content_loses_only_whitespace_text() {
    let xml = "<p> <b>bold</b> <i>it</i> end <br/>\n</p>";
    check(xml, false, &All, "<p><b>bold</b><i>it</i> end <br/></p>");
    check(
        xml,
        false,
        &Names::new(&[("", "b")], false),
        "<p> <b>bold</b> <i>it</i> end <br/>\n</p>",
    );
}

#[test]
fn comments_and_processing_instructions_split_whitespace() {
    check(
        "<r> <!--c--> <?pi x?> </r>",
        false,
        &All,
        "<r><!--c--><?pi x?></r>",
    );
    check("<r> <!--c-->x </r>", false, &All, "<r><!--c-->x </r>");
    check("<r>x <?pi?> </r>", false, &All, "<r>x <?pi?></r>");
}

#[test]
fn the_root_of_a_fragment_strips_if_the_predicate_says() {
    let xml = " <a> </a> text <!--c-->\n<b> </b> ";
    check(
        xml,
        true,
        &Names::new(&[("", "a")], false),
        " <a/> text <!--c-->\n<b> </b> ",
    );
    check(
        xml,
        true,
        &Names::new(&[("", "a")], true),
        "<a/> text <!--c--><b> </b>",
    );
    check(xml, true, &Nothing, xml);
    // the root of a document has no text to strip, whatever it says
    check("<r> </r>", false, &Names::new(&[], true), "<r> </r>");
}

#[test]
fn stripping_keeps_the_xml_ids() {
    let xml = "<r>\n  <a xml:id='one'> </a>\n  <b xml:id='two'>x</b>\n</r>";
    for compact in FORMS {
        let mut xot = Xot::new();
        let document = xot
            .parse_with_stripping(xml, options(compact, false), &All)
            .unwrap();
        let r = xot.document_element(document).unwrap();
        let a = xot.first_child(r).unwrap();
        let b = xot.next_sibling(a).unwrap();
        assert_eq!(xot.xml_id_node(document, "one"), Some(a));
        assert_eq!(xot.xml_id_node(document, "two"), Some(b));
        assert!(xot.next_sibling(b).is_none());
    }
}

/// Documents and fragments with whitespace of every kind.
const SAMPLES: [(&str, bool); 8] = [
    ("<r/>", false),
    (
        "<r>\n  <a> </a>\n  <b xml:space='preserve'> x </b>\n</r>",
        false,
    ),
    (
        "<r xmlns='urn:example:d' xmlns:p='urn:example:p'> <p:a p:x='1'> </p:a> </r>",
        false,
    ),
    ("<r> <![CDATA[ ]]>&#32; <!--c--> <?pi d?> </r>", false),
    (
        "<?xml version='1.0'?>\n<!--c-->\n<r>\n</r>\n<?pi?>\n",
        false,
    ),
    (" <a> </a> text <b/> ", true),
    ("", true),
    ("\n", true),
];

#[test]
fn a_parse_that_strips_nothing_makes_the_tree_of_a_parse_without_stripping() {
    for (xml, fragment) in SAMPLES {
        for compact in FORMS {
            let mut xot = Xot::new();
            let options = options(compact, fragment);
            let unstripped = xot.parse_with_options(xml, options).unwrap();
            let stripped = xot.parse_with_stripping(xml, options, &Nothing).unwrap();
            assert_eq!(xot.is_compact(stripped), compact);
            assert_eq!(dump(&xot, stripped), dump(&xot, unstripped), "{}", xml);
            let bytes = xot
                .parse_bytes_with_stripping(xml.as_bytes(), options, &Nothing)
                .unwrap();
            assert_eq!(dump(&xot, bytes), dump(&xot, unstripped), "{}", xml);
        }
    }
}

#[test]
fn a_parse_that_strips_gives_the_same_tree_in_both_forms() {
    for (xml, fragment) in SAMPLES {
        let mut xot = Xot::new();
        let mutable = xot
            .parse_with_stripping(xml, options(false, fragment), &All)
            .unwrap();
        let compact = xot
            .parse_with_stripping(xml, options(true, fragment), &All)
            .unwrap();
        assert!(xot.is_compact(compact));
        assert_eq!(dump(&xot, compact), dump(&xot, mutable), "{}", xml);
    }
}

#[test]
fn a_parse_that_strips_gives_the_errors_of_a_parse_without_stripping() {
    let failing = [
        ("<r> </s>", false),
        ("<r> <a b='1' b='2'/> </r>", false),
        ("<r> </r> <s/>", false),
        ("<r>  ", false),
        ("<a> </a> </b>", true),
        ("<r> &unknown; </r>", false),
        ("<r xml:space='preserve'> <p:a/> </r>", false),
    ];
    for (xml, fragment) in failing {
        for compact in FORMS {
            let mut xot = Xot::new();
            let options = options(compact, fragment);
            let unstripped: ParseError = xot.parse_with_options(xml, options).unwrap_err();
            let stripped = xot.parse_with_stripping(xml, options, &All).unwrap_err();
            assert_eq!(
                format!("{:?}", stripped),
                format!("{:?}", unstripped),
                "{}",
                xml
            );
        }
    }
}

#[test]
fn bytes_are_decoded_before_stripping() {
    let xml = b"<?xml version='1.0' encoding='ISO-8859-1'?><r> <a>\xe9</a> </r>";
    for compact in FORMS {
        let mut xot = Xot::new();
        let document = xot
            .parse_bytes_with_stripping(xml, options(compact, false), &All)
            .unwrap();
        assert_eq!(xot.to_string(document).unwrap(), "<r><a>\u{e9}</a></r>");
    }
}
