use crate::arena::{self, NodeEdge as ArenaNodeEdge};
use crate::compact;
use crate::unpretty::remove_insignificant_whitespace;
use crate::xotdata::{Node, Xot};
use crate::{xmlname, MutableAttributes, MutableNamespaces, NamespaceId, PrefixId};

use crate::error::Error;
use crate::id::NameId;
use crate::nodemap::key_bit;
use crate::xmlvalue::{Value, ValueCategory, ValueType};

/// ## Manipulation
///
/// These methods maintain a well-formed XML structure:
/// - There is only one document element under the document node which cannot
///   be removed.
/// - The only other nodes that can exist directly under the document node are
///   comments and processing instructions.
/// - You cannot add a node to a node that is not an element or the document
///   node.
///
/// Note that you can use these manipulation methods to move nodes between
/// trees -- if you append a node that's in another tree, that node is first
/// detached from the other tree before it's inserted into the new location.
///
/// If text consolidation is enabled (the default), then also ensures that text
/// nodes are consolidated: two text nodes never appear consecutively. If you
/// add a text node after or before another text node, the text is appended to
/// the existing text node, and the added text node is removed. This also
/// happens if you remove a node causing two text nodes to be adjacent; the
/// second text node is removed.
///
/// During parsing it's also guaranteed that text and CDATA content that is
/// adjacent is consolidated into a single node.
///
/// You can disable and enable text consolidation using
/// [`Xot::set_text_consolidation`].
///
/// A [compact tree](crate::ParseOptions#compact-trees) is read-only. Each of
/// these methods that returns a `Result` gives
/// [`Error::ReadOnly`](crate::Error::ReadOnly) for one of its nodes, and each
/// of them without a `Result` panics for it, with the message "a node of a
/// compact tree cannot be changed". So does each `_mut` accessor. The only
/// change of a compact tree is [`Xot::remove`] of its document node. After
/// that, `Xot::remove` of a node of the removed tree, each method without a
/// `Result` and each `_mut` accessor panic for it with the message "a node of
/// a removed compact tree", as a read of it does. The other methods with a
/// `Result` still give the read-only error for it: they only test whether a
/// node is one of a compact tree, so that a change of a mutable tree costs
/// nothing more.
///
/// Text node consolidation example:
/// ```rust
/// use xot::Xot;
///
/// let mut xot = Xot::new();
/// let root = xot.parse(r#"<doc>First<s/>Second</doc>"#)?;
///
/// let doc_el = xot.document_element(root).unwrap();
/// let children = xot.children(doc_el).collect::<Vec<_>>();
/// let first = children[0];
/// let s = children[1];
/// let second = children[2];
///
/// // Now we remove s from the document
/// xot.remove(s)?;
///
/// // The text nodes are now adjacent, so the second text node is removed
/// // and merged with the first text node.
///
/// let children = xot.children(doc_el).collect::<Vec<_>>();
/// assert_eq!(children.len(), 1);
/// assert_eq!(xot.text_str(children[0]).unwrap(), "FirstSecond");
///
/// # Ok::<(), xot::Error>(())
/// ```
impl Xot {
    /// The read-only error if `node` is a node of a compact tree. Each change
    /// with a `Result` makes this test once when it starts.
    ///
    /// It does not look for the tree: a node of a removed compact tree gets
    /// the read-only error too. A look, even out of line, makes the changes
    /// of mutable trees that inline this test run more instructions.
    #[inline(always)]
    pub(crate) fn check_changeable(&self, node: Node) -> Result<(), Error> {
        if node.get().is_compact() {
            return Err(Error::ReadOnly(node));
        }
        Ok(())
    }

    /// The panic of a change without a `Result` if `node` is a node of a
    /// compact tree; the panic of a read if its tree was removed.
    #[inline(always)]
    pub(crate) fn assert_changeable(&self, node: Node) {
        let node_id = node.get();
        if node_id.is_compact() {
            compact::read_only_arm(self.arena.compact(), node_id.generation());
        }
    }

    /// Append a child to the end of the children of the given parent.
    ///
    /// It is now the new last node of the parent.
    ///
    /// Append returns an error if you place a node in a location that is not
    /// allowed, such appending a node to a text node, or appending a new
    /// element to the root (there can be only one document element).
    ///
    /// See also the convenience methods [`Xot::append_element`],
    /// [`Xot::append_text`], [`Xot::append_comment`] and
    /// [`Xot::append_processing_instruction`].
    ///
    /// ```rust
    ///
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    ///
    /// let root = xot.parse(r#"<doc><p>Example</p></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    ///
    /// let p_name = xot.add_name("p");
    /// let p_el = xot.new_element(p_name);
    /// xot.append(doc_el, p_el)?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc><p>Example</p><p/></doc>"#);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn append(&mut self, parent: Node, child: Node) -> Result<(), Error> {
        self.check_changeable(parent)?;
        self.check_changeable(child)?;
        self.add_structure_check(Some(parent), child)?;
        self.remove_consolidate_text_nodes(self.previous_sibling(child), self.next_sibling(child));
        if self.add_consolidate_text_nodes(child, self.last_child(parent), None) {
            return Ok(());
        }
        self.arena.checked_append(parent.get(), child.get())?;
        Ok(())
    }

    /// Append namespace node to parent node.
    ///
    /// If the namespace prefix already exists, instead of appending the node,
    /// updates the existing node.
    ///
    /// Returns the node that was inserted, or if an existing node was updated,
    /// this node.
    ///
    /// Note that an easier way to add namespace prefixes is through
    /// [`Xot::namespaces_mut()`]. This method is only useful if you have
    /// independent namespace nodes.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc/>"#)?;
    /// let doc_el = xot.document_element(root)?;
    ///
    /// let prefix = xot.add_prefix("foo");
    /// let namespace = xot.add_namespace("http://example.com");
    /// let namespace2 = xot.add_namespace("http://example.com/2");
    /// let node = xot.new_namespace_node(prefix, namespace);
    /// let added_node = xot.append_namespace_node(doc_el, node)?;
    ///
    /// // since the node didn't yet exist, it's the node we got
    /// assert_eq!(added_node, node);
    ///
    /// assert_eq!(xot.to_string(root).unwrap(), r#"<doc xmlns:foo="http://example.com"/>"#);
    ///
    /// // If we append a node with the same prefix, the existing one is
    /// // updated.
    ///
    /// let new_node = xot.new_namespace_node(prefix, namespace2);
    /// let updated_node = xot.append_namespace_node(doc_el, new_node)?;
    ///
    /// // the updated node is the original not, not the new node
    /// assert_eq!(updated_node, node);
    /// assert_ne!(updated_node, new_node);
    ///
    /// assert_eq!(xot.to_string(root).unwrap(), r#"<doc xmlns:foo="http://example.com/2"/>"#);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn append_namespace_node(&mut self, parent: Node, child: Node) -> Result<Node, Error> {
        self.check_changeable(parent)?;
        self.check_changeable(child)?;
        if !self.is_element(parent) {
            return Err(Error::InvalidOperation(
                "Cannot add namespace node to non-element node".to_string(),
            ));
        }
        if !self.is_namespace_node(child) {
            return Err(Error::InvalidOperation(
                "Cannot add non-namespace node as namespace".to_string(),
            ));
        }

        let mut namespaces = self.namespaces_mut(parent);
        Ok(namespaces.insert_node(child))
    }

    /// Append an [`xmlname::CreateNamespace`]
    ///
    /// This creates a namespace node for the given namespace and prefix, and
    /// then returns this node (or previously updated node).
    ///
    /// ```rust
    /// use xot::{Xot, xmlname};
    ///
    /// let mut xot = Xot::new();
    /// let namespace = xmlname::CreateNamespace::new(&mut xot, "foo", "http://example.com");
    /// let root = xot.parse(r#"<doc/>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// xot.append_namespace(doc_el, &namespace)?;
    ///
    /// assert_eq!(xot.to_string(root).unwrap(), r#"<doc xmlns:foo="http://example.com"/>"#);
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn append_namespace(
        &mut self,
        parent: Node,
        namespace: &xmlname::CreateNamespace,
    ) -> Result<Node, Error> {
        self.check_changeable(parent)?;
        let child = self.new_namespace_node(namespace.prefix_id(), namespace.namespace_id());
        self.append_namespace_node(parent, child)
    }

    /// Append attribute node to parent node.
    ///
    /// If the attribute name already exists, instead of appending the node,
    /// updates the existing node.
    ///
    /// Returns the node that was inserted, or if an existing node was updated,
    /// this node.
    ///
    /// Note that an easier way to add attributes is through
    /// [`Xot::attributes_mut()`]. This method is only useful if you have
    /// independent attribute nodes.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc/>"#)?;
    /// let doc_el = xot.document_element(root)?;
    ///
    /// let foo = xot.add_name("foo");
    ///
    /// let node = xot.new_attribute_node(foo, "FOO".to_string());
    /// let added_node = xot.append_attribute_node(doc_el, node)?;
    ///
    /// // Since the node didn't yet exist, it's the one we get
    /// assert_eq!(added_node, node);
    ///
    /// assert_eq!(xot.to_string(root).unwrap(), r#"<doc foo="FOO"/>"#);
    ///
    /// // If we append a node with the same name, the existing one is
    /// // updated.
    ///
    /// let new_node = xot.new_attribute_node(foo, "FOO2".to_string());
    /// let updated_node = xot.append_attribute_node(doc_el, new_node)?;
    ///
    /// // the updated node is the original not, not the new node
    /// assert_eq!(updated_node, node);
    /// assert_ne!(updated_node, new_node);
    ///
    /// assert_eq!(xot.to_string(root).unwrap(), r#"<doc foo="FOO2"/>"#);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn append_attribute_node(&mut self, parent: Node, child: Node) -> Result<Node, Error> {
        self.check_changeable(parent)?;
        self.check_changeable(child)?;
        if !self.is_element(parent) {
            return Err(Error::InvalidOperation(
                "Cannot add attribute node to non-element node".to_string(),
            ));
        }
        if !self.is_attribute_node(child) {
            return Err(Error::InvalidOperation(
                "Cannot add non-attribute node as attribute".to_string(),
            ));
        }

        let mut attributes = self.attributes_mut(parent);
        Ok(attributes.insert_node(child))
    }

    /// Append any node, including namespace and attribute nodes.
    ///
    /// Namespace and attributes are appended in their respective places, and
    /// normal child nodes are appended in the end.
    ///
    /// Returns the node that was appended or, in case of attributes or
    /// namespaces that already existed, updated.
    pub fn any_append(&mut self, parent: Node, child: Node) -> Result<Node, Error> {
        self.check_changeable(parent)?;
        self.check_changeable(child)?;
        match self.stored_value_type(child) {
            ValueType::Namespace => self.append_namespace_node(parent, child),
            ValueType::Attribute => self.append_attribute_node(parent, child),
            _ => {
                self.append(parent, child)?;
                Ok(child)
            }
        }
    }

    /// Append a text node to a parent node given text.
    ///
    /// ```rust
    ///
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc><p>Example</p></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    ///
    /// xot.append_text(doc_el, "Hello")?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc><p>Example</p>Hello</doc>"#);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn append_text(&mut self, parent: Node, text: &str) -> Result<(), Error> {
        self.check_changeable(parent)?;
        let text_node_id = self.new_text(text);
        self.append(parent, text_node_id)?;
        Ok(())
    }

    /// Append an element node to a parent node given a name.
    ///
    /// Create a name id using [`Xot::add_name`] or [`Xot::add_name_ns`], or
    /// reuse an existing name id using [`Xot::name`], [`Xot::name_ns`].
    ///
    /// Example:
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    ///
    /// let root = xot.parse(r#"<doc></doc>"#)?;
    /// let doc_el = xot.document_element(root).unwrap();
    ///
    /// let name_id = xot.add_name("foo");
    /// xot.append_element(doc_el, name_id)?;
    ///
    /// assert_eq!(xot.to_string(root)?, "<doc><foo/></doc>");
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn append_element(&mut self, parent: Node, name_id: NameId) -> Result<(), Error> {
        self.check_changeable(parent)?;
        let element_node_id = self.new_element(name_id);
        self.append(parent, element_node_id)?;
        Ok(())
    }

    /// Append a comment node to a parent node given comment text.
    pub fn append_comment(&mut self, parent: Node, comment: &str) -> Result<(), Error> {
        self.check_changeable(parent)?;
        let comment_node_id = self.new_comment(comment);
        self.append(parent, comment_node_id)?;
        Ok(())
    }

    /// Append a processing instruction node to a parent node given target and data.
    pub fn append_processing_instruction(
        &mut self,
        parent: Node,
        target: NameId,
        data: Option<&str>,
    ) -> Result<(), Error> {
        self.check_changeable(parent)?;
        let pi_node_id = self.new_processing_instruction(target, data);
        self.append(parent, pi_node_id)?;
        Ok(())
    }

    /// Prepend a child to the beginning of the children of the given parent.
    ///
    /// It is now the new first node of the parent.
    pub fn prepend(&mut self, parent: Node, child: Node) -> Result<(), Error> {
        self.check_changeable(parent)?;
        self.check_changeable(child)?;
        self.add_structure_check(Some(parent), child)?;
        self.remove_consolidate_text_nodes(self.previous_sibling(child), self.next_sibling(child));
        if self.add_consolidate_text_nodes(child, None, self.first_child(parent)) {
            return Ok(());
        }
        // find the child to insert at; this is after the last namespace and attribute node
        let insertion_point = self
            .all_children(parent)
            .take_while(|node| self.value(*node).value_category() != ValueCategory::Normal)
            .last();
        if let Some(insertion_point) = insertion_point {
            self.arena
                .checked_insert_after(insertion_point.get(), child.get())?;
        } else {
            self.arena.checked_prepend(parent.get(), child.get())?;
        }

        Ok(())
    }

    /// Insert a new sibling after a reference node.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc><a/><c/></doc>"#)?;
    ///
    /// let doc_el = xot.document_element(root)?;
    /// let a_el = xot.first_child(doc_el).unwrap();
    ///
    /// let b_name = xot.add_name("b");
    /// let b_el = xot.new_element(b_name);
    ///
    /// xot.insert_after(a_el, b_el)?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc><a/><b/><c/></doc>"#);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn insert_after(&mut self, reference_node: Node, new_sibling: Node) -> Result<(), Error> {
        self.check_changeable(reference_node)?;
        self.check_changeable(new_sibling)?;
        self.add_structure_check(self.parent(reference_node), new_sibling)?;
        self.remove_consolidate_text_nodes(
            self.previous_sibling(new_sibling),
            self.next_sibling(new_sibling),
        );
        if self.add_consolidate_text_nodes(
            new_sibling,
            Some(reference_node),
            self.next_sibling(reference_node),
        ) {
            return Ok(());
        }
        self.arena
            .checked_insert_after(reference_node.get(), new_sibling.get())?;
        Ok(())
    }

    /// Insert a new sibling before a reference node.
    pub fn insert_before(&mut self, reference_node: Node, new_sibling: Node) -> Result<(), Error> {
        self.check_changeable(reference_node)?;
        self.check_changeable(new_sibling)?;
        self.add_structure_check(self.parent(reference_node), new_sibling)?;
        self.remove_consolidate_text_nodes(
            self.previous_sibling(new_sibling),
            self.next_sibling(new_sibling),
        );
        if self.add_consolidate_text_nodes(
            new_sibling,
            self.previous_sibling(reference_node),
            Some(reference_node),
        ) {
            return Ok(());
        }
        self.arena
            .checked_insert_before(reference_node.get(), new_sibling.get())?;
        Ok(())
    }

    /// Detach a node (and its descendants) from the tree.
    ///
    /// It now becomes an unattached tree (without top-level document node).
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc><a><b><c/></b></a></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// let a_el = xot.first_child(doc_el).unwrap();
    ///
    /// xot.detach(a_el)?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc/>"#);
    /// assert_eq!(xot.to_string(a_el)?, r#"<a><b><c/></b></a>"#);
    ///
    /// // a_al still exist; it's not removed like with [`Xot::remove`].
    /// assert!(!xot.is_removed(a_el));
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn detach(&mut self, node: Node) -> Result<(), Error> {
        self.check_changeable(node)?;
        let Some((prev_node, next_node)) = self.normal_siblings(node) else {
            self.arena.detach(node.get());
            return Ok(());
        };
        self.arena.detach(node.get());
        self.remove_consolidate_text_nodes(prev_node, next_node);
        Ok(())
    }

    /// Remove a node (and its descendants) from the tree
    ///
    /// This removes the nodes from Xot. Trying to access or
    /// manipulate a removed node results in a panic. You can verify
    /// that a node is removed by using [`Xot::is_removed`].
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc><a><b><c/></b></a></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// let a_el = xot.first_child(doc_el).unwrap();
    ///
    /// xot.remove(a_el)?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc/>"#);
    ///
    /// // a_al is removed; it's not detached like with [`Xot::detach`].
    /// assert!(xot.is_removed(a_el));
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn remove(&mut self, node: Node) -> Result<(), Error> {
        if node.get().is_compact() {
            return self.remove_compact(node);
        }
        let Some((prev_node, next_node)) = self.normal_siblings(node) else {
            self.arena.remove_subtree(node.get());
            return Ok(());
        };
        self.arena.remove_subtree(node.get());
        self.remove_consolidate_text_nodes(prev_node, next_node);
        Ok(())
    }

    /// Remove the document node of a compact tree: the tree goes, with its
    /// memory. Any other node of the tree stays, with the read-only error.
    ///
    /// Panics if the tree of the node is removed already.
    #[cold]
    #[inline(never)]
    fn remove_compact(&mut self, node: Node) -> Result<(), Error> {
        let node_id = node.get();
        if node_id.index1() != compact::FIRST_INDEX1 {
            compact::check_tree(self.arena.compact(), node_id.generation());
            return Err(Error::ReadOnly(node));
        }
        if !self.arena.compact_mut().remove(node_id.generation()) {
            compact::removed_tree();
        }
        Ok(())
    }

    /// Set the element name of a node.
    ///
    /// If this node is not an element or is in a compact tree, panic.
    pub fn set_element_name(&mut self, node: Node, name_id: NameId) {
        match self.value_mut(node) {
            Value::Element(element) => {
                element.set_name(name_id);
            }
            _ => panic!("Node is not an element, so cannot set element name"),
        }
    }

    /// Mutable namespaces accessor.
    ///
    /// Panics if called on a non-element, or on a node of a compact tree.
    ///
    /// Use this to set namespace prefix declarations on an element. You use a
    /// hashmap-like API:
    ///
    /// ```rust
    /// let mut xot = xot::Xot::new();
    /// let foo_prefix = xot.add_prefix("foo");
    /// let foo_ns = xot.add_namespace("FOO");
    /// let root = xot.parse(r#"<p>Example</p>"#).unwrap();
    /// let p = xot.document_element(root).unwrap();
    /// let mut namespaces = xot.namespaces_mut(p);
    /// namespaces.insert(foo_prefix, foo_ns);
    ///
    /// assert_eq!(xot.to_string(root).unwrap(), r#"<p xmlns:foo="FOO">Example</p>"#);
    /// ```
    pub fn namespaces_mut(&mut self, node: Node) -> MutableNamespaces<'_> {
        self.assert_changeable(node);
        if !self.is_element(node) {
            panic!("Node is not an element, so cannot set namespaces");
        }

        MutableNamespaces::new(self, node)
    }

    /// Set namespace for a prefix on an element.
    ///
    /// Note that if this is invoked on a non-element or on a node of a compact
    /// tree it's going to panic.
    pub fn set_namespace(&mut self, node: Node, prefix: PrefixId, ns: NamespaceId) {
        self.namespaces_mut(node).insert(prefix, ns);
    }

    /// Remove namespace for an element, if it exists
    ///
    /// Note that if this is invoked on a non-element or on a node of a compact
    /// tree it's going to panic.
    pub fn remove_namespace(&mut self, node: Node, prefix: PrefixId) {
        self.namespaces_mut(node).remove(prefix);
    }

    /// Mutable attributes accessor
    ///
    /// Panics if called on a non-element, or on a node of a compact tree.
    ///
    /// Use this if you want to set an attribute on an element. You use a
    /// hashmap-like API:
    ///
    /// ```rust
    /// let mut xot = xot::Xot::new();
    /// let a = xot.add_name("a");
    /// let root = xot.parse(r#"<p>Example</p>"#).unwrap();
    /// let p = xot.document_element(root).unwrap();
    /// let mut attributes = xot.attributes_mut(p);
    /// attributes.insert(a, "A".to_string());
    ///
    /// assert_eq!(xot.to_string(root).unwrap(), r#"<p a="A">Example</p>"#);
    /// ```
    pub fn attributes_mut(&mut self, node: Node) -> MutableAttributes<'_> {
        self.assert_changeable(node);
        if !self.is_element(node) {
            panic!("Node is not an element, so cannot set attributes");
        }
        MutableAttributes::new(self, node)
    }

    /// Set attribute on an element.
    ///
    /// Note that if this is invoked on a non-element or on a node of a compact
    /// tree it's going to panic.
    pub fn set_attribute(&mut self, node: Node, name: NameId, value: impl Into<String>) {
        self.attributes_mut(node).insert(name, value.into());
    }

    /// Remove attribute from an element, if it exists
    ///
    /// Note that if this is invoked on a non-element or on a node of a compact
    /// tree it's going to panic.
    pub fn remove_attribute(&mut self, node: Node, name: NameId) {
        self.attributes_mut(node).remove(name);
    }

    /// Clone a node and its descendants into a new unattached tree.
    ///
    /// The cloned nodes are not attached to anything. If you clone a document
    /// node, you clone the whole document (or fragment).
    ///
    /// The clone of a node of a compact tree is a mutable tree with new nodes,
    /// which never equal those of the source. It is the way to change a
    /// document that was parsed into a compact tree.
    ///
    /// This does not include any namespace prefix information defined in any
    /// ancestors of the cloned node. If you want to preserve such prefix
    /// information, see [`Xot::clone_with_prefixes`].
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc><a f="F"><b><c/></b></a></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// let a_el = xot.first_child(doc_el).unwrap();
    ///
    /// let cloned = xot.clone_node(a_el);
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc><a f="F"><b><c/></b></a></doc>"#);
    ///
    /// // cloned is not attached to anything
    /// assert!(xot.parent(cloned).is_none());
    ///
    /// // cloned is a new unattached tree which you can serialize
    /// assert_eq!(xot.to_string(cloned)?, r#"<a f="F"><b><c/></b></a>"#);
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn clone_node(&mut self, node: Node) -> Node {
        if node.get().is_compact() {
            return self.clone_compact(node);
        }
        let value = self.value(node);

        let top = match value {
            // if it's nested content, we create a new top element
            Value::Document => self.new_document(),
            // this is really an outer dummy element, reusing the name
            Value::Element(element) => self.new_element(element.name()),
            // if it's not a nested value, simply clone the contents
            _ => {
                return self.new_node(value.clone());
            }
        };

        // The edges of `all_traverse(node)`, taken one at a time: a copy
        // takes a free slot, which is no part of the tree of `node`, so the
        // walk reads that tree as it is. Each copy is made at the start edge
        // of its node and put where `any_append` puts it.
        let mut edges = self.arena.traverse_start(node.get());
        let mut current = top;
        // filters of the prefixes and the names of the namespace and
        // attribute nodes that `current` has got without a check, until it
        // gets a normal child
        let mut namespace_keys = 0u64;
        let mut attribute_keys = 0u64;
        while let Some((edge, value)) = self.arena.traverse_step(&mut edges) {
            let value = arena::live(value);
            if let ArenaNodeEdge::End(_) = edge {
                if matches!(value, Value::Element(_)) {
                    current = self.parent(current).unwrap();
                }
                continue;
            }
            let copied = match value {
                Value::Document => continue,
                Value::Element(_) => Copied::Element,
                Value::Text(_) => Copied::Text,
                Value::Comment(_) | Value::ProcessingInstruction(_) => Copied::Other,
                Value::Namespace(namespace) => Copied::Namespace(key_bit(namespace.prefix_id.0)),
                Value::Attribute(attribute) => Copied::Attribute(key_bit(attribute.name_id.0)),
            };
            let new_node = self.new_node(value.clone());
            match copied {
                // `append` checks nothing that a new element, comment or
                // processing instruction under an element or a document can
                // fail, and changes no text
                Copied::Element => {
                    self.arena.append_fresh(current.get(), new_node.get());
                    current = new_node;
                    namespace_keys = 0;
                    attribute_keys = 0;
                }
                Copied::Other => self.arena.append_fresh(current.get(), new_node.get()),
                // a text joins the text before it, as with `append`
                Copied::Text => {
                    if !self.add_consolidate_text_nodes(new_node, self.last_child(current), None) {
                        self.arena.append_fresh(current.get(), new_node.get());
                    }
                }
                // a namespace node goes after the namespace nodes of an
                // element, and an attribute after its namespace and attribute
                // nodes, unless the element has one with the same key: when
                // these are all the children so far and the filter has not
                // seen the key, it goes at the end
                Copied::Namespace(bit) => {
                    if namespace_keys & bit == 0 && self.only_maps_before(current, true) {
                        self.arena.append_fresh(current.get(), new_node.get());
                    } else {
                        self.any_append(current, new_node).unwrap();
                    }
                    namespace_keys |= bit;
                }
                Copied::Attribute(bit) => {
                    if attribute_keys & bit == 0 && self.only_maps_before(current, false) {
                        self.arena.append_fresh(current.get(), new_node.get());
                    } else {
                        self.any_append(current, new_node).unwrap();
                    }
                    attribute_keys |= bit;
                }
            }
        }

        if self.is_element(top) {
            // remove the temporary element
            let cloned_node = self.first_child(top).unwrap();
            // we can remove it as it won't have any attributes or prefixes
            self.remove_dangerously(top);
            cloned_node
        } else {
            // it's a document
            top
        }
    }

    /// [`Xot::clone_node`] of a node of a compact tree: its subtree is in
    /// document order, without two texts in a row and with the namespace and
    /// attribute nodes of an element first, so each copy goes last under the
    /// copy of its parent.
    #[cold]
    #[inline(never)]
    fn clone_compact(&mut self, node: Node) -> Node {
        let node_id = node.get();
        let (key, root) = (node_id.generation(), compact::place_of(node_id.index1()));
        let tree = self.arena.compact().tree(key);
        let end = tree.record(root).end();
        let value = tree.view(root).to_value();
        let top = self.new_node(value);
        // the copies of the open nodes, each with the end of its source
        let mut open = vec![(end, top)];
        for place in root + 1..=end {
            while open.last().is_some_and(|&(end, _)| end < place) {
                open.pop();
            }
            let tree = self.arena.compact().tree(key);
            let value = tree.view(place).to_value();
            let end = tree.record(place).end();
            let copy = self.new_node(value);
            let &(_, parent) = open.last().expect("the top is open");
            self.arena.append_fresh(parent.get(), copy.get());
            if end > place {
                open.push((end, copy));
            }
        }
        top
    }

    /// Clone a node and its descendants into a new unattached tree.
    ///
    /// If the cloned node is an element, required namespace prefixes that are
    /// in scope are added to the cloned node. Only those namespaces that
    /// are in fact in use in the node or descendants are added.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc xmlns:foo="http://example.com"><foo:a><foo:b><foo:c/></foo:b></foo:a></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// let a_el = xot.first_child(doc_el).unwrap();
    ///
    /// let cloned = xot.clone_with_prefixes(a_el);
    /// assert_eq!(xot.to_string(cloned)?, r#"<foo:a xmlns:foo="http://example.com"><foo:b><foo:c/></foo:b></foo:a>"#);
    ///
    /// // if you do a normal clone, prefixes aren't preserved and need to be generated instead
    ///
    /// let cloned = xot.clone_node(a_el);
    /// xot.create_missing_prefixes(cloned)?;
    /// assert_eq!(xot.to_string(cloned)?, r#"<n0:a xmlns:n0="http://example.com"><n0:b><n0:c/></n0:b></n0:a>"#);
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn clone_with_prefixes(&mut self, node: Node) -> Node {
        // the declarations from outer scope that the node needs, in document
        // order
        let declarations = self.inherited_declarations(node);

        let clone = self.clone_node(node);
        // add any prefixes from outer scope we may need
        if self.is_element(clone) {
            let mut namespaces = self.namespaces_mut(clone);
            for (prefix, ns) in declarations {
                if namespaces.contains_key(prefix) {
                    continue;
                }
                namespaces.insert(prefix, ns);
            }
        }
        clone
    }

    /// The namespace declarations from outer scope that `node` needs, as
    /// [`Xot::inherited_prefixes`] finds them, in the document order of the
    /// declarations that bind them: those on the outermost ancestor first,
    /// and those on one element in the order they are declared. A prefix
    /// that is bound without a declaration, as `xml` is, comes first.
    ///
    /// The order does not depend on the order in which the prefixes were
    /// added to this `Xot`, nor on the order of a hash map.
    fn inherited_declarations(&self, node: Node) -> Vec<(PrefixId, NamespaceId)> {
        let needed = self.inherited_prefixes(node);
        // a prefix is bound by the declaration on the innermost ancestor that
        // declares it, so go from the parent outward
        let mut seen = Vec::new();
        let mut declarations = Vec::new();
        if let Some(parent) = self.parent(node) {
            let ancestors: Vec<Node> = self.ancestors(parent).collect();
            for (depth, ancestor) in ancestors.iter().enumerate() {
                for (index, (prefix, ns)) in self.namespaces(*ancestor).iter().enumerate() {
                    if seen.contains(&prefix) {
                        continue;
                    }
                    seen.push(prefix);
                    if needed.contains_key(&prefix) {
                        // the level from the root, which is the last ancestor
                        let level = ancestors.len() - depth;
                        declarations.push((level, index, prefix, ns));
                    }
                }
            }
        }
        declarations.sort_by_key(|(level, index, _, _)| (*level, *index));
        let mut implicit: Vec<_> = self
            .base_prefixes()
            .into_iter()
            .filter(|(prefix, _)| !seen.contains(prefix) && needed.contains_key(prefix))
            .collect();
        implicit.sort_by_key(|(prefix, _)| *prefix);
        implicit
            .into_iter()
            .chain(
                declarations
                    .into_iter()
                    .map(|(_, _, prefix, ns)| (prefix, ns)),
            )
            .collect()
    }

    // removes a node and puts normal content into containing node.
    // any non-normal content (i.e. attributes and namespaces) are really
    // destroyed
    fn remove_element(&mut self, node: Node) {
        // first remove any abnormal children, if any
        for abnormal_child in self.abnormal_children(node).collect::<Vec<_>>() {
            self.remove_dangerously(abnormal_child);
        }
        // now remove the node itself. this is now safe and won't result in
        // stray nodes
        self.remove_dangerously(node);
    }

    // remove a non-element node or an element guaranteed to be without
    // prefixes or attributes with this.
    fn remove_dangerously(&mut self, node: Node) {
        // remove the node itself
        self.arena.remove(node.get());
    }

    /// Unwrap an element; its children are moved to its parent.
    ///
    /// The unwrapped element itself is removed.
    ///
    /// You can unwrap the document element, but only if that document
    /// has exactly 1 child that is an element.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    ///
    /// let root = xot.parse(r#"<doc><a><b><c/></b></a></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// let a_el = xot.first_child(doc_el).unwrap();
    ///
    /// xot.element_unwrap(a_el)?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc><b><c/></b></doc>"#);
    ///
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn element_unwrap(&mut self, node: Node) -> Result<(), Error> {
        self.check_changeable(node)?;
        if !self.is_element(node) {
            return Err(Error::InvalidOperation(
                "Cannot unwrap non-element nodes".to_string(),
            ));
        }

        let first_child = self.first_child(node);
        // without children this is like a remove
        if first_child.is_none() {
            return self.remove(node);
        }
        let first_child = first_child.unwrap();
        // there is guaranteed to be a last child if there's a first child
        let last_child = self.last_child(node).unwrap();
        self.remove_element(node);

        let prev_node = self.previous_sibling(first_child);
        let next_node = self.next_sibling(last_child);
        if self.remove_consolidate_text_nodes(prev_node, Some(first_child)) {
            // if first child got consolidated
            if first_child == last_child {
                // if there was only a single child, try to consolidate prev_node with
                // next sibling of last child
                self.remove_consolidate_text_nodes(prev_node, next_node);
            } else {
                // otherwise consolidate last child with next sibling
                self.remove_consolidate_text_nodes(Some(last_child), self.next_sibling(last_child));
            }
        } else {
            // first child did not get consolidated
            self.remove_consolidate_text_nodes(Some(last_child), self.next_sibling(last_child));
        }
        Ok(())
    }

    /// Wrap a node in a new element
    ///
    /// Returns the node for the new wrapping element.
    ///
    /// It's not allowed to wrap the document node. It's allowed to wrap the
    /// document element but not any comment or processing instruction nodes
    /// directly under the document.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    /// let root = xot.parse(r#"<doc><b><c/></b></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// let b_el = xot.first_child(doc_el).unwrap();
    ///
    /// let a_name = xot.add_name("a");
    /// let wrapper = xot.element_wrap(b_el, a_name)?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc><a><b><c/></b></a></doc>"#);
    /// assert_eq!(xot.to_string(wrapper)?, r#"<a><b><c/></b></a>"#);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn element_wrap(&mut self, node: Node, name_id: NameId) -> Result<Node, Error> {
        self.check_changeable(node)?;
        if self.is_document(node) {
            return Err(Error::InvalidOperation(
                "Cannot wrap document node".to_string(),
            ));
        }
        // we forbid wrapping nodes under the document node too unless it's the
        // document element
        if self.has_document_parent(node) && !self.is_document_element(node) {
            return Err(Error::InvalidOperation(
                "Cannot wrap nodes under document node except document element".to_string(),
            ));
        }

        if let Some(parent) = self.parent(node) {
            // record previous sibling
            let previous_node = self.previous_sibling(node);
            // create new element
            let wrapper = self.new_element(name_id);
            // detach the node, use low-level detach as we don't want to consolidate
            // text nodes
            self.arena.detach(node.get());
            // append the node to the wrapper
            self.append(wrapper, node)?;
            // now insert the wrapper element
            if let Some(previous_node) = previous_node {
                self.insert_after(previous_node, wrapper)?;
            } else {
                self.prepend(parent, wrapper)?;
            }
            Ok(wrapper)
        } else {
            // we have no parent, standalone node
            let wrapper = self.new_element(name_id);
            self.append(wrapper, node)?;
            Ok(wrapper)
        }
    }

    /// Replace a node with another one.
    ///
    /// The replaced node and all its descendants are removed.
    ///
    /// This works for any node, except the document node itself.
    ///
    /// ```rust
    /// use xot::Xot;
    ///
    /// let mut xot = Xot::new();
    ///
    /// let root = xot.parse(r#"<doc><a><b/></a><c/></doc>"#)?;
    /// let doc_el = xot.document_element(root)?;
    /// let a_el = xot.first_child(doc_el).unwrap();
    ///
    /// let d_name = xot.add_name("d");
    /// let d_el = xot.new_element(d_name);
    ///
    /// xot.replace(a_el, d_el)?;
    ///
    /// assert_eq!(xot.to_string(root)?, r#"<doc><d/><c/></doc>"#);
    /// # Ok::<(), xot::Error>(())
    /// ```
    pub fn replace(&mut self, replaced_node: Node, replacing_node: Node) -> Result<(), Error> {
        self.check_changeable(replaced_node)?;
        self.check_changeable(replacing_node)?;
        if self.is_document(replaced_node) {
            return Err(Error::InvalidOperation(
                "Cannot replace document node".to_string(),
            ));
        }
        // there should always be a parent as we're not document node
        let parent = self.parent(replaced_node).unwrap();
        // record previous sibling
        let previous_node = self.previous_sibling(replaced_node);
        // remove the replaced node, use low-level remove_tree to avoid
        // text node reconciliation and document element detection
        self.arena.remove_subtree(replaced_node.get());
        // now insert the replacing node
        if let Some(previous_node) = previous_node {
            self.insert_after(previous_node, replacing_node)?;
        } else {
            self.prepend(parent, replacing_node)?;
        }
        Ok(())
    }

    /// Set text consolidation
    ///
    /// By default, text nodes are consolidated when possible. You can turn
    /// off this behavior so text nodes are never merged by calling this.
    pub fn set_text_consolidation(&mut self, consolidate: bool) {
        self.text_consolidation = consolidate;
    }

    fn add_structure_check(&self, parent: Option<Node>, child: Node) -> Result<(), Error> {
        let parent = parent.ok_or_else(|| {
            Error::InvalidOperation("Cannot create siblings for document node".into())
        })?;
        if !matches!(
            self.stored_value_type(parent),
            ValueType::Element | ValueType::Document
        ) {
            return Err(Error::InvalidOperation(
                "Cannot add children to non-element and non-document node".into(),
            ));
        }
        match self.stored_value_type(child) {
            ValueType::Document => {
                return Err(Error::InvalidOperation("Cannot move document node".into()));
            }
            ValueType::Element => {
                // we are allowed to move an element under the document node,
                // though only in a fragment
            }
            ValueType::Text => {
                // we are allowed to move text under the document node,
                // though only in a fragment
            }
            ValueType::ProcessingInstruction | ValueType::Comment => {
                // these can exist everywhere
            }
            ValueType::Attribute | ValueType::Namespace => {
                return Err(Error::InvalidOperation(
                    "Cannot move attribute or namespace under element as normal child".into(),
                ));
            }
        }
        Ok(())
    }

    /// Remove insignificant whitespace
    ///
    /// XML officially does not have a notion of insignificant whitespace, but
    /// here we employ the following one: a text node can be removed if
    /// it contains only whitespace and has no text sibling that contains
    /// non-whitespace text.
    ///
    /// Panics if called on a node of a compact tree.
    pub fn remove_insignificant_whitespace(&mut self, node: Node) {
        self.assert_changeable(node);
        remove_insignificant_whitespace(self, node);
    }

    fn add_consolidate_text_nodes(
        &mut self,
        node: Node,
        prev_node: Option<Node>,
        next_node: Option<Node>,
    ) -> bool {
        if !self.text_consolidation {
            return false;
        }
        if !matches!(self.value(node), Value::Text(_)) {
            return false;
        }

        // if consolidation is turned off, then we could have two adjacent
        // text nodes. Prefer to consolidate with the previous node.
        if let Some(prev_node) = prev_node {
            if matches!(self.value(prev_node), Value::Text(_)) {
                // the previous node's text grows by the added text
                self.join_texts(prev_node, node, false);
                // remove the text node we wanted to insert as it's now consolidated
                // we can always remove text nodes safely.
                self.remove_dangerously(node);
                return true;
            }
        }
        // we couldn't consolidate with the previous node, try to consolidate
        // with the next node
        if let Some(next_node) = next_node {
            if matches!(self.value(next_node), Value::Text(_)) {
                // the next node's text grows by the added text before it
                self.join_texts(next_node, node, true);
                // remove the text node we wanted to insert as it's now consolidated
                // we can always remove text nodes safely.
                self.remove_dangerously(node);
                return true;
            }
        }
        false
    }

    /// The previous and the next sibling of `node`, as
    /// [`Xot::previous_sibling`] and [`Xot::next_sibling`] give them, for
    /// the texts that may be joined when `node` is taken away; `None` for a
    /// namespace or an attribute node, whose siblings are of its kind, so
    /// that no texts are joined. This reads the nodes as those two read them,
    /// and panics as they do for a removed node.
    #[inline]
    fn normal_siblings(&self, node: Node) -> Option<(Option<Node>, Option<Node>)> {
        if !self.arena.get(node.get()).is_normal() {
            return None;
        }
        // the siblings of a normal node that are normal nodes too
        let normal = |sibling: Option<arena::NodeId>| {
            sibling
                .filter(|&sibling| self.arena.get(sibling).is_normal())
                .map(Node::new)
        };
        Some((
            normal(self.arena.previous_sibling(node.get())),
            normal(self.arena.next_sibling(node.get())),
        ))
    }

    fn remove_consolidate_text_nodes(
        &mut self,
        prev_node: Option<Node>,
        next_node: Option<Node>,
    ) -> bool {
        if !self.text_consolidation {
            return false;
        }
        let (Some(prev_node), Some(next_node)) = (prev_node, next_node) else {
            return false;
        };
        // both are read, so that either panics if it is removed
        let prev_is_text = self.text_str(prev_node).is_some();
        let next_is_text = self.text_str(next_node).is_some();
        if !prev_is_text || !next_is_text {
            return false;
        }
        // the previous node's text grows by the next node's text
        self.join_texts(prev_node, next_node, false);
        // this is guaranteed to be a text node
        self.remove_dangerously(next_node);
        true
    }

    /// Add the text of the text node `from` to that of the text node `into`,
    /// before it if `before`, else after it, in the string that `into` has
    /// already; `from` keeps its text. If the two are in one slot, that text
    /// is doubled, as when the text that was added was a copy.
    ///
    /// A joined text of up to 24 bytes stays in the node. A longer text added
    /// after grows the string as `push_str` does, with room to spare, as the
    /// copy that was joined before grew. Where a text added before does not
    /// fit, the joined text gets a string of its length only: the text after
    /// is mostly the longer one, and room to spare in its string could take
    /// much more than the copy that was joined before.
    fn join_texts(&mut self, into: Node, from: Node, before: bool) {
        match self.arena.get_pair_mut(into.get(), from.get()) {
            Some((Value::Text(into), Value::Text(from))) => {
                if !before {
                    into.text.push_str(from.text.as_str());
                } else {
                    into.text.insert_str_at_start(from.text.as_str());
                }
            }
            Some(_) => unreachable!("Only text nodes are joined"),
            None => {
                if let Value::Text(text) = self.value_mut(into) {
                    let copy = text.text.clone();
                    text.text.push_str(copy.as_str());
                }
            }
        }
    }

    /// Whether the children of `parent` are all namespace nodes, or if not
    /// `namespace`, namespace and attribute nodes, and `parent` is an
    /// element: then [`Xot::any_append`] puts a namespace node, or an
    /// attribute node, at the end of the children if `parent` has none with
    /// its key. In a copy that `any_append` made, the namespace nodes of an
    /// element come first among its children and its attribute nodes after
    /// them, so the last child tells.
    fn only_maps_before(&self, parent: Node, namespace: bool) -> bool {
        if !self.is_element(parent) {
            return false;
        }
        match self.arena.last_child(parent.get()) {
            None => true,
            Some(last_child) => match self.arena.get(last_child) {
                Value::Namespace(_) => true,
                Value::Attribute(_) => !namespace,
                _ => false,
            },
        }
    }
}

/// What [`Xot::clone_node`] copied, and so where the copy goes: for a
/// namespace or an attribute node, with the bit of its key in a filter.
enum Copied {
    Element,
    Text,
    Other,
    Namespace(u64),
    Attribute(u64),
}

#[cfg(test)]
pub(crate) mod tests;
