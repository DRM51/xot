//! A parse into a compact tree: what it stores, what it leaves behind, and
//! what it does not let happen to the tree.
use std::cell::Cell;

use super::{chunk_of, chunk_size, chunk_start, Buffer, TEST_MOST_NODES, TEST_MOST_SLOTS};
use crate::{Error, Node, ParseError, ParseOptions, Xot};

/// The message of the panic of `call`.
fn panic_message(call: impl FnOnce()) -> String {
    let cause = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).unwrap_err();
    match cause.downcast_ref::<&str>() {
        Some(message) => message.to_string(),
        None => cause.downcast_ref::<String>().unwrap().clone(),
    }
}

const READ_ONLY: &str = "a node of a compact tree cannot be changed";

/// `value` set in the cell for the time of `call`.
fn with_most<T: Copy, R>(
    most: &'static std::thread::LocalKey<Cell<T>>,
    value: T,
    call: impl FnOnce() -> R,
) -> R {
    let before = most.with(|most| most.replace(value));
    let result = call();
    most.with(|most| most.set(before));
    result
}

#[test]
fn a_place_tells_its_chunk() {
    assert_eq!(chunk_of(0), (0, 0));
    assert_eq!(chunk_of(1023), (0, 1023));
    assert_eq!(chunk_of(1024), (1, 0));
    assert_eq!(chunk_of(2047), (1, 1023));
    assert_eq!(chunk_of(2048), (2, 0));
    assert_eq!(chunk_of(4095), (2, 2047));
    assert_eq!(chunk_of(4096), (3, 0));
    assert_eq!(chunk_of(u32::MAX), (22, (1 << 31) - 1));
    for chunk in 0..23 {
        let start = chunk_start(chunk);
        assert_eq!(chunk_of(start), (chunk, 0));
        assert_eq!(
            chunk_of((start as u64 + chunk_size(chunk) as u64 - 1) as u32),
            (chunk, chunk_size(chunk) - 1)
        );
    }
}

#[test]
fn a_piece_never_straddles_two_chunks() {
    let mut buffer = Buffer::new();
    let mut pieces = Vec::new();
    for i in 0..4000 {
        let piece = "x".repeat(i % 97) + &i.to_string();
        let place = buffer.push(&piece).unwrap();
        assert!(place >= buffer_end(&pieces), "places grow");
        let (chunk, at) = chunk_of(place);
        assert!(at + piece.len() < chunk_size(chunk));
        pieces.push((place, piece));
    }
    for (place, piece) in &pieces {
        assert_eq!(buffer.get(*place, piece.len() as u32), piece);
    }
}

fn buffer_end(pieces: &[(u32, String)]) -> u32 {
    pieces
        .last()
        .map_or(0, |(place, piece)| place + piece.len() as u32)
}

#[test]
fn a_chunk_is_never_copied_as_the_buffer_grows() {
    let mut buffer = Buffer::new();
    let piece = "x".repeat(100);
    let mut last_chunk_start = std::ptr::null();
    let mut starts = Vec::new();
    for _ in 0..3000 {
        buffer.push(&piece).unwrap();
        let chunk = buffer.chunks.last().unwrap().as_ptr();
        if chunk != last_chunk_start {
            last_chunk_start = chunk;
            starts.push(chunk);
        }
    }
    // the chunks but the first have all their room from the start
    let starts_now: Vec<_> = buffer.chunks.iter().map(|chunk| chunk.as_ptr()).collect();
    assert_eq!(
        starts_now[1..],
        starts[starts.len() - starts_now.len() + 1..]
    );
}

#[test]
fn a_piece_larger_than_a_chunk_starts_a_chunk_that_holds_it() {
    let mut buffer = Buffer::new();
    let first = buffer.push("start").unwrap();
    let large = "y".repeat(100_000);
    let place = buffer.push(&large).unwrap();
    let (chunk, at) = chunk_of(place);
    assert_eq!(at, 0);
    assert!(chunk_size(chunk) > large.len());
    assert_eq!(buffer.get(first, 5), "start");
    assert_eq!(buffer.get(place, large.len() as u32), large);
    // the chunks in between take nothing
    assert_eq!(buffer.chunks[chunk - 1].capacity(), 0);
    let after = buffer.push("after").unwrap();
    assert_eq!(buffer.get(after, 5), "after");
    let before = buffer.heap_bytes();
    buffer.shrink();
    assert!(buffer.heap_bytes() <= before);
    assert_eq!(buffer.get(place, large.len() as u32), large);
    assert_eq!(buffer.get(after, 5), "after");
}

#[test]
fn an_empty_piece_has_a_place_at_the_end_of_a_chunk() {
    let mut buffer = Buffer::new();
    // the most a chunk holds, with its last byte free
    let full = "x".repeat(chunk_size(0) - 1);
    buffer.push(&full).unwrap();
    let place = buffer.push("").unwrap();
    assert_eq!(chunk_of(place), (0, chunk_size(0) - 1));
    assert_eq!(buffer.get(place, 0), "");
    let grown = buffer.extend(place, 0, "more").unwrap();
    assert_eq!(buffer.get(grown, 4), "more");
    assert_eq!(buffer.chunks.len(), 2);
}

#[test]
fn a_piece_that_grows_past_its_chunk_moves() {
    let mut buffer = Buffer::new();
    let before = buffer.push("before").unwrap();
    let mut place = buffer.push("start").unwrap();
    let mut expected = String::from("start");
    for _ in 0..12 {
        let more = "z".repeat(expected.len() + 7);
        place = buffer.extend(place, expected.len() as u32, &more).unwrap();
        expected.push_str(&more);
        assert_eq!(buffer.get(place, expected.len() as u32), expected);
        assert_eq!(buffer.get(before, 6), "before");
    }
    // what it left behind is free again
    assert!(buffer.chunks[0].len() < 100);
}

#[test]
fn a_value_is_read_back_with_its_length() {
    let mut buffer = Buffer::new();
    let mut values = Vec::new();
    for len in [0, 1, 63, 64, 65, 4095, 4096, 4097, 300_000] {
        let value = "é".repeat(len / 2) + &"v".repeat(len % 2);
        values.push((buffer.push_value(&value).unwrap(), value));
    }
    for (place, value) in &values {
        assert_eq!(buffer.value(*place), value);
    }
}

/// The ways the same text can go wrong, and the same text with no problem:
/// what the builder does for a compact tree as well as for a mutable one.
const PARSE_CASES: &[&str] = &[
    "",
    "text",
    "<a>",
    "<a></b>",
    "</a>",
    "<a/><b/>",
    "<a/>text",
    "<a/>&amp;",
    "text<a/>",
    r#"<a x="1" x="2"/>"#,
    r#"<a xmlns:p="urn:example:a" xmlns:q="urn:example:a" p:x="1" q:x="2"/>"#,
    r#"<a xmlns:p="urn:example:a" xmlns:p="urn:example:b"/>"#,
    r#"<a xmlns:xmlns="urn:example:a"/>"#,
    r#"<p:a/>"#,
    r#"<a p:x="1"/>"#,
    r#"<a xml:id="i"><b xml:id="i"/></a>"#,
    r#"<a xml:id="  i  "/>"#,
    r#"<a xml:id="1"/>"#,
    "<a>&unknown;</a>",
    "<a>&#0;</a>",
    r#"<a x="&unknown;"/>"#,
    r#"<a x="<"/>"#,
    "<?xml version=\"2.0\"?><a/>",
    "<?XML version=\"1.0\"?><a/>",
    "<a><?xml data?></a>",
    "<!DOCTYPE a [<!ENTITY e \"v\">]><a>&e;</a>",
    "<!DOCTYPE a SYSTEM \"urn:example:d\"><a>&e;</a>",
    "<!DOCTYPE a [<!ATTLIST a x NMTOKEN #IMPLIED>]><a x=\" v \"/>",
    "<!DOCTYPE a [<!ATTLIST a x NMTOKEN #IMPLIED>]><a x=\"v\"/>",
    "<!DOCTYPE a><a/>",
    "<a x=\"a \t b \n c \r\n e\"/>",
    "<a>one\r\ntwo\rthree</a>",
    "<a><![CDATA[one\r\ntwo]]></a>",
    "<a><![CDATA[]]></a>",
    "<a>one<![CDATA[two]]>three<![CDATA[w]]></a>",
    "<a><![CDATA[]]><![CDATA[]]>x</a>",
    "<a><!--c\r\n e--><?p q\r\n r?></a>",
    "<a><?p?><?q ?><?r s?></a>",
    "<a>&lt;&#65;&#x42;&gt;</a>",
    r#"<a x="&lt;&#65;"/>"#,
    "<a xmlns=\"urn:example:a\"><b xmlns=\"\"/></a>",
];

fn check_same_result(xml: &str, options: ParseOptions) {
    let mut mutable = Xot::new();
    let mut compact = Xot::new();
    let expected = mutable.parse_with_options(xml, options);
    let got = compact.parse_with_options(xml, options.compact(true));
    match (expected, got) {
        (Ok(expected), Ok(got)) => {
            assert!(!mutable.is_compact(expected));
            assert!(compact.is_compact(got), "{xml:?}");
            let a: Vec<_> = mutable.all_descendants(expected).collect();
            let b: Vec<_> = compact.all_descendants(got).collect();
            assert_eq!(a.len(), b.len(), "{xml:?}");
            for (a, b) in a.into_iter().zip(b) {
                assert_eq!(
                    format!("{:?}", mutable.view(a)),
                    format!("{:?}", compact.view(b)),
                    "{xml:?}"
                );
            }
        }
        (Err(expected), Err(got)) => {
            assert_eq!(format!("{expected:?}"), format!("{got:?}"), "{xml:?}");
            let stats = compact.compact_stats();
            assert_eq!((stats.trees, stats.slots), (0, 0), "{xml:?}");
        }
        (expected, got) => panic!("{xml:?}: {expected:?} and {got:?}"),
    }
}

#[test]
fn a_parse_gives_what_a_mutable_parse_gives() {
    for xml in PARSE_CASES {
        check_same_result(xml, ParseOptions::new());
        check_same_result(xml, ParseOptions::new().fragment(true));
    }
}

#[test]
fn names_are_interned_alike_by_a_parse_that_fails() {
    let xml = r#"<a x="1"><b y="2"/><c z="1" z="2"/></a>"#;
    let mut mutable = Xot::new();
    let mut compact = Xot::new();
    assert!(mutable.parse(xml).is_err());
    assert!(compact.parse_compact(xml).is_err());
    for name in ["a", "b", "c", "x", "y", "z"] {
        assert_eq!(mutable.name(name), compact.name(name), "{name}");
    }
}

#[test]
fn a_failed_parse_leaves_nothing_behind() {
    let mut xot = Xot::new();
    let good = xot.parse_compact("<a/>").unwrap();
    let before = xot.compact_stats();
    assert!(matches!(
        xot.parse_compact("<a><b></a>"),
        Err(ParseError::InvalidCloseTag(..))
    ));
    assert!(xot.parse_compact("<a/><b/>").is_err());
    assert_eq!(xot.compact_stats(), before);
    assert!(xot.dropped_parsed_trees().is_empty());
    // no slot of the arena was taken: a mutable parse is kept as the first
    let mutable = xot.parse("<a/>").unwrap();
    assert!(xot.parsed_tree(mutable).is_some());
    assert_eq!(xot.parsed_tree(mutable).unwrap().root(), mutable);
    // the tree before it is as it was
    assert_eq!(xot.children(good).count(), 1);
    assert_eq!(xot.compact_stats().fallbacks, 0);
}

#[test]
fn parse_bytes_with_options_decodes_as_parse_bytes_does() {
    let mut xot = Xot::new();
    let options = ParseOptions::new().compact(true);
    let document = xot
        .parse_bytes_with_options(
            b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><p>\xe9</p>",
            options,
        )
        .unwrap();
    assert!(xot.is_compact(document));
    let p = xot.first_child(document).unwrap();
    let text = xot.first_child(p).unwrap();
    assert_eq!(xot.text_str(text), Some("é"));
    assert!(xot
        .parse_bytes_with_options(b"<p>\xe9</p>", options)
        .is_err());
    let mutable = xot.parse_bytes_with_options(b"<p/>", ParseOptions::new());
    assert!(!xot.is_compact(mutable.unwrap()));
}

#[test]
fn text_in_several_pieces_across_a_chunk_boundary_is_one_node() {
    // text that is first in one chunk and has to move on to the next, with
    // texts before it staying where they are
    let long = "w".repeat(900);
    let xml =
        format!("<a><b>first</b><c>{long}<![CDATA[{long}]]>{long}<![CDATA[x]]></c><d>last</d></a>");
    check_same_result(&xml, ParseOptions::new());
    let mut xot = Xot::new();
    let document = xot.parse_compact(&xml).unwrap();
    let a = xot.first_child(document).unwrap();
    let c = xot.next_sibling(xot.first_child(a).unwrap()).unwrap();
    let text = xot.first_child(c).unwrap();
    assert_eq!(xot.text_str(text).unwrap().len(), 2701);
}

#[test]
fn the_buffers_of_a_large_tree_are_chunks_that_fit() {
    let mut xml = String::from("<a>");
    for i in 0..3000 {
        xml.push_str(&format!(
            "<b x=\"attribute {i}\"><!-- comment {i} --><?pi data {i}?>text {i}</b>"
        ));
    }
    xml.push_str("</a>");
    let mut xot = Xot::new();
    let document = xot.parse_compact(&xml).unwrap();
    let tree = xot.arena.compact().tree(document.get().generation());
    assert!(tree.texts.chunks.len() > 3, "several chunks");
    assert!(tree.values.chunks.len() > 3, "several chunks");
    for chunk in tree.texts.chunks.iter().chain(&tree.values.chunks) {
        assert_eq!(chunk.capacity(), chunk.len());
    }
    assert_eq!(tree.boxes.len(), 1);
    assert_eq!(tree.boxes[0].len(), tree.len() as usize);
    check_same_result(&xml, ParseOptions::new());
}

#[test]
fn a_tree_keeps_its_own_xml_id_map() {
    let mut xot = Xot::new();
    let document = xot
        .parse_compact(r#"<a xml:id="one"><b/><c xml:id=" two "><d/></c></a>"#)
        .unwrap();
    let a = xot.first_child(document).unwrap();
    let tree = xot.arena.compact().tree(document.get().generation());
    let place = |node: Node| xot.parsed_tree(node).unwrap().index(node).unwrap() as u32;
    assert_eq!(tree.xml_id("one"), Some(place(a)));
    let c = xot.last_child(a).unwrap();
    assert_eq!(tree.xml_id("two"), Some(place(c)));
    assert_eq!(tree.xml_id(" two "), None);
    assert_eq!(tree.xml_id("three"), None);
    assert_eq!(xot.xml_id_node(document, "one"), Some(a));
    assert_eq!(xot.xml_id_node(document, "two"), Some(c));
    assert_eq!(xot.xml_id_node(document, "three"), None);
    assert_eq!(xot.xml_id_node(a, "one"), None, "only a document node");
    assert!(
        xot.id_nodes_map.is_empty(),
        "a compact tree adds nothing to the map of the Xot"
    );

    let document = xot.parse_compact("<a/>").unwrap();
    let tree = xot.arena.compact().tree(document.get().generation());
    assert!(tree.ids.is_none(), "without any id, no map");
}

/// A document, an element and a text of a compact tree, and a mutable node.
fn compact_and_mutable(xot: &mut Xot) -> (Node, Node, Node, Node) {
    let document = xot
        .parse_compact(r#"<a x="1" xmlns:p="urn:example:p">t<b/></a>"#)
        .unwrap();
    let a = xot.first_child(document).unwrap();
    let text = xot.first_child(a).unwrap();
    let name = xot.add_name("m");
    let mutable = xot.new_element(name);
    (document, a, text, mutable)
}

/// `result` is the read-only error for `node`.
#[track_caller]
fn check_read_only<T: std::fmt::Debug>(result: Result<T, Error>, node: Node) {
    match result {
        Err(Error::ReadOnly(found)) => assert_eq!(found, node),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_change_with_a_result_gives_the_read_only_error() {
    let mut xot = Xot::new();
    let (document, a, text, m) = compact_and_mutable(&mut xot);
    let name = xot.add_name("n");
    let prefix = xot.add_prefix("q");
    let ns = xot.add_namespace("urn:example:q");
    let namespace_node = xot.new_namespace_node(prefix, ns);
    let attribute_node = xot.new_attribute_node(name, "v".to_string());
    check_read_only(xot.append(a, m), a);
    check_read_only(xot.append(m, text), text);
    check_read_only(xot.prepend(a, m), a);
    check_read_only(xot.prepend(m, text), text);
    check_read_only(xot.insert_after(text, m), text);
    check_read_only(xot.insert_after(m, text), text);
    check_read_only(xot.insert_before(text, m), text);
    check_read_only(xot.insert_before(m, text), text);
    check_read_only(xot.detach(a), a);
    check_read_only(xot.detach(document), document);
    check_read_only(xot.remove(a), a);
    check_read_only(xot.remove(text), text);
    check_read_only(xot.replace(text, m), text);
    check_read_only(xot.replace(m, text), text);
    check_read_only(xot.element_unwrap(a), a);
    check_read_only(xot.append_text(a, "x"), a);
    check_read_only(xot.append_element(a, name), a);
    check_read_only(xot.append_comment(a, "x"), a);
    check_read_only(xot.append_processing_instruction(a, name, None), a);
    check_read_only(xot.create_missing_prefixes(a), a);
    check_read_only(xot.create_missing_prefixes(document), document);
    check_read_only(xot.element_wrap(a, name), a);
    check_read_only(xot.any_append(a, m), a);
    check_read_only(xot.any_append(m, text), text);
    check_read_only(xot.append_namespace_node(a, namespace_node), a);
    check_read_only(xot.append_attribute_node(a, attribute_node), a);
    check_read_only(xot.new_document_with_element(a), a);
    let create = crate::xmlname::CreateNamespace::new(&mut xot, "r", "urn:example:r");
    check_read_only(xot.append_namespace(a, &create), a);
    // and nothing changed
    assert_eq!(xot.children(a).count(), 2);
    assert_eq!(xot.parent(a), Some(document));
    assert!(xot.children(m).next().is_none());
}

#[test]
fn a_change_without_a_result_panics_by_name() {
    let mut xot = Xot::new();
    let (_document, a, text, _m) = compact_and_mutable(&mut xot);
    let name = xot.add_name("n");
    let prefix = xot.add_prefix("q");
    let ns = xot.add_namespace("urn:example:q");
    macro_rules! check {
        ($($call:expr),* $(,)?) => {
            $(
                assert_eq!(
                    panic_message(|| { let _ = $call; }),
                    READ_ONLY,
                    stringify!($call)
                );
            )*
        };
    }
    check![
        xot.set_element_name(a, name),
        xot.namespaces_mut(a),
        xot.namespaces_mut(text),
        xot.set_namespace(a, prefix, ns),
        xot.remove_namespace(a, prefix),
        xot.attributes_mut(a),
        xot.attributes_mut(text),
        xot.set_attribute(a, name, "v"),
        xot.remove_attribute(a, name),
        xot.remove_insignificant_whitespace(a),
        xot.deduplicate_namespaces(a),
        xot.value_mut(a),
        xot.text_mut(text),
        xot.text_content_mut(a),
        xot.comment_mut(a),
        xot.processing_instruction_mut(a),
        xot.namespace_node_mut(a),
        xot.attribute_node_mut(a),
        xot.element_mut(a).is_some(),
    ];
}

#[test]
fn removing_the_document_node_drops_the_tree_and_nothing_else() {
    let mut xot = Xot::new();
    let kept = xot.parse("<k/>").unwrap();
    let document = xot.parse_compact("<a><b/></a>").unwrap();
    let a = xot.first_child(document).unwrap();
    let other = xot.parse_compact("<c/>").unwrap();
    assert_eq!(xot.compact_stats().trees, 2);
    check_read_only(xot.remove(a), a);
    xot.remove(document).unwrap();
    assert_eq!(xot.compact_stats().trees, 1);
    assert!(xot.is_removed(document));
    assert!(xot.is_removed(a));
    assert!(!xot.is_removed(other));
    assert!(!xot.is_removed(kept));
    assert!(xot.dropped_parsed_trees().is_empty());
    assert!(xot.parsed_tree(kept).is_some());
    assert_eq!(xot.children(other).count(), 1);
    assert_eq!(
        panic_message(|| {
            xot.parent(a);
        }),
        "a node of a removed compact tree"
    );
    // a second removal is a bug, as with any other removed node
    let mut twice = xot.clone();
    assert_eq!(
        panic_message(|| {
            let _ = twice.remove(document);
        }),
        "a node of a removed compact tree"
    );
    // a change of a node of a removed tree panics as a read of it does,
    // apart from the changes with a `Result` other than `remove`
    check_read_only(xot.detach(a), a);
    let changes: [fn(&mut Xot, Node); 4] = [
        |x: &mut Xot, n: Node| {
            let _ = x.remove(n);
        },
        |x: &mut Xot, n: Node| {
            let _ = x.value_mut(n);
        },
        |x: &mut Xot, n: Node| {
            let _ = x.attributes_mut(n);
        },
        |x: &mut Xot, n: Node| {
            let name = x.add_name("n");
            x.set_element_name(n, name);
        },
    ];
    for change in changes {
        assert_eq!(
            panic_message(|| change(&mut xot, a)),
            "a node of a removed compact tree"
        );
    }
    // and a change of a node of a live compact tree gives the read-only error
    let c = xot.document_element(other).unwrap();
    check_read_only(xot.detach(c), c);
    assert_eq!(
        panic_message(|| {
            let _ = xot.value_mut(c);
        }),
        READ_ONLY
    );
}

#[test]
fn many_parses_and_removals_keep_a_slot() {
    let mut xot = Xot::new();
    let kept = xot.parse("<k/>").unwrap();
    for _ in 0..5000 {
        let document = xot.parse_compact("<a>t</a>").unwrap();
        xot.remove(document).unwrap();
    }
    let stats = xot.compact_stats();
    assert_eq!(stats.trees, 0);
    assert_eq!(
        stats.slots, 2,
        "one that retired after 4,095 trees, and one"
    );
    assert_eq!(stats.fallbacks, 0);
    assert!(xot.dropped_parsed_trees().is_empty());
    assert!(xot.parsed_tree(kept).is_some());
}

#[test]
fn a_document_with_too_many_nodes_parses_mutable() {
    let mut xot = Xot::new();
    let xml = r#"<a x="1"><b xml:id="i">t<![CDATA[u]]></b><c/></a>"#;
    with_most(&TEST_MOST_NODES, 4, || {
        let small = xot.parse_compact("<a x=\"1\"/>").unwrap();
        assert!(xot.is_compact(small));
        assert_eq!(xot.compact_stats().fallbacks, 0);

        let large = xot.parse_compact(xml).unwrap();
        assert!(!xot.is_compact(large));
        assert_eq!(xot.compact_stats().fallbacks, 1);
        assert!(xot.parsed_tree(large).is_some());
        assert_eq!(xot.to_string(large).unwrap(), xot_string(xml));
        assert!(xot.xml_id_node(large, "i").is_some());

        // the errors are the same when it does not fit
        let result = xot.parse_compact("<a><b/><c/><d/><e/><f></a>");
        assert!(matches!(result, Err(ParseError::InvalidCloseTag(..))));
        assert_eq!(xot.compact_stats().fallbacks, 1);

        // and a fragment takes the same way
        let fragment = xot
            .parse_with_options(
                "t<a/>u<b/>v",
                ParseOptions::new().compact(true).fragment(true),
            )
            .unwrap();
        assert!(!xot.is_compact(fragment));
        assert_eq!(xot.compact_stats().fallbacks, 2);
    });
    assert_eq!(xot.compact_stats().trees, 1);
}

/// What a mutable parse of `xml` serializes to.
fn xot_string(xml: &str) -> String {
    let mut xot = Xot::new();
    let document = xot.parse(xml).unwrap();
    xot.to_string(document).unwrap()
}

#[test]
fn a_document_with_the_most_nodes_stays_compact() {
    let mut xot = Xot::new();
    with_most(&TEST_MOST_NODES, 3, || {
        assert!(xot.parse_compact("<a>t</a>").is_ok());
        assert_eq!(xot.compact_stats().fallbacks, 0);
    });
    with_most(&TEST_MOST_NODES, 2, || {
        let document = xot.parse_compact("<a>t</a>").unwrap();
        assert!(!xot.is_compact(document));
        assert_eq!(xot.compact_stats().fallbacks, 1);
    });
}

#[test]
fn a_full_registry_parses_mutable() {
    let mut xot = Xot::new();
    with_most(&TEST_MOST_SLOTS, 2, || {
        let first = xot.parse_compact("<a/>").unwrap();
        let second = xot.parse_compact("<b/>").unwrap();
        assert!(xot.is_compact(first) && xot.is_compact(second));
        let third = xot.parse_compact("<c/>").unwrap();
        assert!(!xot.is_compact(third));
        assert_eq!(xot.compact_stats().fallbacks, 1);
        assert_eq!(xot.compact_stats().trees, 2);
        // an error is the same without room, and is no fallback
        assert!(xot.parse_compact("<a>").is_err());
        assert_eq!(xot.compact_stats().fallbacks, 2);
        // a freed slot takes the next tree
        xot.remove(first).unwrap();
        let fourth = xot.parse_compact("<d/>").unwrap();
        assert!(xot.is_compact(fourth));
    });
}

#[test]
fn a_clone_of_a_xot_keeps_its_compact_trees() {
    let mut xot = Xot::new();
    let document = xot.parse_compact(r#"<a x="v">t</a>"#).unwrap();
    let mut clone = xot.clone();
    clone.remove(document).unwrap();
    assert!(clone.is_removed(document));
    assert!(!xot.is_removed(document));
    assert_eq!(xot.children(document).count(), 1);
}

#[test]
fn a_compact_tree_takes_no_slots_in_the_table_sizes() {
    let mut xot = Xot::new();
    let before = xot.table_sizes();
    let document = xot
        .parse_compact("<record xmlns='urn:example:r'><item tag='a'/></record>")
        .unwrap();
    assert!(xot.is_compact(document));
    let after = xot.table_sizes();
    assert_eq!(after.arena_slots, before.arena_slots);
    assert_eq!(after.names, before.names + 3);
    assert_eq!(after.namespaces, before.namespaces + 1);
    assert_eq!(after.prefixes, before.prefixes);
    let copy = xot.clone_node(document);
    assert_eq!(
        xot.table_sizes().arena_slots,
        before.arena_slots + xot.all_descendants(copy).count()
    );
}

#[test]
fn a_handle_of_a_compact_tree_prints_its_place_past_2_to_the_31() {
    let mut xot = Xot::new();
    let document = xot.parse_compact("<record/>").unwrap();
    let text = format!("{document:?}");
    assert!(
        text.starts_with("Node(NodeId { index1: 2147483649, generation: "),
        "{text}"
    );
}
