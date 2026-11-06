// functions to maintain persistent ids for names, prefixes and namespaces
mod idmap;
mod name;
mod namespace;
mod prefix;

#[cfg(any(test, feature = "compact-copy"))]
pub(crate) use idmap::IdIndex;
pub use name::NameId;
pub(crate) use name::NameLookup;
pub use namespace::NamespaceId;
pub(crate) use namespace::NamespaceLookup;
pub use prefix::PrefixId;
pub(crate) use prefix::PrefixLookup;
