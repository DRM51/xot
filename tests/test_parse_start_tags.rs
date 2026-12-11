//! Start tags with many attributes or namespace declarations, and documents
//! with many declarations in scope: the duplicate checks report the same
//! errors at the same spans whether a start tag has a few attributes or very
//! many, and the time to parse grows with the size of the document, not with
//! its square.

use std::time::{Duration, Instant};

use xot::{ParseError, ParseOptions, Span, Xot};

/// Both kinds of tree.
const FORMS: [bool; 2] = [false, true];

fn options(compact: bool) -> ParseOptions {
    ParseOptions::new().compact(compact)
}

/// The span of the last occurrence of `name` followed by `=` in `xml`.
fn last_name_span(xml: &str, name: &str) -> Span {
    let start = xml.rfind(&format!(" {}=", name)).unwrap() + 1;
    Span::new(start, start + name.len())
}

/// A start tag with the attributes `a1` to `a<count>`, then `a<repeat>`
/// again.
fn repeated_attribute(count: usize, repeat: usize) -> String {
    let mut xml = String::from("<e");
    for i in 1..=count {
        xml.push_str(&format!(" a{}=\"v\"", i));
    }
    xml.push_str(&format!(" a{}=\"w\"/>", repeat));
    xml
}

/// A start tag that binds `p` and `q` to the same namespace, with the
/// attributes `p:a1` to `p:a<count>`, then `q:a<repeat>`: another lexical
/// name for the same expanded name.
fn repeated_expanded_name(count: usize, repeat: usize) -> String {
    let mut xml = String::from("<e xmlns:p=\"urn:example:n\" xmlns:q=\"urn:example:n\"");
    for i in 1..=count {
        xml.push_str(&format!(" p:a{}=\"v\"", i));
    }
    xml.push_str(&format!(" q:a{}=\"w\"/>", repeat));
    xml
}

/// A start tag that declares the prefixes `p1` to `p<count>`, then
/// `p<repeat>` again.
fn repeated_declaration(count: usize, repeat: usize) -> String {
    let mut xml = String::from("<e");
    for i in 1..=count {
        xml.push_str(&format!(" xmlns:p{}=\"urn:example:{}\"", i, i));
    }
    xml.push_str(&format!(" xmlns:p{}=\"urn:example:x\"/>", repeat));
    xml
}

/// The positions of the duplicate: the first or the last attribute of a
/// start tag that has as many as the checks compare one by one, one more,
/// or very many.
fn cases() -> Vec<(usize, usize)> {
    let mut cases = Vec::new();
    for count in [1, 15, 16, 17, 100_000] {
        for repeat in [1, 16, 17, count] {
            if repeat <= count {
                cases.push((count, repeat));
            }
        }
    }
    cases
}

fn assert_duplicate(xml: &str, name: &str, compact: bool) {
    let mut xot = Xot::new();
    let error = xot.parse_with_options(xml, options(compact)).unwrap_err();
    match &error {
        ParseError::DuplicateAttribute(reported, _) => assert_eq!(reported, name),
        other => panic!("not a duplicate attribute for {}: {:?}", name, other),
    }
    assert_eq!(error.span(), last_name_span(xml, name), "{}", name);
}

#[test]
fn a_repeated_attribute_is_reported_at_its_second_occurrence() {
    for (count, repeat) in cases() {
        let xml = repeated_attribute(count, repeat);
        for compact in FORMS {
            assert_duplicate(&xml, &format!("a{}", repeat), compact);
        }
    }
}

#[test]
fn a_repeated_expanded_name_is_reported_at_its_second_occurrence() {
    for (count, repeat) in cases() {
        let xml = repeated_expanded_name(count, repeat);
        for compact in FORMS {
            assert_duplicate(&xml, &format!("q:a{}", repeat), compact);
        }
    }
}

#[test]
fn a_repeated_declaration_is_reported_at_its_second_occurrence() {
    for (count, repeat) in cases() {
        let xml = repeated_declaration(count, repeat);
        for compact in FORMS {
            assert_duplicate(&xml, &format!("xmlns:p{}", repeat), compact);
        }
    }
}

#[test]
fn a_repeated_default_namespace_declaration_after_many_is_reported() {
    let mut xml = String::from("<e xmlns=\"urn:example:d\"");
    for i in 1..=20 {
        xml.push_str(&format!(" xmlns:p{}=\"urn:example:{}\"", i, i));
    }
    xml.push_str(" xmlns=\"urn:example:e\"/>");
    for compact in FORMS {
        assert_duplicate(&xml, "xmlns", compact);
    }
}

#[test]
fn many_distinct_attributes_are_no_duplicates() {
    // the same local names in two namespaces, and with and without a
    // prefix, are different attributes
    let mut xml = String::from("<e xmlns:p=\"urn:example:p\" xmlns:q=\"urn:example:q\"");
    for i in 1..=40 {
        xml.push_str(&format!(" a{i}=\"1\" p:a{i}=\"2\" q:a{i}=\"3\""));
    }
    xml.push_str("/>");
    for compact in FORMS {
        let mut xot = Xot::new();
        let document = xot.parse_with_options(&xml, options(compact)).unwrap();
        let e = xot.document_element(document).unwrap();
        assert_eq!(xot.attributes(e).iter().count(), 120);
        let p = xot.add_namespace("urn:example:p");
        let a7 = xot.add_name_ns("a7", p);
        assert_eq!(xot.get_attribute(e, a7), Some("2"));
    }
}

/// How long a parse in these tests may take: a guard against a parse that
/// does not end, generous so that a busy machine does not fail it. A check
/// that compares each attribute or declaration with all those before it
/// takes minutes for 100,000 attributes.
fn time_bound() -> Duration {
    if cfg!(debug_assertions) {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(20)
    }
}

fn parse_timed(xml: &str, compact: bool) -> (Xot, xot::Node, Duration) {
    let mut xot = Xot::new();
    let start = Instant::now();
    let document = xot.parse_with_options(xml, options(compact)).unwrap();
    let took = start.elapsed();
    assert!(
        took < time_bound(),
        "a parse of {} bytes took {:?}",
        xml.len(),
        took
    );
    (xot, document, took)
}

/// With optimizations on: a document of size `n` takes less than 10 times as
/// long to parse as one of size `n / 4`, the fastest of three parses each.
/// That is about 4 times when the time grows with the size, and 16 times
/// when it grows with its square.
fn assert_linear(make: impl Fn(usize) -> String, n: usize, compact: bool) {
    if cfg!(debug_assertions) {
        return;
    }
    let fastest = |xml: &str| (0..3).map(|_| parse_timed(xml, compact).2).min().unwrap();
    let small = fastest(&make(n / 4));
    let large = fastest(&make(n));
    assert!(
        large < small * 10,
        "size {}: {:?}, size {}: {:?}",
        n / 4,
        small,
        n,
        large
    );
}

fn many_attributes(n: usize) -> String {
    let mut xml = String::from("<e");
    for i in 0..n {
        xml.push_str(&format!(" a{}=\"v\"", i));
    }
    xml.push_str("/>");
    xml
}

fn many_declarations(n: usize) -> String {
    let mut xml = String::from("<e");
    for i in 0..n {
        xml.push_str(&format!(" xmlns:p{}=\"urn:example:{}\"", i, i));
    }
    xml.push_str("/>");
    xml
}

/// `n` declarations on the root, and `n` elements that use the prefix
/// declared first, which is the last one that an innermost-first scan of
/// the declarations in scope finds.
fn many_prefix_uses(n: usize) -> String {
    let mut xml = String::from("<r");
    for i in 0..n {
        xml.push_str(&format!(" xmlns:p{}=\"urn:example:{}\"", i, i));
    }
    xml.push('>');
    for _ in 0..n {
        xml.push_str("<p0:c p0:a=\"v\"/>");
    }
    xml.push_str("</r>");
    xml
}

#[test]
fn an_element_with_100000_attributes_parses_in_linear_time() {
    let xml = many_attributes(100_000);
    for compact in FORMS {
        let (xot, document, _) = parse_timed(&xml, compact);
        let e = xot.document_element(document).unwrap();
        assert_eq!(xot.attributes(e).iter().count(), 100_000);
        assert_linear(many_attributes, 100_000, compact);
    }
}

#[test]
fn an_element_with_100000_declarations_parses_in_linear_time() {
    let xml = many_declarations(100_000);
    for compact in FORMS {
        let (xot, document, _) = parse_timed(&xml, compact);
        let e = xot.document_element(document).unwrap();
        assert_eq!(xot.namespaces(e).iter().count(), 100_000);
        assert_linear(many_declarations, 100_000, compact);
    }
}

#[test]
fn prefixes_resolve_in_linear_time_under_many_declarations() {
    let count = 20_000;
    let xml = many_prefix_uses(count);
    for compact in FORMS {
        let (mut xot, document, _) = parse_timed(&xml, compact);
        let r = xot.document_element(document).unwrap();
        let namespace = xot.add_namespace("urn:example:0");
        let c = xot.add_name_ns("c", namespace);
        let a = xot.add_name_ns("a", namespace);
        let children: Vec<_> = xot.children(r).collect();
        assert_eq!(children.len(), count);
        for child in children {
            assert_eq!(xot.element(child).unwrap().name(), c);
            assert_eq!(xot.get_attribute(child, a), Some("v"));
        }
        assert_linear(many_prefix_uses, 100_000, compact);
    }
}

#[test]
fn an_inner_declaration_shadows_an_outer_one_until_its_element_ends() {
    let xml = concat!(
        r#"<r xmlns:p="urn:example:1" xmlns="urn:example:d">"#,
        r#"<p:a xmlns:p="urn:example:2"><p:b xmlns:p="urn:example:3"/><p:c/></p:a>"#,
        r#"<p:d/><e xmlns=""/><f/></r>"#
    );
    for compact in FORMS {
        let mut xot = Xot::new();
        let document = xot.parse_with_options(xml, options(compact)).unwrap();
        let names: Vec<(String, String)> = xot
            .descendants(document)
            .filter(|&node| xot.is_element(node))
            .map(|node| {
                let (local, namespace) = xot.name_ns_str(xot.element(node).unwrap().name());
                (local.to_string(), namespace.to_string())
            })
            .collect();
        let expected = [
            ("r", "urn:example:d"),
            ("a", "urn:example:2"),
            ("b", "urn:example:3"),
            ("c", "urn:example:2"),
            ("d", "urn:example:1"),
            ("e", ""),
            ("f", "urn:example:d"),
        ];
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|&(l, n)| (l.to_string(), n.to_string()))
            .collect();
        assert_eq!(names, expected);
    }
    // a prefix that an element declared is not bound after its end
    let mut xot = Xot::new();
    let error = xot
        .parse(r#"<r><a xmlns:p="urn:example:1"/><p:b/></r>"#)
        .unwrap_err();
    assert!(matches!(error, ParseError::UnknownPrefix(ref p, _) if p == "p"));
}
