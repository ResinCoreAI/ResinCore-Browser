//! `Element` (DOM §4.9): names and attributes.

use resincore_dom::{Namespace, NodeId, NodeRef};
use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::node::html_upper_name;
use super::{mutate, parent_node, tree, with_doc, with_node, with_state};
use crate::binding::node_bound_object;
use crate::generated::InterfaceId;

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
    })?;
    attribute_changed(rt, el, &name)
}

/// After attribute `name` of `el` changed: a connected script element that gets a `src`
/// is prepared (HTML §4.12.1 "the src attribute is set").
fn attribute_changed(rt: &mut Runtime, el: NodeId, name: &str) -> Result<(), Exception> {
    if name == "src" && with_node(rt, el, |n| n.is_html(resincore_common::atoms::SCRIPT))? {
        tree::prepare(rt, el)?;
    }
    Ok(())
}

/// Read a reflected content attribute (`""` when absent).
pub(crate) fn reflect(rt: &mut Runtime, el: NodeId, name: &str) -> Result<String, Exception> {
    Ok(read_attr(rt, el, name)?.unwrap_or_default())
}

/// Set a reflected content attribute.
pub(crate) fn set_reflect(
    rt: &mut Runtime,
    el: NodeId,
    name: &str,
    value: &str,
) -> Result<(), Exception> {
    write_attr(rt, el, name, value)
}

/// A reflected boolean attribute.
pub(crate) fn reflect_bool(rt: &mut Runtime, el: NodeId, name: &str) -> Result<bool, Exception> {
    Ok(read_attr(rt, el, name)?.is_some())
}

/// Set (`""`) or remove a reflected boolean attribute.
pub(crate) fn set_reflect_bool(
    rt: &mut Runtime,
    el: NodeId,
    name: &str,
    on: bool,
) -> Result<(), Exception> {
    if on {
        write_attr(rt, el, name, "")
    } else {
        remove_attribute(rt, el, name.to_string())
    }
}

/// A reflected nullable attribute (`crossOrigin`).
pub(crate) fn reflect_opt(
    rt: &mut Runtime,
    el: NodeId,
    name: &str,
) -> Result<Option<String>, Exception> {
    read_attr(rt, el, name)
}

/// Set or (for `null`) remove a reflected nullable attribute.
pub(crate) fn set_reflect_opt(
    rt: &mut Runtime,
    el: NodeId,
    name: &str,
    v: Option<String>,
) -> Result<(), Exception> {
    match v {
        Some(v) => write_attr(rt, el, name, &v),
        None => remove_attribute(rt, el, name.to_string()),
    }
}

/// A reflected URL attribute: resolved against the document URL (the value as written if
/// it does not parse; `""` when absent).
pub(crate) fn reflect_url(rt: &mut Runtime, el: NodeId, name: &str) -> Result<String, Exception> {
    let Some(v) = read_attr(rt, el, name)? else {
        return Ok(String::new());
    };
    let base = with_state(rt, |s| s.info.url.clone())?;
    let v = v.trim_matches(|c: char| c.is_ascii_whitespace());
    Ok(
        match resincore_url::Url::parse(&base)
            .ok()
            .and_then(|b| b.join(v).ok())
        {
            Some(u) => u.as_str().to_string(),
            None => v.to_string(),
        },
    )
}

/// A reflected `long` attribute (`default` when absent or not an integer).
pub(crate) fn reflect_long(
    rt: &mut Runtime,
    el: NodeId,
    name: &str,
    default: i32,
) -> Result<i32, Exception> {
    Ok(read_attr(rt, el, name)?
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(default))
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

/// Host slot of an element's wrapper that holds its `classList`.
pub(crate) const CLASS_LIST_SLOT: usize = 18;

/// The namespace of a namespace URI (`None` for one the DOM does not store).
pub(crate) fn namespace_of(uri: Option<&str>) -> Option<Namespace> {
    Some(match uri.unwrap_or("") {
        "" => Namespace::None,
        "http://www.w3.org/1999/xhtml" => Namespace::Html,
        "http://www.w3.org/2000/svg" => Namespace::Svg,
        "http://www.w3.org/1998/Math/MathML" => Namespace::MathMl,
        "http://www.w3.org/1999/xlink" => Namespace::XLink,
        "http://www.w3.org/XML/1998/namespace" => Namespace::Xml,
        "http://www.w3.org/2000/xmlns/" => Namespace::XmlNs,
        _ => return None,
    })
}

/// The local name of a qualified name (`xlink:href` → `href`).
fn local_part(qname: &str) -> &str {
    qname.rsplit_once(':').map_or(qname, |(_, l)| l)
}

fn attr_ns(
    rt: &mut Runtime,
    el: NodeId,
    ns: Option<&str>,
    local: &str,
) -> Result<Option<String>, Exception> {
    let Some(ns) = namespace_of(ns) else {
        return Ok(None);
    };
    with_doc(rt, |d| {
        let atom = d.atoms().get(local)?;
        d.get(el)?.attr_ns(ns, atom).map(str::to_string)
    })
}

pub(crate) fn get_attribute_names(rt: &mut Runtime, this: NodeId) -> Result<Value, Exception> {
    let names: Vec<String> = with_node(rt, this, |n| {
        n.attrs()
            .map(|a| match a.ns {
                Namespace::XLink => format!("xlink:{}", a.name_str),
                Namespace::Xml => format!("xml:{}", a.name_str),
                Namespace::XmlNs if a.name_str != "xmlns" => format!("xmlns:{}", a.name_str),
                _ => a.name_str.to_string(),
            })
            .collect()
    })?;
    let items: Vec<Value> = names.iter().map(|n| rt.create_string(n)).collect();
    Ok(Value::object(rt.create_array(items)))
}

pub(crate) fn get_attribute_ns(
    rt: &mut Runtime,
    this: NodeId,
    ns: Option<String>,
    local: String,
) -> Result<Option<String>, Exception> {
    attr_ns(rt, this, ns.as_deref(), &local)
}

pub(crate) fn set_attribute_ns(
    rt: &mut Runtime,
    this: NodeId,
    ns: Option<String>,
    qname: String,
    value: String,
) -> Result<(), Exception> {
    let Some(ns) = namespace_of(ns.as_deref()) else {
        return Err(rt.throw_type_error("NamespaceError: unsupported namespace"));
    };
    let local = local_part(&qname).to_string();
    if local.is_empty() || local.contains(|c: char| c.is_ascii_whitespace() || "\"'>/=".contains(c))
    {
        return Err(rt.throw_type_error("InvalidCharacterError: invalid attribute name"));
    }
    mutate(rt, |d| {
        let atom = d.intern(&local)?;
        d.set_attribute(this, ns, atom, &value)
    })?;
    if ns == Namespace::None {
        attribute_changed(rt, this, &local)?;
    }
    Ok(())
}

pub(crate) fn remove_attribute_ns(
    rt: &mut Runtime,
    this: NodeId,
    ns: Option<String>,
    local: String,
) -> Result<(), Exception> {
    let Some(ns) = namespace_of(ns.as_deref()) else {
        return Ok(());
    };
    let Some(atom) = with_doc(rt, |d| d.atoms().get(&local))? else {
        return Ok(());
    };
    mutate(rt, |d| d.remove_attribute(this, ns, atom)).map(|_| ())
}

pub(crate) fn has_attribute_ns(
    rt: &mut Runtime,
    this: NodeId,
    ns: Option<String>,
    local: String,
) -> Result<bool, Exception> {
    Ok(attr_ns(rt, this, ns.as_deref(), &local)?.is_some())
}

pub(crate) fn toggle_attribute(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
    force: Option<bool>,
) -> Result<bool, Exception> {
    let has = has_attribute(rt, this, name.clone())?;
    let want = force.unwrap_or(!has);
    if want && !has {
        write_attr(rt, this, &name, "")?;
    } else if !want && has {
        remove_attribute(rt, this, name)?;
    }
    Ok(want)
}

pub(crate) fn class_list(rt: &mut Runtime, this: NodeId) -> Result<ObjRef, Exception> {
    node_bound_object(rt, this, InterfaceId::DOMTokenList, CLASS_LIST_SLOT)
}

pub(crate) fn matches(
    rt: &mut Runtime,
    this: NodeId,
    selectors: String,
) -> Result<bool, Exception> {
    let q = parent_node::parse(rt, &selectors)?;
    with_doc(rt, |d| d.get(this).is_some_and(|n| q.matches(d, n)))
}

pub(crate) fn webkit_matches_selector(
    rt: &mut Runtime,
    this: NodeId,
    selectors: String,
) -> Result<bool, Exception> {
    matches(rt, this, selectors)
}

pub(crate) fn closest(
    rt: &mut Runtime,
    this: NodeId,
    selectors: String,
) -> Result<Option<NodeId>, Exception> {
    let q = parent_node::parse(rt, &selectors)?;
    with_doc(rt, |d| {
        let mut cur = d.get(this);
        while let Some(n) = cur {
            if n.is_element() && q.matches(d, n) {
                return Some(n.id());
            }
            cur = n.parent();
        }
        None
    })
}

/// Elements below `root` named `name` (`*`: all; HTML elements compare lowercased).
pub(crate) fn by_tag_name(rt: &mut Runtime, root: NodeId, name: &str) -> Result<Value, Exception> {
    let lower = name.to_ascii_lowercase();
    let found = with_doc(rt, |d| {
        let Some(r) = d.get(root) else {
            return Vec::new();
        };
        r.descendants()
            .filter(|e| e.is_element())
            .filter(|e| {
                name == "*"
                    || if e.namespace() == Namespace::Html {
                        e.local_name() == lower
                    } else {
                        e.local_name() == name
                    }
            })
            .map(NodeRef::id)
            .collect()
    })?;
    tree::node_array(rt, found)
}

/// Elements below `root` with every class in `names`.
pub(crate) fn by_class_name(
    rt: &mut Runtime,
    root: NodeId,
    names: &str,
) -> Result<Value, Exception> {
    let wanted: Vec<&str> = names.split_ascii_whitespace().collect();
    let found = with_doc(rt, |d| {
        let (Some(r), Some(class)) = (d.get(root), d.atoms().get("class")) else {
            return Vec::new();
        };
        if wanted.is_empty() {
            return Vec::new();
        }
        r.descendants()
            .filter(|e| e.is_element())
            .filter(|e| {
                let have: Vec<&str> = e
                    .attr(class)
                    .unwrap_or("")
                    .split_ascii_whitespace()
                    .collect();
                wanted.iter().all(|w| have.contains(w))
            })
            .map(NodeRef::id)
            .collect()
    })?;
    tree::node_array(rt, found)
}

pub(crate) fn get_elements_by_tag_name(
    rt: &mut Runtime,
    this: NodeId,
    name: String,
) -> Result<Value, Exception> {
    by_tag_name(rt, this, &name)
}

pub(crate) fn get_elements_by_class_name(
    rt: &mut Runtime,
    this: NodeId,
    names: String,
) -> Result<Value, Exception> {
    by_class_name(rt, this, &names)
}

/// Where `insertAdjacent*` puts things: (parent, reference child).
fn adjacent(
    rt: &mut Runtime,
    this: NodeId,
    place: &str,
) -> Result<Option<(NodeId, Option<NodeId>)>, Exception> {
    let place = place.to_ascii_lowercase();
    let r = with_node(rt, this, |n| match place.as_str() {
        "beforebegin" => Ok(n.parent().map(|p| (p.id(), Some(n.id())))),
        "afterbegin" => Ok(Some((n.id(), n.first_child().map(NodeRef::id)))),
        "beforeend" => Ok(Some((n.id(), None))),
        "afterend" => Ok(n
            .parent()
            .map(|p| (p.id(), n.next_sibling().map(NodeRef::id)))),
        _ => Err(()),
    })?;
    match r {
        Ok(v) => Ok(v),
        Err(()) => Err(rt.throw_type_error("SyntaxError: invalid position")),
    }
}

pub(crate) fn insert_adjacent_element(
    rt: &mut Runtime,
    this: NodeId,
    place: String,
    el: NodeId,
) -> Result<Option<NodeId>, Exception> {
    let Some((p, before)) = adjacent(rt, this, &place)? else {
        return Ok(None);
    };
    tree::insert(rt, p, el, before)?;
    Ok(Some(el))
}

pub(crate) fn insert_adjacent_text(
    rt: &mut Runtime,
    this: NodeId,
    place: String,
    data: String,
) -> Result<(), Exception> {
    let Some((p, before)) = adjacent(rt, this, &place)? else {
        return Ok(());
    };
    let t = mutate(rt, |d| d.create_text(&data))?;
    tree::insert(rt, p, t, before)
}

pub(crate) fn inner_html(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_doc(rt, |d| resincore_html::serialize_children(d, this))
}

pub(crate) fn set_inner_html(
    rt: &mut Runtime,
    this: NodeId,
    html: String,
) -> Result<(), Exception> {
    let frag = tree::parse_fragment(rt, this, &html)?;
    // A template's markup goes into its contents.
    let target = if with_node(rt, this, |n| n.is_html(resincore_common::atoms::TEMPLATE))? {
        super::html_elements::template::content(rt, this)?
    } else {
        this
    };
    tree::remove_children(rt, target)?;
    tree::insert(rt, target, frag, None)
}

pub(crate) fn outer_html(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    with_doc(rt, |d| resincore_html::serialize_node(d, this))
}

pub(crate) fn set_outer_html(
    rt: &mut Runtime,
    this: NodeId,
    html: String,
) -> Result<(), Exception> {
    let Some((parent, next)) = with_node(rt, this, |n| {
        n.parent()
            .map(|p| (p.id(), n.next_sibling().map(NodeRef::id)))
    })?
    else {
        return Ok(());
    };
    if with_node(rt, parent, |p| {
        p.kind() == resincore_dom::NodeKind::Document
    })? {
        return Err(rt.throw_type_error("NoModificationAllowedError: the parent is the document"));
    }
    let frag = tree::parse_fragment(rt, parent, &html)?;
    mutate(rt, |d| d.detach(this))?;
    tree::insert(rt, parent, frag, next)
}

pub(crate) fn insert_adjacent_html(
    rt: &mut Runtime,
    this: NodeId,
    place: String,
    html: String,
) -> Result<(), Exception> {
    let Some((p, before)) = adjacent(rt, this, &place)? else {
        return Err(rt.throw_type_error("NoModificationAllowedError: no parent"));
    };
    let frag = tree::parse_fragment(rt, p, &html)?;
    tree::insert(rt, p, frag, before)
}
