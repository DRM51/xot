use std::borrow::Cow;
use std::collections::BTreeSet;

use ahash::{HashMap, HashMapExt, HashSet, HashSetExt};
use xmlparser::{ElementEnd, EntityDefinition, ExternalId, StrSpan, Token, Tokenizer};

use crate::arena::NodeId;
use crate::compact::CompactSink;
use crate::dtd;
use crate::encoding::decode;
use crate::entity::{normalize_line_ends, parse_attribute_in, parse_text_in};
use crate::error::ParseError;
use crate::id::{NameId, PrefixId};
use crate::strip::{
    is_whitespace, xml_space, KeepText, StripText, TextFilter, WhitespaceStripping,
};
use crate::xmlvalue::{Attribute, Comment, Element, Namespace, ProcessingInstruction, Text, Value};
use crate::xotdata::{Node, Xot, XMLNS_NAMESPACE, XML_NAMESPACE};
use crate::NamespaceId;

type Namespaces = Vec<(PrefixId, NamespaceId)>;

/// An attribute of the start tag that is being read. The names borrow from
/// the text, and so does the value where normalizing it changes nothing.
struct AttributeBuilder<'a> {
    prefix: StrSpan<'a>,
    name: StrSpan<'a>,
    /// The normalized value.
    value: Cow<'a, str>,
    value_span: Span,
}

/// The name in the start tag that is being read, as in the text.
struct ElementBuilder<'a> {
    prefix: StrSpan<'a>,
    name: StrSpan<'a>,
}

/// `prefix:name`, or `name` without a prefix, for an error.
fn prefixed_name(prefix: StrSpan<'_>, name: StrSpan<'_>) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{}:{}", prefix, name)
    }
}

/// What the document type declaration of the document says that the parser
/// does not apply, but has to know about (see `dtd::scan`).
struct Dtd {
    /// The general entities that the internal subset declares.
    entities: Vec<Box<str>>,
    /// The attributes that the internal subset declares with a type other
    /// than `CDATA`, each as its element name and its attribute name as
    /// written, separated by a space (which no name contains): one lookup
    /// per attribute however many the subset declares, and a declaration
    /// that is repeated is kept once.
    typed: HashSet<Box<str>>,
    /// Whether the declaration has an external identifier, so that an
    /// external subset, which is never read, can declare any entity.
    external: bool,
    /// The buffer in which a prefixed name is written to look it up.
    name: String,
}

impl Dtd {
    fn new(subset: dtd::InternalSubset, external: bool) -> Self {
        let typed = subset
            .typed
            .into_iter()
            .map(|(element, attribute)| format!("{} {}", element, attribute).into_boxed_str())
            .collect::<HashSet<_>>();
        Dtd {
            entities: subset.entities,
            typed,
            external,
            name: String::new(),
        }
    }

    /// `error`, from the references in `value`, as `DtdUnsupported` if it is
    /// a reference to an entity that the document type declaration can
    /// declare: one that the internal subset declares, or any entity if
    /// there is an external subset. A character reference keeps its error.
    #[cold]
    #[inline(never)]
    fn entity_error(&self, error: ParseError, value: StrSpan<'_>) -> ParseError {
        if let ParseError::InvalidEntity(name, span) = &error {
            let at = span.start.wrapping_sub(value.start());
            let is_character_reference = value
                .as_str()
                .get(at..)
                .is_some_and(|tail| tail.starts_with("&#"));
            if !is_character_reference
                && (self.external || self.entities.iter().any(|e| **e == **name))
            {
                return ParseError::DtdUnsupported(*span);
            }
        }
        error
    }

    /// Whether the attribute `attribute_prefix:attribute` of the element
    /// `element_prefix:element`, names as written, is declared with a type
    /// other than `CDATA`.
    fn is_typed(
        &mut self,
        element_prefix: &str,
        element: &str,
        attribute_prefix: &str,
        attribute: &str,
    ) -> bool {
        if self.typed.is_empty() {
            return false;
        }
        self.name.clear();
        for (prefix, local, end) in [
            (element_prefix, element, " "),
            (attribute_prefix, attribute, ""),
        ] {
            if !prefix.is_empty() {
                self.name.push_str(prefix);
                self.name.push(':');
            }
            self.name.push_str(local);
            self.name.push_str(end);
        }
        self.typed.contains(self.name.as_str())
    }
}

/// `error`, from the references in `value`, as the document type
/// declaration `dtd` makes it (see `Dtd::entity_error`).
#[cold]
#[inline(never)]
fn entity_error(dtd: &Option<Box<Dtd>>, error: ParseError, value: StrSpan<'_>) -> ParseError {
    match dtd {
        Some(dtd) => dtd.entity_error(error, value),
        None => error,
    }
}

/// Whether DTD attribute-value normalization of an attribute with a type
/// other than `CDATA` would change `value`, which is already normalized as a
/// `CDATA` value: it starts or ends with a space, or has two spaces in a row.
fn is_changed_by_token_normalization(value: &str) -> bool {
    value.starts_with(' ') || value.ends_with(' ') || value.contains("  ")
}

/// Where a parse puts the nodes it makes.
///
/// [`DocumentBuilder`] does everything that does not depend on how a tree is
/// stored: the interning of names, prefixes and namespaces, the scan of a
/// document type declaration and the documents it rejects, the
/// normalization of attribute values (typed ones included), the duplicate
/// attribute checks, the `xml:id` checks and map, references, CDATA
/// sections, line ends, and the joining of adjacent text into one text node.
/// A sink stores what the builder hands over, in document order: a node
/// comes after its parent, the namespace nodes and then the attribute nodes
/// of an element come right after the element, and its content after them.
/// The builder keeps what it checks after the last token (the open elements
/// and their names, the elements and the first text under the document
/// node) itself, so it never asks the sink about a node it handed over.
/// When the parse does not fail, the sink gets [`TreeSink::complete`];
/// when it fails, it gets [`TreeSink::abandon`]; either is the last call
/// it gets.
///
/// The builder names each node by the id that the sink gives for it. That
/// id is a [`NodeId`], as the id of the document node is the `Node` that
/// the parse returns, and the `xml:id` map of the document is kept by id:
/// a sink that does not store its nodes in the arena gives ids of its own,
/// which the reads of a `Xot` can tell from those of the arena.
pub(crate) trait TreeSink {
    /// What a parse into this sink gives when it does not fail.
    type Done;

    /// The document node, which comes first.
    fn document(&mut self, xot: &mut Xot) -> NodeId;

    /// An element, the last child of `parent` so far.
    fn element(&mut self, xot: &mut Xot, parent: NodeId, name_id: NameId) -> NodeId;

    /// A namespace node of `element`, which came last but for its other
    /// namespace nodes.
    fn namespace(
        &mut self,
        xot: &mut Xot,
        element: NodeId,
        prefix_id: PrefixId,
        namespace_id: NamespaceId,
    );

    /// An attribute node of `element`, after its namespace nodes, with its
    /// normalized value.
    fn attribute(&mut self, xot: &mut Xot, element: NodeId, name_id: NameId, value: Cow<'_, str>);

    /// A text node, the last child of `parent` so far; the child before it
    /// is not a text node.
    fn text(&mut self, xot: &mut Xot, parent: NodeId, content: Cow<'_, str>) -> NodeId;

    /// `content` at the end of `text`, the node that came last, which is a
    /// text node.
    fn append_text(&mut self, xot: &mut Xot, text: NodeId, content: &str);

    /// A comment, the last child of `parent` so far.
    fn comment(&mut self, xot: &mut Xot, parent: NodeId, content: Cow<'_, str>) -> NodeId;

    /// A processing instruction, the last child of `parent` so far.
    fn processing_instruction(
        &mut self,
        xot: &mut Xot,
        parent: NodeId,
        target: NameId,
        content: Option<Cow<'_, str>>,
    ) -> NodeId;

    /// The end of `element`: its content is complete.
    fn close_element(&mut self, xot: &mut Xot, element: NodeId);

    /// The parse did not fail: `document`, the document node, is complete
    /// and checked, and `id_nodes` holds the element with each `xml:id` value.
    fn complete(
        &mut self,
        xot: &mut Xot,
        document: NodeId,
        id_nodes: HashMap<String, NodeId>,
    ) -> Self::Done;

    /// The parse failed: nothing that it made is part of a document.
    fn abandon(&mut self, xot: &mut Xot);
}

/// The sink of the trees of a [`Xot`]: each node takes a slot of the arena
/// and is appended to its parent as it comes.
#[derive(Default)]
pub(crate) struct MutableSink {
    /// What `Arena::fresh_start` said right before the document node took
    /// its slot: whether the tree can be kept (see `Xot::keep_parsed`).
    fresh: Option<std::num::NonZeroU32>,
}

impl MutableSink {
    #[inline]
    fn add(xot: &mut Xot, parent: NodeId, value: Value) -> NodeId {
        let node_id = xot.arena.new_node(value);
        xot.arena.append_fresh(parent, node_id);
        node_id
    }
}

impl TreeSink for MutableSink {
    type Done = Node;

    #[inline]
    fn document(&mut self, xot: &mut Xot) -> NodeId {
        self.fresh = xot.arena.fresh_start();
        xot.arena.new_node(Value::Document)
    }

    #[inline]
    fn element(&mut self, xot: &mut Xot, parent: NodeId, name_id: NameId) -> NodeId {
        Self::add(xot, parent, Value::Element(Element { name_id }))
    }

    #[inline]
    fn namespace(
        &mut self,
        xot: &mut Xot,
        element: NodeId,
        prefix_id: PrefixId,
        namespace_id: NamespaceId,
    ) {
        Self::add(
            xot,
            element,
            Value::Namespace(Namespace {
                prefix_id,
                namespace_id,
            }),
        );
    }

    #[inline]
    fn attribute(&mut self, xot: &mut Xot, element: NodeId, name_id: NameId, value: Cow<'_, str>) {
        let value = value.into_owned();
        Self::add(xot, element, Value::Attribute(Attribute { name_id, value }));
    }

    #[inline]
    fn text(&mut self, xot: &mut Xot, parent: NodeId, content: Cow<'_, str>) -> NodeId {
        Self::add(xot, parent, Value::Text(Text::from_cow(content)))
    }

    #[inline]
    fn append_text(&mut self, xot: &mut Xot, text: NodeId, content: &str) {
        match xot.arena.get_mut(text) {
            Value::Text(text) => text.text.push_str(content),
            _ => unreachable!("more text for a node that is not a text node"),
        }
    }

    #[inline]
    fn comment(&mut self, xot: &mut Xot, parent: NodeId, content: Cow<'_, str>) -> NodeId {
        Self::add(
            xot,
            parent,
            Value::Comment(Comment::new(content.into_owned())),
        )
    }

    #[inline]
    fn processing_instruction(
        &mut self,
        xot: &mut Xot,
        parent: NodeId,
        target: NameId,
        content: Option<Cow<'_, str>>,
    ) -> NodeId {
        Self::add(
            xot,
            parent,
            Value::ProcessingInstruction(ProcessingInstruction::new(
                target,
                content.map(Cow::into_owned),
            )),
        )
    }

    #[inline]
    fn close_element(&mut self, _xot: &mut Xot, _element: NodeId) {}

    #[inline]
    fn complete(
        &mut self,
        xot: &mut Xot,
        document: NodeId,
        id_nodes: HashMap<String, NodeId>,
    ) -> Node {
        xot.id_nodes_map.insert(document, id_nodes);
        xot.keep_parsed(self.fresh, Node::new(document));
        Node::new(document)
    }

    /// The nodes made stay where they are, in a tree that nothing refers to,
    /// as a failed parse has always left them: freeing their slots would
    /// change which slots the nodes made after it take.
    #[inline]
    fn abandon(&mut self, _xot: &mut Xot) {}
}

/// The nodes made so far, and the start tag that is being read.
///
/// `'a` is the lifetime of the text that the tokenizer reads: names and
/// values borrow from it until they go into the tree, which `sink` stores.
/// `W` says which text of whitespace only is left out: none for a parse
/// without stripping, which then makes no check for it.
struct DocumentBuilder<'a, S: TreeSink, W: TextFilter = KeepText> {
    sink: S,
    filter: W,
    /// Text of whitespace only that `filter` would leave out, and where it
    /// starts, while no other text follows it: if text that is not
    /// whitespace only comes next, the text node starts with it; if a node
    /// that is not text comes next, it is left out.
    held: String,
    held_start: Option<usize>,
    tree: NodeId,
    current_node_id: NodeId,
    /// The text node that came last, while it is the last child of the
    /// current node: text that follows it is added to it.
    last_text: Option<NodeId>,
    /// The nodes under the document node that the checks of a document
    /// look at.
    top_level: TopLevel,
    name_id_builder: NameIdBuilder<'a>,
    element_builder: Option<ElementBuilder<'a>>,
    /// The attributes of the start tag that is being read. The vector is
    /// kept from one start tag to the next, so that it does not take memory
    /// again for each element.
    attributes: Vec<AttributeBuilder<'a>>,
    /// For each of `attributes`, its `name_key`, from the `KEYS_FROM`th
    /// attribute of a start tag on: the check for a duplicate prefix and
    /// local name compares two strings only where the keys are equal. Empty
    /// while the start tag has fewer attributes. Kept in the same way.
    attribute_keys: Vec<u64>,
    /// The ids and the spans of the name and of the value of the attributes
    /// of the element opened last, kept in the same way.
    attribute_spans: AttributeSpans,
    // The checks for a duplicate in a start tag compare with each attribute
    // or declaration before it while there are fewer than `SCAN_MAX`
    // (`NAME_SCAN_MAX` for the prefixes and local names, `DECLARATION_SCAN_MAX`
    // for the declarations), and look up the three sets below after that,
    // which they fill when they first need them: a start tag with many
    // attributes costs time in proportion to their number, not to its
    // square. A set of ids holds for each id the number of the start tag that
    // had it last, so that a start tag empties it by taking the next number,
    // and its memory is kept from one start tag to the next. The paths
    // through the sets are out of line, so that a start tag with a few
    // attributes runs the code it ran before. A `BTreeSet` makes no hash
    // state, which would change the order of the hash maps made after a
    // parse.
    /// The keys, prefixes and local names of the attributes of the start tag
    /// that is being read.
    attribute_names: BTreeSet<(u64, &'a str, &'a str)>,
    /// The names of the attributes of the element that is being opened.
    attribute_ids: IdSet,
    /// The prefixes that the start tag that is being read declares.
    declared_prefixes: IdSet,
    /// Whether one of the three sets above holds the keys of the start tag
    /// that was read last.
    sets_in_use: bool,
    seen_ids: HashSet<String>,
    id_nodes: HashMap<String, NodeId>,
    xml_id_id: NameId,
    /// The buffer in which a text or an attribute value that its references
    /// or line ends change is built, kept from one to the next; the tree
    /// gets a copy of the length of the value.
    buffer: String,
    /// What the document type declaration says, if the document has one
    /// that can change the document.
    dtd: Option<Box<Dtd>>,
}

impl<'a, S: TreeSink, W: TextFilter> DocumentBuilder<'a, S, W> {
    fn new(xot: &mut Xot, mut sink: S, filter: W) -> Self {
        let document = sink.document(xot);
        let name_id_builder = NameIdBuilder::new(xot);
        DocumentBuilder {
            sink,
            filter,
            held: String::new(),
            held_start: None,
            tree: document,
            current_node_id: document,
            last_text: None,
            top_level: TopLevel::default(),
            name_id_builder,
            element_builder: None,
            attributes: Vec::new(),
            attribute_keys: Vec::new(),
            attribute_spans: Vec::new(),
            attribute_names: BTreeSet::new(),
            attribute_ids: IdSet::default(),
            declared_prefixes: IdSet::default(),
            sets_in_use: false,
            seen_ids: HashSet::new(),
            id_nodes: HashMap::new(),
            xml_id_id: xot.xml_id_id,
            buffer: String::new(),
            dtd: None,
        }
    }

    fn element(&mut self, prefix: StrSpan<'a>, name: StrSpan<'a>) {
        self.element_builder = Some(ElementBuilder { prefix, name });
        self.attributes.clear();
        self.attribute_keys.clear();
        if self.sets_in_use {
            self.clear_sets();
        }
        self.name_id_builder.start_declarations();
    }

    /// Empty the sets of the duplicate checks of the start tag before.
    #[cold]
    #[inline(never)]
    fn clear_sets(&mut self) {
        self.attribute_names.clear();
        self.attribute_ids.in_use = false;
        self.declared_prefixes.in_use = false;
        self.sets_in_use = false;
    }

    /// Whether the start tag declares `prefix_id` already, through the set,
    /// for a start tag with `DECLARATION_SCAN_MAX` declarations or more.
    #[cold]
    #[inline(never)]
    fn is_declared_in_set(&mut self, prefix_id: PrefixId) -> bool {
        if !self.declared_prefixes.in_use {
            self.declared_prefixes.start_with(
                self.name_id_builder
                    .declarations()
                    .iter()
                    .map(|(declared, _)| declared.0),
            );
            self.sets_in_use = true;
        }
        self.declared_prefixes.insert(prefix_id.0)
    }

    /// Whether the start tag has an attribute with this prefix and local
    /// name already, by its key, for a start tag with `KEYS_FROM` attributes
    /// or more and fewer than `NAME_SCAN_MAX`: the strings are compared only
    /// where the keys are equal.
    #[inline(never)]
    fn is_attribute_by_key(&mut self, prefix: &str, name: &str) -> bool {
        if self.attribute_keys.is_empty() {
            // the attributes before the `KEYS_FROM`th have no key yet
            self.attribute_keys.extend(
                self.attributes
                    .iter()
                    .map(|a| name_key(a.prefix.as_str(), a.name.as_str())),
            );
        }
        let key = name_key(prefix, name);
        let is_duplicate =
            self.attribute_keys
                .iter()
                .zip(&self.attributes)
                .any(|(&seen, attribute_builder)| {
                    seen == key
                        && same_name(
                            attribute_builder.prefix.as_str(),
                            attribute_builder.name.as_str(),
                            prefix,
                            name,
                        )
                });
        // the key of the attribute that is pushed after the check, if it is
        // not a duplicate
        self.attribute_keys.push(key);
        is_duplicate
    }

    /// Whether the start tag has an attribute with this prefix and local
    /// name already, through the set, for a start tag with `NAME_SCAN_MAX`
    /// attributes or more. The set orders by the keys first, which are
    /// cheaper to compare than the names.
    #[cold]
    #[inline(never)]
    fn is_attribute_in_set(&mut self, prefix: &'a str, name: &'a str) -> bool {
        if self.attribute_names.is_empty() {
            // `is_attribute_by_key` made the keys of the attributes before
            self.attribute_names.extend(
                self.attribute_keys
                    .iter()
                    .zip(&self.attributes)
                    .map(|(&key, a)| (key, a.prefix.as_str(), a.name.as_str())),
            );
            self.sets_in_use = true;
        }
        !self
            .attribute_names
            .insert((name_key(prefix, name), prefix, name))
    }

    /// Whether the element has an attribute named `name_id` already, through
    /// the set, for an element with `SCAN_MAX` attributes or more.
    #[cold]
    #[inline(never)]
    fn is_attribute_id_in_set(&mut self, name_id: NameId) -> bool {
        if !self.attribute_ids.in_use {
            self.attribute_ids.start();
            for &(seen, _, _) in &self.attribute_spans {
                self.attribute_ids.insert(seen.0);
            }
            self.sets_in_use = true;
        }
        self.attribute_ids.insert(name_id.0)
    }

    /// A namespace declaration: the attribute `xmlns` declares the default
    /// namespace, and the attribute `xmlns:p` the prefix `p`.
    fn prefix(
        &mut self,
        prefix: StrSpan<'a>,
        local: StrSpan<'a>,
        value: StrSpan<'a>,
        xot: &mut Xot,
    ) -> Result<(), ParseError> {
        let declared = if prefix.is_empty() {
            ""
        } else {
            local.as_str()
        };
        let span = Span::from_prefix_name(prefix, local);
        // the namespace name is the normalized value of the namespace
        // declaration attribute, with its references expanded like in any
        // other attribute value (https://www.w3.org/TR/xml-names/#ns-decl)
        let namespace_uri =
            parse_attribute_in(value.as_str().into(), value.start(), &mut self.buffer)
                .map_err(|e| entity_error(&self.dtd, e, value))?;
        if let Some(dtd) = &mut self.dtd {
            let element = self.element_builder.as_ref();
            if dtd.is_typed(
                element.map_or("", |e| e.prefix.as_str()),
                element.map_or("", |e| e.name.as_str()),
                prefix.as_str(),
                local.as_str(),
            ) && is_changed_by_token_normalization(&namespace_uri)
            {
                return Err(ParseError::DtdUnsupported(value.into()));
            }
        }
        let prefix_id = self.name_id_builder.prefix_id(declared, xot);
        // like any attribute, a declaration can be on an element only once
        let declarations = self.name_id_builder.declarations();
        let is_duplicate = if declarations.len() < DECLARATION_SCAN_MAX {
            declarations.iter().any(|(p, _)| *p == prefix_id)
        } else {
            self.is_declared_in_set(prefix_id)
        };
        if is_duplicate {
            return Err(ParseError::DuplicateAttribute(
                prefixed_name(prefix, local),
                span,
            ));
        }
        if !is_allowed_declaration(declared, &namespace_uri) {
            return Err(ParseError::InvalidNamespaceDeclaration(
                prefixed_name(prefix, local),
                namespace_uri.into_owned(),
                span,
            ));
        }
        let namespace_id = xot.namespace_lookup.get_id_mut(namespace_uri.as_ref());
        self.name_id_builder.declare(prefix_id, namespace_id);
        Ok(())
    }

    fn attribute(
        &mut self,
        prefix: StrSpan<'a>,
        name: StrSpan<'a>,
        value: StrSpan<'a>,
    ) -> Result<(), ParseError> {
        let count = self.attributes.len();
        let is_duplicate = if count < KEYS_FROM {
            self.attributes.iter().any(|attribute_builder| {
                same_name(
                    attribute_builder.prefix.as_str(),
                    attribute_builder.name.as_str(),
                    prefix.as_str(),
                    name.as_str(),
                )
            })
        } else if count < NAME_SCAN_MAX {
            self.is_attribute_by_key(prefix.as_str(), name.as_str())
        } else {
            self.is_attribute_in_set(prefix.as_str(), name.as_str())
        };
        if is_duplicate {
            return Err(ParseError::DuplicateAttribute(
                prefixed_name(prefix, name),
                Span::from_prefix_name(prefix, name),
            ));
        }
        let value_span = value.into();
        let value = parse_attribute_in(value.as_str().into(), value.start(), &mut self.buffer)
            .map_err(|e| entity_error(&self.dtd, e, value))?;
        // if this is an xml:id we want to apply xml:id normalization as described here
        // https://www.w3.org/TR/xml-id/#id-avn
        let value = if name.as_str() == "id" && prefix.as_str() == "xml" {
            Cow::Owned(normalize_xml_id(&value))
        } else {
            value
        };
        if let Some(dtd) = &mut self.dtd {
            let element = self.element_builder.as_ref();
            if dtd.is_typed(
                element.map_or("", |e| e.prefix.as_str()),
                element.map_or("", |e| e.name.as_str()),
                prefix.as_str(),
                name.as_str(),
            ) && is_changed_by_token_normalization(&value)
            {
                return Err(ParseError::DtdUnsupported(value_span));
            }
        }
        self.attributes.push(AttributeBuilder {
            prefix,
            name,
            value,
            value_span,
        });
        Ok(())
    }

    fn open_element(&mut self, xot: &mut Xot) -> Result<(NodeId, Span), ParseError> {
        let ElementBuilder { prefix, name } = self.element_builder.take().unwrap();
        let span = Span::from_prefix_name(prefix, name);

        // the declarations of the start tag are in scope for its name
        let name_id = self.name_id_builder.element_name_id(
            prefix.as_str(),
            name.as_str(),
            prefix.into(),
            xot,
        )?;
        // and from here on until it is closed
        self.name_id_builder.open(
            self.current_node_id,
            prefix.as_str(),
            name.as_str(),
            name_id,
        );

        let node_id = self.sink.element(xot, self.current_node_id, name_id);
        if self.current_node_id == self.tree {
            self.top_level.element(node_id);
        }
        self.current_node_id = node_id;
        self.last_text = None;
        if W::STRIPS {
            self.drop_held();
        }
        let mut space = None;

        // add namespace nodes
        for &(prefix_id, namespace_id) in self.name_id_builder.declarations() {
            self.sink.namespace(xot, node_id, prefix_id, namespace_id);
        }
        // add attribute nodes
        self.attribute_spans.clear();
        let mut attributes = std::mem::take(&mut self.attributes);
        for attribute_builder in attributes.drain(..) {
            let AttributeBuilder {
                prefix,
                name,
                value,
                value_span,
            } = attribute_builder;
            let name_span = Span::from_prefix_name(prefix, name);
            let name_id = self.name_id_builder.attribute_name_id(
                prefix.as_str(),
                name.as_str(),
                prefix.into(),
                xot,
            )?;
            // two attributes cannot have the same expanded name, even with
            // different prefixes (https://www.w3.org/TR/xml-names/#uniqAttrs)
            let seen_before = if self.attribute_spans.len() < SCAN_MAX {
                self.attribute_spans
                    .iter()
                    .any(|(seen, _, _)| *seen == name_id)
            } else {
                self.is_attribute_id_in_set(name_id)
            };
            if seen_before {
                return Err(ParseError::DuplicateAttribute(
                    prefixed_name(prefix, name),
                    name_span,
                ));
            }
            // if we see xml:id, check that they aren't a duplicate
            // and keep track of all node ids that have an xml:id
            if name_id == self.xml_id_id {
                if self.seen_ids.contains(value.as_ref()) {
                    return Err(ParseError::DuplicateId(value.into_owned(), value_span));
                }
                self.seen_ids.insert(value.to_string());
                // use entry api to add node id for the value given
                self.id_nodes.insert(value.to_string(), node_id);
            }

            if W::STRIPS && name_id == xot.xml_space_id {
                space = xml_space(&value);
            }

            self.attribute_spans.push((name_id, name_span, value_span));
            self.sink.attribute(xot, node_id, name_id, value);
        }
        // the vector keeps its room for the next start tag
        self.attributes = attributes;
        if W::STRIPS {
            self.filter.open(xot, name_id, space);
        }

        Ok((node_id, span))
    }

    /// Text in the current node: a text node, or more text in the text node
    /// before it if that is the last child of the current node.
    #[inline(always)]
    fn add_text(&mut self, content: Cow<'_, str>, xot: &mut Xot) -> NodeId {
        if let Some(last) = self.last_text {
            self.sink.append_text(xot, last, &content);
            return last;
        }
        let node_id = self.sink.text(xot, self.current_node_id, content);
        if self.current_node_id == self.tree && self.top_level.text.is_none() {
            self.top_level.text = Some(node_id);
        }
        self.last_text = Some(node_id);
        node_id
    }

    /// Text in the current node, from `span`, after its references and line
    /// ends, when `filter` can strip: the text node it went into and the span
    /// to record for it, or nothing if it is held (see `held`). Text of
    /// whitespace only is held while it is all the text of a node so far in
    /// an element that `filter` strips, and other text starts the text node
    /// with what is held.
    fn add_stripped_text(
        &mut self,
        content: Cow<'_, str>,
        span: Span,
        xot: &mut Xot,
    ) -> Option<(NodeId, Span)> {
        if self.last_text.is_none() && self.filter.strips_here() {
            if is_whitespace(&content) {
                self.held.push_str(&content);
                self.held_start.get_or_insert(span.start);
                return None;
            }
            if let Some(start) = self.held_start.take() {
                let held = std::mem::take(&mut self.held);
                let node_id = self.add_text(Cow::Borrowed(held.as_str()), xot);
                self.held = held;
                self.held.clear();
                self.add_text(content, xot);
                return Some((node_id, Span::new(start, span.end)));
            }
        }
        Some((self.add_text(content, xot), span))
    }

    /// Text that `filter` leaves out, as a node that is not text follows it.
    #[inline]
    fn drop_held(&mut self) {
        if self.held_start.take().is_some() {
            self.held.clear();
        }
    }

    #[inline]
    fn text(&mut self, content: StrSpan<'a>, xot: &mut Xot) -> Result<NodeId, ParseError> {
        let content = parse_text_in(content.as_str().into(), content.start(), &mut self.buffer)
            .map_err(|e| entity_error(&self.dtd, e, content))?;
        Ok(self.add_text(content, xot))
    }

    fn cdata_text(&mut self, content: &str, xot: &mut Xot) -> Result<NodeId, ParseError> {
        // a CDATA section has no references, but its line ends are
        // normalized like everywhere else
        let content = normalize_line_ends(content);
        Ok(self.add_text(content, xot))
    }

    /// [`DocumentBuilder::text`] when `filter` can strip.
    fn stripped_text(
        &mut self,
        content: StrSpan<'a>,
        xot: &mut Xot,
    ) -> Result<Option<(NodeId, Span)>, ParseError> {
        let span = content.into();
        let content = parse_text_in(content.as_str().into(), content.start(), &mut self.buffer)
            .map_err(|e| entity_error(&self.dtd, e, content))?;
        Ok(self.add_stripped_text(content, span, xot))
    }

    /// [`DocumentBuilder::cdata_text`] when `filter` can strip.
    fn stripped_cdata_text(
        &mut self,
        content: StrSpan<'a>,
        xot: &mut Xot,
    ) -> Result<Option<(NodeId, Span)>, ParseError> {
        let span = content.into();
        let content = normalize_line_ends(content.as_str());
        Ok(self.add_stripped_text(content, span, xot))
    }

    /// Close the current element, at its end tag or at the end of its empty
    /// element tag: its parent becomes the current node.
    fn close_current(&mut self, xot: &mut Xot) -> NodeId {
        let closed_node_id = self.current_node_id;
        self.sink.close_element(xot, closed_node_id);
        self.current_node_id = self.name_id_builder.close();
        self.last_text = None;
        if W::STRIPS {
            self.drop_held();
            self.filter.close();
        }
        closed_node_id
    }

    fn close_element(
        &mut self,
        prefix: StrSpan<'a>,
        name: StrSpan<'a>,
        xot: &mut Xot,
    ) -> Result<NodeId, ParseError> {
        let invalid_close_tag = || {
            ParseError::InvalidCloseTag(
                prefix.to_string(),
                name.to_string(),
                Span::from_prefix_name(prefix, name),
            )
        };
        // an end tag without a start tag, which the tokenizer reports in a
        // document, but takes in a fragment
        let Some(open) = self.name_id_builder.innermost() else {
            return Err(invalid_close_tag());
        };
        let open_name_id = open.name_id;
        // an end tag with the prefix and the local name of the start tag has
        // its name, as the same declarations are in scope; with another
        // prefix it can still have the same name, or one that is not
        // declared
        if open.prefix != prefix.as_str() || open.name != name.as_str() {
            let name_id = self.name_id_builder.element_name_id(
                prefix.as_str(),
                name.as_str(),
                prefix.into(),
                xot,
            )?;
            if open_name_id != name_id {
                return Err(invalid_close_tag());
            }
        }
        Ok(self.close_current(xot))
    }

    fn comment(&mut self, content: &str, xot: &mut Xot) -> Result<NodeId, ParseError> {
        // XXX are there illegal comments, like those with -- inside? or
        // won't they pass the parser?
        let content = normalize_line_ends(content);
        let node_id = self.sink.comment(xot, self.current_node_id, content);
        self.last_text = None;
        if W::STRIPS {
            self.drop_held();
        }
        Ok(node_id)
    }

    fn processing_instruction(
        &mut self,
        target: &'a str,
        content: Option<&str>,
        xot: &mut Xot,
    ) -> Result<NodeId, ParseError> {
        // XXX are there illegal processing instructions, like those with
        // ?> inside? or won't they pass the parser? What about those with xml?
        // the target is a name in no namespace, as `Xot::add_name` makes it
        let target = self
            .name_id_builder
            .name_id(xot.no_namespace_id, target, xot);
        let node_id = self.sink.processing_instruction(
            xot,
            self.current_node_id,
            target,
            content.map(normalize_line_ends),
        );
        self.last_text = None;
        if W::STRIPS {
            self.drop_held();
        }
        Ok(node_id)
    }

    /// Whether every element is closed: the current node is the document
    /// node.
    fn is_current_node_document(&self) -> bool {
        self.current_node_id == self.tree
    }

    /// Check that the parse made a well-formed document: no element is left
    /// open, and the document node has one element and no text.
    fn check_document<R: SpanRecorder>(
        &self,
        xml: &str,
        recorder: &mut R,
    ) -> Result<(), ParseError> {
        // the current node is the document node when every element is
        // closed; the span of the innermost open element is the problem
        // if not
        if !self.is_current_node_document() {
            return Err(ParseError::UnclosedTag(
                recorder.unclosed_element(Node::new(self.current_node_id)),
            ));
        }
        if let Some(text) = self.top_level.text {
            return Err(ParseError::TextAtTopLevel(
                recorder.top_level_text(Node::new(text)),
            ));
        }
        match (self.top_level.elements, self.top_level.second_element) {
            (0, _) => Err(ParseError::NoElementAtTopLevel(xml.len())),
            (_, Some(second)) => Err(ParseError::MultipleElementsAtTopLevel(
                recorder.second_top_level_element(Node::new(second)),
            )),
            _ => Ok(()),
        }
    }

    /// The parse did not fail: the sink gets the document node and its
    /// `xml:id` map.
    fn complete(mut self, xot: &mut Xot) -> S::Done {
        self.sink.complete(xot, self.tree, self.id_nodes)
    }

    /// The parse failed: the sink abandons what it made.
    fn abandon(mut self, xot: &mut Xot) {
        self.sink.abandon(xot);
    }
}

/// The nodes under the document node that the checks of a document look at,
/// as a parse makes them.
#[derive(Default)]
struct TopLevel {
    /// The number of elements.
    elements: usize,
    /// The second element.
    second_element: Option<NodeId>,
    /// The first text node.
    text: Option<NodeId>,
}

impl TopLevel {
    #[inline]
    fn element(&mut self, node_id: NodeId) {
        self.elements += 1;
        if self.elements == 2 {
            self.second_element = Some(node_id);
        }
    }
}

/// An element that is open.
struct OpenElement<'a> {
    /// The node it was appended to, which is the current node again when it
    /// is closed.
    parent: NodeId,
    /// The prefix and the local name in its start tag.
    prefix: &'a str,
    name: &'a str,
    /// Its name.
    name_id: NameId,
    /// Where its namespace declarations start in `NameIdBuilder::bindings`.
    declarations_start: usize,
}

/// The prefixes in scope, and the ids of prefixes and names.
///
/// The ids come from `Xot::prefix_lookup` through `get_id_mut` and from
/// `Xot::name_lookup` through `name_id_mut`, which make an id the first time
/// they are asked for one. Each of them hashes the text again, so this keeps
/// the ids of the prefixes and names of this parse by the text it read them
/// from, and asks for an id there only for those it has not seen yet in this
/// parse. Such a call makes the id that it made before, in the same order,
/// also when the parse fails; the calls that it leaves out are those for ids
/// that are there already, which change nothing.
struct NameIdBuilder<'a> {
    /// The bindings in scope, the innermost last: those that every document
    /// has (the prefix `xml`, and the empty prefix for no namespace), then
    /// the namespace declarations of each open element in the order of the
    /// text, and then those of the start tag that is being read.
    bindings: Namespaces,
    /// While `indexed`: for each prefix id, one more than the place in
    /// `bindings` of the innermost declaration of the prefix, or 0 if it is
    /// not bound, so that the namespace of a prefix is found in constant
    /// time, however many declarations are in scope. Otherwise all 0.
    innermost: Vec<u32>,
    /// While `indexed`: for each place in `bindings`, what `innermost` held
    /// for its prefix before that declaration, which it holds again when the
    /// declaration goes out of scope. Otherwise empty.
    shadowed: Vec<u32>,
    /// Whether `innermost` and `shadowed` are kept: from when more than
    /// `INDEX_ABOVE` bindings are in scope until fewer than `INDEX_BELOW`
    /// are. With fewer bindings, the namespace of a prefix is found by a
    /// scan of the bindings from the innermost, which costs less than
    /// keeping the index.
    indexed: bool,
    /// Where the declarations of the start tag that is being read, or of the
    /// element that was opened last, start in `bindings`.
    declarations_start: usize,
    /// The elements that are open, the innermost last.
    open_elements: Vec<OpenElement<'a>>,
    /// The ids of the prefixes of this parse other than the empty one.
    prefix_ids: HashMap<&'a str, PrefixId>,
    /// The ids of the names of this parse, by namespace and local name.
    name_ids: HashMap<(NamespaceId, &'a str), NameId>,
    /// The name asked for last and the names that came after names before;
    /// `None` until the parse has looked up `NEXT_NAMES_AFTER` names, so
    /// that a small document or fragment does not pay for the table.
    next_names: Option<NextNames<'a>>,
    /// The names looked up while `next_names` is `None`.
    names_without_table: usize,
}

/// The name asked for last, and for each name, at its id modulo the size
/// of the table, the name asked for after it the last time: where the
/// elements of a document repeat in the same order, the names mostly come
/// in the same order, and comparing a name with the one expected costs less
/// than hashing it.
struct NextNames<'a> {
    last: NameId,
    table: Box<[Option<NextName<'a>>; NEXT_NAMES]>,
}

/// The size of `NextNames::table`.
const NEXT_NAMES: usize = 256;

/// How many names a parse looks up before it makes the table of next
/// names.
const NEXT_NAMES_AFTER: usize = 8;

/// A name asked for right after the name `after`, and its id.
#[derive(Clone, Copy)]
struct NextName<'a> {
    after: NameId,
    namespace_id: NamespaceId,
    name: &'a str,
    id: NameId,
}

#[cfg(test)]
thread_local! {
    /// Tests turn the table of next names off, to compare a parse with it
    /// with a parse without it.
    static WITHOUT_NEXT_NAMES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests make the table of next names at the first name, so that small
    /// documents use it too, unless they turn this off to test the
    /// threshold.
    static NEXT_NAMES_AT_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// How many names were found in the table of next names, and how many
    /// were not while the table was there, so that tests can tell that the
    /// table is used.
    static NEXT_NAME_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static NEXT_NAME_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'a> NameIdBuilder<'a> {
    fn new(xot: &Xot) -> Self {
        let mut builder = Self {
            bindings: Vec::new(),
            innermost: Vec::new(),
            shadowed: Vec::new(),
            indexed: false,
            declarations_start: 0,
            open_elements: Vec::new(),
            prefix_ids: HashMap::new(),
            name_ids: HashMap::new(),
            next_names: None,
            names_without_table: 0,
        };
        for (prefix_id, namespace_id) in xot.base_prefixes() {
            builder.declare(prefix_id, namespace_id);
        }
        builder.declare(xot.empty_prefix_id, xot.no_namespace_id);
        builder.declarations_start = builder.bindings.len();
        builder
    }

    /// A start tag begins: its declarations follow.
    fn start_declarations(&mut self) {
        self.declarations_start = self.bindings.len();
    }

    /// A namespace declaration of the start tag that is being read.
    #[inline]
    fn declare(&mut self, prefix_id: PrefixId, namespace_id: NamespaceId) {
        self.bindings.push((prefix_id, namespace_id));
        if self.indexed {
            self.index_last();
        } else if self.bindings.len() > INDEX_ABOVE {
            self.make_index();
        }
    }

    /// Add the last of the bindings to the index.
    #[cold]
    #[inline(never)]
    fn index_last(&mut self) {
        let place = self.bindings.len();
        let index = self.bindings[place - 1].0 .0 as usize;
        if index >= self.innermost.len() {
            self.innermost.resize(index + 1, 0);
        }
        self.shadowed.push(self.innermost[index]);
        self.innermost[index] = place as u32;
    }

    /// Start to keep the index of the bindings, which are many now.
    #[cold]
    #[inline(never)]
    fn make_index(&mut self) {
        for place in 0..self.bindings.len() {
            let index = self.bindings[place].0 .0 as usize;
            if index >= self.innermost.len() {
                self.innermost.resize(index + 1, 0);
            }
            self.shadowed.push(self.innermost[index]);
            self.innermost[index] = place as u32 + 1;
        }
        self.indexed = true;
    }

    /// The namespace declarations of the start tag that is being read, or
    /// of the element that was opened last.
    fn declarations(&self) -> &[(PrefixId, NamespaceId)] {
        &self.bindings[self.declarations_start..]
    }

    /// The element of the start tag that is being read, named `name_id`, is
    /// opened under `parent`; its declarations are in scope until it is
    /// closed.
    fn open(&mut self, parent: NodeId, prefix: &'a str, name: &'a str, name_id: NameId) {
        self.open_elements.push(OpenElement {
            parent,
            prefix,
            name,
            name_id,
            declarations_start: self.declarations_start,
        });
    }

    /// The innermost open element, if any.
    fn innermost(&self) -> Option<&OpenElement<'a>> {
        self.open_elements.last()
    }

    /// Close the innermost open element, which takes its declarations out of
    /// scope, and give the node it was appended to.
    fn close(&mut self) -> NodeId {
        let closed = self
            .open_elements
            .pop()
            .expect("Cannot close document node");
        // its declarations go out of scope, the last first: each prefix is
        // bound again as it was before
        if self.indexed && closed.declarations_start < self.bindings.len() {
            self.unbind(closed.declarations_start);
        }
        self.bindings.truncate(closed.declarations_start);
        closed.parent
    }

    /// The declarations from `start` on go out of scope: each prefix they
    /// declare is bound again in the index as it was before them. With
    /// fewer than `INDEX_BELOW` bindings left, the index is not kept.
    #[inline(never)]
    fn unbind(&mut self, start: usize) {
        for place in (start..self.bindings.len()).rev() {
            let (prefix_id, _) = self.bindings[place];
            self.innermost[prefix_id.0 as usize] = self.shadowed[place];
        }
        self.shadowed.truncate(start);
        if start < INDEX_BELOW {
            for &(prefix_id, _) in &self.bindings[..start] {
                self.innermost[prefix_id.0 as usize] = 0;
            }
            self.shadowed.clear();
            self.indexed = false;
        }
    }

    /// The id of `prefix`, as `xot.prefix_lookup.get_id_mut` gives it.
    #[inline]
    fn prefix_id(&mut self, prefix: &'a str, xot: &mut Xot) -> PrefixId {
        // every `Xot` has the empty prefix
        if prefix.is_empty() {
            return xot.empty_prefix_id;
        }
        *self
            .prefix_ids
            .entry(prefix)
            .or_insert_with(|| xot.prefix_lookup.get_id_mut(prefix))
    }

    /// The id of the name `name` in the namespace `namespace_id`, as
    /// `xot.name_lookup.name_id_mut` gives it.
    #[inline]
    fn name_id(&mut self, namespace_id: NamespaceId, name: &'a str, xot: &mut Xot) -> NameId {
        #[cfg(test)]
        if WITHOUT_NEXT_NAMES.with(|without| without.get()) {
            return self.lookup_name_id(namespace_id, name, xot);
        }
        let Some(next_names) = &mut self.next_names else {
            let id = self.lookup_name_id(namespace_id, name, xot);
            self.count_lookup(id);
            return id;
        };
        let last = next_names.last;
        let slot = last.0 as usize % NEXT_NAMES;
        if let Some(next) = &next_names.table[slot] {
            if next.after == last && next.namespace_id == namespace_id && next.name == name {
                let id = next.id;
                next_names.last = id;
                #[cfg(test)]
                NEXT_NAME_HITS.with(|hits| hits.set(hits.get() + 1));
                return id;
            }
        }
        #[cfg(test)]
        NEXT_NAME_MISSES.with(|misses| misses.set(misses.get() + 1));
        let id = self.lookup_name_id(namespace_id, name, xot);
        if let Some(next_names) = &mut self.next_names {
            next_names.table[slot] = Some(NextName {
                after: last,
                namespace_id,
                name,
                id,
            });
            next_names.last = id;
        }
        id
    }

    /// Count a lookup made without the table of next names, and make the
    /// table at the lookup after the first `NEXT_NAMES_AFTER`, with `id`
    /// as the name asked for last.
    #[cold]
    #[inline(never)]
    fn count_lookup(&mut self, id: NameId) {
        #[cfg(test)]
        let at_once = NEXT_NAMES_AT_ONCE.with(|at_once| at_once.get());
        #[cfg(not(test))]
        let at_once = false;
        if at_once || self.names_without_table >= NEXT_NAMES_AFTER {
            self.next_names = Some(NextNames {
                last: id,
                table: Box::new([None; NEXT_NAMES]),
            });
        } else {
            self.names_without_table += 1;
        }
    }

    /// The id of the name `name` in the namespace `namespace_id` from the
    /// ids of this parse, or from `xot.name_lookup`.
    #[inline]
    fn lookup_name_id(
        &mut self,
        namespace_id: NamespaceId,
        name: &'a str,
        xot: &mut Xot,
    ) -> NameId {
        *self
            .name_ids
            .entry((namespace_id, name))
            .or_insert_with(|| xot.name_lookup.name_id_mut(name, namespace_id))
    }

    /// The namespace that `prefix_id` is bound to in scope, if any.
    #[inline]
    fn namespace_id(&self, prefix_id: PrefixId) -> Option<NamespaceId> {
        // the innermost declaration of the prefix
        if self.indexed {
            self.indexed_namespace_id(prefix_id)
        } else {
            self.bindings
                .iter()
                .rev()
                .find(|(p, _)| *p == prefix_id)
                .map(|&(_, namespace_id)| namespace_id)
        }
    }

    /// The namespace that `prefix_id` is bound to in scope, if any, through
    /// the index.
    #[cold]
    #[inline(never)]
    fn indexed_namespace_id(&self, prefix_id: PrefixId) -> Option<NamespaceId> {
        match self.innermost.get(prefix_id.0 as usize) {
            Some(&place) if place > 0 => Some(self.bindings[place as usize - 1].1),
            _ => None,
        }
    }

    fn element_name_id(
        &mut self,
        prefix: &'a str,
        name: &'a str,
        prefix_span: Span,
        xot: &mut Xot,
    ) -> Result<NameId, ParseError> {
        let prefix_id = self.prefix_id(prefix, xot);
        match self.namespace_id(prefix_id) {
            Some(namespace_id) => Ok(self.name_id(namespace_id, name, xot)),
            None => Err(ParseError::UnknownPrefix(prefix.to_string(), prefix_span)),
        }
    }

    fn attribute_name_id(
        &mut self,
        prefix: &'a str,
        name: &'a str,
        prefix_span: Span,
        xot: &mut Xot,
    ) -> Result<NameId, ParseError> {
        // an unprefixed attribute is in no namespace, not
        // in the default namespace
        // https://stackoverflow.com/questions/3312390/xml-default-namespaces-for-unqualified-attribute-names
        let prefix_id = self.prefix_id(prefix, xot);
        if prefix_id == xot.empty_prefix_id {
            return Ok(self.name_id(xot.no_namespace_id, name, xot));
        }
        match self.namespace_id(prefix_id) {
            Some(namespace_id) => Ok(self.name_id(namespace_id, name, xot)),
            None => Err(ParseError::UnknownPrefix(prefix.to_string(), prefix_span)),
        }
    }
}

/// A span with a start and end position
///
/// Spans describe ranges in the source text, with the end point not inclusive,
/// like a range. It's not a `std::ops::Range` as it's handy for a span to be
/// `Copy`.
///
/// You can obtain these from a [`SpanInfo`](crate::SpanInfo). You create a
/// [`SpanInfo`] by using
/// [`Xot::parse_with_span_info`](crate::Xot::parse_with_span_info).
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub struct Span {
    /// the start position in the XML source
    pub start: usize,
    /// the end position in the XML source
    pub end: usize,
}

impl Span {
    /// Construct a new span
    pub fn new(start: usize, end: usize) -> Self {
        Span { start, end }
    }

    fn from_prefix_name(prefix: StrSpan<'_>, name: StrSpan<'_>) -> Self {
        if prefix.is_empty() {
            Self::new(name.start(), name.end())
        } else {
            Self::new(prefix.start(), name.end())
        }
    }

    /// Turn a span into a range
    pub fn range(&self) -> std::ops::Range<usize> {
        self.start..self.end
    }
}

impl From<xmlparser::StrSpan<'_>> for Span {
    fn from(span: xmlparser::StrSpan) -> Self {
        Span {
            start: span.start(),
            end: span.end(),
        }
    }
}

impl From<&xmlparser::StrSpan<'_>> for Span {
    fn from(span: &xmlparser::StrSpan) -> Self {
        Span {
            start: span.start(),
            end: span.end(),
        }
    }
}

impl From<Span> for std::ops::Range<usize> {
    fn from(span: Span) -> Self {
        span.range()
    }
}

impl From<std::ops::Range<usize>> for Span {
    fn from(range: std::ops::Range<usize>) -> Self {
        Span {
            start: range.start,
            end: range.end,
        }
    }
}

type AttributeSpans = Vec<(NameId, Span, Span)>;

/// With more bindings than this in scope, the namespace of a prefix is
/// found through an index (see `NameIdBuilder::indexed`), until fewer than
/// `INDEX_BELOW` are in scope. Below, a scan of the bindings from the
/// innermost costs less than keeping the index up on every declaration;
/// above, the index pays for itself. Between the two, an element that
/// declares a few prefixes does not make the index and drop it again each
/// time.
const INDEX_ABOVE: usize = 256;
const INDEX_BELOW: usize = 128;

/// Up to how many attributes of a start tag the check for a duplicate
/// expanded name compares with each one before it, before it uses a set (see
/// `DocumentBuilder::attribute_ids`).
const SCAN_MAX: usize = 32;

/// Up to how many declarations of a start tag the check for a prefix
/// declared twice compares with each one before it, before it uses
/// `DocumentBuilder::declared_prefixes`: comparing ids costs less than
/// filling the set up to about this many.
const DECLARATION_SCAN_MAX: usize = 40;

/// From how many attributes on, the check for a duplicate prefix and local
/// name compares the keys of `name_key` first: with fewer, comparing the
/// names costs less than making the keys.
const KEYS_FROM: usize = 12;

/// Up to how many attributes of a start tag the check for a duplicate
/// prefix and local name compares with each one before it, before it uses
/// `DocumentBuilder::attribute_names`: below this many, comparing the keys
/// of `name_key` with each attribute before is cheaper than filling the set.
const NAME_SCAN_MAX: usize = 128;

const _: () = assert!(KEYS_FROM < NAME_SCAN_MAX);

/// Whether two attributes have the same prefix and local name. The lengths
/// come first, as the names of a start tag mostly differ in them, and the
/// prefixes are compared byte by byte only where they are not empty: a
/// comparison of two strings calls `memcmp` even when they are empty.
#[inline(always)]
fn same_name(prefix_a: &str, name_a: &str, prefix_b: &str, name_b: &str) -> bool {
    name_a.len() == name_b.len()
        && prefix_a.len() == prefix_b.len()
        && name_a == name_b
        && (prefix_a.is_empty() || prefix_a == prefix_b)
}

/// A key of a prefix and a local name, made of their lengths and of every
/// byte of the two: two attributes with the same prefix and local name have
/// the same key, so the check for a duplicate compares the strings only
/// where the keys are equal. Each step is a bijection of the key, and the
/// words of a name of a given length give back each of its bytes, so two
/// names of one length of up to 8 bytes with the same prefix never have
/// the same key, and other names rarely do. It is a fixed function, not a
/// hash with a random state: whatever the keys, the check compares at most
/// `NAME_SCAN_MAX` attributes with each one.
#[inline]
fn name_key(prefix: &str, name: &str) -> u64 {
    let key = ((name.len() as u64) << 32) | prefix.len() as u64;
    let key = key_bytes(key_bytes(key, prefix.as_bytes()), name.as_bytes());
    key ^ (key >> 32)
}

/// One step of `name_key`: a bijection of `key` for each `word`, and of
/// `word` for each `key`.
#[inline(always)]
fn key_step(key: u64, word: u64) -> u64 {
    // an odd number with its bits mixed, as in the hashes of the Fx family
    const MIX: u64 = 0x517c_c1b7_2722_0a95;
    (key ^ word).wrapping_mul(MIX)
}

/// `key` after the steps of `name_key` for the bytes of a name: 8 at a
/// time and then the last 8, which may overlap those before; the first
/// 4 and the last 4 of 4 to 8 bytes; the first, the middle and
/// the last of fewer. Every byte is read, with a few loads.
#[inline(always)]
fn key_bytes(key: u64, bytes: &[u8]) -> u64 {
    let len = bytes.len();
    let word = |at: usize| {
        let mut word = [0; 8];
        word.copy_from_slice(&bytes[at..at + 8]);
        u64::from_le_bytes(word)
    };
    let half = |at: usize| {
        let mut half = [0; 4];
        half.copy_from_slice(&bytes[at..at + 4]);
        u32::from_le_bytes(half) as u64
    };
    if len >= 8 {
        let mut key = key;
        let mut at = 0;
        while at + 8 < len {
            key = key_step(key, word(at));
            at += 8;
        }
        key_step(key, word(len - 8))
    } else if len >= 4 {
        key_step(key, half(0) | (half(len - 4) << 32))
    } else if len > 0 {
        let byte = |at: usize| bytes[at] as u64;
        key_step(key, byte(0) | (byte(len / 2) << 8) | (byte(len - 1) << 16))
    } else {
        key
    }
}

/// A set of ids (of names or of prefixes) for the duplicate checks of a
/// start tag: for each id, the number of the start tag that had it last. A
/// start tag takes the next number, which empties the set without a write.
#[derive(Default)]
struct IdSet {
    tags: Vec<u32>,
    /// The number of the start tag that uses the set.
    tag: u32,
    /// Whether the start tag that is being read uses the set.
    in_use: bool,
}

impl IdSet {
    /// The set is empty for the start tag that is being read.
    fn start(&mut self) {
        self.tag = self.tag.wrapping_add(1);
        if self.tag == 0 {
            self.tags.fill(0);
            self.tag = 1;
        }
        self.in_use = true;
    }

    /// The set holds `ids` only, for the start tag that is being read: it
    /// grows once for all of them, so that filling it costs about as much
    /// as one more scan of them.
    fn start_with(&mut self, ids: impl Iterator<Item = u32> + Clone) {
        self.start();
        if let Some(last) = ids.clone().max() {
            if last as usize >= self.tags.len() {
                self.tags.resize(last as usize + 1, 0);
            }
        }
        for id in ids {
            self.tags[id as usize] = self.tag;
        }
    }

    /// Add `id`: whether it was in the set already.
    #[inline]
    fn insert(&mut self, id: u32) -> bool {
        let index = id as usize;
        if index >= self.tags.len() {
            self.tags.resize(index + 1, 0);
        }
        let seen = self.tags[index] == self.tag;
        self.tags[index] = self.tag;
        seen
    }
}

/// A key to use to look up span information using
/// [`SpanInfo::get`](`crate::SpanInfo::get`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpanInfoKey {
    /// The name part of an attribute.
    /// In `foo:name="value"`, the `foo:name` part
    AttributeName(Node, NameId),
    /// The value part of an attribute.
    /// In `foo:name="value"`, the `value` part
    AttributeValue(Node, NameId),
    /// The name part of a start element tag.
    /// In `<foo:name ..>`, the `foo:name` part
    ElementStart(Node),
    /// The closing part of the end element tag (or a self-closing element).
    /// In `</foo:name>`, the `</foo:name>` part, or if it is an empty element
    /// `<foo:name/>`, the `/>` part
    ElementEnd(Node),
    /// Text node.
    /// In `<foo>text</foo>`, the `text` part
    Text(Node),
    /// Comment node.
    /// In `<!--comment-->`, the `comment` part
    Comment(Node),
    /// The target part of a processing instruction.
    /// In `<?target content?>`, the `target` part
    PiTarget(Node),
    /// The content part of a processing instruction (if defined).
    /// In `<?target content?>`, the `content` part
    PiContent(Node),
}

/// Span information for a parsed XML document.
///
/// This span information is valid immediately after the parse. It becomes
/// invalid as soon as you mutate the parsed document.
///
/// You obtain this by using
/// [`Xot::parse_with_span_info`](`Xot::parse_with_span_info`).
///
/// You use a [`SpanInfoKey`](crate::SpanInfoKey) to look up the span
/// information.
///
/// The span of a CDATA section is only its text content:
///
/// ```text
/// <p><![CDATA[content]]></p>
///             ^^^^^^^
/// ```
///
/// There is an exception to this. During parsing, adjacent CDATA sections and
/// text nodes are consolidated into a single text node. This text node has the
/// span starting with the first adjacent CDATA section or text node and ending
/// with the last adjacent CDATA section or text node.
///
/// Example:
///
/// ```text
/// <p>text<![CDATA[content]]>text</p>
///    ^^^^^^^^^^^^^^^^^^^^^^^^^^^
/// ```
///
/// This can lead to the slightly odd situation where only part of the CDATA
/// marker is included in the span:
///
/// ```text
/// <p>text<![CDATA[content]]>foo</p>
///                 ^^^^^^^^^^^^^
///```
///
/// In every case all text content in the adjacent CDATA and text is included
/// in the span.
pub struct SpanInfo {
    map: HashMap<SpanInfoKey, Span>,
}

impl SpanInfo {
    fn new() -> Self {
        SpanInfo {
            map: HashMap::new(),
        }
    }

    /// Get span info by [`SpanInfoKey`](crate::SpanInfoKey)
    pub fn get(&self, key: SpanInfoKey) -> Option<&Span> {
        self.map.get(&key)
    }

    fn add(&mut self, key: SpanInfoKey, span: Span) {
        self.map.insert(key, span);
    }

    fn extend_text_span(&mut self, node: Node, span: Span) {
        // if we already have span for this (text) node it, we need to store the span with that
        // start and the given ending
        let key = SpanInfoKey::Text(node);
        if let Some(existing_span) = self.map.get(&key) {
            let start = existing_span.start;
            let end = span.end;
            self.map.insert(key, Span::new(start, end));
        } else {
            self.map.insert(key, span);
        }
    }
}

/// Where `Xot::_parse` puts the spans of the nodes it makes, and where the
/// checks after it find the spans of their errors.
///
/// [`SpanInfo`] keeps the spans of all nodes, for
/// [`Xot::parse_with_span_info`] and [`Xot::parse_fragment_with_span_info`].
/// [`ErrorSpans`] keeps only the spans that the checks can report, for
/// [`Xot::parse`] and [`Xot::parse_fragment`], so that these take no memory
/// for the spans of all nodes. The checks get the same spans from both.
trait SpanRecorder {
    /// An element was opened: `span` is its name in the start tag.
    fn element_start(&mut self, node_id: NodeId, span: Span);

    /// An attribute of the element that was just opened: `name_span` is its
    /// name and `value_span` its value.
    fn attribute(&mut self, node_id: NodeId, name_id: NameId, name_span: Span, value_span: Span);

    /// An element was closed: `span` is its end tag, or the `/>` of an empty
    /// element tag.
    fn element_end(&mut self, node_id: NodeId, span: Span);

    /// Text or the content of a CDATA section, which made the text node
    /// `node_id`, or was merged into it as that node was the last child of
    /// its parent already.
    fn text(&mut self, node_id: NodeId, span: Span);

    /// A comment: `span` is its text.
    fn comment(&mut self, node_id: NodeId, span: Span);

    /// A processing instruction: the spans of its target and its content.
    fn processing_instruction(&mut self, node_id: NodeId, target: Span, content: Option<Span>);

    /// The span of `node`, the first text node under the document node, for
    /// [`ParseError::TextAtTopLevel`].
    fn top_level_text(&self, node: Node) -> Span;

    /// The span of the name in the start tag of `node`, the second element
    /// under the document node, for
    /// [`ParseError::MultipleElementsAtTopLevel`].
    fn second_top_level_element(&self, node: Node) -> Span;

    /// The span of the name in the start tag of `node`, the innermost element
    /// that is still open at the end of the text, for
    /// [`ParseError::UnclosedTag`].
    fn unclosed_element(&self, node: Node) -> Span;
}

impl SpanRecorder for SpanInfo {
    fn element_start(&mut self, node_id: NodeId, span: Span) {
        self.add(SpanInfoKey::ElementStart(Node::new(node_id)), span);
    }

    fn attribute(&mut self, node_id: NodeId, name_id: NameId, name_span: Span, value_span: Span) {
        self.add(
            SpanInfoKey::AttributeName(Node::new(node_id), name_id),
            name_span,
        );
        self.add(
            SpanInfoKey::AttributeValue(Node::new(node_id), name_id),
            value_span,
        );
    }

    fn element_end(&mut self, node_id: NodeId, span: Span) {
        self.add(SpanInfoKey::ElementEnd(Node::new(node_id)), span);
    }

    fn text(&mut self, node_id: NodeId, span: Span) {
        self.extend_text_span(Node::new(node_id), span);
    }

    fn comment(&mut self, node_id: NodeId, span: Span) {
        self.add(SpanInfoKey::Comment(Node::new(node_id)), span);
    }

    fn processing_instruction(&mut self, node_id: NodeId, target: Span, content: Option<Span>) {
        self.add(SpanInfoKey::PiTarget(Node::new(node_id)), target);
        if let Some(content) = content {
            self.add(SpanInfoKey::PiContent(Node::new(node_id)), content);
        }
    }

    fn top_level_text(&self, node: Node) -> Span {
        *self.get(SpanInfoKey::Text(node)).unwrap()
    }

    fn second_top_level_element(&self, node: Node) -> Span {
        *self.get(SpanInfoKey::ElementStart(node)).unwrap()
    }

    fn unclosed_element(&self, node: Node) -> Span {
        *self.get(SpanInfoKey::ElementStart(node)).unwrap()
    }
}

/// The spans that the checks after a parse can report, the only spans that
/// [`Xot::parse`] and [`Xot::parse_fragment`] keep. Their memory grows with
/// the depth of the elements, where a [`SpanInfo`] holds a span for every
/// node. Each span is the one that a [`SpanInfo`] has for the same node.
///
/// The nodes under the document node are made in the order of the text, which
/// is the order of its children: the first text node made under it is its
/// first text child, and the second element made under it is its second
/// element child. An element or a text is made under the document node when
/// no element is open.
#[derive(Default)]
struct ErrorSpans {
    /// The first text node under the document node, and its span: from the
    /// start of the first text or CDATA section in it to the end of the last
    /// one merged into it, as `SpanInfo::extend_text_span` makes it.
    top_level_text: Option<(NodeId, Span)>,
    /// The number of elements opened under the document node.
    top_level_elements: usize,
    /// The second element under the document node, and the span of its name
    /// in its start tag.
    second_top_level_element: Option<(NodeId, Span)>,
    /// The elements that are open, the innermost last, and the spans of their
    /// names in their start tags.
    open_elements: Vec<(NodeId, Span)>,
}

impl SpanRecorder for ErrorSpans {
    #[inline]
    fn element_start(&mut self, node_id: NodeId, span: Span) {
        if self.open_elements.is_empty() {
            self.top_level_elements += 1;
            if self.top_level_elements == 2 {
                self.second_top_level_element = Some((node_id, span));
            }
        }
        self.open_elements.push((node_id, span));
    }

    #[inline]
    fn attribute(
        &mut self,
        _node_id: NodeId,
        _name_id: NameId,
        _name_span: Span,
        _value_span: Span,
    ) {
    }

    #[inline]
    fn element_end(&mut self, node_id: NodeId, _span: Span) {
        let closed = self.open_elements.pop();
        debug_assert_eq!(closed.map(|(closed, _)| closed), Some(node_id));
    }

    #[inline]
    fn text(&mut self, node_id: NodeId, span: Span) {
        if !self.open_elements.is_empty() {
            return;
        }
        match &mut self.top_level_text {
            None => self.top_level_text = Some((node_id, span)),
            // merged into the first text node: its span grows, as in
            // `SpanInfo::extend_text_span`
            Some((first, first_span)) if *first == node_id => first_span.end = span.end,
            Some(_) => {}
        }
    }

    #[inline]
    fn comment(&mut self, _node_id: NodeId, _span: Span) {}

    #[inline]
    fn processing_instruction(&mut self, _node_id: NodeId, _target: Span, _content: Option<Span>) {}

    fn top_level_text(&self, node: Node) -> Span {
        let (first, span) = self
            .top_level_text
            .expect("No text node under the document node");
        debug_assert_eq!(first, node.get());
        span
    }

    fn second_top_level_element(&self, node: Node) -> Span {
        let (second, span) = self
            .second_top_level_element
            .expect("No second element under the document node");
        debug_assert_eq!(second, node.get());
        span
    }

    fn unclosed_element(&self, node: Node) -> Span {
        let (innermost, span) = *self.open_elements.last().expect("No open element");
        debug_assert_eq!(innermost, node.get());
        span
    }
}

/// ## Parsing
impl Xot {
    /// Parse a string containing XML into a document node. Retain span information.
    ///
    /// This parses the XML source into a Xot tree, and also returns
    /// [`SpanInfo`](`crate::SpanInfo`) which describes where nodes in the
    /// tree are located in the source text.
    pub fn parse_with_span_info(&mut self, xml: &str) -> Result<(Node, SpanInfo), ParseError> {
        let mut span_info = SpanInfo::new();
        let document_node = self.parse_document(xml, &mut span_info)?;
        Ok((document_node, span_info))
    }

    /// Parse `xml` as a document, with the spans in `recorder`.
    fn parse_document<R: SpanRecorder>(
        &mut self,
        xml: &str,
        recorder: &mut R,
    ) -> Result<Node, ParseError> {
        let tokenizer = Tokenizer::from(xml);
        self.parse_tokens_as_document(tokenizer, xml, recorder, MutableSink::default())
    }

    /// Parse the tokens of `xml` into a document node in `sink`, and check
    /// that it is a well-formed document: no element is left open, and the
    /// document node has one element and no text.
    ///
    /// The tokenizer of a document does not give text, or a second element,
    /// outside the document element, but stops with an error first; the
    /// tests also give this function the tokens of a fragment.
    fn parse_tokens_as_document<R: SpanRecorder, S: TreeSink>(
        &mut self,
        tokenizer: Tokenizer<'_>,
        xml: &str,
        recorder: &mut R,
        sink: S,
    ) -> Result<S::Done, ParseError> {
        self.parse_tokens_as_document_with(tokenizer, xml, recorder, sink, KeepText)
    }

    /// [`Xot::parse_tokens_as_document`], with `filter` on the text.
    fn parse_tokens_as_document_with<R: SpanRecorder, S: TreeSink, W: TextFilter>(
        &mut self,
        tokenizer: Tokenizer<'_>,
        xml: &str,
        recorder: &mut R,
        sink: S,
        filter: W,
    ) -> Result<S::Done, ParseError> {
        let builder = self._parse(tokenizer, xml, recorder, sink, filter)?;
        if let Err(error) = builder.check_document(xml, recorder) {
            builder.abandon(self);
            return Err(error);
        }
        Ok(builder.complete(self))
    }

    /// Parse a string containing an XML fragment into a document node.
    ///
    /// This is similar to [`Xot::parse``], but it relaxes the well-formedness
    /// requirements. Specifically, it allows text nodes at the top level, and
    /// does not require a document element, and allows multiple elements. In
    /// short, a fragment behaves like an element (without name, attributes or
    /// namespace definitions).
    ///
    /// This is to support
    /// <https://www.w3.org/TR/xpath-datamodel/#DocumentNode> which is more
    /// permissive than standard XML.
    ///
    /// This parses the XML source into a Xot tree, and also returns
    /// [`SpanInfo`](`crate::SpanInfo`) which describes where nodes in the
    /// tree are located in the source text.
    pub fn parse_fragment_with_span_info(
        &mut self,
        xml: &str,
    ) -> Result<(Node, SpanInfo), ParseError> {
        let mut span_info = SpanInfo::new();
        let document_node =
            self.parse_fragment_document(xml, &mut span_info, MutableSink::default())?;
        Ok((document_node, span_info))
    }

    /// Parse `xml` as a fragment into `sink`, with the spans in `recorder`.
    fn parse_fragment_document<R: SpanRecorder, S: TreeSink>(
        &mut self,
        xml: &str,
        recorder: &mut R,
        sink: S,
    ) -> Result<S::Done, ParseError> {
        self.parse_fragment_document_with(xml, recorder, sink, KeepText)
    }

    /// [`Xot::parse_fragment_document`], with `filter` on the text.
    fn parse_fragment_document_with<R: SpanRecorder, S: TreeSink, W: TextFilter>(
        &mut self,
        xml: &str,
        recorder: &mut R,
        sink: S,
        filter: W,
    ) -> Result<S::Done, ParseError> {
        let tokenizer = Tokenizer::from_fragment(xml, 0..xml.len());
        let builder = self._parse(tokenizer, xml, recorder, sink, filter)?;
        if !builder.is_current_node_document() {
            let current_node = Node::new(builder.current_node_id);
            // the top level node's span is the problem
            let error = ParseError::UnclosedTag(recorder.unclosed_element(current_node));
            builder.abandon(self);
            return Err(error);
        }
        Ok(builder.complete(self))
    }

    /// Keep the tree of `document_node`, which a parse just made and checked,
    /// if `fresh`, which `Arena::fresh_start` gave right before the parse
    /// made the document node, says
    /// that its nodes took new slots one after another, right after the kept
    /// trees (see [`Xot::parsed_tree`]).
    #[inline]
    fn keep_parsed(&mut self, fresh: Option<std::num::NonZeroU32>, document_node: Node) {
        if let Some(first) = fresh {
            debug_assert_eq!(first.get(), document_node.get().index1());
            debug_assert!(matches!(self.value(document_node), Value::Document));
            self.arena.keep_parsed(first);
        }
    }

    /// Parse the tokens of `xml`, which the tokenizer reads, into `sink`,
    /// and tell `recorder` the spans of the nodes made. If the parse fails,
    /// the sink abandons what it made.
    fn _parse<'a, R: SpanRecorder, S: TreeSink, W: TextFilter>(
        &mut self,
        tokenizer: Tokenizer<'a>,
        xml: &str,
        recorder: &mut R,
        sink: S,
        filter: W,
    ) -> Result<DocumentBuilder<'a, S, W>, ParseError> {
        let mut builder = DocumentBuilder::new(self, sink, filter);
        match self.parse_tokens(&mut builder, tokenizer, xml, recorder) {
            Ok(()) => Ok(builder),
            Err(error) => {
                builder.abandon(self);
                Err(error)
            }
        }
    }

    /// Give the tokens of `xml`, which the tokenizer reads, to `builder`,
    /// and tell `recorder` the spans of the nodes made.
    fn parse_tokens<'a, R: SpanRecorder, S: TreeSink, W: TextFilter>(
        &mut self,
        builder: &mut DocumentBuilder<'a, S, W>,
        mut tokenizer: Tokenizer<'a>,
        xml: &str,
        recorder: &mut R,
    ) -> Result<(), ParseError> {
        use Token::*;

        let mut position;
        loop {
            // getting the position unconditionally is required to get
            // the right one for the error handling, which is a bit unfortunate
            // https://github.com/RazrFalcon/xmlparser/issues/30
            position = tokenizer.stream().pos();
            if let Some(token) = tokenizer.next() {
                let token = match token {
                    Ok(token) => token,
                    Err(e) => return Err(tokenizer_error(e, position)),
                };
                match token {
                    Attribute {
                        prefix,
                        local,
                        value,
                        span: _,
                    } => {
                        // only `xmlns` and `xmlns:NCName` declare namespaces
                        // (https://www.w3.org/TR/xml-names/#ns-decl);
                        // `p:xmlns` is an attribute like any other
                        if prefix.as_str() == "xmlns"
                            || (prefix.is_empty() && local.as_str() == "xmlns")
                        {
                            builder.prefix(prefix, local, value, self)?;
                        } else {
                            builder.attribute(prefix, local, value)?;
                        }
                    }
                    Text { text } if W::STRIPS => {
                        if let Some((node_id, span)) = builder.stripped_text(text, self)? {
                            recorder.text(node_id, span);
                        }
                    }
                    Text { text } => {
                        let node_id = builder.text(text, self)?;
                        recorder.text(node_id, text.into());
                    }
                    Cdata { text, span: _ } if W::STRIPS => {
                        if let Some((node_id, span)) = builder.stripped_cdata_text(text, self)? {
                            recorder.text(node_id, span);
                        }
                    }
                    Cdata { text, span: _ } => {
                        let node_id = builder.cdata_text(text.as_str(), self)?;
                        recorder.text(node_id, text.into());
                    }
                    ElementStart {
                        prefix,
                        local,
                        span: _,
                    } => {
                        builder.element(prefix, local);
                    }

                    ElementEnd {
                        end,
                        span: end_span,
                    } => {
                        use self::ElementEnd::*;

                        match end {
                            Open => {
                                let (node_id, span) = builder.open_element(self)?;
                                record_element_start(
                                    recorder,
                                    node_id,
                                    span,
                                    &builder.attribute_spans,
                                );
                            }
                            Close(prefix, local) => {
                                let node_id = builder.close_element(prefix, local, self)?;
                                recorder.element_end(node_id, end_span.into());
                            }
                            Empty => {
                                let (node_id, span) = builder.open_element(self)?;
                                record_element_start(
                                    recorder,
                                    node_id,
                                    span,
                                    &builder.attribute_spans,
                                );
                                let node_id = builder.close_current(self);
                                recorder.element_end(node_id, end_span.into());
                            }
                        }
                    }
                    Comment { text, span: _ } => {
                        let node_id = builder.comment(text.as_str(), self)?;
                        recorder.comment(node_id, text.into());
                    }
                    ProcessingInstruction {
                        target,
                        content,
                        span: _,
                    } => {
                        // `xml` in any case is not a target
                        // (https://www.w3.org/TR/xml/#sec-pi); only the XML
                        // declaration has it there
                        if target.as_str().eq_ignore_ascii_case("xml") {
                            return Err(ParseError::InvalidPiTarget(
                                target.to_string(),
                                target.into(),
                            ));
                        }
                        let node_id = builder.processing_instruction(
                            target.as_str(),
                            content.map(|s| s.as_str()),
                            self,
                        )?;
                        recorder.processing_instruction(
                            node_id,
                            target.into(),
                            content.map(Span::from),
                        );
                    }
                    Declaration { version, .. } => {
                        if version.as_str() != "1.0" {
                            return Err(ParseError::UnsupportedVersion(
                                version.to_string(),
                                version.into(),
                            ));
                        }
                    }
                    // a document type declaration is ignored: nothing
                    // external is read, and its declarations are not
                    // applied, but the parser keeps what it needs to reject
                    // a document that depends on them (see `dtd::scan`)
                    EmptyDtd { external_id, .. } => {
                        check_external_id(&external_id, xml)?;
                        if external_id.is_some() {
                            builder.dtd = Some(Box::new(Dtd::new(Default::default(), true)));
                        }
                    }
                    DtdStart {
                        external_id, span, ..
                    } => {
                        check_external_id(&external_id, xml)?;
                        let text = tokenizer.stream().span().as_str();
                        let subset = dtd::scan(text, span.end(), xml)?;
                        builder.dtd = Some(Box::new(Dtd::new(subset, external_id.is_some())));
                        skip_internal_subset(&mut tokenizer, span, xml)?;
                    }
                    DtdEnd { span, .. } => {
                        return Err(ParseError::DtdUnsupported(span.into()));
                    }
                    EntityDeclaration { span, .. } => {
                        return Err(ParseError::DtdUnsupported(span.into()));
                    }
                }
            } else {
                return Ok(());
            }
        }
    }

    /// Parse a string containing XML into a document node.
    ///
    /// Even though the encoding in the XML declaration may indicate otherwise,
    /// the string is interpreted as a Rust string, i.e. UTF-8. If you need to
    /// decode the string first, use [`Xot::parse_bytes`].
    ///
    /// The returned node is the document node of the
    /// parsed XML document.
    ///
    /// To know where the nodes are in `xml`, use
    /// [`Xot::parse_with_span_info`].
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let document = xot.parse("<hello/>")?;
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn parse(&mut self, xml: &str) -> Result<Node, ParseError> {
        self.parse_document(xml, &mut ErrorSpans::default())
    }

    /// Parse a string containing an XML fragment into a document node.
    ///
    /// This is similar to [`Xot::parse``], but it relaxes the well-formedness
    /// requirements. Specifically, it allows text nodes at the top level, and
    /// does not require a document element, and allows multiple elements. In
    /// short, a fragment behaves like an element (without name, attributes or
    /// namespace definitions).
    ///
    /// This is to support
    /// <https://www.w3.org/TR/xpath-datamodel/#DocumentNode> which is more
    /// permissive than standard XML.
    ///
    /// To know where the nodes are in `xml`, use
    /// [`Xot::parse_fragment_with_span_info`].
    pub fn parse_fragment(&mut self, xml: &str) -> Result<Node, ParseError> {
        self.parse_fragment_document(xml, &mut ErrorSpans::default(), MutableSink::default())
    }

    /// Parse bytes containing XML into a node.
    ///
    /// A document in UTF-8 is parsed from the bytes themselves, without a
    /// copy; a document in another encoding is decoded into a Rust string
    /// (UTF-8) first, then this string is parsed.
    ///
    /// The encoding follows the rules of the XML specification: a byte
    /// order mark decides it; without one, the encoding declaration in the XML
    /// declaration does; without either, the document is UTF-8. If the
    /// encoding declaration names an encoding that is not known, or the
    /// document is in an encoding that cannot be decoded, such as UTF-32, you
    /// get [`ParseError::UnsupportedEncoding`]. A byte sequence that is not
    /// valid in the encoding is a fatal error, as the XML specification
    /// requires: you get [`ParseError::InvalidByteSequence`], with the byte
    /// offsets of the sequence.
    ///
    /// An encoding declaration has to match the byte order mark, and the way
    /// the first characters are written in bytes, or you get
    /// [`ParseError::EncodingConflict`]: a UTF-8 byte order mark goes only
    /// with a declaration of UTF-8, and a UTF-16 one with UTF-16, or another
    /// name of UTF-16 such as UCS-2, or the UTF-16LE or UTF-16BE of its byte
    /// order; a document in UTF-16 without a byte order mark has to declare
    /// it.
    ///
    /// The spans of these errors are byte offsets in `bytes`, byte order mark
    /// included. The spans of the errors in the decoded text are byte offsets
    /// in that text.
    ///
    /// Encoding names are those of the WHATWG Encoding Standard, ignoring
    /// case, except for the names that IANA registers for US-ASCII,
    /// ISO-8859-1, ISO-8859-9 and TIS-620 (ISO-8859-11), apart from those with
    /// `:` such as ISO_8859-1:1987, which an encoding declaration cannot have:
    /// US-ASCII, iso-ir-6, ANSI_X3.4-1968, ANSI_X3.4-1986, ISO646-US, us,
    /// IBM367, cp367 and csASCII, as well as ASCII; ISO-8859-1, ISO_8859-1,
    /// iso-ir-100, latin1, l1, IBM819, CP819 and csISOLatin1; ISO-8859-9,
    /// ISO_8859-9, iso-ir-148, latin5, l5 and csISOLatin5; TIS-620, csTIS620
    /// and ISO-8859-11. They stand for these encodings, not for windows-1252,
    /// windows-1254 and windows-874: in US-ASCII a byte of 0x80 or more is not
    /// valid, and in the others the bytes 0x80 to 0x9F are the control
    /// characters U+0080 to U+009F.
    ///
    /// If you already have a Rust string, use [`Xot::parse`].
    ///
    /// The returned node is the document node of the parsed XML document.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let document = xot.parse_bytes(b"<hello/>")?;
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    ///
    /// let document = xot.parse_bytes(b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><p>\xe9</p>").unwrap();
    ///
    /// let doc_el = xot.document_element(document)?;
    /// let txt_value = xot.text_content_str(doc_el).unwrap();
    /// assert_eq!(txt_value, "é");
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn parse_bytes(&mut self, bytes: &[u8]) -> Result<Node, ParseError> {
        let xml = decode(bytes)?;
        self.parse(&xml)
    }

    /// What this `Xot` did with compact trees so far.
    ///
    /// ```rust
    /// let mut xot = xot::Xot::new();
    /// let document = xot.parse_compact("<p/>").unwrap();
    /// assert_eq!(xot.compact_stats().trees, 1);
    /// xot.remove(document).unwrap();
    /// assert_eq!(xot.compact_stats().trees, 0);
    /// assert_eq!(xot.compact_stats().fallbacks, 0);
    /// ```
    pub fn compact_stats(&self) -> CompactStats {
        let registry = self.arena.compact();
        CompactStats {
            trees: registry.trees(),
            slots: registry.slots(),
            fallbacks: registry.fallbacks(),
        }
    }

    /// Parse a string containing XML into a document node of a compact tree.
    ///
    /// The result reads as the result of [`Xot::parse`] does, and the same
    /// documents fail with the same errors, but the tree is read-only and
    /// takes much less memory and time to make. See [`ParseOptions`].
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let document = xot.parse_compact("<hello>world</hello>")?;
    /// assert!(xot.is_compact(document));
    ///
    /// let hello = xot.first_child(document).unwrap();
    /// let world = xot.first_child(hello).unwrap();
    /// assert!(xot.next_sibling(world).is_none());
    ///
    /// // to change it, make a copy
    /// let text = xot.new_text("!");
    /// assert!(matches!(xot.append(hello, text), Err(xot::Error::ReadOnly(_))));
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn parse_compact(&mut self, xml: &str) -> Result<Node, ParseError> {
        self.parse_with_options(xml, ParseOptions::new().compact(true))
    }

    /// Parse a string containing XML as `options` says: as a document or as a
    /// fragment (see [`Xot::parse_fragment`]), into a mutable or a compact
    /// tree.
    ///
    /// ```rust
    /// use xot::{ParseOptions, Xot};
    ///
    /// let mut xot = Xot::new();
    /// let options = ParseOptions::new().compact(true).fragment(true);
    /// let document = xot.parse_with_options("one<b/>two", options)?;
    /// assert!(xot.is_compact(document));
    /// assert_eq!(xot.children(document).count(), 3);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn parse_with_options(
        &mut self,
        xml: &str,
        options: ParseOptions,
    ) -> Result<Node, ParseError> {
        if !options.compact {
            return if options.fragment {
                self.parse_fragment(xml)
            } else {
                self.parse(xml)
            };
        }
        // a document that a compact tree has no room for parses mutable
        if self.arena.compact().has_room() {
            let mut spans = ErrorSpans::default();
            let sink = CompactSink::new();
            let compact = if options.fragment {
                self.parse_fragment_document(xml, &mut spans, sink)?
            } else {
                self.parse_tokens_as_document(Tokenizer::from(xml), xml, &mut spans, sink)?
            };
            if let Some(document) = compact {
                return Ok(document);
            }
        }
        self.arena.compact_mut().count_fallback();
        self.parse_with_options(xml, options.compact(false))
    }

    /// Parse bytes containing XML as `options` says. They are decoded as
    /// [`Xot::parse_bytes`] decodes them, and then parsed as
    /// [`Xot::parse_with_options`] parses a string.
    ///
    /// ```rust
    /// use xot::{ParseOptions, Xot};
    ///
    /// let mut xot = Xot::new();
    /// let options = ParseOptions::new().compact(true);
    /// let document = xot.parse_bytes_with_options(b"<hello/>", options)?;
    /// assert!(xot.is_compact(document));
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn parse_bytes_with_options(
        &mut self,
        bytes: &[u8],
        options: ParseOptions,
    ) -> Result<Node, ParseError> {
        let xml = decode(bytes)?;
        self.parse_with_options(&xml, options)
    }

    /// Parse a string containing XML as [`Xot::parse_with_options`] does, but
    /// leave out the text nodes of whitespace only that `stripping` names
    /// (see [`WhitespaceStripping`]). The tree is the one that
    /// [`Xot::parse_with_options`] makes, without those nodes; a document
    /// gives an error where it does, the same error.
    ///
    /// ```rust
    /// use xot::{ParseOptions, WhitespaceStripping, Xot};
    ///
    /// struct List;
    ///
    /// impl WhitespaceStripping for List {
    ///     fn strips(&self, _namespace: &str, local_name: &str) -> bool {
    ///         local_name == "list"
    ///     }
    /// }
    ///
    /// let mut xot = Xot::new();
    /// let xml = "<list>\n  <item> one </item>\n</list>";
    /// let options = ParseOptions::new().compact(true);
    /// let document = xot.parse_with_stripping(xml, options, &List)?;
    /// assert!(xot.is_compact(document));
    /// assert_eq!(xot.to_string(document)?, "<list><item> one </item></list>");
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn parse_with_stripping(
        &mut self,
        xml: &str,
        options: ParseOptions,
        stripping: &dyn WhitespaceStripping,
    ) -> Result<Node, ParseError> {
        // a document that a compact tree has no room for parses mutable
        if options.compact {
            if self.arena.compact().has_room() {
                let mut spans = ErrorSpans::default();
                let sink = CompactSink::new();
                let filter = StripText::new(stripping, options.fragment);
                let compact = if options.fragment {
                    self.parse_fragment_document_with(xml, &mut spans, sink, filter)?
                } else {
                    let tokenizer = Tokenizer::from(xml);
                    self.parse_tokens_as_document_with(tokenizer, xml, &mut spans, sink, filter)?
                };
                if let Some(document) = compact {
                    return Ok(document);
                }
            }
            self.arena.compact_mut().count_fallback();
        }
        let mut spans = ErrorSpans::default();
        let sink = MutableSink::default();
        let filter = StripText::new(stripping, options.fragment);
        if options.fragment {
            self.parse_fragment_document_with(xml, &mut spans, sink, filter)
        } else {
            let tokenizer = Tokenizer::from(xml);
            self.parse_tokens_as_document_with(tokenizer, xml, &mut spans, sink, filter)
        }
    }

    /// Copy the tree of `document`, a document node, into a new tree of the
    /// form that `options` asks for, mutable or compact, and leave out the
    /// text nodes of whitespace only that `stripping` names, as
    /// [`Xot::parse_with_stripping`] does: the copy is the tree that it makes
    /// from the serialization of `document`. `document` can be of either
    /// form, and is not changed. Text nodes next to each other in `document`
    /// become one. `options.fragment` says whether the document node of the
    /// copy is the root of a fragment, which asks
    /// [`WhitespaceStripping::strips_fragment_root`]. A copy that a compact
    /// tree has no room for is mutable, as a parse is.
    ///
    /// You get [`Error::NotDocument`](crate::Error::NotDocument) if `document`
    /// is not a document node.
    ///
    /// ```rust
    /// use xot::{ParseOptions, WhitespaceStripping, Xot};
    ///
    /// struct All;
    ///
    /// impl WhitespaceStripping for All {
    ///     fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
    ///         true
    ///     }
    /// }
    ///
    /// let mut xot = Xot::new();
    /// let document = xot.parse("<a>\n  <b> x </b>\n</a>")?;
    /// let options = ParseOptions::new().compact(true);
    /// let copy = xot.copy_with_stripping(document, options, &All)?;
    /// assert!(xot.is_compact(copy));
    /// assert_eq!(xot.to_string(copy)?, "<a><b> x </b></a>");
    /// assert_eq!(xot.to_string(document)?, "<a>\n  <b> x </b>\n</a>");
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn copy_with_stripping(
        &mut self,
        document: Node,
        options: ParseOptions,
        stripping: &dyn WhitespaceStripping,
    ) -> Result<Node, crate::Error> {
        if !matches!(self.view(document), crate::NodeView::Document) {
            return Err(crate::Error::NotDocument(document));
        }
        if options.compact {
            if self.arena.compact().has_room() {
                let filter = StripText::new(stripping, options.fragment);
                if let Some(copy) = self.copy_into(document, CompactSink::new(), filter) {
                    return Ok(copy);
                }
            }
            self.arena.compact_mut().count_fallback();
        }
        let filter = StripText::new(stripping, options.fragment);
        Ok(self.copy_into(document, MutableSink::default(), filter))
    }

    /// Parse bytes containing XML as [`Xot::parse_with_stripping`] parses a
    /// string, after decoding them as [`Xot::parse_bytes`] does.
    pub fn parse_bytes_with_stripping(
        &mut self,
        bytes: &[u8],
        options: ParseOptions,
        stripping: &dyn WhitespaceStripping,
    ) -> Result<Node, ParseError> {
        let xml = decode(bytes)?;
        self.parse_with_stripping(&xml, options, stripping)
    }
}

/// How [`Xot::parse_with_options`] and [`Xot::parse_bytes_with_options`] parse.
///
/// By default they parse as [`Xot::parse`] does: a document, into a mutable
/// tree.
///
/// # Compact trees
///
/// With [`ParseOptions::compact`] the nodes go into a compact tree: a record
/// of 16 bytes for each node in document order, and the text in one place. It
/// takes about a third of the memory of a mutable tree, and less time to make.
/// Every read and walk of a `Xot` gives the same for it as for a mutable
/// parse of the same text, and a parse fails where the other fails, with the
/// same error. These are the differences:
///
/// - A compact tree is read-only. A change that returns a `Result` gives
///   [`Error::ReadOnly`](crate::Error::ReadOnly). A change without a `Result`
///   panics, as its documentation says. To change a document, change its copy:
///   [`Xot::clone_node`] of a compact node makes a mutable tree with new nodes,
///   which never equal those of the source.
/// - [`Xot::remove`] of the document node drops the whole tree and its memory
///   at once. Removing any other node of the tree gives the read-only error.
/// - After that, [`Xot::is_removed`] of a handle of the tree is true and any
///   other read of it panics, with the message "a node of a removed compact
///   tree". So do `Xot::remove`, the changes without a `Result` and the `_mut`
///   accessors; the other changes with a `Result` give the read-only error, as
///   for a node of a live compact tree.
///   A removal does not add to [`Xot::dropped_parsed_trees`].
/// - [`Xot::parsed_tree`] gives every node of a compact tree its tree, as long
///   as the tree is there.
/// - A read through a `Xot` costs a little more than in a mutable tree, as it
///   makes one call more; a few take as many steps as the tree is deep there,
///   such as [`Xot::previous_sibling`] and [`Xot::last_child`]. Walks over many
///   nodes that read each of them go faster through
///   [`CompactReader`](crate::CompactReader), which is also faster than a walk
///   through a mutable tree. The string value, the copy and the serialization
///   of a node go that way by themselves.
/// - A handle prints and hashes differently from that of a mutable tree.
///
/// A compact tree has at most 2^29 nodes, and a `Xot` holds at most 2^20 live
/// compact trees and about 2^32 over its life. A document beyond any of these
/// parses into a mutable tree; [`Xot::compact_stats`] counts how often, and
/// [`Xot::is_compact`] tells for each result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParseOptions {
    compact: bool,
    fragment: bool,
}

/// What a `Xot` did with compact trees, as [`Xot::compact_stats`] tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompactStats {
    /// The live compact trees.
    pub trees: usize,
    /// The slots of the registry of compact trees. A removed tree frees its
    /// slot for the next tree; a slot retires after 4,095 trees, so this grows
    /// with the number of trees that were parsed by one in 4,095.
    pub slots: usize,
    /// The documents that were asked for as compact trees and parsed into
    /// mutable trees, as they did not fit: see [`ParseOptions`].
    pub fallbacks: u64,
}

impl ParseOptions {
    /// Parse a document into a mutable tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether to parse into a compact tree, which is read-only.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Whether to parse a fragment instead of a document, as
    /// [`Xot::parse_fragment`] does.
    pub fn fragment(mut self, fragment: bool) -> Self {
        self.fragment = fragment;
        self
    }
}

/// Read the tokens of the internal subset of a document type declaration,
/// which starts with the tokenizer's `DtdStart` token `start`, up to its
/// end. Its entity declarations, comments and processing instructions are
/// not part of the document.
fn skip_internal_subset(
    tokenizer: &mut Tokenizer<'_>,
    start: StrSpan<'_>,
    xml: &str,
) -> Result<(), ParseError> {
    loop {
        let position = tokenizer.stream().pos();
        match tokenizer.next() {
            Some(Ok(Token::DtdEnd { .. })) => return Ok(()),
            Some(Ok(Token::EntityDeclaration {
                definition: EntityDefinition::ExternalId(ExternalId::Public(public_id, _)),
                ..
            })) => dtd::check_public_id(
                public_id.as_str(),
                public_id.start(),
                xml,
                xmlparser::Error::InvalidEntity,
            )?,
            Some(Ok(Token::EntityDeclaration { .. } | Token::Comment { .. })) => {}
            Some(Ok(Token::ProcessingInstruction { target, .. })) => {
                // as in the document (https://www.w3.org/TR/xml/#sec-pi)
                if target.as_str().eq_ignore_ascii_case("xml") {
                    return Err(ParseError::InvalidPiTarget(
                        target.to_string(),
                        target.into(),
                    ));
                }
            }
            Some(Err(e)) => return Err(tokenizer_error(e, position)),
            // the tokenizer gives nothing else in an internal subset, and
            // ends without an error if the internal subset is not closed
            Some(Ok(_)) | None => return Err(ParseError::DtdUnsupported(start.into())),
        }
    }
}

/// The public identifier of the external identifier of a document type
/// declaration must have only `PubidChar`s, which the tokenizer does not
/// check.
fn check_external_id(external_id: &Option<ExternalId<'_>>, xml: &str) -> Result<(), ParseError> {
    match external_id {
        Some(ExternalId::Public(public_id, _)) => dtd::check_public_id(
            public_id.as_str(),
            public_id.start(),
            xml,
            xmlparser::Error::InvalidDoctype,
        ),
        _ => Ok(()),
    }
}

/// The error for `error`, which the tokenizer gave when it read from the
/// byte index `position` of the text.
#[cold]
fn tokenizer_error(error: xmlparser::Error, position: usize) -> ParseError {
    ParseError::XmlParser(error, position)
}

/// Tell `recorder` the span of the name of the element `node_id`, which was
/// just opened, and the spans of its attributes.
fn record_element_start<R: SpanRecorder>(
    recorder: &mut R,
    node_id: NodeId,
    span: Span,
    attribute_spans: &[(NameId, Span, Span)],
) {
    recorder.element_start(node_id, span);
    for &(name_id, name_span, value_span) in attribute_spans {
        recorder.attribute(node_id, name_id, name_span, value_span);
    }
}

/// Whether Namespaces in XML 1.0 allows a declaration of `prefix`, or of the
/// default namespace if it is empty, for `namespace`
/// (https://www.w3.org/TR/xml-names/#xmlReserved): the prefix `xmlns` cannot
/// be declared; the prefix `xml` can only be bound to its own namespace, and
/// no other prefix, nor the default namespace, to that namespace or to the
/// namespace of `xmlns`; and only the default namespace can be undeclared
/// (https://www.w3.org/TR/xml-names/#nsc-NoPrefixUndecl).
pub(crate) fn is_allowed_declaration(prefix: &str, namespace: &str) -> bool {
    match prefix {
        "xmlns" => false,
        "xml" => namespace == XML_NAMESPACE,
        _ => {
            namespace != XML_NAMESPACE
                && namespace != XMLNS_NAMESPACE
                && (prefix.is_empty() || !namespace.is_empty())
        }
    }
}

fn normalize_xml_id(value: &str) -> String {
    // strip both leading and trailing space characters
    let value = value.strip_prefix(' ').unwrap_or(value);
    let value = value.strip_suffix(' ').unwrap_or(value);
    // now take any repeated sequences of the space character ' ' and normalize
    // it to a single space character
    let mut result = String::with_capacity(value.len());
    let mut last_char_space = false;

    for c in value.chars() {
        if c == ' ' {
            if !last_char_space {
                result.push(c);
                last_char_space = true;
            }
        } else {
            result.push(c);
            last_char_space = false;
        }
    }
    result
}

#[cfg(test)]
mod next_name_tests;
#[cfg(test)]
mod tests;
