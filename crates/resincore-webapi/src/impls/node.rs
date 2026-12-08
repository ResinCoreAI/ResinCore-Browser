//! `Node` (DOM §4.4).

use resincore_dom::{Namespace, NodeId, NodeKind, NodeRef};
use resincore_script::vm::{Exception, Runtime};

use super::{mutate, with_doc, with_node};

/// `tagName` of an element: the qualified name, ASCII-uppercased for HTML elements.
pub(crate) fn html_upper_name(n: NodeRef<'_>) -> String {
    if n.namespace() == Namespace::Html {
        n.local_name().to_ascii_uppercase()
    } else {
        n.local_name().to_string()
    }
}

pub(crate) fn node_type(rt: &mut Runtime, this: NodeId) -> Result<u16, Exception> {
    with_node(rt, this, |n| match n.kind() {
        NodeKind::Element => 1,
        NodeKind::Text => 3,
        NodeKind::Comment => 8,
        NodeKind::Document => 9,
        NodeKind::DocumentType => 10,
        NodeKind::DocumentFragment => 11,
    })
}

pub(crate) fn node_name(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, |n| match n.kind() {
        NodeKind::Element => html_upper_name(n),
        NodeKind::Text => "#text".into(),
        NodeKind::Comment => "#comment".into(),
        NodeKind::Document => "#document".into(),
        NodeKind::DocumentType => n.doctype().map(|d| d.name.to_string()).unwrap_or_default(),
        NodeKind::DocumentFragment => "#document-fragment".into(),
    })
}

pub(crate) fn is_connected(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
    with_doc(rt, |d| {
        let mut cur = d.get(this);
        while let Some(n) = cur {
            if n.id() == d.root() {
                return true;
            }
            cur = n.parent().or_else(|| n.template_host());
        }
        false
    })
}

pub(crate) fn owner_document(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        (n.kind() != NodeKind::Document).then(|| n.document().root())
    })
}

pub(crate) fn parent_node(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| n.parent().map(NodeRef::id))
}

pub(crate) fn parent_element(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        n.parent().filter(|p| p.is_element()).map(NodeRef::id)
    })
}

pub(crate) fn has_child_nodes(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
    with_node(rt, this, |n| n.first_child().is_some())
}

pub(crate) fn first_child(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| n.first_child().map(NodeRef::id))
}

pub(crate) fn last_child(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| n.last_child().map(NodeRef::id))
}

pub(crate) fn previous_sibling(
    rt: &mut Runtime,
    this: NodeId,
) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| n.prev_sibling().map(NodeRef::id))
}

pub(crate) fn next_sibling(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| n.next_sibling().map(NodeRef::id))
}

pub(crate) fn node_value(rt: &mut Runtime, this: NodeId) -> Result<Option<String>, Exception> {
    with_node(rt, this, |n| n.text().map(str::to_string))
}

pub(crate) fn set_node_value(
    rt: &mut Runtime,
    this: NodeId,
    value: Option<String>,
) -> Result<(), Exception> {
    if with_node(rt, this, |n| n.text().is_some())? {
        mutate(rt, |d| d.set_text(this, value.as_deref().unwrap_or("")))?;
    }
    Ok(())
}

pub(crate) fn text_content(rt: &mut Runtime, this: NodeId) -> Result<Option<String>, Exception> {
    with_node(rt, this, |n| match n.kind() {
        NodeKind::Text | NodeKind::Comment => n.text().map(str::to_string),
        NodeKind::Element | NodeKind::DocumentFragment => Some(
            n.descendants()
                .filter(|d| d.kind() == NodeKind::Text)
                .filter_map(NodeRef::text)
                .collect(),
        ),
        NodeKind::Document | NodeKind::DocumentType => None,
    })
}

pub(crate) fn set_text_content(
    rt: &mut Runtime,
    this: NodeId,
    value: Option<String>,
) -> Result<(), Exception> {
    let value = value.unwrap_or_default();
    match with_node(rt, this, |n| n.kind())? {
        NodeKind::Text | NodeKind::Comment => mutate(rt, |d| d.set_text(this, &value)),
        NodeKind::Element | NodeKind::DocumentFragment => mutate(rt, |d| {
            while let Some(c) = d.get(this).and_then(|n| n.first_child()).map(NodeRef::id) {
                d.detach(c)?;
            }
            if !value.is_empty() {
                let t = d.create_text(&value)?;
                d.append_child(this, t)?;
            }
            Ok(())
        }),
        NodeKind::Document | NodeKind::DocumentType => Ok(()),
    }
}

pub(crate) fn contains(
    rt: &mut Runtime,
    this: NodeId,
    other: Option<NodeId>,
) -> Result<bool, Exception> {
    let Some(other) = other else {
        return Ok(false);
    };
    with_doc(rt, |d| {
        let mut cur = d.get(other);
        while let Some(n) = cur {
            if n.id() == this {
                return true;
            }
            cur = n.parent();
        }
        false
    })
}

pub(crate) fn insert_before(
    rt: &mut Runtime,
    this: NodeId,
    node: NodeId,
    child: Option<NodeId>,
) -> Result<NodeId, Exception> {
    if child == Some(node) {
        return Ok(node);
    }
    mutate(rt, |d| {
        // Validate before moving `node` out of its old place, so a refusal changes nothing.
        let parent = d.get(this).ok_or(resincore_dom::DomError::StaleNode)?;
        let mut cur = Some(parent);
        while let Some(n) = cur {
            if n.id() == node {
                return Err(resincore_dom::DomError::HierarchyRequest);
            }
            cur = n.parent();
        }
        if let Some(c) = child {
            if d.get(c).and_then(NodeRef::parent).map(NodeRef::id) != Some(this) {
                return Err(resincore_dom::DomError::StaleNode);
            }
        }
        d.detach(node)?;
        d.insert_before(this, node, child)
    })?;
    Ok(node)
}

pub(crate) fn append_child(
    rt: &mut Runtime,
    this: NodeId,
    node: NodeId,
) -> Result<NodeId, Exception> {
    insert_before(rt, this, node, None)
}

pub(crate) fn remove_child(
    rt: &mut Runtime,
    this: NodeId,
    child: NodeId,
) -> Result<NodeId, Exception> {
    let parent = with_node(rt, child, |n| n.parent().map(NodeRef::id))?;
    if parent != Some(this) {
        return Err(rt.throw_type_error("NotFoundError: the node is not a child of this node"));
    }
    mutate(rt, |d| d.detach(child))?;
    Ok(child)
}
