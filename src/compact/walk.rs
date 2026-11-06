//! The outputs of a node of a compact tree: what `OutputWalk` gives for a node
//! with a slot, from the tree.
use super::{handle, place_of, CompactTree, Registry, TraverseWalk, KIND_ELEMENT};
use crate::arena::NodeEdge;
use crate::id::{NamespaceId, PrefixId};
use crate::output::Output;
use crate::xmlvalue::{Element, NodeView};
use crate::xotdata::{Node, Xot};
use crate::NameId;

/// Where the walk is within the start of an element.
enum State {
    /// Between elements: the next edge comes from the traversal.
    Edges,
    /// The start tag of the top element is open; the prefixes in scope that
    /// it does not declare are still to be collected.
    TopCollect,
    /// The prefixes in scope for the top element, `i` of them given.
    TopExtra(usize),
    /// The namespace and attribute nodes of the element at the place
    /// `element`, which are at the places from `next` up to `past`.
    Leading { element: u32, next: u32, past: u32 },
}

/// The outputs of a node of a compact tree, as [`Xot::outputs`] gives them.
pub(crate) struct CompactOutputWalk<'a> {
    xot: &'a Xot,
    tree: &'a CompactTree,
    key: u32,
    top: Node,
    edges: TraverseWalk<'a>,
    state: State,
    // the prefixes in scope of the top element that it does not declare
    top_extra: Vec<(PrefixId, NamespaceId)>,
}

impl<'a> CompactOutputWalk<'a> {
    /// The outputs of `top`, a node of the tree with the key in its handle.
    pub(crate) fn new(xot: &'a Xot, registry: &'a Registry, top: Node) -> Self {
        let node_id = top.get();
        let key = node_id.generation();
        CompactOutputWalk {
            xot,
            tree: registry.tree(key),
            key,
            top,
            edges: TraverseWalk::new(registry, key, node_id.index1(), true),
            state: State::Edges,
            top_extra: Vec::new(),
        }
    }

    /// The state after the start tag of the element at `element` was opened,
    /// and the prefixes of the top element were given.
    #[inline(always)]
    fn leading(&self, element: u32) -> State {
        let next = element + 1;
        State::Leading {
            element,
            next,
            past: next + self.tree.record(element).b,
        }
    }
}

impl<'a> Iterator for CompactOutputWalk<'a> {
    type Item = (Node, Output<'a>);

    fn next(&mut self) -> Option<(Node, Output<'a>)> {
        let tree = self.tree;
        loop {
            match &mut self.state {
                State::Edges => match self.edges.step()? {
                    NodeEdge::Start(node_id) => {
                        let place = place_of(node_id.index1());
                        let node = Node::new(node_id);
                        match tree.view(place) {
                            NodeView::Document => {}
                            NodeView::Element(name) => {
                                self.state = if node == self.top {
                                    State::TopCollect
                                } else {
                                    self.leading(place)
                                };
                                return Some((node, Output::StartTagOpen(Element::new(name))));
                            }
                            NodeView::Text(text) => return Some((node, Output::Text(text))),
                            NodeView::Comment(text) => return Some((node, Output::Comment(text))),
                            NodeView::ProcessingInstruction(target, data) => {
                                return Some((node, Output::ProcessingInstruction(target, data)))
                            }
                            // the traversal gives normal nodes only
                            NodeView::Attribute(..) | NodeView::Namespace(..) => {}
                        }
                    }
                    NodeEdge::End(node_id) => {
                        let record = tree.record(place_of(node_id.index1()));
                        if record.kind() == KIND_ELEMENT {
                            let name = Element::new(NameId(record.a));
                            return Some((Node::new(node_id), Output::EndTag(name)));
                        }
                    }
                },
                State::TopCollect => {
                    // serialize any extra prefixes if this is the top element
                    // of an unattached tree and they aren't declared already
                    let top = self.top;
                    let namespaces = self.xot.namespaces(top);
                    self.top_extra.clear();
                    for (prefix_id, namespace_id) in self.xot.namespaces_in_scope(top) {
                        if !namespaces.contains_key(prefix_id) {
                            self.top_extra.push((prefix_id, namespace_id));
                        }
                    }
                    self.state = State::TopExtra(0);
                }
                State::TopExtra(i) => {
                    if let Some(&(prefix_id, namespace_id)) = self.top_extra.get(*i) {
                        *i += 1;
                        return Some((self.top, Output::Prefix(prefix_id, namespace_id)));
                    }
                    self.state = self.leading(place_of(self.top.get().index1()));
                }
                State::Leading {
                    element,
                    next,
                    past,
                } => {
                    let node = Node::new(handle(*element, self.key));
                    if *next == *past {
                        self.state = State::Edges;
                        return Some((node, Output::StartTagClose));
                    }
                    let place = *next;
                    *next += 1;
                    match tree.view(place) {
                        NodeView::Namespace(prefix_id, namespace_id) => {
                            return Some((node, Output::Prefix(prefix_id, namespace_id)));
                        }
                        NodeView::Attribute(name_id, value) => {
                            return Some((node, Output::Attribute(name_id, value)));
                        }
                        _ => unreachable!("only namespace and attribute nodes come here"),
                    }
                }
            }
        }
    }
}
