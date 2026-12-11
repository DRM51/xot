#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Xot is an XML library that lets you access manipulate XML documents as a
//! tree in memory.
//!  
//! ```rust
//! use xot::Xot;
//!
//! let mut xot = Xot::new();
//!
//! let root = xot.parse("<p>Example</p>")?;
//! let doc_el = xot.document_element(root)?;
//! let txt = xot.first_child(doc_el).unwrap();
//! let txt_value = xot.text_mut(txt).unwrap();
//! txt_value.set("Hello, world!");
//!
//! assert_eq!(xot.to_string(root)?, "<p>Hello, world!</p>");
//! # Ok::<(), xot::Error>(())
//! ```
//!
//! ## Xot approach
//!
//! Xot exposes a single [`Xot`] struct that you use to access, create and
//! manipulate all your XML data. Multiple XML trees can exist in an [`Xot`]
//! struct at the same time, and you're free to move nodes between these trees.
//!
//! [`Node`] is a lightweight handle to a node in the XML tree that you use
//! with Xot for both access and manipulation. To navigate the tree use
//! accessors such as [`Xot::first_child`] or iterators such a
//! [`Xot::children`]. You then use operations such as [`Xot::append`] to
//! manipulate the tree.
//!
//! To read XML specific data, you use [`Xot::view`], which returns a
//! [`NodeView`] for a node. This is an enum that's either an element (with
//! its name), text, a comment, a processing instruction, an attribute, a
//! namespace or the document, and it holds what the node holds by value:
//! names and ids, and string slices for text. Sometimes it's more handy to
//! use the specific accessors, such as [`Xot::element`] or [`Xot::text_str`].
//! To manipulate XML specific data, you use the [`Value`] of a node, through
//! [`Xot::value_mut`] or accessors such as [`Xot::text_mut`].
//!
//! XML names and namespaces in Xot are referenced by ids. In order to
//! construct or compare an element, you first need to get hold of a name. To
//! access a name, use [`Xot::name`]. To create a new name if necessary, use
//! [`Xot::add_name`]. To construct a name with a namespace, use
//! [`Xot::add_namespace`] and then [`Xot::add_name_ns`]. To create a namespace
//! prefix, use [`Xot::add_prefix`]. You can also use the [`xmlname`] module to
//! manage names; see [`xmlname::CreateName`] for a bunch of convenient ways to
//! create names, for instance.
//!
//! Attributes and namespace access is most conveniently done through the
//! [`Xot::attributes`] and [`Xot::namespaces`] accessors. Manipulation is most
//! conveniently done through their mutable variants [`Xot::attributes_mut`]
//! and [`Xot::namespaces_mut`].
//!
//! In some cases however you may want to be able to create namespace and
//! attribute nodes directly. This can be done through the
//! [`Xot::new_namespace_node`] and [`Xot::new_attribute_node`] APIs.
//!
//! You can also create Xot nodes from a fixed structure, the [`fixed`]
//! submodule.

mod access;
mod arena;
mod compact;
mod creation;
mod dtd;
mod encoding;
mod entity;
mod error;
pub mod fixed;
mod id;
mod levelorder;
mod manipulation;
mod nameaccess;
mod nodemap;
pub mod output;
mod parse;
mod parsedtree;
#[cfg(feature = "proptest")]
pub mod proptest;
mod serialize;
mod strip;
mod textbuf;

mod unpretty;
mod valueaccess;
pub mod xmlname;
mod xmlvalue;
mod xotdata;

pub use access::{Axis, NodeEdge};
pub use compact::reader as compact_reader;
pub use compact::CompactReader;
pub use error::{Error, ParseError};
pub use id::{NameId, NamespaceId, PrefixId};
pub use levelorder::LevelOrder;
pub use nodemap::{
    Attributes, Entry, MutableAttributes, MutableNamespaces, MutableNodeMap, Namespaces, NodeMap,
};
pub use parse::{CompactStats, ParseOptions, Span, SpanInfo, SpanInfoKey};
pub use parsedtree::ParsedTree;
pub use serialize::Html5;
pub use strip::WhitespaceStripping;
pub use xmlvalue::{
    Attribute, AttributeView, Comment, Element, MutableElement, MutableNamespace, Namespace,
    NodeView, Prefixes, ProcessingInstruction, ProcessingInstructionView, Text, Value, ValueType,
};
pub use xotdata::{Node, TableSizes, Xot};
