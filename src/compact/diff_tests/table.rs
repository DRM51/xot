//! The call table: every public function of `Xot` that takes a node, called
//! with a node of a compact tree and with the node at the same place of the
//! mutable parse, and what each gave, as text.

use std::fmt::Debug;

use super::{Probes, Side};
use crate::output::xml::Parameters;
use crate::output::{NoopNormalizer, TokenSerializeParameters};
use crate::{Axis, Error, LevelOrder, Node, NodeEdge, Xot};

/// One read: the subject node, and another node of the same tree (for the
/// reads that take two).
pub(super) type Read = fn(&Side<'_>, Node, Node) -> String;

pub(super) struct Entry {
    /// The name of the function, with `#variant` when one function appears
    /// more than once.
    pub name: &'static str,
    /// Reads of the whole subtree of the node, which a large document runs on
    /// a few nodes only.
    pub heavy: bool,
    /// Reads whose cost grows faster than the subtree (`preceding` walks
    /// everything before the node, one ancestor check at a time): a large
    /// document is not given to them.
    pub quadratic: bool,
    pub read: Read,
}

fn kind(error: &Error) -> String {
    let text = format!("{error:?}");
    text.split(['(', ' ', '{']).next().unwrap().to_string()
}

fn shown<T>(result: Result<T, Error>, show: impl FnOnce(T) -> String) -> String {
    match result {
        Ok(value) => show(value),
        Err(error) => format!("Err {}", kind(&error)),
    }
}

fn name_text(name: &crate::xmlname::RefName<'_>) -> String {
    use crate::xmlname::NameStrInfo;
    format!(
        "{:?} {:?} {}",
        name.name_id(),
        name.prefix_id(),
        name.full_name()
    )
}

fn dbg(value: impl Debug) -> String {
    format!("{value:?}")
}

fn opt(side: &Side<'_>, node: Option<Node>) -> String {
    node.map_or("-".to_string(), |node| side.place(node))
}

fn list(side: &Side<'_>, nodes: impl Iterator<Item = Node>) -> String {
    nodes
        .map(|node| side.place(node))
        .collect::<Vec<_>>()
        .join(",")
}

fn edges(side: &Side<'_>, edges: impl Iterator<Item = NodeEdge>) -> String {
    edges
        .map(|edge| match edge {
            NodeEdge::Start(node) => format!("+{}", side.place(node)),
            NodeEdge::End(node) => format!("-{}", side.place(node)),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn sorted(items: impl Iterator<Item = String>) -> String {
    let mut items: Vec<String> = items.collect();
    items.sort();
    items.join(";")
}

macro_rules! entry {
    ($name:literal, |$side:ident, $n:ident, $o:ident| $body:expr) => {
        Entry {
            name: $name,
            heavy: false,
            quadratic: false,
            read: |$side, $n, $o| $body,
        }
    };
    (quadratic $name:literal, |$side:ident, $n:ident, $o:ident| $body:expr) => {
        Entry {
            name: $name,
            heavy: true,
            quadratic: true,
            read: |$side, $n, $o| $body,
        }
    };
    (heavy $name:literal, |$side:ident, $n:ident, $o:ident| $body:expr) => {
        Entry {
            name: $name,
            heavy: true,
            quadratic: false,
            read: |$side, $n, $o| $body,
        }
    };
}

fn write_parameters(variant: usize) -> Parameters {
    let mut parameters = Parameters::default();
    match variant {
        0 => {}
        1 => parameters.indentation = Some(Default::default()),
        2 => {
            parameters.unescaped_gt = true;
            parameters.unescaped_cr = true;
        }
        _ => {
            parameters.declaration = Some(Default::default());
        }
    }
    parameters
}

fn attribute_map(side: &Side<'_>, node: Node, probes: &Probes) -> String {
    let xot = side.xot;
    let map = xot.attributes(node);
    let mut text = format!(
        "{} {} {:?} {:?} {:?} {} {:?} {}",
        map.len(),
        map.is_empty(),
        map.iter().collect::<Vec<_>>(),
        map.keys().collect::<Vec<_>>(),
        map.values().collect::<Vec<_>>(),
        list(side, map.nodes()),
        map.to_vec(),
        sorted(map.to_hashmap().iter().map(dbg)),
    );
    for &name in &probes.names {
        text.push_str(&format!(
            " {} {:?} {}",
            map.contains_key(name),
            map.get(name),
            opt(side, map.get_node(name)),
        ));
    }
    text
}

fn namespace_map(side: &Side<'_>, node: Node, probes: &Probes) -> String {
    let xot = side.xot;
    let map = xot.namespaces(node);
    let mut text = format!(
        "{} {} {:?} {:?} {:?} {} {:?} {}",
        map.len(),
        map.is_empty(),
        map.iter().collect::<Vec<_>>(),
        map.keys().collect::<Vec<_>>(),
        map.values().collect::<Vec<_>>(),
        list(side, map.nodes()),
        map.to_vec(),
        sorted(map.to_hashmap().iter().map(dbg)),
    );
    for &prefix in &probes.prefixes {
        text.push_str(&format!(
            " {} {:?} {}",
            map.contains_key(prefix),
            map.get(prefix),
            opt(side, map.get_node(prefix)),
        ));
    }
    text
}

fn level_order(side: &Side<'_>, node: Node) -> String {
    side.xot
        .level_order(node)
        .map(|level| match level {
            LevelOrder::Node(node) => side.place(node),
            LevelOrder::End => "end".to_string(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn outputs(side: &Side<'_>, node: Node) -> String {
    side.xot
        .outputs(node)
        .map(|(node, output)| format!("{} {output:?}", side.place(node)))
        .collect::<Vec<_>>()
        .join(";")
}

fn tokens(side: &Side<'_>, node: Node) -> String {
    let parameters = TokenSerializeParameters::default();
    side.xot
        .tokens(node, parameters, NoopNormalizer)
        .map(|(node, output, token)| {
            format!(
                "{} {output:?} {:?} {:?}",
                side.place(node),
                token.space,
                token.text
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn pretty_tokens(side: &Side<'_>, node: Node) -> String {
    let parameters = TokenSerializeParameters::default();
    side.xot
        .pretty_tokens(node, parameters, &[], NoopNormalizer)
        .map(|(node, output, token)| format!("{} {output:?} {:?}", side.place(node), token.text))
        .collect::<Vec<_>>()
        .join(";")
}

fn writer(side: &Side<'_>, node: Node) -> String {
    let xot = side.xot;
    let mut text = String::new();
    let make =
        || crate::output::xml::Writer::new(xot, &Parameters::default(), Vec::new(), NoopNormalizer);
    match make() {
        Ok(mut writer) => {
            let began = writer.start_element(xot, node, &[], true);
            text.push_str(&format!("{:?} ", began.as_ref().map_err(kind)));
            if began.is_ok() {
                let ended = writer.end_element(xot, true);
                text.push_str(&format!("{:?} ", ended.as_ref().map_err(kind)));
            }
            let commented = writer.comment(xot, "c", node);
            text.push_str(&format!("{:?} ", commented.as_ref().map_err(kind)));
            let written = writer.text(xot, "t<", false, node);
            text.push_str(&format!("{:?} ", written.as_ref().map_err(kind)));
            text.push_str(&String::from_utf8_lossy(&writer.into_inner()));
        }
        Err(error) => text.push_str(&kind(&error)),
    }
    text
}

pub(super) fn reads(probes: &Probes) -> Vec<Entry> {
    let _ = probes;
    vec![
        // access.rs
        entry!(heavy "document_element", |s, n, _o| shown(s.xot.document_element(n), |d| s.place(d))),
        entry!(heavy "validate_well_formed_document", |s, n, _o| shown(
            s.xot.validate_well_formed_document(n),
            |()| "ok".to_string()
        )),
        entry!("top_element", |s, n, _o| s.place(s.xot.top_element(n))),
        entry!("root", |s, n, _o| s.place(s.xot.root(n))),
        entry!("is_removed", |s, n, _o| dbg(s.xot.is_removed(n))),
        entry!("parent", |s, n, _o| opt(s, s.xot.parent(n))),
        entry!("attributes", |s, n, _o| attribute_map(s, n, s.probes)),
        entry!("get_attribute", |s, n, _o| s
            .probes
            .names
            .iter()
            .map(|&name| dbg(s.xot.get_attribute(n, name)))
            .collect::<Vec<_>>()
            .join(",")),
        entry!("namespaces", |s, n, _o| namespace_map(s, n, s.probes)),
        entry!("get_namespace", |s, n, _o| s
            .probes
            .prefixes
            .iter()
            .map(|&prefix| dbg(s.xot.get_namespace(n, prefix)))
            .collect::<Vec<_>>()
            .join(",")),
        entry!("prefixes", |s, n, _o| sorted(
            s.xot.prefixes(n).iter().map(dbg)
        )),
        entry!("namespace_declarations", |s, n, _o| dbg(s
            .xot
            .namespace_declarations(n))),
        entry!("attribute_nodes", |s, n, _o| list(
            s,
            s.xot.attribute_nodes(n)
        )),
        entry!("first_child", |s, n, _o| opt(s, s.xot.first_child(n))),
        entry!("last_child", |s, n, _o| opt(s, s.xot.last_child(n))),
        entry!("next_sibling", |s, n, _o| opt(s, s.xot.next_sibling(n))),
        entry!("previous_sibling", |s, n, _o| opt(
            s,
            s.xot.previous_sibling(n)
        )),
        entry!("ancestors", |s, n, _o| list(s, s.xot.ancestors(n))),
        entry!("children", |s, n, _o| list(s, s.xot.children(n))),
        entry!("all_children", |s, n, _o| list(s, s.xot.all_children(n))),
        entry!("child_index", |s, n, o| format!(
            "{:?} {:?} {:?}",
            s.xot.child_index(n, o),
            s.xot.child_index(o, n),
            s.xot
                .first_child(n)
                .map(|first| s.xot.child_index(n, first))
        )),
        entry!("reverse_children", |s, n, _o| list(
            s,
            s.xot.reverse_children(n)
        )),
        entry!(heavy "descendants", |s, n, _o| list(s, s.xot.descendants(n))),
        entry!(heavy "all_descendants", |s, n, _o| list(s, s.xot.all_descendants(n))),
        entry!(heavy "reverse_preorder", |s, n, _o| list(s, s.xot.reverse_preorder(n))),
        entry!(heavy "all_reverse_preorder", |s, n, _o| list(
            s,
            s.xot.all_reverse_preorder(n)
        )),
        entry!("following_siblings", |s, n, _o| list(
            s,
            s.xot.following_siblings(n)
        )),
        entry!("preceding_siblings", |s, n, _o| list(
            s,
            s.xot.preceding_siblings(n)
        )),
        entry!(heavy "following", |s, n, _o| list(s, s.xot.following(n))),
        entry!(heavy "all_following", |s, n, _o| list(s, s.xot.all_following(n))),
        entry!(quadratic "preceding", |s, n, _o| list(s, s.xot.preceding(n))),
        entry!(heavy "traverse", |s, n, _o| edges(s, s.xot.traverse(n))),
        entry!(heavy "all_traverse", |s, n, _o| edges(s, s.xot.all_traverse(n))),
        entry!(heavy "reverse_traverse", |s, n, _o| edges(s, s.xot.reverse_traverse(n))),
        entry!(heavy "reverse_all_traverse", |s, n, _o| edges(
            s,
            s.xot.reverse_all_traverse(n)
        )),
        entry!(heavy "level_order", |s, n, _o| level_order(s, n)),
        entry!(quadratic "axis", |s, n, _o| [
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
        ]
        .iter()
        .map(|&axis| format!("{axis:?}:{}", list(s, s.xot.axis(axis, n))))
        .collect::<Vec<_>>()
        .join(";")),
        entry!("xml_id_node", |s, n, _o| s
            .probes
            .ids
            .iter()
            .map(|id| opt(s, s.xot.xml_id_node(n, id)))
            .collect::<Vec<_>>()
            .join(",")),
        // nameaccess.rs
        entry!("name_ref", |s, n, _o| s
            .probes
            .names
            .iter()
            .map(|&name| shown(s.xot.name_ref(name, n), |r| name_text(&r)))
            .collect::<Vec<_>>()
            .join(",")),
        entry!("full_name", |s, n, _o| s
            .probes
            .names
            .iter()
            .map(|&name| shown(s.xot.full_name(n, name), |text| text))
            .collect::<Vec<_>>()
            .join(",")),
        entry!("node_name", |s, n, _o| dbg(s.xot.node_name(n))),
        entry!("node_name_ref", |s, n, _o| shown(
            s.xot.node_name_ref(n),
            |r| dbg(r.map(|r| name_text(&r)))
        )),
        entry!("is_prefix_defined", |s, n, _o| s
            .probes
            .prefixes
            .iter()
            .map(|&prefix| dbg(s.xot.is_prefix_defined(n, prefix)))
            .collect::<Vec<_>>()
            .join(",")),
        entry!("inherited_prefixes", |s, n, _o| sorted(
            s.xot.inherited_prefixes(n).iter().map(dbg)
        )),
        entry!("prefix_for_namespace", |s, n, _o| s
            .probes
            .namespaces
            .iter()
            .map(|&namespace| dbg(s.xot.prefix_for_namespace(n, namespace)))
            .collect::<Vec<_>>()
            .join(",")),
        entry!("namespace_for_prefix", |s, n, _o| s
            .probes
            .prefixes
            .iter()
            .map(|&prefix| dbg(s.xot.namespace_for_prefix(n, prefix)))
            .collect::<Vec<_>>()
            .join(",")),
        entry!(heavy "unresolved_namespaces", |s, n, _o| dbg(
            s.xot.unresolved_namespaces(n)
        )),
        entry!("namespaces_in_scope", |s, n, _o| dbg(s
            .xot
            .namespaces_in_scope(n)
            .collect::<Vec<_>>())),
        // valueaccess.rs
        entry!("view", |s, n, _o| dbg(s.xot.view(n))),
        entry!("value_type", |s, n, _o| dbg(s.xot.value_type(n))),
        entry!("has_document_parent", |s, n, _o| dbg(s
            .xot
            .has_document_parent(n))),
        entry!("is_document_element", |s, n, _o| dbg(s
            .xot
            .is_document_element(n))),
        entry!("is_document", |s, n, _o| dbg(s.xot.is_document(n))),
        entry!("is_element", |s, n, _o| dbg(s.xot.is_element(n))),
        entry!("is_text", |s, n, _o| dbg(s.xot.is_text(n))),
        entry!("is_comment", |s, n, _o| dbg(s.xot.is_comment(n))),
        entry!("is_processing_instruction", |s, n, _o| dbg(s
            .xot
            .is_processing_instruction(n))),
        entry!("is_namespace_node", |s, n, _o| dbg(s
            .xot
            .is_namespace_node(n))),
        entry!("is_attribute_node", |s, n, _o| dbg(s
            .xot
            .is_attribute_node(n))),
        entry!("text_str", |s, n, _o| dbg(s.xot.text_str(n))),
        entry!("get_element_name", |s, n, _o| dbg(s
            .xot
            .get_element_name(n))),
        entry!("element", |s, n, _o| dbg(s.xot.element(n))),
        entry!("text_content_str", |s, n, _o| dbg(s
            .xot
            .text_content_str(n))),
        entry!("comment_str", |s, n, _o| dbg(s.xot.comment_str(n))),
        entry!("processing_instruction", |s, n, _o| dbg(s
            .xot
            .processing_instruction(n))),
        entry!("namespace_node", |s, n, _o| dbg(s.xot.namespace_node(n))),
        entry!("attribute_node", |s, n, _o| dbg(s.xot.attribute_node(n))),
        entry!(heavy "string_value", |s, n, _o| s.xot.string_value(n)),
        entry!(heavy "deep_equal", |s, n, o| format!(
            "{} {} {}",
            s.xot.deep_equal(n, o),
            s.xot.deep_equal(o, n),
            s.xot.deep_equal(n, n)
        )),
        entry!(heavy "deep_equal_children", |s, n, o| format!(
            "{} {}",
            s.xot.deep_equal_children(n, o),
            s.xot.deep_equal_children(n, n)
        )),
        entry!(heavy "deep_equal_xpath", |s, n, o| format!(
            "{} {} {}",
            s.xot.deep_equal_xpath(n, o, |a, b| a == b),
            s.xot.deep_equal_xpath(n, n, |a, b| a == b),
            s.xot.deep_equal_xpath(n, o, |a, b| a.to_lowercase() == b.to_lowercase())
        )),
        entry!(heavy "advanced_deep_equal", |s, n, o| format!(
            "{} {} {}",
            s.xot.advanced_deep_equal(n, o, |_| true, |a, b| a == b),
            s.xot.advanced_deep_equal(n, n, |_| true, |a, b| a == b),
            s.xot
                .advanced_deep_equal(n, o, |node| !s.xot.is_comment(node), |a, b| a == b)
        )),
        entry!("shallow_equal", |s, n, o| format!(
            "{} {} {}",
            s.xot.shallow_equal(n, o),
            s.xot.shallow_equal(n, n),
            s.xot.shallow_equal(o, n)
        )),
        entry!("shallow_equal_ignore_attributes", |s, n, o| format!(
            "{} {}",
            s.xot.shallow_equal_ignore_attributes(n, o, &s.probes.names),
            s.xot.shallow_equal_ignore_attributes(n, n, &[])
        )),
        // parsedtree.rs
        entry!("parsed_tree", |s, n, _o| format!(
            "{:?} {:?}",
            s.xot.parsed_tree(n).map(|tree| tree.index(n)),
            s.xot.parsed_tree(n) == Some(s.tree)
        )),
        // serialize.rs
        entry!(heavy "to_string", |s, n, _o| shown(s.xot.to_string(n), |text| text)),
        entry!(heavy "write", |s, n, _o| {
            let mut buffer = Vec::new();
            shown(s.xot.write(n, &mut buffer), |()| {
                String::from_utf8_lossy(&buffer).into_owned()
            })
        }),
        entry!(heavy "serialize_xml_string", |s, n, _o| (0..4)
            .map(|variant| shown(
                s.xot.serialize_xml_string(write_parameters(variant), n),
                |text| text
            ))
            .collect::<Vec<_>>()
            .join("|")),
        entry!(heavy "serialize_xml_string_with_normalizer", |s, n, _o| shown(
            s.xot.serialize_xml_string_with_normalizer(
                write_parameters(1),
                n,
                NoopNormalizer
            ),
            |text| text
        )),
        entry!(heavy "serialize_xml_write", |s, n, _o| (0..4)
            .map(|variant| {
                let mut buffer = Vec::new();
                shown(
                    s.xot
                        .serialize_xml_write(write_parameters(variant), n, &mut buffer),
                    |()| String::from_utf8_lossy(&buffer).into_owned(),
                )
            })
            .collect::<Vec<_>>()
            .join("|")),
        entry!(heavy "serialize_xml_write_with_normalizer", |s, n, _o| {
            let mut buffer = Vec::new();
            shown(
                s.xot.serialize_xml_write_with_normalizer(
                    write_parameters(0),
                    n,
                    &mut buffer,
                    NoopNormalizer,
                ),
                |()| String::from_utf8_lossy(&buffer).into_owned(),
            )
        }),
        entry!(heavy "outputs", |s, n, _o| outputs(s, n)),
        entry!(heavy "tokens", |s, n, _o| tokens(s, n)),
        entry!(heavy "pretty_tokens", |s, n, _o| pretty_tokens(s, n)),
        // output/xml_serializer.rs
        entry!("start_element", |s, n, _o| writer(s, n)),
    ]
}

/// What the nodes of a document give to the reads that take a name: the names
/// the nodes use, with a few that no node has.
pub(super) fn probes_of(xot: &Xot, root: Node) -> Probes {
    let mut names = vec![xot.xml_space_name(), xot.xml_id_name()];
    let mut prefixes = vec![xot.xml_prefix()];
    let mut namespaces = vec![xot.xml_namespace(), xot.no_namespace()];
    for node in xot.all_descendants(root) {
        use crate::NodeView::*;
        match xot.view(node) {
            Element(name) | Attribute(name, _) | ProcessingInstruction(name, _) => {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            Namespace(prefix, namespace) => {
                if !prefixes.contains(&prefix) {
                    prefixes.push(prefix);
                }
                if !namespaces.contains(&namespace) {
                    namespaces.push(namespace);
                }
            }
            _ => {}
        }
    }
    Probes {
        names,
        prefixes,
        namespaces,
        ids: Vec::new(),
    }
}
