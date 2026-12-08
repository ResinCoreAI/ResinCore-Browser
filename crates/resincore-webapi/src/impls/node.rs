//! `Node` (DOM §4.4).

use resincore_dom::{Namespace, NodeId, NodeKind, NodeRef};
use resincore_script::vm::{Exception, Runtime, Value};

use super::{mutate, tree, with_doc, with_node, with_state};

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
        })
        .and_then(|()| tree::inserted(rt, this, &[])),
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
    tree::insert(rt, this, node, child)?;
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

pub(crate) fn base_uri(rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    with_state(rt, |s| s.info.url.clone())
}

pub(crate) fn get_root_node(
    rt: &mut Runtime,
    this: NodeId,
    _options: Value,
) -> Result<NodeId, Exception> {
    with_node(rt, this, |n| {
        let mut cur = n;
        let mut steps = 0;
        while let Some(p) = cur.parent() {
            cur = p;
            steps += 1;
            if steps > 1 << 20 {
                break;
            }
        }
        cur.id()
    })
}

pub(crate) fn child_nodes(rt: &mut Runtime, this: NodeId) -> Result<Value, Exception> {
    let kids = with_node(rt, this, |n| n.children().map(NodeRef::id).collect())?;
    tree::node_array(rt, kids)
}

pub(crate) fn clone_node(rt: &mut Runtime, this: NodeId, deep: bool) -> Result<NodeId, Exception> {
    if with_node(rt, this, |n| n.kind() == NodeKind::Document)? {
        return Err(rt.throw_type_error("NotSupportedError: cannot clone a document"));
    }
    tree::clone(rt, this, deep)
}

pub(crate) fn is_same_node(
    rt: &mut Runtime,
    this: NodeId,
    other: Option<NodeId>,
) -> Result<bool, Exception> {
    let _ = rt;
    Ok(other == Some(this))
}

/// DOM "equals": same kind, names, attributes, data and equal children, in order.
pub(crate) fn is_equal_node(
    rt: &mut Runtime,
    this: NodeId,
    other: Option<NodeId>,
) -> Result<bool, Exception> {
    let Some(other) = other else {
        return Ok(false);
    };
    with_doc(rt, |d| {
        let (Some(a), Some(b)) = (d.get(this), d.get(other)) else {
            return false;
        };
        let mut stack = vec![(a, b)];
        while let Some((x, y)) = stack.pop() {
            if x.kind() != y.kind()
                || x.namespace() != y.namespace()
                || x.local_name() != y.local_name()
                || x.text() != y.text()
            {
                return false;
            }
            if x.doctype().map(|t| (t.name, t.public_id, t.system_id))
                != y.doctype().map(|t| (t.name, t.public_id, t.system_id))
            {
                return false;
            }
            let mut xa: Vec<_> = x.attrs().map(|a| (a.ns, a.name_str, a.value)).collect();
            let mut ya: Vec<_> = y.attrs().map(|a| (a.ns, a.name_str, a.value)).collect();
            xa.sort_by(|p, q| p.1.cmp(q.1));
            ya.sort_by(|p, q| p.1.cmp(q.1));
            if xa != ya {
                return false;
            }
            let xs: Vec<_> = x.children().collect();
            let ys: Vec<_> = y.children().collect();
            if xs.len() != ys.len() {
                return false;
            }
            stack.extend(xs.into_iter().zip(ys));
        }
        true
    })
}

/// DOM "compareDocumentPosition" (no attribute nodes).
pub(crate) fn compare_document_position(
    rt: &mut Runtime,
    this: NodeId,
    other: NodeId,
) -> Result<u16, Exception> {
    const DISCONNECTED: u16 = 0x01;
    const PRECEDING: u16 = 0x02;
    const FOLLOWING: u16 = 0x04;
    const CONTAINS: u16 = 0x08;
    const CONTAINED_BY: u16 = 0x10;
    const IMPLEMENTATION_SPECIFIC: u16 = 0x20;
    if this == other {
        return Ok(0);
    }
    with_doc(rt, |d| {
        let chain = |id: NodeId| {
            let mut v = Vec::new();
            let mut cur = d.get(id);
            while let Some(n) = cur {
                if v.len() > 1 << 20 {
                    break;
                }
                v.push(n.id());
                cur = n.parent();
            }
            v.reverse();
            v
        };
        let a = chain(this);
        let b = chain(other);
        if a.first() != b.first() {
            let order = if this.index() < other.index() {
                PRECEDING
            } else {
                FOLLOWING
            };
            return DISCONNECTED | IMPLEMENTATION_SPECIFIC | order;
        }
        let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        if common == a.len() {
            return CONTAINED_BY | FOLLOWING;
        }
        if common == b.len() {
            return CONTAINS | PRECEDING;
        }
        // Siblings under the last common ancestor: which comes first.
        let (sa, sb) = (a[common], b[common]);
        let parent = d.get(a[common - 1]);
        let first =
            parent.and_then(|p| p.children().map(NodeRef::id).find(|&c| c == sa || c == sb));
        if first == Some(sb) {
            PRECEDING
        } else {
            FOLLOWING
        }
    })
}

pub(crate) fn replace_child(
    rt: &mut Runtime,
    this: NodeId,
    node: NodeId,
    child: NodeId,
) -> Result<NodeId, Exception> {
    let parent = with_node(rt, child, |n| n.parent().map(NodeRef::id))?;
    if parent != Some(this) {
        return Err(rt.throw_type_error("NotFoundError: the node is not a child of this node"));
    }
    if node == child {
        return Ok(child);
    }
    let next = with_node(rt, child, |n| n.next_sibling().map(NodeRef::id))?;
    let next = if next == Some(node) {
        with_node(rt, node, |n| n.next_sibling().map(NodeRef::id))?
    } else {
        next
    };
    mutate(rt, |d| d.detach(child))?;
    tree::insert(rt, this, node, next)?;
    Ok(child)
}
