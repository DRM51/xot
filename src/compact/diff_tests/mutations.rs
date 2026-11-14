//! The changes of a node that a compact tree refuses: each public function that
//! changes a tree, called with a node of a compact tree.

use crate::xmlname::CreateNamespace;
use crate::{Error, NameId, NamespaceId, Node, PrefixId, Xot};

/// What the calls take besides the node of the compact tree.
pub(super) struct Args {
    pub name: NameId,
    pub prefix: PrefixId,
    pub namespace: NamespaceId,
    pub namespace_node: Node,
    pub attribute_node: Node,
    pub create: CreateNamespace,
}

impl Args {
    pub fn new(xot: &mut Xot) -> Self {
        let name = xot.add_name("changed");
        let prefix = xot.add_prefix("changed");
        let namespace = xot.add_namespace("urn:example:changed");
        let namespace_node = xot.new_namespace_node(prefix, namespace);
        let attribute_node = xot.new_attribute_node(name, "v".to_string());
        let create = CreateNamespace::new(xot, "created", "urn:example:created");
        Args {
            name,
            prefix,
            namespace,
            namespace_node,
            attribute_node,
            create,
        }
    }
}

/// A change with a `Result`: the node of the compact tree, a mutable node
/// and another node of the compact tree.
pub(super) type Change = fn(&mut Xot, &Args, Node, Node, Node) -> Result<(), Error>;

/// A change without a `Result`, which panics for a compact node.
pub(super) type Panicking = fn(&mut Xot, &Args, Node);

macro_rules! change {
    ($name:literal, |$xot:ident, $a:ident, $c:ident, $m:ident, $d:ident| $body:expr) => {
        (
            $name,
            (|$xot: &mut Xot, $a: &Args, $c: Node, $m: Node, $d: Node| {
                let _ = (&$a, $c, $m, $d);
                $body.map(|_| ())
            }) as Change,
        )
    };
}

macro_rules! panicking {
    ($name:literal, |$xot:ident, $a:ident, $c:ident| $body:expr) => {
        (
            $name,
            (|$xot: &mut Xot, $a: &Args, $c: Node| {
                let _ = &$a;
                let _ = $body;
            }) as Panicking,
        )
    };
}

/// Each change with a `Result`, with the nodes of the compact tree it takes
/// in each position.
pub(super) fn changes() -> Vec<(&'static str, Change)> {
    vec![
        change!("append", |x, _a, c, m, _d| x.append(c, m)),
        change!("append#child", |x, _a, c, m, _d| x.append(m, c)),
        change!("append#both", |x, _a, c, _m, d| x.append(c, d)),
        change!("append_namespace_node", |x, a, c, _m, _d| x
            .append_namespace_node(c, a.namespace_node)),
        change!("append_namespace_node#child", |x, _a, c, m, _d| x
            .append_namespace_node(m, c)),
        change!("append_namespace", |x, a, c, _m, _d| x
            .append_namespace(c, &a.create)),
        change!("append_attribute_node", |x, a, c, _m, _d| x
            .append_attribute_node(c, a.attribute_node)),
        change!("append_attribute_node#child", |x, _a, c, m, _d| x
            .append_attribute_node(m, c)),
        change!("any_append", |x, _a, c, m, _d| x.any_append(c, m)),
        change!("any_append#child", |x, _a, c, m, _d| x.any_append(m, c)),
        change!("append_text", |x, _a, c, _m, _d| x.append_text(c, "x")),
        change!("append_element", |x, a, c, _m, _d| x
            .append_element(c, a.name)),
        change!("append_comment", |x, _a, c, _m, _d| x
            .append_comment(c, "x")),
        change!("append_processing_instruction", |x, a, c, _m, _d| x
            .append_processing_instruction(c, a.name, None)),
        change!("prepend", |x, _a, c, m, _d| x.prepend(c, m)),
        change!("prepend#child", |x, _a, c, m, _d| x.prepend(m, c)),
        change!("insert_after", |x, _a, c, m, _d| x.insert_after(c, m)),
        change!("insert_after#child", |x, _a, c, m, _d| x.insert_after(m, c)),
        change!("insert_before", |x, _a, c, m, _d| x.insert_before(c, m)),
        change!("insert_before#child", |x, _a, c, m, _d| x
            .insert_before(m, c)),
        change!("detach", |x, _a, c, _m, _d| x.detach(c)),
        change!("replace", |x, _a, c, m, _d| x.replace(c, m)),
        change!("replace#replacing", |x, _a, c, m, _d| x.replace(m, c)),
        change!("element_unwrap", |x, _a, c, _m, _d| x.element_unwrap(c)),
        change!("element_wrap", |x, a, c, _m, _d| x.element_wrap(c, a.name)),
        change!("create_missing_prefixes", |x, _a, c, _m, _d| x
            .create_missing_prefixes(c)),
        change!("new_document_with_element", |x, _a, c, _m, _d| x
            .new_document_with_element(c)),
        // the document node of a compact tree is removed by `remove`, so the
        // node of a call to it is one that is not
        change!("remove", |x, _a, c, _m, _d| x.remove(c)),
    ]
}

/// Each change without a `Result`, and each of the `_mut` accessors.
pub(super) fn panicking() -> Vec<(&'static str, Panicking)> {
    vec![
        panicking!("set_element_name", |x, a, c| x.set_element_name(c, a.name)),
        panicking!("namespaces_mut", |x, _a, c| x.namespaces_mut(c)),
        panicking!("set_namespace", |x, a, c| x.set_namespace(
            c,
            a.prefix,
            a.namespace
        )),
        panicking!("remove_namespace", |x, a, c| x
            .remove_namespace(c, a.prefix)),
        panicking!("attributes_mut", |x, _a, c| x.attributes_mut(c)),
        panicking!("set_attribute", |x, a, c| x.set_attribute(c, a.name, "v")),
        panicking!("remove_attribute", |x, a, c| x.remove_attribute(c, a.name)),
        panicking!("remove_insignificant_whitespace", |x, _a, c| x
            .remove_insignificant_whitespace(c)),
        panicking!("deduplicate_namespaces", |x, _a, c| x
            .deduplicate_namespaces(c)),
        panicking!("value_mut", |x, _a, c| x.value_mut(c)),
        panicking!("text_mut", |x, _a, c| x.text_mut(c)),
        panicking!("element_mut", |x, _a, c| x.element_mut(c).is_some()),
        panicking!("text_content_mut", |x, _a, c| x.text_content_mut(c)),
        panicking!("comment_mut", |x, _a, c| x.comment_mut(c)),
        panicking!("processing_instruction_mut", |x, _a, c| x
            .processing_instruction_mut(c)),
        panicking!("namespace_node_mut", |x, _a, c| x.namespace_node_mut(c)),
        panicking!("attribute_node_mut", |x, _a, c| x.attribute_node_mut(c)),
    ]
}
