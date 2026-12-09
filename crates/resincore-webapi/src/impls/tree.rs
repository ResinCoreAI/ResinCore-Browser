//! Tree mutation shared by `Node`, `ParentNode`, `ChildNode` and `innerHTML` (DOM §4.2.3
//! "mutation algorithms"): insertion that unpacks document fragments, the "converting nodes
//! into a node" step for `append(...)`-style methods, cloning (also across documents, for
//! parsed fragments), and what insertion means for script elements (HTML §4.12.1.1).

use resincore_common::atoms;
use resincore_dom::{Document, DomError, Namespace, NodeId, NodeKind, NodeRef};
use resincore_html::{ScriptKind, script_kind};
use resincore_script::vm::{Exception, Runtime, Value};

use super::event_target::report;
use super::{mutate, with_doc, with_node, with_state};
use crate::binding::wrap_node;
use crate::generated::InterfaceId;
use crate::hooks::ConsoleLevel;
use crate::state::MAX_INSERTED_SCRIPTS;

/// A static Array of the wrappers of `nodes` (the subset's stand-in for `NodeList` and
/// `HTMLCollection`).
pub(crate) fn node_array(rt: &mut Runtime, nodes: Vec<NodeId>) -> Result<Value, Exception> {
    let mut items = Vec::with_capacity(nodes.len());
    for n in nodes {
        items.push(wrap_node(rt, n)?);
    }
    Ok(Value::object(rt.create_array(items)))
}

/// Whether `node` is in the document (DOM "connected"; template contents are not).
pub(crate) fn connected(d: &Document, node: NodeId) -> bool {
    let mut cur = d.get(node);
    let mut steps = 0;
    while let Some(n) = cur {
        if n.id() == d.root() {
            return true;
        }
        steps += 1;
        if steps > 1 << 20 {
            return false;
        }
        cur = n.parent();
    }
    false
}

/// DOM "ensure pre-insertion validity" (the checks the tree store does not make itself):
/// `node` is not an inclusive ancestor of `parent`, and `before` is a child of `parent`.
fn validate(
    d: &Document,
    parent: NodeId,
    node: NodeId,
    before: Option<NodeId>,
) -> Result<(), DomError> {
    let p = d.get(parent).ok_or(DomError::StaleNode)?;
    let mut cur = Some(p);
    while let Some(n) = cur {
        if n.id() == node {
            return Err(DomError::HierarchyRequest);
        }
        cur = n.parent().or_else(|| n.template_host());
    }
    if let Some(c) = before {
        if d.get(c).and_then(NodeRef::parent).map(NodeRef::id) != Some(parent) {
            return Err(DomError::StaleNode);
        }
    }
    Ok(())
}

/// Insert `node` into `parent` before `before` (DOM "pre-insert"): a document fragment
/// moves its children instead of itself; `node` leaves its old place first. Then the
/// insertion steps of the inserted nodes run.
pub(crate) fn insert(
    rt: &mut Runtime,
    parent: NodeId,
    node: NodeId,
    before: Option<NodeId>,
) -> Result<(), Exception> {
    let before = if before == Some(node) {
        with_node(rt, node, |n| n.next_sibling().map(NodeRef::id))?
    } else {
        before
    };
    let moved = mutate(rt, |d| {
        validate(d, parent, node, before)?;
        let n = d.get(node).ok_or(DomError::StaleNode)?;
        let moved: Vec<NodeId> = if n.kind() == NodeKind::DocumentFragment {
            n.children().map(NodeRef::id).collect()
        } else {
            vec![node]
        };
        for &m in &moved {
            d.detach(m)?;
            d.insert_before(parent, m, before)?;
        }
        Ok(moved)
    })?;
    inserted(rt, parent, &moved)
}

/// DOM "converting nodes into a node" for `append(...)` and friends: nodes stay, anything
/// else becomes a Text node of its string value.
pub(crate) fn convert_nodes(
    rt: &mut Runtime,
    values: Vec<Value>,
) -> Result<Vec<NodeId>, Exception> {
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        let node = rt.host_info(v).and_then(|(tag, id)| {
            let iface = InterfaceId::from_tag(tag)?;
            iface
                .inherits(InterfaceId::Node)
                .then(|| crate::state::node_from_host_id(id))
                .flatten()
        });
        match node {
            Some(n) => out.push(n),
            None => {
                let s = rt.convert_to_string(v)?;
                out.push(mutate(rt, |d| d.create_text(&s))?);
            }
        }
    }
    Ok(out)
}

/// Insert each of `nodes` (from [`convert_nodes`]) before `before`.
pub(crate) fn insert_all(
    rt: &mut Runtime,
    parent: NodeId,
    nodes: Vec<NodeId>,
    before: Option<NodeId>,
) -> Result<(), Exception> {
    // A reference node that is one of the nodes moves with them: use the first following
    // sibling that is not (DOM "viable next sibling").
    let mut before = before;
    while let Some(b) = before.filter(|b| nodes.contains(b)) {
        before = with_node(rt, b, |n| n.next_sibling().map(NodeRef::id))?;
    }
    for n in nodes {
        insert(rt, parent, n, before)?;
    }
    Ok(())
}

/// Remove every child of `parent`.
pub(crate) fn remove_children(rt: &mut Runtime, parent: NodeId) -> Result<(), Exception> {
    mutate(rt, |d| {
        while let Some(c) = d.get(parent).and_then(|n| n.first_child()).map(NodeRef::id) {
            d.detach(c)?;
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------- scripts

/// The insertion steps after `moved` went into `parent`: script elements that became
/// connected are prepared, and so is a script element whose text changed.
pub(crate) fn inserted(
    rt: &mut Runtime,
    parent: NodeId,
    moved: &[NodeId],
) -> Result<(), Exception> {
    let scripts = with_doc(rt, |d| {
        if !connected(d, parent) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if d.get(parent).is_some_and(is_script) {
            out.push(parent);
        }
        for &m in moved {
            if let Some(n) = d.get(m) {
                out.extend(
                    std::iter::once(n)
                        .chain(n.descendants())
                        .filter(|&x| is_script(x))
                        .map(NodeRef::id),
                );
            }
        }
        out
    })?;
    for s in scripts {
        prepare(rt, s)?;
    }
    Ok(())
}

fn is_script(n: NodeRef<'_>) -> bool {
    n.is_html(atoms::SCRIPT)
}

/// The text of a script element (its Text children).
pub(crate) fn child_text(n: NodeRef<'_>) -> String {
    n.children()
        .filter(|c| c.kind() == NodeKind::Text)
        .filter_map(NodeRef::text)
        .collect()
}

/// HTML "prepare the script element" for a script that script inserted (or whose `src` or
/// text changed while connected). External scripts go to the host
/// ([`crate::WebRealm::take_inserted_scripts`]); inline ones run at once.
pub(crate) fn prepare(rt: &mut Runtime, el: NodeId) -> Result<(), Exception> {
    let started = with_state(rt, |s| s.started_scripts.contains(&el))?;
    if started {
        return Ok(());
    }
    let info = with_doc(rt, |d| {
        let n = d.get(el)?;
        if !connected(d, el) {
            return None;
        }
        let kind = script_kind(n.attr(atoms::TYPE), n.attr(atoms::LANGUAGE));
        let nonce = n.attr(atoms::NONCE).map(str::to_owned);
        Some((kind, n.attr(atoms::SRC).is_some(), child_text(n), nonce))
    })?;
    let Some((kind, has_src, text, nonce)) = info else {
        return Ok(());
    };
    if !has_src && text.is_empty() {
        return Ok(());
    }
    with_state(rt, |s| s.started_scripts.insert(el))?;
    match kind {
        None => return Ok(()),
        Some(ScriptKind::Module) => {
            return with_state(rt, |s| {
                s.hooks.console(
                    ConsoleLevel::Warn,
                    "module scripts are not supported yet; one was skipped",
                );
            });
        }
        Some(ScriptKind::Classic) => {}
    }
    if has_src {
        return with_state(rt, |s| {
            if s.inserted_scripts.len() < MAX_INSERTED_SCRIPTS {
                s.inserted_scripts.push(el);
            }
        });
    }
    let allowed = with_state(rt, |s| {
        let ok = s.csp.allows_inline_script(nonce.as_deref(), &text);
        if !ok {
            s.hooks.console(
                ConsoleLevel::Error,
                "Refused to execute an inline script because it violates the Content Security                  Policy",
            );
        }
        ok
    })?;
    if !allowed {
        return Ok(());
    }
    let prev = with_state(rt, |s| s.current_script.replace(el))?;
    let r = rt.run_nested_script(&text).map(|_| ());
    with_state(rt, |s| s.current_script = prev)?;
    report(rt, r)
}

// ---------------------------------------------------------------------------- cloning

/// One node of a [`Snapshot`].
enum Item {
    Element {
        ns: Namespace,
        name: String,
        attrs: Vec<(Namespace, String, String)>,
    },
    Text(String),
    Comment(String),
    Doctype(String, String, String),
    Fragment,
}

/// A subtree copied out of a document, to be built again in this or another one.
pub(crate) struct Snapshot {
    /// Each node with the index of its parent in the list and whether it belongs to the
    /// parent's template contents.
    items: Vec<(Item, Option<usize>, bool)>,
}

/// Most nodes one snapshot copies (the document's own limits apply on top).
const MAX_SNAPSHOT_NODES: usize = 1 << 22;

impl Snapshot {
    /// Copy `node` (with its descendants if `deep`; template contents included).
    pub(crate) fn take(d: &Document, node: NodeId, deep: bool) -> Option<Snapshot> {
        let root = d.get(node)?;
        let mut items = Vec::new();
        let mut stack = vec![(root, None, false)];
        while let Some((n, parent, in_template)) = stack.pop() {
            if items.len() >= MAX_SNAPSHOT_NODES {
                break;
            }
            let item = match n.kind() {
                NodeKind::Element => Item::Element {
                    ns: n.namespace(),
                    name: n.local_name().to_string(),
                    attrs: n
                        .attrs()
                        .map(|a| (a.ns, a.name_str.to_string(), a.value.to_string()))
                        .collect(),
                },
                NodeKind::Text => Item::Text(n.text().unwrap_or("").to_string()),
                NodeKind::Comment => Item::Comment(n.text().unwrap_or("").to_string()),
                NodeKind::DocumentType => {
                    let dt = n.doctype();
                    Item::Doctype(
                        dt.map_or(String::new(), |t| t.name.to_string()),
                        dt.map_or(String::new(), |t| t.public_id.to_string()),
                        dt.map_or(String::new(), |t| t.system_id.to_string()),
                    )
                }
                // A document clones as a fragment of its children (callers never clone
                // the document node itself into a tree).
                NodeKind::DocumentFragment | NodeKind::Document => Item::Fragment,
            };
            let index = items.len();
            items.push((item, parent, in_template));
            if !deep {
                break;
            }
            let kids: Vec<NodeRef<'_>> = n.children().collect();
            for c in kids.into_iter().rev() {
                stack.push((c, Some(index), false));
            }
            if let Some(t) = n.template_contents() {
                let kids: Vec<NodeRef<'_>> = t.children().collect();
                for c in kids.into_iter().rev() {
                    stack.push((c, Some(index), true));
                }
            }
        }
        Some(Snapshot { items })
    }

    /// Build the copy in `d`; returns its root (detached).
    pub(crate) fn build(&self, d: &mut Document) -> Result<NodeId, DomError> {
        let mut ids: Vec<NodeId> = Vec::with_capacity(self.items.len());
        let mut contents: Vec<Option<NodeId>> = Vec::with_capacity(self.items.len());
        for (item, parent, in_template) in &self.items {
            let id = match item {
                Item::Element { ns, name, attrs } => {
                    let atom = d.intern(name)?;
                    let e = d.create_element(*ns, atom)?;
                    for (ans, an, av) in attrs {
                        let a = d.intern(an)?;
                        d.set_attribute(e, *ans, a, av)?;
                    }
                    e
                }
                Item::Text(t) => d.create_text(t)?,
                Item::Comment(t) => d.create_comment(t)?,
                Item::Doctype(n, p, s) => d.create_doctype(n, p, s)?,
                Item::Fragment => d.create_fragment()?,
            };
            let is_template = matches!(item, Item::Element { ns: Namespace::Html, name, .. } if name == "template");
            let frag = if is_template {
                let f = d.create_fragment()?;
                d.set_template_contents(id, f)?;
                Some(f)
            } else {
                None
            };
            if let Some(p) = parent {
                let target = if *in_template {
                    contents.get(*p).copied().flatten()
                } else {
                    ids.get(*p).copied()
                };
                if let Some(t) = target {
                    d.append_child(t, id)?;
                }
            }
            ids.push(id);
            contents.push(frag);
        }
        ids.first().copied().ok_or(DomError::StaleNode)
    }
}

/// `node` cloned (DOM "clone a node"), in the realm's document. A script that was already
/// started stays so in the copy (HTML "cloning steps").
pub(crate) fn clone(rt: &mut Runtime, node: NodeId, deep: bool) -> Result<NodeId, Exception> {
    let snap = with_doc(rt, |d| Snapshot::take(d, node, deep))?;
    let Some(snap) = snap else {
        return Err(rt.throw_type_error("NotFoundError: the node no longer exists"));
    };
    let copy = mutate(rt, |d| snap.build(d))?;
    let pairs = with_doc(rt, |d| {
        let (Some(a), Some(b)) = (d.get(node), d.get(copy)) else {
            return Vec::new();
        };
        std::iter::once(a)
            .chain(a.descendants())
            .zip(std::iter::once(b).chain(b.descendants()))
            .filter(|(x, _)| is_script(*x))
            .map(|(x, y)| (x.id(), y.id()))
            .collect::<Vec<_>>()
    })?;
    with_state(rt, |s| {
        for (from, to) in pairs {
            if s.started_scripts.contains(&from) {
                s.started_scripts.insert(to);
            }
        }
    })?;
    Ok(copy)
}

/// Parse `html` as the children of `context` (HTML fragment parsing) and build the result in
/// the realm's document as a fragment. Script elements in it never run ("already started").
pub(crate) fn parse_fragment(
    rt: &mut Runtime,
    context: NodeId,
    html: &str,
) -> Result<NodeId, Exception> {
    if html.len() > resincore_html::MAX_SERIALIZED_BYTES {
        return Err(rt.throw_range_error("markup too large"));
    }
    let ctx = with_node(rt, context, |n| {
        let (ns, name) = if n.kind() == NodeKind::Element {
            (n.namespace(), n.local_name().to_string())
        } else {
            (Namespace::Html, "body".to_string())
        };
        (ns, name, n.document().quirks_mode())
    })?;
    let opts = resincore_html::ParseOptions {
        scripting: true,
        ..resincore_html::ParseOptions::default()
    };
    let fc = resincore_html::FragmentContext {
        namespace: ctx.0,
        local_name: &ctx.1,
        quirks_mode: ctx.2,
    };
    let parsed = resincore_html::parse_fragment(html, &fc, &opts).document;
    // The fragment is the children of the result's <html> element.
    let html_el = parsed.document_element().map(NodeRef::id);
    let snap = html_el.and_then(|h| Snapshot::take(&parsed, h, true));
    let frag = mutate(rt, |d| {
        let f = d.create_fragment()?;
        if let Some(s) = &snap {
            let copy = s.build(d)?;
            d.reparent_children(copy, f)?;
            d.destroy(copy)?;
        }
        Ok(f)
    })?;
    let scripts = with_doc(rt, |d| {
        d.get(frag)
            .map(|f| {
                f.descendants()
                    .filter(|&n| is_script(n))
                    .map(NodeRef::id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    })?;
    with_state(rt, |s| s.started_scripts.extend(scripts))?;
    Ok(frag)
}
