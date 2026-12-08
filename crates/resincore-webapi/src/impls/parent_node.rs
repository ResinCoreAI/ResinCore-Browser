//! The `ParentNode` mixin (DOM §4.2.6) of `Document`, `DocumentFragment` and `Element`.

use resincore_css::{MAX_QUERY_BYTES, SelectorQuery};
use resincore_dom::{NodeId, NodeRef};
use resincore_script::vm::{Exception, Runtime, Value};

use super::{tree, with_doc, with_node};

/// Most elements a `querySelectorAll` returns.
const MAX_RESULTS: usize = 1 << 20;

pub(crate) fn children(rt: &mut Runtime, this: NodeId) -> Result<Value, Exception> {
    let kids = with_node(rt, this, |n| {
        n.children()
            .filter(|c| c.is_element())
            .map(NodeRef::id)
            .collect()
    })?;
    tree::node_array(rt, kids)
}

pub(crate) fn first_element_child(
    rt: &mut Runtime,
    this: NodeId,
) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        n.children().find(|c| c.is_element()).map(NodeRef::id)
    })
}

pub(crate) fn last_element_child(
    rt: &mut Runtime,
    this: NodeId,
) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        let mut c = n.last_child();
        while let Some(x) = c {
            if x.is_element() {
                return Some(x.id());
            }
            c = x.prev_sibling();
        }
        None
    })
}

pub(crate) fn child_element_count(rt: &mut Runtime, this: NodeId) -> Result<u32, Exception> {
    with_node(rt, this, |n| {
        n.children().filter(|c| c.is_element()).count() as u32
    })
}

pub(crate) fn prepend(rt: &mut Runtime, this: NodeId, nodes: Vec<Value>) -> Result<(), Exception> {
    let nodes = tree::convert_nodes(rt, nodes)?;
    let first = with_node(rt, this, |n| n.first_child().map(NodeRef::id))?;
    tree::insert_all(rt, this, nodes, first)
}

pub(crate) fn append(rt: &mut Runtime, this: NodeId, nodes: Vec<Value>) -> Result<(), Exception> {
    let nodes = tree::convert_nodes(rt, nodes)?;
    tree::insert_all(rt, this, nodes, None)
}

pub(crate) fn replace_children(
    rt: &mut Runtime,
    this: NodeId,
    nodes: Vec<Value>,
) -> Result<(), Exception> {
    let nodes = tree::convert_nodes(rt, nodes)?;
    tree::remove_children(rt, this)?;
    tree::insert_all(rt, this, nodes, None)
}

/// Parse a selector list, or throw a `SyntaxError` (as a TypeError named after it).
pub(crate) fn parse(rt: &mut Runtime, selectors: &str) -> Result<SelectorQuery, Exception> {
    if selectors.len() > MAX_QUERY_BYTES {
        return Err(rt.throw_type_error("SyntaxError: the selector is too long"));
    }
    match SelectorQuery::parse(selectors) {
        Some(q) => Ok(q),
        None => Err(rt.throw_type_error(&format!(
            "SyntaxError: '{selectors}' is not a valid selector"
        ))),
    }
}

/// Elements below `this` (not itself) matching `selectors`, in tree order.
fn query(
    rt: &mut Runtime,
    this: NodeId,
    selectors: &str,
    first: bool,
) -> Result<Vec<NodeId>, Exception> {
    let q = parse(rt, selectors)?;
    with_doc(rt, |d| {
        let Some(n) = d.get(this) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in n.descendants().filter(|e| e.is_element()) {
            if q.matches(d, e) {
                out.push(e.id());
                if first || out.len() >= MAX_RESULTS {
                    break;
                }
            }
        }
        out
    })
}

pub(crate) fn query_selector(
    rt: &mut Runtime,
    this: NodeId,
    selectors: String,
) -> Result<Option<NodeId>, Exception> {
    Ok(query(rt, this, &selectors, true)?.first().copied())
}

pub(crate) fn query_selector_all(
    rt: &mut Runtime,
    this: NodeId,
    selectors: String,
) -> Result<Value, Exception> {
    let found = query(rt, this, &selectors, false)?;
    tree::node_array(rt, found)
}
