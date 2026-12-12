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
    for count in [
        1, 7, 8, 9, 11, 12, 13, 15, 16, 17, 31, 32, 33, 39, 40, 41, 47, 48, 49, 127, 128, 129,
    ] {
        for repeat in [
            1, 7, 8, 9, 12, 13, 16, 17, 32, 33, 40, 41, 48, 49, 128, 129, count,
        ] {
            if repeat <= count {
                cases.push((count, repeat));
            }
        }
    }
    for repeat in [1, 16, 17, 32, 33, 128, 129, 100_000] {
        cases.push((100_000, repeat));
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

#[test]
fn the_duplicate_checks_of_one_start_tag_do_not_see_those_of_another() {
    // many start tags with many attributes of the same names, and a few
    // with fewer, then a duplicate in the last one, on both sides of the
    // counts where the checks change how they work
    for count in [7, 8, 9, 12, 13, 15, 16, 17, 20, 40, 48, 49, 63, 64, 129] {
        let mut xml = String::from("<r xmlns:p=\"urn:example:p\" xmlns:q=\"urn:example:p\">");
        for row in 0..50 {
            let attributes = if row % 7 == 3 { 5 } else { count };
            xml.push_str("<e");
            for i in 0..attributes {
                xml.push_str(&format!(" a{i}=\"{row}\" p:b{i}=\"{row}\""));
            }
            for i in 0..attributes {
                xml.push_str(&format!(" xmlns:n{i}=\"urn:example:{row}\""));
            }
            xml.push_str("/>");
        }
        xml.push_str("</r>");
        for compact in FORMS {
            let mut xot = Xot::new();
            let document = xot.parse_with_options(&xml, options(compact)).unwrap();
            let r = xot.document_element(document).unwrap();
            let elements: Vec<_> = xot.children(r).collect();
            assert_eq!(elements.len(), 50);
            for (row, &e) in elements.iter().enumerate() {
                let attributes = if row % 7 == 3 { 5 } else { count };
                assert_eq!(xot.attributes(e).iter().count(), 2 * attributes);
                assert_eq!(xot.namespaces(e).iter().count(), attributes);
            }
        }
        let duplicates = [
            (format!(" a{}=\"w\"", count - 1), format!("a{}", count - 1)),
            (
                format!(" q:b{}=\"w\"", count - 1),
                format!("q:b{}", count - 1),
            ),
            (
                format!(" xmlns:n{}=\"urn:example:w\"", count - 1),
                format!("xmlns:n{}", count - 1),
            ),
        ];
        for (duplicate, name) in duplicates {
            let xml = xml.replace("</r>", "")
                + &xml[xml.rfind("<e").unwrap()..xml.len() - 6]
                + &duplicate
                + "/></r>";
            for compact in FORMS {
                assert_duplicate(&xml, &name, compact);
            }
        }
    }
}

/// The namespace of each element of `document` and of its attribute `a`,
/// if it has one, in document order.
fn namespaces_in(xot: &Xot, document: xot::Node) -> Vec<(String, Option<String>)> {
    xot.descendants(document)
        .filter(|&node| xot.is_element(node))
        .map(|node| {
            let element = xot.element(node).unwrap();
            let namespace = xot.namespace_str(xot.namespace_for_name(element.name()));
            let attribute = xot
                .attributes(node)
                .iter()
                .next()
                .map(|(name, _)| xot.namespace_str(xot.namespace_for_name(name)).to_string());
            (namespace.to_string(), attribute)
        })
        .collect()
}

#[test]
fn prefixes_resolve_as_many_declarations_come_into_scope_and_go_out_of_it() {
    // the elements e declare 300 prefixes each, more than a scan of the
    // bindings is kept for; f declares a few; the prefix p5 is declared on
    // r, again on each e, and on the g inside the second e
    let declarations = |namespace: &str| -> String {
        (0..300)
            .map(|i| format!(" xmlns:p{i}=\"urn:example:{namespace}{i}\""))
            .collect()
    };
    let xml = format!(
        concat!(
            r#"<r xmlns:p5="urn:example:r"><p5:a p5:x="1"/>"#,
            r#"<e{}><p5:a p5:x="1"/><p299:a p299:x="1"/></e>"#,
            r#"<p5:a p5:x="1"/>"#,
            r#"<e{}><g xmlns:p5="urn:example:g"><p5:a p5:x="1"/></g><p5:a p5:x="1"/></e>"#,
            r#"<f xmlns:p299="urn:example:f"><p5:a p5:x="1"/><p299:a p299:x="1"/></f>"#,
            r#"<p5:a p5:x="1"/></r>"#
        ),
        declarations("e"),
        declarations("h")
    );
    let some = |s: &str| Some(s.to_string());
    let expected = [
        ("", None),
        ("urn:example:r", some("urn:example:r")),
        ("", None),
        ("urn:example:e5", some("urn:example:e5")),
        ("urn:example:e299", some("urn:example:e299")),
        ("urn:example:r", some("urn:example:r")),
        ("", None),
        ("", None),
        ("urn:example:g", some("urn:example:g")),
        ("urn:example:h5", some("urn:example:h5")),
        ("", None),
        ("urn:example:r", some("urn:example:r")),
        ("urn:example:f", some("urn:example:f")),
        ("urn:example:r", some("urn:example:r")),
    ];
    let expected: Vec<(String, Option<String>)> = expected
        .iter()
        .map(|(n, a)| (n.to_string(), a.clone()))
        .collect();
    for compact in FORMS {
        let mut xot = Xot::new();
        let document = xot.parse_with_options(&xml, options(compact)).unwrap();
        assert_eq!(namespaces_in(&xot, document), expected);
    }
    // a prefix of an element that has ended is not bound any more
    let outside = format!(r#"<r><e{}/><p299:a/></r>"#, declarations("e"));
    for compact in FORMS {
        let mut xot = Xot::new();
        let error = xot
            .parse_with_options(&outside, options(compact))
            .unwrap_err();
        assert!(
            matches!(error, ParseError::UnknownPrefix(ref prefix, _) if prefix == "p299"),
            "{error:?}"
        );
    }
}

#[test]
fn prefixes_resolve_where_each_element_brings_many_declarations_into_scope() {
    // a root with `outer` declarations and elements e with `inner` each,
    // so that the declarations in scope cross the count from which the
    // namespace of a prefix is looked up in an index inside each e, and
    // fall back to a few, or stay many, at its end; the prefixes inner0.. of the
    // first e are not bound in the second, which declares other0.. instead
    for outer in [0, 30, 126, 127, 128, 129, 200] {
        for inner in [2, 60, 130, 131, 300] {
            let mut xml = String::from("<r");
            for i in 0..outer {
                xml.push_str(&format!(" xmlns:o{i}=\"urn:example:o{i}\""));
            }
            xml.push('>');
            // r, then each e, which has no namespace and no attribute, and
            // the elements inside it
            let mut expected = vec![(String::new(), None)];
            for (k, prefix) in ["inner", "other", "inner"].iter().enumerate() {
                xml.push_str("<e");
                for i in 0..inner {
                    xml.push_str(&format!(" xmlns:{prefix}{i}=\"urn:example:{k}:{i}\""));
                }
                xml.push('>');
                expected.push((String::new(), None));
                let last = inner - 1;
                xml.push_str(&format!("<{prefix}0:a {prefix}{last}:x=\"1\"/>"));
                expected.push((
                    format!("urn:example:{k}:0"),
                    Some(format!("urn:example:{k}:{last}")),
                ));
                if outer > 0 {
                    let o = outer / 2;
                    xml.push_str(&format!("<o{o}:a o0:x=\"1\"/>"));
                    expected.push((format!("urn:example:o{o}"), Some("urn:example:o0".into())));
                }
                xml.push_str("</e>");
            }
            xml.push_str("</r>");
            for compact in FORMS {
                let mut xot = Xot::new();
                let document = xot.parse_with_options(&xml, options(compact)).unwrap();
                assert_eq!(
                    namespaces_in(&xot, document),
                    expected,
                    "{outer} outer, {inner} inner"
                );
            }
            // the prefixes of the first e are not bound in the second
            let undeclared = xml.replacen("<other0:a", "<inner0:a", 1);
            for compact in FORMS {
                let mut xot = Xot::new();
                let error = xot
                    .parse_with_options(&undeclared, options(compact))
                    .unwrap_err();
                assert!(
                    matches!(error, ParseError::UnknownPrefix(ref prefix, _) if prefix == "inner0"),
                    "{outer} outer, {inner} inner: {error:?}"
                );
            }
        }
    }
}

#[test]
fn names_that_differ_only_in_their_middle_are_not_duplicates() {
    // names of the same length that differ only in a few bytes of their
    // middle, and prefixes that end alike, below and above the counts where the check
    // stops comparing with each attribute before
    for count in [3, 40, 200] {
        let mut xml = String::from("<e xmlns:pp=\"urn:example:p\" xmlns:qp=\"urn:example:q\"");
        for i in 0..count {
            xml.push_str(&format!(
                " a{:04}xbcde=\"{}\" pp:a{:04}xbcde=\"{}\"",
                i, i, i, i
            ));
            xml.push_str(&format!(" qp:a{:04}xbcde=\"{}\"", i, i));
        }
        for compact in FORMS {
            let mut xot = Xot::new();
            let document = xot
                .parse_with_options(&format!("{xml}/>"), options(compact))
                .unwrap();
            let e = xot.document_element(document).unwrap();
            assert_eq!(xot.attributes(e).iter().count(), 3 * count);
        }
        let last = count - 1;
        for name in [
            format!("a{:04}xbcde", last / 2),
            format!("pp:a{:04}xbcde", last),
            format!("qp:a{:04}xbcde", 0),
        ] {
            let duplicate = format!("{xml} {name}=\"w\"/>");
            for compact in FORMS {
                assert_duplicate(&duplicate, &name, compact);
            }
        }
    }
}

#[test]
fn names_that_share_their_first_and_last_bytes_are_not_duplicates() {
    // generated names with a common start and end, short and long, on both
    // sides of the counts where the check starts to compare keys and where
    // it stops comparing with each attribute before
    let shapes: [fn(usize) -> String; 5] = [
        |i| format!("n{i:03}_value"),
        |i| format!("a_long_generated_attribute_name_{i:04}_of_the_record_value"),
        |i| format!("x{}y", "z".repeat(i)),
        |i| format!("v{i:04}"),
        |i| {
            let letter = |n: usize| char::from(b'a' + (n % 26) as u8);
            format!("k{}{}", letter(i / 26), letter(i))
        },
    ];
    for shape in shapes {
        for count in [2, 7, 8, 9, 11, 12, 13, 127, 128, 129, 300] {
            let mut xml = String::from("<e");
            for i in 0..count {
                xml.push_str(&format!(" {}=\"{}\"", shape(i), i));
            }
            for compact in FORMS {
                let mut xot = Xot::new();
                let document = xot
                    .parse_with_options(&format!("{xml}/>"), options(compact))
                    .unwrap();
                let e = xot.document_element(document).unwrap();
                assert_eq!(xot.attributes(e).iter().count(), count);
            }
            for repeat in [0, count / 2, count - 1] {
                let name = shape(repeat);
                let duplicate = format!("{xml} {name}=\"w\"/>");
                for compact in FORMS {
                    assert_duplicate(&duplicate, &name, compact);
                }
            }
        }
    }
}
