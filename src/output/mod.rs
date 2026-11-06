//! Xot offers functionality to serialize XML data in different ways.
//!
//! This module lets you control serialization in various ways.
mod common;
pub(crate) mod escape;
mod fullname;
pub mod html5;
mod html5_serializer;
mod html5elements;
#[cfg(feature = "icu")]
mod icu_normalization;
mod normalizer;
mod pretty;
mod scope;
mod serializer;
mod walk;
pub mod xml;
mod xml_serializer;

pub use common::{Indentation, TokenSerializeParameters};
pub(crate) use fullname::FullnameSerializer;
pub(crate) use fullname::NamespaceDeclarations;
pub(crate) use html5_serializer::write_html;
pub(crate) use html5elements::Html5Elements;
pub use normalizer::{NoopNormalizer, Normalizer};
pub(crate) use pretty::Pretty;
pub use pretty::PrettyOutputToken;
pub(crate) use scope::NameScope;
pub use serializer::{Output, OutputToken};
pub(crate) use walk::{compact_output_walk, either_walk, output_walk};
pub(crate) use xml_serializer::{reset_large_scratch, write_xml, XmlRenderer, SCRATCH_CAPACITY};
