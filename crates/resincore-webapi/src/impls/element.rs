//! `Element` (DOM §4.9): names and attributes.

use resincore_dom::{Namespace, NodeId, NodeRef};
use resincore_script::vm::{Exception, Runtime};

use super::node::html_upper_name;
use super::{mutate, with_doc, with_node};

/// The attribute name as stored: ASCII-lowercased on HTML elements (DOM "get an attribute
/// by name" on an HTML element in an HTML document).
fn attr_name(rt: &mut Runtime, el: NodeId, name: &str) -> Result<String, Exception> {
    let html = with_node(rt, el, |n| n.namespace() == Namespace::Html)?;
    Ok(if html {
        name.to_ascii_lowercase()
    } else {
        name.to_string()
    })
}

fn read_attr(rt: &mut Runtime, el: NodeId, name: &str) -> Result<Option<String>, Exception> {
    let name = attr_name(rt, el, name)?;
    with_doc(rt, |d| {
        let atom = d.atoms().get(&name)?;
        d.get(el)?.attr(atom).map(str::to_string)
    })
}

fn write_attr(rt: &mut Runtime, el: NodeId, name: &str, value: &str) -> Result<(), Exception> {
    if name.is_empty() || name.contains(|c: char| c.is_ascii_whitespace() || "\"'>/=".contains(c)) {
        return Err(rt.throw_type_error("InvalidCharacterError: invalid attribute name"));
    }
    let name = attr_name(rt, el, name)?;
    mutate(rt, |d| {
        let atom = d.intern(&name)?;
        d.set_attribute(el, Namespace::None, atom, value)
    })
}

pub(crate) fn namespace_uri(rt: &mut Runtime, this: NodeId) -> Result<Option<String>, Exception> {
    with_node(rt, this, |n| {
        let uri = match n.namespace() {
            Namespace::Html => "http://www.w3.org/1999/xhtml",
            Namespace::Svg => "http://www.w3.org/2000/svg",
            Namespace::MathMl => "http://www.w3.org/1998/Math/MathML",
            Namespace::XLink => "http://www.w3.org/1999/xlink",
            Namespace::Xml => "http://www.w3.org/XML/1998/namespace",
            _ => return None,
        };
        Some(uri.to_string())
    })
}

pub(crate) fn local_name(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, |n| n.local_name().to_string())
}

pub(crate) fn tag_name(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_node(rt, this, html_upper_name)
}

pub(crate) fn id(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    Ok(read_attr(rt, this, "id")?.unwrap_or_default())
}

pub(crate) fn set_id(rt: &mut Runtime, this: NodeId, value: String) -> Result<(), Exception> {
    write_attr(rt, this, "id", &value)
}

pub(crate) fn class_name(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    Ok(read_attr(rt, this, "class")?.unwrap_or_default())
}

pub(crate) fn set_class_name(
    rt: &mut Runtime,
    this: NodeId,
    value: String,
) -> Result<(), Exception> {
    write_attr(rt, this, "class", &value)
}

pub(crate) fn has_attributes(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
    with_node(rt, this, |n| n.attrs().next().is_some())
}

pub(crate) fn get_attribute(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
) -> Result<Option<String>, Exception> {
    read_attr(rt, this, &name)
}

pub(crate) fn set_attribute(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
    value: String,
) -> Result<(), Exception> {
    write_attr(rt, this, &name, &value)
}

pub(crate) fn remove_attribute(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
) -> Result<(), Exception> {
    let name = attr_name(rt, this, &name)?;
    let Some(atom) = with_doc(rt, |d| d.atoms().get(&name))? else {
        return Ok(());
    };
    mutate(rt, |d| d.remove_attribute(this, Namespace::None, atom)).map(|_| ())
}

pub(crate) fn has_attribute(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
) -> Result<bool, Exception> {
    Ok(read_attr(rt, this, &name)?.is_some())
}

/// The first child element of `n` named `name` (HTML namespace).
pub(crate) fn child_named(n: NodeRef<'_>, names: &[&str]) -> Option<NodeId> {
    n.children()
        .find(|c| c.namespace() == Namespace::Html && names.contains(&c.local_name()))
        .map(NodeRef::id)
}
