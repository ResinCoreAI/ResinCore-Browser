//! Test documents built directly with the `resincore-dom` API (no parser).

#![allow(dead_code)]

use resincore_dom::{Document, Namespace, NodeId};
use resincore_dump::{LinkMode, RenderStats, TextOptions, render_text};

/// A node to build.
pub enum N {
    /// HTML element: name, attributes, children.
    E(&'static str, Vec<(&'static str, String)>, Vec<N>),
    /// Element in another namespace.
    F(Namespace, &'static str, Vec<N>),
    /// Text.
    T(String),
    /// Comment.
    C(&'static str),
}

/// Text node.
pub fn t(s: &str) -> N {
    N::T(s.to_owned())
}

/// HTML element without attributes.
pub fn e(name: &'static str, kids: Vec<N>) -> N {
    N::E(name, Vec::new(), kids)
}

/// HTML element with attributes.
pub fn ea(name: &'static str, attrs: &[(&'static str, &str)], kids: Vec<N>) -> N {
    N::E(
        name,
        attrs.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
        kids,
    )
}

/// SVG element.
pub fn svg(name: &'static str, kids: Vec<N>) -> N {
    N::F(Namespace::Svg, name, kids)
}

fn add(doc: &mut Document, parent: NodeId, n: &N) {
    let id = match n {
        N::E(name, attrs, kids) => {
            let atom = doc.intern(name).unwrap();
            let id = doc.create_element(Namespace::Html, atom).unwrap();
            for (k, v) in attrs {
                let a = doc.intern(k).unwrap();
                doc.set_attribute(id, Namespace::None, a, v).unwrap();
            }
            doc.append_child(parent, id).unwrap();
            for k in kids {
                add(doc, id, k);
            }
            return;
        }
        N::F(ns, name, kids) => {
            let atom = doc.intern(name).unwrap();
            let id = doc.create_element(*ns, atom).unwrap();
            doc.append_child(parent, id).unwrap();
            for k in kids {
                add(doc, id, k);
            }
            return;
        }
        N::T(s) => doc.create_text(s).unwrap(),
        N::C(s) => doc.create_comment(s).unwrap(),
    };
    doc.append_child(parent, id).unwrap();
}

/// `<html><head>…</head><body>…</body></html>`.
pub fn page(head: Vec<N>, body: Vec<N>) -> Document {
    let mut doc = Document::new();
    let root = doc.root();
    let dt = doc.create_doctype("html", "", "").unwrap();
    doc.append_child(root, dt).unwrap();
    add(
        &mut doc,
        root,
        &e("html", vec![e("head", head), e("body", body)]),
    );
    doc
}

/// A page with only a body.
pub fn body(kids: Vec<N>) -> Document {
    page(Vec::new(), kids)
}

/// Render with `opts`.
pub fn render_opts(doc: &Document, opts: &TextOptions) -> (String, RenderStats) {
    let mut out = Vec::new();
    let stats = render_text(doc, opts, &mut out).unwrap();
    assert_eq!(stats.bytes, out.len() as u64);
    assert_eq!(
        stats.lines,
        out.iter().filter(|&&b| b == b'\n').count() as u64
    );
    (String::from_utf8(out).unwrap(), stats)
}

/// Render at `width` with numbered links and no base URL.
pub fn render_w(doc: &Document, width: u16) -> String {
    render_opts(
        doc,
        &TextOptions {
            width,
            ..TextOptions::default()
        },
    )
    .0
}

/// Render with the default options (width 80).
pub fn render(doc: &Document) -> String {
    render_w(doc, 80)
}

/// Render without link numbers.
pub fn render_no_links(doc: &Document) -> String {
    render_opts(
        doc,
        &TextOptions {
            links: LinkMode::None,
            ..TextOptions::default()
        },
    )
    .0
}

/// Lines of `text` joined with `\n` and a final `\n` (expected output helper).
pub fn lines(l: &[&str]) -> String {
    let mut s = l.join("\n");
    s.push('\n');
    s
}
