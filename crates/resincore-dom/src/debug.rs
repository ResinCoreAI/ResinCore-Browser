//! Test-format serializer (phase-1 design §7.4).

use core::fmt::{self, Write};

use crate::store::{NONE, Store};
use crate::{Document, Namespace, NodeId, NodeKind};

/// Write the subtree under `root` (its children and their descendants, not `root` itself) in
/// the html5lib-tests `#document` format: each line is `"| "` plus two spaces per level;
/// attributes follow their element one level deeper, sorted by name; elements outside the HTML
/// namespace print as `<svg name>` / `<math name>`; namespaced attributes as `xlink href`;
/// template contents appear under a `content` line. Every line ends with `\n`.
///
/// Iterative (no recursion over depth). A dead `root` writes nothing.
pub fn write_html5lib_tree(doc: &Document, root: NodeId, out: &mut dyn Write) -> fmt::Result {
    let store = doc.store();
    if !doc.is_alive(root) {
        return Ok(());
    }
    let r = root.index();
    let walker = Walker { store };
    // Bound on steps: each node is entered once and left once; a corrupted structure cannot
    // make the loop run forever.
    let mut budget = (store.live() as u64 + 1) * 4;
    let mut cur = walker.first_child(r);
    let mut depth = 0usize;
    let mut attrs: Vec<(String, &str)> = Vec::new();
    while let Some(n) = cur {
        budget = budget.checked_sub(1).ok_or(fmt::Error)?;
        write_node(doc, n, depth, &mut attrs, out)?;
        if let Some(c) = walker.first_child(n) {
            cur = Some(c);
            depth += 1;
            continue;
        }
        let mut up = n;
        cur = loop {
            budget = budget.checked_sub(1).ok_or(fmt::Error)?;
            if let Some(s) = walker.next_sibling(up) {
                break Some(s);
            }
            let p = store.virtual_parent(up);
            if p == NONE || p == r {
                break None;
            }
            up = p;
            depth = depth.saturating_sub(1);
        };
    }
    Ok(())
}

/// Tree view where a template's contents fragment is its first child (printed as `content`).
struct Walker<'a> {
    store: &'a Store,
}

impl Walker<'_> {
    fn first_child(&self, i: u32) -> Option<u32> {
        let n = self.store.node(i);
        if let Some(tc) = self.store.template_contents_of(n) {
            return Some(tc);
        }
        some(n.first_child())
    }

    fn next_sibling(&self, i: u32) -> Option<u32> {
        let n = self.store.node(i);
        match n.template_host() {
            Some(host) if n.parent() == NONE => some(self.store.node(host).first_child()),
            _ => some(n.next_sibling()),
        }
    }
}

fn some(i: u32) -> Option<u32> {
    (i != NONE).then_some(i)
}

fn line(out: &mut dyn Write, depth: usize) -> fmt::Result {
    out.write_str("| ")?;
    for _ in 0..depth {
        out.write_str("  ")?;
    }
    Ok(())
}

fn write_node<'d>(
    doc: &'d Document,
    i: u32,
    depth: usize,
    attrs: &mut Vec<(String, &'d str)>,
    out: &mut dyn Write,
) -> fmt::Result {
    let Some(node) = doc.store().id_of(i).and_then(|id| doc.get(id)) else {
        return Ok(());
    };
    line(out, depth)?;
    match node.kind() {
        NodeKind::Element => {
            match node.namespace() {
                Namespace::Svg => write!(out, "<svg {}>", node.local_name())?,
                Namespace::MathMl => write!(out, "<math {}>", node.local_name())?,
                _ => write!(out, "<{}>", node.local_name())?,
            }
            out.write_char('\n')?;
            attrs.clear();
            for a in node.attrs() {
                let prefix = match a.ns {
                    Namespace::XLink => "xlink ",
                    Namespace::Xml => "xml ",
                    Namespace::XmlNs => "xmlns ",
                    _ => "",
                };
                attrs.push((format!("{prefix}{}", a.name_str), a.value));
            }
            attrs.sort_unstable();
            for (name, value) in attrs.iter() {
                line(out, depth + 1)?;
                writeln!(out, "{name}=\"{value}\"")?;
            }
        }
        NodeKind::Text => writeln!(out, "\"{}\"", node.text().unwrap_or(""))?,
        NodeKind::Comment => writeln!(out, "<!-- {} -->", node.text().unwrap_or(""))?,
        NodeKind::DocumentType => {
            let d = node.doctype();
            let (name, public_id, system_id) =
                d.map_or(("", "", ""), |d| (d.name, d.public_id, d.system_id));
            if public_id.is_empty() && system_id.is_empty() {
                writeln!(out, "<!DOCTYPE {name}>")?;
            } else {
                writeln!(out, "<!DOCTYPE {name} \"{public_id}\" \"{system_id}\">")?;
            }
        }
        NodeKind::DocumentFragment => {
            // Only template contents are reachable here (fragments cannot be children).
            out.write_str("content\n")?;
        }
        NodeKind::Document => out.write_str("#document\n")?,
    }
    Ok(())
}
