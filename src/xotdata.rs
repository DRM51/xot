use ahash::{HashMap, HashMapExt};

use crate::arena::{Arena, NodeId};
use crate::id::{NameId, NameLookup, NamespaceId, NamespaceLookup, PrefixId, PrefixLookup};
use crate::xmlvalue::Value;

pub(crate) type XmlArena = Arena<Value>;

/// The namespace that the prefix `xml` is bound to.
pub(crate) const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
/// The namespace that the prefix `xmlns` is bound to, which Namespaces in
/// XML 1.0 reserves for namespace declarations.
pub(crate) const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

/// A node in the XML tree.
/// This is a lightweight value and can be copied.
///
/// A node takes 8 bytes: the position of the node in its [`Xot`] and a
/// generation. A node made later at the position of a removed node has
/// another generation, so the two are never equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Node(NodeId);

impl Node {
    #[inline]
    pub(crate) fn new(node_id: NodeId) -> Self {
        Node(node_id)
    }

    #[inline]
    pub(crate) fn get(&self) -> NodeId {
        self.0
    }
}

/// The node at the position of an indextree node id, with the generation 0.
///
/// Xot used to keep its nodes in an indextree arena, and this conversion is
/// kept so that code that uses it still compiles. As that arena was not
/// public, an indextree node id never referred to a node of a [`Xot`].
///
/// Panics if the position does not fit in a `u32`.
impl From<indextree::NodeId> for Node {
    #[inline]
    fn from(node_id: indextree::NodeId) -> Self {
        Node(NodeId::from_indextree(node_id))
    }
}

/// The `Xot` struct manages all XML tree data in your program. It lets you
/// access and manipulate one or more XML documents and
/// fragments, as well as unattached trees of nodes.
///
/// Xot is implemented in several sections focusing on different aspects
/// of accessing and manipulating XML data.
///
/// The Xot struct documentation is divided into different sections:
///
/// * [Read-only access](#read-only-access)
/// * [Creation](#creation)
/// * [Manipulation](#manipulation)
/// * [Names, namespaces and prefixes](#names-namespaces-and-prefixes)
/// * [Parsing](#parsing)
/// * [Serialization](#serialization)
/// * [Value and type access](#value-and-type-access)
#[derive(Debug, Clone)]
pub struct Xot {
    pub(crate) arena: XmlArena,
    // a mapping of document node, to hashmap of node value to node with that id
    pub(crate) id_nodes_map: HashMap<NodeId, HashMap<String, NodeId>>,
    pub(crate) namespace_lookup: NamespaceLookup,
    pub(crate) prefix_lookup: PrefixLookup,
    pub(crate) name_lookup: NameLookup,
    pub(crate) no_namespace_id: NamespaceId,
    pub(crate) empty_prefix_id: PrefixId,
    pub(crate) xml_namespace_id: NamespaceId,
    pub(crate) xml_prefix_id: PrefixId,
    pub(crate) xml_space_id: NameId,
    pub(crate) xml_id_id: NameId,
    pub(crate) text_consolidation: bool,
}

impl Xot {
    /// Create a new `Xot` instance.
    pub fn new() -> Self {
        let mut namespace_lookup = NamespaceLookup::new();
        let no_namespace_id = namespace_lookup.get_id_mut("");
        let mut prefix_lookup = PrefixLookup::new();
        let empty_prefix_id = prefix_lookup.get_id_mut("");
        let xml_namespace_id = namespace_lookup.get_id_mut(XML_NAMESPACE);
        let xml_prefix_id = prefix_lookup.get_id_mut("xml");
        let mut name_lookup = NameLookup::new();
        let xml_space_id = name_lookup.name_id_mut("space", xml_namespace_id);
        let xml_id_id = name_lookup.name_id_mut("id", xml_namespace_id);
        Xot {
            arena: XmlArena::new(),
            id_nodes_map: HashMap::new(),
            namespace_lookup,
            prefix_lookup,
            name_lookup,
            no_namespace_id,
            empty_prefix_id,
            xml_namespace_id,
            xml_prefix_id,
            xml_space_id,
            xml_id_id,
            text_consolidation: true,
        }
    }
}

/// How much a [`Xot`] holds, as [`Xot::table_sizes`] gives it.
///
/// None of these shrinks: a name, namespace or prefix stays once
/// it is made, and a slot of a removed node is reused, not given back. A
/// program that keeps one `Xot` for a long time can read them to decide when
/// to start a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TableSizes {
    /// The names: [`NameId`]s.
    pub names: usize,
    /// The namespaces: [`NamespaceId`]s.
    pub namespaces: usize,
    /// The prefixes: [`PrefixId`]s.
    pub prefixes: usize,
    /// The slots for the nodes of mutable trees, live or free. The nodes of
    /// compact trees take no slots.
    pub arena_slots: usize,
}

impl Xot {
    /// How many names, namespaces, prefixes and slots this `Xot` holds.
    ///
    /// ```rust
    /// let mut xot = xot::Xot::new();
    /// let before = xot.table_sizes();
    /// let document = xot.parse("<a xmlns='urn:example:a'><b c='1'/></a>").unwrap();
    /// let after = xot.table_sizes();
    /// // `a`, `b` and `c`
    /// assert_eq!(after.names, before.names + 3);
    /// assert_eq!(after.namespaces, before.namespaces + 1);
    /// assert_eq!(after.prefixes, before.prefixes);
    /// // the document, the two elements, a namespace node and an attribute
    /// assert_eq!(after.arena_slots, before.arena_slots + 5);
    /// xot.remove(document).unwrap();
    /// assert_eq!(xot.table_sizes(), after);
    /// ```
    pub fn table_sizes(&self) -> TableSizes {
        TableSizes {
            names: self.name_lookup.len(),
            namespaces: self.namespace_lookup.len(),
            prefixes: self.prefix_lookup.len(),
            arena_slots: self.arena.slots() as usize,
        }
    }
}

impl Default for Xot {
    fn default() -> Self {
        Self::new()
    }
}
