//! `Document` (DOM §4.5 and HTML §3.1).

use resincore_dom::{Namespace, NodeId, NodeRef, QuirksMode};
use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::element::child_named;
use super::{element, event, mutate, tree, with_doc, with_node, with_state};
use crate::generated::InterfaceId;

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

pub(crate) fn create_element_ns(
    rt: &mut Runtime,
    _this: NodeId,
    namespace: Option<String>,
    qualified_name: String,
) -> Result<NodeId, Exception> {
    let Some(ns) = element::namespace_of(namespace.as_deref()) else {
        return Err(rt.throw_type_error("NamespaceError: unsupported namespace"));
    };
    let local = qualified_name
        .rsplit_once(':')
        .map_or(qualified_name.as_str(), |(_, l)| l)
        .to_string();
    if local.is_empty() || local.contains(|c: char| c.is_whitespace() || "\"'<>/=&".contains(c)) {
        return Err(rt.throw_type_error("InvalidCharacterError: invalid element name"));
    }
    mutate(rt, |d| {
        let atom = d.intern(&local)?;
        d.create_element(ns, atom)
    })
}

pub(crate) fn create_document_fragment(
    rt: &mut Runtime,
    _this: NodeId,
) -> Result<NodeId, Exception> {
    mutate(rt, |d| d.create_fragment())
}

pub(crate) fn create_text_node(
    rt: &mut Runtime,
    _this: NodeId,
    data: String,
) -> Result<NodeId, Exception> {
    mutate(rt, |d| d.create_text(&data))
}

pub(crate) fn create_comment(
    rt: &mut Runtime,
    _this: NodeId,
    data: String,
) -> Result<NodeId, Exception> {
    mutate(rt, |d| d.create_comment(&data))
}

/// `importNode`: there is one document per realm, so this is `cloneNode`.
pub(crate) fn import_node(
    rt: &mut Runtime,
    _this: NodeId,
    node: NodeId,
    deep: bool,
) -> Result<NodeId, Exception> {
    super::node::clone_node(rt, node, deep)
}

/// `adoptNode`: the node leaves its parent (it is already this document's).
pub(crate) fn adopt_node(
    rt: &mut Runtime,
    _this: NodeId,
    node: NodeId,
) -> Result<NodeId, Exception> {
    if with_node(rt, node, |n| n.kind() == resincore_dom::NodeKind::Document)? {
        return Err(rt.throw_type_error("NotSupportedError: cannot adopt a document"));
    }
    mutate(rt, |d| d.detach(node))?;
    Ok(node)
}

/// `createEvent` (DOM §4.5, legacy): an event to initialize with `initEvent`.
pub(crate) fn create_event(
    rt: &mut Runtime,
    _this: NodeId,
    interface: String,
) -> Result<ObjRef, Exception> {
    let iface = match interface.to_ascii_lowercase().as_str() {
        "event" | "events" | "htmlevents" | "svgevents" => InterfaceId::Event,
        "customevent" => InterfaceId::CustomEvent,
        "focusevent" => InterfaceId::FocusEvent,
        "keyboardevent" => InterfaceId::KeyboardEvent,
        "mouseevent" | "mouseevents" => InterfaceId::MouseEvent,
        "uievent" | "uievents" => InterfaceId::UIEvent,
        _ => return Err(rt.throw_type_error("NotSupportedError: unknown event interface")),
    };
    event::create_uninitialized(rt, iface)
}

pub(crate) fn get_elements_by_tag_name(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
) -> Result<Value, Exception> {
    element::by_tag_name(rt, this, &name)
}

pub(crate) fn get_elements_by_class_name(
    rt: &mut Runtime,
    this: NodeId,
    names: String,
) -> Result<Value, Exception> {
    element::by_class_name(rt, this, &names)
}

pub(crate) fn get_elements_by_name(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
) -> Result<Value, Exception> {
    let found = with_doc(rt, |d| {
        let (Some(r), Some(a)) = (d.get(this), d.atoms().get("name")) else {
            return Vec::new();
        };
        r.descendants()
            .filter(|e| e.namespace() == Namespace::Html && e.attr(a) == Some(name.as_str()))
            .map(NodeRef::id)
            .collect()
    })?;
    tree::node_array(rt, found)
}

/// The `title` element: the first in the document (HTML §3.1.3).
fn title_element(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, this, |n| {
        n.descendants()
            .find(|e| e.is_html(resincore_common::atoms::TITLE))
            .map(NodeRef::id)
    })
}

pub(crate) fn title(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    let Some(t) = title_element(rt, this)? else {
        return Ok(String::new());
    };
    let text = super::node::text_content(rt, t)?.unwrap_or_default();
    Ok(text.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
}

pub(crate) fn set_title(rt: &mut Runtime, this: NodeId, value: String) -> Result<(), Exception> {
    let t = match title_element(rt, this)? {
        Some(t) => t,
        None => {
            let Some(h) = head(rt, this)? else {
                return Ok(());
            };
            let t = mutate(rt, |d| {
                let a = d.intern("title")?;
                d.create_element(Namespace::Html, a)
            })?;
            tree::insert(rt, h, t, None)?;
            t
        }
    };
    super::node::set_text_content(rt, t, Some(value))
}

pub(crate) fn dir(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    match document_element(rt, this)? {
        Some(e) => element::reflect(rt, e, "dir"),
        None => Ok(String::new()),
    }
}

pub(crate) fn set_dir(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
    match document_element(rt, this)? {
        Some(e) => element::set_reflect(rt, e, "dir", &v),
        None => Ok(()),
    }
}

pub(crate) fn referrer(_rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    Ok(String::new())
}

pub(crate) fn default_view(rt: &mut Runtime, _this: NodeId) -> Result<Value, Exception> {
    Ok(Value::object(rt.global_object()))
}

pub(crate) fn current_script(rt: &mut Runtime, _this: NodeId) -> Result<Option<NodeId>, Exception> {
    with_state(rt, |s| s.current_script)
}

/// `activeElement`: the focused element, else the body.
pub(crate) fn active_element(rt: &mut Runtime, this: NodeId) -> Result<Option<NodeId>, Exception> {
    let f = with_state(rt, |s| s.focus)?;
    if let Some(f) = f.filter(|&f| with_doc(rt, |d| tree::connected(d, f)).unwrap_or(false)) {
        return Ok(Some(f));
    }
    match body(rt, this)? {
        Some(b) => Ok(Some(b)),
        None => document_element(rt, this),
    }
}

pub(crate) fn has_focus(rt: &mut Runtime, _this: NodeId) -> Result<bool, Exception> {
    with_state(rt, |s| s.visible)
}

pub(crate) fn hidden(rt: &mut Runtime, _this: NodeId) -> Result<bool, Exception> {
    with_state(rt, |s| !s.visible)
}

pub(crate) fn visibility_state(rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
    with_state(rt, |s| {
        if s.visible {
            "visible".into()
        } else {
            "hidden".into()
        }
    })
}
