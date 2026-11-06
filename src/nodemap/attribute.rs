use crate::xmlvalue::{Attribute, NodeView, Value, ValueCategory};
use crate::{NameId, Node, Xot};

use super::core::{key_bit, MutableNodeMap, NodeMap, ValueAdapter};

pub struct AttributeAdapter {}

impl ValueAdapter<NameId, String> for AttributeAdapter {
    type Read<'a> = &'a str;

    #[inline]
    fn matches(value: &Value) -> bool {
        matches!(value, Value::Attribute(_))
    }

    #[inline]
    fn entries(xot: &Xot, node: Node) -> impl Iterator<Item = (Node, &Value)> + '_ {
        xot.all_children_values(node)
            .skip_while(|(_, value)| value.value_category() == ValueCategory::Namespace)
            .take_while(|(_, value)| value.value_category() == ValueCategory::Attribute)
    }

    #[inline]
    fn read_entries(xot: &Xot, node: Node) -> impl Iterator<Item = (Node, Option<&Value>)> + '_ {
        xot.attribute_children_with_values(node)
    }

    #[cold]
    #[inline(never)]
    fn compact_entry(xot: &Xot, node: Node) -> (NameId, &str) {
        match xot.view(node) {
            NodeView::Attribute(name_id, value) => (name_id, value),
            _ => unreachable!(),
        }
    }

    #[inline]
    fn owned(read: &str) -> String {
        read.to_string()
    }

    // the map is the attribute nodes after the namespace nodes at the start
    // of the children; a new one goes after the last of them, if there is
    // none after the last namespace node, and if there is none of these
    // either, first
    #[inline]
    fn find_or_end(
        xot: &Xot,
        node: Node,
        mut found: impl FnMut(&Value) -> bool,
    ) -> Result<Node, Option<Node>> {
        let mut last = None;
        let mut attributes = false;
        let found = xot.arena.find_child(node.get(), |child, value| {
            match value {
                Value::Namespace(_) if !attributes => {}
                Value::Attribute(_) => {
                    attributes = true;
                    if found(value) {
                        return Some(Some(child));
                    }
                }
                _ => return Some(None),
            }
            last = Some(child);
            None
        });
        match found.flatten() {
            Some(child) => Ok(Node::new(child)),
            None => Err(last.map(Node::new)),
        }
    }

    #[inline]
    fn key(value: &Value) -> NameId {
        match value {
            Value::Attribute(Attribute { name_id, .. }) => *name_id,
            _ => unreachable!(),
        }
    }

    #[inline]
    fn key_bit(key: NameId) -> u64 {
        key_bit(key.0)
    }

    #[inline]
    fn value(value: &Value) -> &String {
        match value {
            Value::Attribute(Attribute { value, .. }) => value,
            _ => unreachable!(),
        }
    }

    #[inline]
    fn read(value: &Value) -> Self::Read<'_> {
        match value {
            Value::Attribute(Attribute { value, .. }) => value.as_str(),
            _ => unreachable!(),
        }
    }

    #[inline]
    fn value_mut(value: &mut Value) -> &mut String {
        match value {
            Value::Attribute(Attribute { value, .. }) => value,
            _ => unreachable!(),
        }
    }

    #[inline]
    fn create(key: NameId, value: String) -> Value {
        Value::Attribute(Attribute {
            name_id: key,
            value,
        })
    }

    #[inline]
    fn update(value: &mut Value, new_value: String) -> Option<String> {
        match value {
            Value::Attribute(Attribute {
                value: old_value, ..
            }) => {
                let old_value = std::mem::replace(old_value, new_value);
                Some(old_value)
            }
            _ => unreachable!(),
        }
    }
}

/// Attributes of an element.
///
/// Behaves like a HashMap, but stores the data in the tree, so that namespace
/// nodes have a parent and can exist unattached.
///
/// Access is linear time. Insertion order is preserved.
///
/// Obtained using [`Xot::attributes`].
///
/// The values are read by value, as string slices that borrow from the tree:
///
/// ```rust
/// use xot::{NameId, Xot};
///
/// let mut xot = Xot::new();
/// let root = xot.parse(r#"<doc a="A" b="B"/>"#)?;
/// let doc_el = xot.document_element(root).unwrap();
/// let a = xot.name("a").unwrap();
/// let b = xot.name("b").unwrap();
///
/// let attributes = xot.attributes(doc_el);
/// let value: Option<&str> = attributes.get(a);
/// assert_eq!(value, Some("A"));
/// let pairs: Vec<(NameId, &str)> = attributes.iter().collect();
/// assert_eq!(pairs, [(a, "A"), (b, "B")]);
/// let values: Vec<&str> = attributes.values().collect();
/// assert_eq!(values, ["A", "B"]);
/// # Ok::<(), xot::Error>(())
/// ```
///
/// See [`NodeMap`] for details.
pub type Attributes<'a> = NodeMap<'a, NameId, String, AttributeAdapter>;

/// Mutable attributes of an element.
///
/// Obtained using [`Xot::attributes_mut`].
///
/// See [`MutableNodeMap`] for details.
///
/// See also [`Attributes`].
pub type MutableAttributes<'a> = MutableNodeMap<'a, NameId, String, AttributeAdapter>;
