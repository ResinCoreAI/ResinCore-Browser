//! The `ChildNode` and `NonDocumentTypeChildNode` mixins (DOM §4.2.7–§4.2.8).

use resincore_dom::{NodeId, NodeRef};
use resincore_script::vm::{Exception, Runtime, Value};

use super::{mutate, tree, with_node};

pub(crate) fn previous_element_sibling(
    rt: &mut Runtime,
    this: NodeId,
) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        let mut c = n.prev_sibling();
        while let Some(x) = c {
            if x.is_element() {
                return Some(x.id());
            }
            c = x.prev_sibling();
        }
        None
    })
}

pub(crate) fn next_element_sibling(
    rt: &mut Runtime,
    this: NodeId,
) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        let mut c = n.next_sibling();
        while let Some(x) = c {
            if x.is_element() {
                return Some(x.id());
            }
            c = x.next_sibling();
        }
        None
    })
}

fn parent(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| n.parent().map(NodeRef::id))
}

pub(crate) fn before(rt: &mut Runtime, this: NodeId, nodes: Vec<Value>) -> Result<(), Exception> {
    let Some(p) = parent(rt, this)? else {
        return Ok(());
    };
    let nodes = tree::convert_nodes(rt, nodes)?;
    // The first preceding sibling not being inserted is the anchor; insert after it.
    let anchor = with_node(rt, this, |n| {
        let mut c = n.prev_sibling();
        while let Some(x) = c {
            if !nodes.contains(&x.id()) {
                return Some(x.id());
            }
            c = x.prev_sibling();
        }
        None
    })?;
    let at = match anchor {
        Some(a) => with_node(rt, a, |n| n.next_sibling().map(NodeRef::id))?,
        None => with_node(rt, p, |n| n.first_child().map(NodeRef::id))?,
    };
    tree::insert_all(rt, p, nodes, at)
}

pub(crate) fn after(rt: &mut Runtime, this: NodeId, nodes: Vec<Value>) -> Result<(), Exception> {
    let Some(p) = parent(rt, this)? else {
        return Ok(());
    };
    let nodes = tree::convert_nodes(rt, nodes)?;
    let next = with_node(rt, this, |n| n.next_sibling().map(NodeRef::id))?;
    tree::insert_all(rt, p, nodes, next)
}

pub(crate) fn replace_with(
    rt: &mut Runtime,
    this: NodeId,
    nodes: Vec<Value>,
) -> Result<(), Exception> {
    let Some(p) = parent(rt, this)? else {
        return Ok(());
    };
    let nodes = tree::convert_nodes(rt, nodes)?;
    let mut next = with_node(rt, this, |n| n.next_sibling().map(NodeRef::id))?;
    while let Some(b) = next.filter(|b| nodes.contains(b)) {
        next = with_node(rt, b, |n| n.next_sibling().map(NodeRef::id))?;
    }
    if !nodes.contains(&this) {
        mutate(rt, |d| d.detach(this))?;
    }
    tree::insert_all(rt, p, nodes, next)
}

pub(crate) fn remove(rt: &mut Runtime, this: NodeId) -> Result<(), Exception> {
    mutate(rt, |d| d.detach(this))
}
