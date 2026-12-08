//! HTML fragment serialization (HTML §13.3 "serializing HTML fragments"), for `innerHTML`
//! and `outerHTML`. Iterative (no recursion on the tree depth) and bounded: output stops at
//! a byte limit.

use resincore_dom::{Document, Namespace, NodeId, NodeKind, NodeRef};

/// Most bytes a serialization produces (the rest is cut, at a character boundary).
pub const MAX_SERIALIZED_BYTES: usize = 64 << 20;

const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];
const RAW_TEXT: &[&str] = &[
    "style",
    "script",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "plaintext",
    "noscript",
];

/// The children of `node` serialized (`innerHTML`). A `<template>` serializes its contents.
pub fn serialize_children(doc: &Document, node: NodeId) -> String {
    let mut out = Out::default();
    if let Some(n) = doc.get(node) {
        let parent = n.template_contents().unwrap_or(n);
        for c in parent.children() {
            out.node(c);
        }
    }
    out.s
}

/// `node` itself serialized (`outerHTML`).
pub fn serialize_node(doc: &Document, node: NodeId) -> String {
    let mut out = Out::default();
    if let Some(n) = doc.get(node) {
        out.node(n);
    }
    out.s
}

#[derive(Default)]
struct Out {
    s: String,
    full: bool,
}

/// What still has to be written for an element whose children are being serialized.
enum Step<'a> {
    Enter(NodeRef<'a>),
    Close(&'a str),
}

impl Out {
    fn push(&mut self, t: &str) {
        if self.full {
            return;
        }
        if self.s.len() + t.len() > MAX_SERIALIZED_BYTES {
            let mut n = MAX_SERIALIZED_BYTES - self.s.len();
            while !t.is_char_boundary(n) {
                n -= 1;
            }
            self.s.push_str(t.get(..n).unwrap_or(""));
            self.full = true;
            return;
        }
        self.s.push_str(t);
    }

    fn escape(&mut self, t: &str, attr: bool) {
        let mut start = 0;
        for (i, c) in t.char_indices() {
            let rep = match c {
                '&' => "&amp;",
                '\u{a0}' => "&nbsp;",
                '"' if attr => "&quot;",
                '<' if !attr => "&lt;",
                '>' if !attr => "&gt;",
                _ => continue,
            };
            self.push(t.get(start..i).unwrap_or(""));
            self.push(rep);
            start = i + c.len_utf8();
        }
        self.push(t.get(start..).unwrap_or(""));
    }

    fn node(&mut self, root: NodeRef<'_>) {
        let mut stack = vec![Step::Enter(root)];
        while let Some(step) = stack.pop() {
            if self.full {
                return;
            }
            let n = match step {
                Step::Close(name) => {
                    self.push("</");
                    self.push(name);
                    self.push(">");
                    continue;
                }
                Step::Enter(n) => n,
            };
            match n.kind() {
                NodeKind::Element => {
                    let name = n.local_name();
                    self.push("<");
                    self.push(name);
                    for a in n.attrs() {
                        self.push(" ");
                        match a.ns {
                            Namespace::XLink => self.push("xlink:"),
                            Namespace::Xml => self.push("xml:"),
                            Namespace::XmlNs if a.name_str != "xmlns" => self.push("xmlns:"),
                            _ => {}
                        }
                        self.push(a.name_str);
                        self.push("=\"");
                        self.escape(a.value, true);
                        self.push("\"");
                    }
                    self.push(">");
                    let html = n.namespace() == Namespace::Html;
                    if html && VOID.contains(&name) {
                        continue;
                    }
                    stack.push(Step::Close(name));
                    let parent = n.template_contents().unwrap_or(n);
                    let kids: Vec<NodeRef<'_>> = parent.children().collect();
                    for c in kids.into_iter().rev() {
                        stack.push(Step::Enter(c));
                    }
                }
                NodeKind::Text => {
                    let raw = n.parent().is_some_and(|p| {
                        p.namespace() == Namespace::Html && RAW_TEXT.contains(&p.local_name())
                    });
                    let t = n.text().unwrap_or("");
                    if raw {
                        self.push(t);
                    } else {
                        self.escape(t, false);
                    }
                }
                NodeKind::Comment => {
                    self.push("<!--");
                    self.push(n.text().unwrap_or(""));
                    self.push("-->");
                }
                NodeKind::DocumentType => {
                    self.push("<!DOCTYPE ");
                    self.push(n.doctype().map_or("", |d| d.name));
                    self.push(">");
                }
                NodeKind::Document | NodeKind::DocumentFragment => {
                    let kids: Vec<NodeRef<'_>> = n.children().collect();
                    for c in kids.into_iter().rev() {
                        stack.push(Step::Enter(c));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let src = "<div id=\"a\" title=\"x&amp;&quot;y\"><p>a &lt; b &amp;&nbsp;c</p><br><!--c-->\
                   <script>if (a < b) {}</script><svg viewBox=\"0 0 1 1\"><path d=\"M0\"></path></svg>\
                   <template><b>t</b></template></div>";
        let d = crate::parse_str(src, &crate::ParseOptions::default()).document;
        let body = d
            .get(d.root())
            .and_then(|r| r.descendants().find(|n| n.local_name() == "body"))
            .expect("body");
        assert_eq!(serialize_children(&d, body.id()), src);
        let div = body.first_child().expect("div");
        assert_eq!(serialize_node(&d, div.id()), src);
    }

    #[test]
    fn deep_trees_do_not_recurse() {
        let src = format!("{}x", "<i>".repeat(5000));
        let d = crate::parse_str(&src, &crate::ParseOptions::default()).document;
        let s = serialize_node(&d, d.root());
        assert!(s.ends_with("</i></body></html>"), "{}", &s[s.len() - 40..]);
    }
}
