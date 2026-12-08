//! `Document` (DOM §4.5 and HTML §3.1).

use resincore_dom::{Namespace, NodeId, NodeRef, QuirksMode};
use resincore_script::vm::{Exception, Runtime};

use super::element::child_named;
use super::{mutate, with_doc, with_node, with_state};

pub(crate) fn compat_mode(rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    with_doc(rt, |d| match d.quirks_mode() {
        QuirksMode::Quirks => "BackCompat".to_string(),
        _ => "CSS1Compat".to_string(),
    })
}

pub(crate) fn document_element(
    rt: &mut Runtime,
    this: NodeId,
) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        n.children().find(|c| c.is_element()).map(NodeRef::id)
    })
}

fn html_child(rt: &mut Runtime, this: NodeId, names: &[&str]) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        let html = n.children().find(|c| c.is_element())?;
        if html.namespace() != Namespace::Html || html.local_name() != "html" {
            return None;
        }
        child_named(html, names)
    })
}

pub(crate) fn head(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    html_child(rt, this, &["head"])
}

pub(crate) fn body(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    html_child(rt, this, &["body", "frameset"])
}

pub(crate) fn ready_state(rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    with_state(rt, |s| s.ready_state.as_str().to_string())
}

pub(crate) fn get_element_by_id(
    rt: &mut Runtime,
    this: NodeId,
    element_id: String,
) -> Result<Option<NodeId>, Exception> {
    if element_id.is_empty() {
        return Ok(None);
    }
    with_doc(rt, |d| {
        let atom = d.atoms().get("id")?;
        d.get(this)?
            .descendants()
            .find(|n| n.is_element() && n.attr(atom) == Some(element_id.as_str()))
            .map(NodeRef::id)
    })
}

pub(crate) fn create_element(
    rt: &mut Runtime,
    _this: NodeId,
    local_name: String,
) -> Result<NodeId, Exception> {
    let valid = local_name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':')
        && !local_name.contains(|c: char| c.is_whitespace() || "\"'<>/=&".contains(c));
    if !valid {
        return Err(rt.throw_type_error("InvalidCharacterError: invalid element name"));
    }
    let name = local_name.to_ascii_lowercase();
    mutate(rt, |d| {
        let atom = d.intern(&name)?;
        d.create_element(Namespace::Html, atom)
    })
}

pub(crate) fn url(rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    with_state(rt, |s| s.info.url.clone())
}

pub(crate) fn document_uri(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    url(rt, this)
}

pub(crate) fn character_set(rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    with_state(rt, |s| s.info.charset.clone())
}

pub(crate) fn content_type(rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    with_state(rt, |s| s.info.content_type.clone())
}
