//! Unit tests of `resincore-dom` (phase-1 design §7, §14.3 D). They live inside the crate so they
//! can drive the private `Op` enum exhaustively.

use std::sync::{Arc, Mutex};

use resincore_common::{Atom, atoms};

use crate::store::Op;
use crate::*;

// ---------------------------------------------------------------- helpers

type Log = Arc<Mutex<Vec<(u64, String)>>>;

struct Recorder(Log);

impl MutationObserver for Recorder {
    fn on_mutation(&mut self, version: u64, record: &MutationRecord<'_>) {
        if let Ok(mut log) = self.0.lock() {
            log.push((version, format!("{record:?}")));
        }
    }
}

fn observed(doc: &mut Document) -> Log {
    let log: Log = Arc::default();
    doc.set_observer(Some(Box::new(Recorder(log.clone()))));
    log
}

fn log_len(log: &Log) -> usize {
    log.lock().map(|l| l.len()).unwrap_or(0)
}

fn el(doc: &mut Document, name: Atom) -> NodeId {
    doc.create_element(Namespace::Html, name).unwrap()
}

fn tree(doc: &Document) -> String {
    let mut s = String::new();
    debug::write_html5lib_tree(doc, doc.root(), &mut s).unwrap();
    s
}

fn check(doc: &Document) {
    if let Err(e) = doc.check_invariants() {
        panic!("invariant violated: {e}");
    }
}

/// SplitMix64: small, fixed-seed PRNG for reproducible tests.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

// ---------------------------------------------------------------- layout

#[test]
fn node_is_36_bytes() {
    // Pinned (phase-1 design §7.1): growing `Node` needs a reason in the PR.
    assert_eq!(core::mem::size_of::<Node>(), 36);
    assert_eq!(core::mem::size_of::<NodeId>(), 8);
    assert_eq!(core::mem::size_of::<Option<NodeId>>(), 8);
    assert_eq!(core::mem::size_of::<Atom>(), 4);
}

#[test]
fn document_is_send() {
    fn is_send<T: Send>() {}
    is_send::<Document>();
}

// ---------------------------------------------------------------- reads

#[test]
fn build_and_read() {
    let mut doc = Document::new();
    let root = doc.root();
    assert_eq!(doc.node_count(), 1);
    assert_eq!(doc.get(root).map(|r| r.kind()), Some(NodeKind::Document));
    assert!(doc.document_element().is_none());
    let dt = doc.create_doctype("html", "", "").unwrap();
    let html = el(&mut doc, atoms::HTML);
    let body = el(&mut doc, atoms::BODY);
    let p = el(&mut doc, atoms::P);
    let t = doc.create_text("hello").unwrap();
    let c = doc.create_comment("note").unwrap();
    doc.append_child(root, dt).unwrap();
    doc.append_child(root, html).unwrap();
    doc.append_child(html, body).unwrap();
    doc.append_child(body, p).unwrap();
    doc.append_child(p, t).unwrap();
    doc.insert_before(body, c, Some(p)).unwrap();
    doc.set_attribute(p, Namespace::None, atoms::CLASS, "x y")
        .unwrap();
    let custom = doc.intern("data-custom").unwrap();
    doc.set_attribute(p, Namespace::None, custom, "1").unwrap();
    check(&doc);

    let de = doc.document_element().unwrap();
    assert_eq!(de.id(), html);
    assert!(de.is_html(atoms::HTML));
    assert_eq!(de.local_name(), "html");
    let b = doc.get(body).unwrap();
    let kids: Vec<NodeKind> = b.children().map(|c| c.kind()).collect();
    assert_eq!(kids, vec![NodeKind::Comment, NodeKind::Element]);
    let pr = doc.get(p).unwrap();
    assert_eq!(pr.parent().map(|n| n.id()), Some(body));
    assert_eq!(pr.prev_sibling().map(|n| n.id()), Some(c));
    assert!(pr.next_sibling().is_none());
    assert_eq!(pr.attr(atoms::CLASS), Some("x y"));
    assert_eq!(pr.attr(custom), Some("1"));
    assert_eq!(pr.attr(atoms::ID), None);
    let names: Vec<&str> = pr.attrs().map(|a| a.name_str).collect();
    assert_eq!(names, vec!["class", "data-custom"]);
    assert_eq!(pr.attrs().len(), 2);
    assert_eq!(doc.get(t).unwrap().text(), Some("hello"));
    assert_eq!(doc.get(c).unwrap().text(), Some("note"));
    assert_eq!(doc.get(p).unwrap().text(), None);
    let d = doc.get(dt).unwrap().doctype().unwrap();
    assert_eq!((d.name, d.public_id, d.system_id), ("html", "", ""));
    let order: Vec<NodeId> = doc
        .get(root)
        .unwrap()
        .descendants()
        .map(|n| n.id())
        .collect();
    assert_eq!(order, vec![dt, html, body, c, p, t]);
    let sub: Vec<NodeId> = doc
        .get(body)
        .unwrap()
        .descendants()
        .map(|n| n.id())
        .collect();
    assert_eq!(sub, vec![c, p, t]);
    assert_eq!(doc.get(t).unwrap().descendants().count(), 0);
    assert_eq!(
        doc.get(root).unwrap().first_child().map(|n| n.id()),
        Some(dt)
    );
    assert_eq!(
        doc.get(root).unwrap().last_child().map(|n| n.id()),
        Some(html)
    );
    assert_eq!(doc.node_count(), 7);
    assert!(format!("{:?}", doc.get(p).unwrap()).contains("\"p\""));
    assert!(format!("{doc:?}").contains("nodes: 7"));
}

// ---------------------------------------------------------------- the single write path

/// Calls the public method that corresponds to `op`. Exhaustive: a new `Op` variant does not
/// compile until it is exercised here.
fn call(doc: &mut Document, op: Op<'_>) -> Result<(), DomError> {
    match op {
        Op::CreateElement { ns, name } => doc.create_element(ns, name).map(drop),
        Op::CreateText { data } => doc.create_text(data).map(drop),
        Op::CreateComment { data } => doc.create_comment(data).map(drop),
        Op::CreateDoctype {
            name,
            public_id,
            system_id,
        } => doc.create_doctype(name, public_id, system_id).map(drop),
        Op::CreateFragment => doc.create_fragment().map(drop),
        Op::AppendChild { parent, child } => doc.append_child(parent, child),
        Op::InsertBefore {
            parent,
            child,
            reference,
        } => doc.insert_before(parent, child, reference),
        Op::Detach { node } => doc.detach(node),
        Op::ReparentChildren { from, to } => doc.reparent_children(from, to),
        Op::Destroy { node } => doc.destroy(node),
        Op::SetAttribute {
            element,
            ns,
            name,
            value,
        } => doc.set_attribute(element, ns, name, value),
        Op::RemoveAttribute { element, ns, name } => {
            doc.remove_attribute(element, ns, name).map(drop)
        }
        Op::SetAttributes { element, attrs } => doc.set_attributes(element, attrs),
        Op::AppendText { node, data } => doc.append_text(node, data),
        Op::SetText { node, data } => doc.set_text(node, data),
        Op::SetTemplateContents { template, fragment } => {
            doc.set_template_contents(template, fragment)
        }
        Op::SetQuirksMode { mode } => {
            doc.set_quirks_mode(mode);
            Ok(())
        }
        Op::Intern { s } => doc.intern(s).map(drop),
        Op::Compact => {
            doc.compact();
            Ok(())
        }
    }
}

const OP_VARIANTS: usize = 19;

/// Exhaustive variant numbering, used to prove the sample list below covers every variant.
fn variant(op: &Op<'_>) -> usize {
    match op {
        Op::CreateElement { .. } => 0,
        Op::CreateText { .. } => 1,
        Op::CreateComment { .. } => 2,
        Op::CreateDoctype { .. } => 3,
        Op::CreateFragment => 4,
        Op::AppendChild { .. } => 5,
        Op::InsertBefore { .. } => 6,
        Op::Detach { .. } => 7,
        Op::ReparentChildren { .. } => 8,
        Op::Destroy { .. } => 9,
        Op::SetAttribute { .. } => 10,
        Op::RemoveAttribute { .. } => 11,
        Op::AppendText { .. } => 12,
        Op::SetText { .. } => 13,
        Op::SetTemplateContents { .. } => 14,
        Op::SetQuirksMode { .. } => 15,
        Op::Intern { .. } => 16,
        Op::Compact => 17,
        Op::SetAttributes { .. } => 18,
    }
}

/// Fresh fixture plus one valid op per variant (each applied to its own fixture).
fn fixture() -> (Document, [NodeId; 6]) {
    let mut doc = Document::new();
    let root = doc.root();
    let div = el(&mut doc, atoms::DIV);
    let span = el(&mut doc, atoms::SPAN);
    let text = doc.create_text("abc").unwrap();
    let template = el(&mut doc, atoms::TEMPLATE);
    let frag = doc.create_fragment().unwrap();
    doc.append_child(root, div).unwrap();
    doc.append_child(div, text).unwrap();
    doc.set_attribute(div, Namespace::None, atoms::ID, "a")
        .unwrap();
    (doc, [root, div, span, text, template, frag])
}

fn sample_ops(ids: [NodeId; 6]) -> Vec<Op<'static>> {
    let [_root, div, span, text, template, frag] = ids;
    vec![
        Op::CreateElement {
            ns: Namespace::Svg,
            name: atoms::SVG,
        },
        Op::CreateText { data: "t" },
        Op::CreateComment { data: "c" },
        Op::CreateDoctype {
            name: "html",
            public_id: "p",
            system_id: "s",
        },
        Op::CreateFragment,
        Op::AppendChild {
            parent: div,
            child: span,
        },
        Op::InsertBefore {
            parent: div,
            child: span,
            reference: Some(text),
        },
        Op::Detach { node: text },
        Op::ReparentChildren {
            from: div,
            to: span,
        },
        Op::Destroy { node: div },
        Op::SetAttribute {
            element: div,
            ns: Namespace::None,
            name: atoms::CLASS,
            value: "v",
        },
        Op::RemoveAttribute {
            element: div,
            ns: Namespace::None,
            name: atoms::ID,
        },
        Op::SetAttributes {
            element: div,
            attrs: &[
                (Namespace::None, atoms::CLASS, "v"),
                (Namespace::XLink, atoms::HREF, "h"),
            ],
        },
        Op::AppendText {
            node: text,
            data: "d",
        },
        Op::SetText {
            node: text,
            data: "z",
        },
        Op::SetTemplateContents {
            template,
            fragment: frag,
        },
        Op::SetQuirksMode {
            mode: QuirksMode::Quirks,
        },
        Op::Intern { s: "x-new-name" },
        Op::Compact,
    ]
}

#[test]
fn every_op_bumps_version_and_records() {
    let (_, ids) = fixture();
    let ops = sample_ops(ids);
    let mut covered = [false; OP_VARIANTS];
    for op in ops {
        covered[variant(&op)] = true;
        let (mut doc, _) = fixture();
        let log = observed(&mut doc);
        let before = doc.version();
        call(&mut doc, op).unwrap_or_else(|e| panic!("{op:?}: {e:?}"));
        let records = log.lock().unwrap().clone();
        if op.observable() {
            assert_eq!(doc.version(), before + 1, "{op:?}");
            assert!(!records.is_empty(), "{op:?} sent no record");
            assert!(records.iter().all(|(v, _)| *v == before + 1), "{op:?}");
        } else {
            assert_eq!(doc.version(), before, "{op:?}");
            assert!(records.is_empty(), "{op:?}");
        }
        check(&doc);
    }
    assert!(covered.iter().all(|c| *c), "sample_ops misses a variant");
}

#[test]
fn failed_ops_change_nothing() {
    let (mut doc, [_, div, _, text, _, _]) = fixture();
    let log = observed(&mut doc);
    let before = (doc.version(), tree(&doc), doc.node_count());
    assert_eq!(doc.append_child(text, div), Err(DomError::WrongKind));
    assert_eq!(
        doc.set_attribute(text, Namespace::None, atoms::ID, "x"),
        Err(DomError::WrongKind)
    );
    assert_eq!(doc.append_text(div, "x"), Err(DomError::WrongKind));
    assert_eq!((doc.version(), tree(&doc), doc.node_count()), before);
    assert_eq!(log_len(&log), 0);
}

#[test]
fn dead_ids_rejected_by_every_method() {
    let (mut doc, [root, div, span, text, template, frag]) = fixture();
    let dead_el = el(&mut doc, atoms::B);
    let dead_text = doc.create_text("gone").unwrap();
    let dead_frag = doc.create_fragment().unwrap();
    doc.destroy(dead_el).unwrap();
    doc.destroy(dead_text).unwrap();
    doc.destroy(dead_frag).unwrap();
    // Reuse the slots: old ids must stay dead.
    let reused: Vec<NodeId> = (0..3).map(|_| el(&mut doc, atoms::I)).collect();
    assert!(reused.iter().any(|r| r.index() == dead_el.index()));
    for dead in [dead_el, dead_text, dead_frag] {
        assert!(!doc.is_alive(dead));
        assert!(doc.get(dead).is_none());
    }
    let v = doc.version();
    let stale = Err(DomError::StaleNode);
    // Every id parameter of every method, one at a time.
    let attempts: Vec<Op<'_>> = vec![
        Op::AppendChild {
            parent: dead_el,
            child: span,
        },
        Op::AppendChild {
            parent: div,
            child: dead_el,
        },
        Op::InsertBefore {
            parent: dead_el,
            child: span,
            reference: None,
        },
        Op::InsertBefore {
            parent: div,
            child: dead_el,
            reference: None,
        },
        Op::InsertBefore {
            parent: div,
            child: span,
            reference: Some(dead_text),
        },
        Op::Detach { node: dead_el },
        Op::ReparentChildren {
            from: dead_el,
            to: div,
        },
        Op::ReparentChildren {
            from: div,
            to: dead_el,
        },
        Op::Destroy { node: dead_el },
        Op::SetAttribute {
            element: dead_el,
            ns: Namespace::None,
            name: atoms::ID,
            value: "x",
        },
        Op::RemoveAttribute {
            element: dead_el,
            ns: Namespace::None,
            name: atoms::ID,
        },
        Op::AppendText {
            node: dead_text,
            data: "x",
        },
        Op::SetText {
            node: dead_text,
            data: "x",
        },
        Op::SetTemplateContents {
            template: dead_el,
            fragment: frag,
        },
        Op::SetTemplateContents {
            template,
            fragment: dead_frag,
        },
    ];
    for op in attempts {
        assert_eq!(call(&mut doc, op), stale, "{op:?}");
    }
    assert_eq!(doc.version(), v);
    let _ = (root, text);
    check(&doc);
}

#[test]
fn ids_from_another_document_never_panic() {
    let mut a = Document::new();
    let mut b = Document::new();
    let mut b_ids = vec![b.root()];
    for i in 0..50 {
        let id = if i % 3 == 0 {
            b.create_text("t").unwrap()
        } else {
            el(&mut b, atoms::DIV)
        };
        b_ids.push(id);
    }
    for _ in 0..10 {
        let _ = el(&mut a, atoms::P);
    }
    let foreign_atom = b.intern("only-in-b").unwrap();
    let a_root = a.root();
    for &id in &b_ids {
        if let Some(n) = a.get(id) {
            // Resolves only to a live node of `a`, whose reads are consistent.
            let _ = (n.kind(), n.local_name(), n.text(), n.attrs().count());
        }
        let _ = a.append_child(a_root, id);
        let _ = a.set_attribute(id, Namespace::None, atoms::ID, "x");
        let _ = a.append_text(id, "x");
        let _ = a.destroy(id);
        check(&a);
    }
    // A dynamic atom from another table is refused.
    assert_eq!(
        a.create_element(Namespace::Html, foreign_atom),
        Err(DomError::WrongKind)
    );
    let x = el(&mut a, atoms::DIV);
    assert_eq!(
        a.set_attribute(x, Namespace::None, foreign_atom, "v"),
        Err(DomError::WrongKind)
    );
}

// ---------------------------------------------------------------- hierarchy and limits

#[test]
fn hierarchy_errors() {
    let mut doc = Document::new();
    let root = doc.root();
    let a = el(&mut doc, atoms::DIV);
    let b = el(&mut doc, atoms::DIV);
    let c = el(&mut doc, atoms::DIV);
    doc.append_child(root, a).unwrap();
    doc.append_child(a, b).unwrap();
    doc.append_child(b, c).unwrap();
    let h = Err(DomError::HierarchyRequest);
    // Cycle: an ancestor under its descendant (after detaching it).
    doc.detach(a).unwrap();
    assert_eq!(doc.append_child(c, a), h);
    assert_eq!(doc.append_child(a, a), h);
    doc.append_child(root, a).unwrap();
    // Child already has a parent.
    let other = el(&mut doc, atoms::P);
    assert_eq!(doc.append_child(other, c), h);
    // Reference node is not a child of the parent.
    let d = el(&mut doc, atoms::DIV);
    assert_eq!(doc.insert_before(a, d, Some(c)), h);
    // Document and fragments cannot be children; doctypes only under the Document.
    assert_eq!(doc.append_child(a, root), h);
    let f = doc.create_fragment().unwrap();
    assert_eq!(doc.append_child(a, f), h);
    let dt = doc.create_doctype("html", "", "").unwrap();
    assert_eq!(doc.append_child(a, dt), h);
    doc.append_child(root, dt).unwrap();
    // The Document cannot be destroyed.
    assert_eq!(doc.destroy(root), h);
    // reparent_children into its own descendant, or into itself.
    assert_eq!(doc.reparent_children(a, c), h);
    assert_eq!(doc.reparent_children(a, a), h);
    // Wrong kinds.
    let t = doc.create_text("x").unwrap();
    assert_eq!(doc.append_child(t, d), Err(DomError::WrongKind));
    assert_eq!(doc.reparent_children(a, t), Err(DomError::WrongKind));
    assert_eq!(doc.set_text(a, "x"), Err(DomError::WrongKind));
    assert_eq!(
        doc.set_template_contents(a, f),
        Err(DomError::WrongKind),
        "not a template"
    );
    check(&doc);
}

#[test]
fn template_contents_cannot_form_a_cycle() {
    let mut doc = Document::new();
    let root = doc.root();
    let t = el(&mut doc, atoms::TEMPLATE);
    let f = doc.create_fragment().unwrap();
    doc.append_child(root, t).unwrap();
    doc.set_template_contents(t, f).unwrap();
    let inner = el(&mut doc, atoms::DIV);
    doc.append_child(f, inner).unwrap();
    // The template cannot go inside its own contents.
    doc.detach(t).unwrap();
    assert_eq!(doc.append_child(inner, t), Err(DomError::HierarchyRequest));
    // A nested template cannot take the outer contents fragment.
    let t2 = el(&mut doc, atoms::TEMPLATE);
    doc.append_child(inner, t2).unwrap();
    assert_eq!(
        doc.set_template_contents(t2, f),
        Err(DomError::HierarchyRequest)
    );
    // A fragment hosted elsewhere cannot be taken.
    let t3 = el(&mut doc, atoms::TEMPLATE);
    assert_eq!(
        doc.set_template_contents(t3, f),
        Err(DomError::HierarchyRequest)
    );
    // Setting the same contents again is fine.
    doc.set_template_contents(t, f).unwrap();
    // Replacing releases the old fragment.
    let f2 = doc.create_fragment().unwrap();
    doc.set_template_contents(t, f2).unwrap();
    assert!(doc.get(f).unwrap().template_host().is_none());
    assert_eq!(doc.get(t).unwrap().template_contents().unwrap().id(), f2);
    assert_eq!(doc.get(f2).unwrap().template_host().unwrap().id(), t);
    check(&doc);
}

#[test]
fn max_nodes_limit() {
    let limits = DomLimits {
        max_nodes: 4,
        ..DomLimits::default()
    };
    let mut doc = Document::with_limits(limits);
    let a = el(&mut doc, atoms::DIV);
    let _b = doc.create_text("x").unwrap();
    let _c = doc.create_fragment().unwrap();
    assert_eq!(doc.node_count(), 4);
    assert_eq!(
        doc.create_element(Namespace::Html, atoms::P),
        Err(DomError::LimitExceeded)
    );
    assert_eq!(doc.create_text("y"), Err(DomError::LimitExceeded));
    assert_eq!(doc.create_comment("y"), Err(DomError::LimitExceeded));
    assert_eq!(
        doc.create_doctype("a", "", ""),
        Err(DomError::LimitExceeded)
    );
    assert_eq!(doc.create_fragment(), Err(DomError::LimitExceeded));
    doc.destroy(a).unwrap();
    assert!(doc.create_comment("fits again").is_ok());
    let zero = Document::with_limits(DomLimits {
        max_nodes: 0,
        ..DomLimits::default()
    });
    assert!(zero.get(zero.root()).is_some());
}

#[test]
fn text_and_attribute_limits() {
    let mut doc = Document::with_limits(DomLimits {
        max_text_bytes: 8,
        max_attr_value_bytes: 4,
        max_attrs_per_element: 2,
        max_atoms: 1,
        max_atom_bytes: 8,
        ..DomLimits::default()
    });
    let t = doc.create_text("12345").unwrap();
    assert_eq!(doc.append_text(t, "6789"), Err(DomError::LimitExceeded));
    doc.append_text(t, "678").unwrap();
    assert_eq!(doc.get(t).unwrap().text(), Some("12345678"));
    assert_eq!(doc.create_comment("x"), Err(DomError::LimitExceeded));
    assert_eq!(
        doc.create_doctype("h", "", ""),
        Err(DomError::LimitExceeded)
    );
    // Empty strings take no space.
    assert!(doc.create_text("").is_ok());
    let e = el(&mut doc, atoms::DIV);
    doc.set_attribute(e, Namespace::None, atoms::ID, "ab")
        .unwrap();
    assert_eq!(
        doc.set_attribute(e, Namespace::None, atoms::CLASS, "abc"),
        Err(DomError::LimitExceeded)
    );
    doc.set_attribute(e, Namespace::None, atoms::CLASS, "c")
        .unwrap();
    assert_eq!(
        doc.set_attribute(e, Namespace::None, atoms::TITLE, ""),
        Err(DomError::LimitExceeded),
        "max_attrs_per_element"
    );
    assert_eq!(doc.get(e).unwrap().attrs().count(), 2);
    // Atom limits.
    assert!(doc.intern("dyn1").is_ok());
    assert_eq!(doc.intern("dyn2"), Err(DomError::LimitExceeded));
    assert!(doc.intern("table").is_ok(), "static atoms are not limited");
    check(&doc);
}

#[test]
fn ancestor_walk_is_bounded() {
    let mut doc = Document::with_limits(DomLimits {
        max_depth: 8,
        ..DomLimits::default()
    });
    let root = doc.root();
    let mut cur = root;
    for _ in 0..20 {
        let n = el(&mut doc, atoms::DIV);
        doc.append_child(cur, n).unwrap(); // leaves skip the walk
        cur = n;
    }
    let sub = el(&mut doc, atoms::DIV);
    let leaf = el(&mut doc, atoms::DIV);
    doc.append_child(sub, leaf).unwrap();
    assert_eq!(doc.append_child(cur, sub), Err(DomError::LimitExceeded));
    check(&doc);
}

// ---------------------------------------------------------------- mutations

#[test]
fn records_describe_changes() {
    let mut doc = Document::new();
    let root = doc.root();
    let a = el(&mut doc, atoms::DIV);
    let b = el(&mut doc, atoms::P);
    let log = observed(&mut doc);
    doc.append_child(root, a).unwrap();
    doc.append_child(a, b).unwrap();
    doc.set_attribute(a, Namespace::None, atoms::ID, "one")
        .unwrap();
    doc.set_attribute(a, Namespace::None, atoms::ID, "two")
        .unwrap();
    doc.remove_attribute(a, Namespace::None, atoms::ID).unwrap();
    doc.destroy(a).unwrap();
    let log = log.lock().unwrap().clone();
    let text: Vec<&str> = log.iter().map(|(_, s)| s.as_str()).collect();
    assert!(text[0].starts_with("Inserted"));
    assert!(text[2].contains("old: None") && text[2].contains("Some(\"one\")"));
    assert!(text[3].contains("old: Some(\"one\")") && text[3].contains("new: Some(\"two\")"));
    assert!(text[4].contains("old: Some(\"two\")") && text[4].contains("new: None"));
    assert!(text[5].starts_with("Detached"));
    assert!(text[6].starts_with("Destroyed"));
    assert_eq!(log[5].0, log[6].0, "one call, one version");
    let versions: Vec<u64> = log.iter().map(|(v, _)| *v).collect();
    assert_eq!(versions, vec![3, 4, 5, 6, 7, 8, 8]);
}

#[test]
fn destroy_kills_whole_subtree() {
    let mut doc = Document::new();
    let root = doc.root();
    let top = el(&mut doc, atoms::DIV);
    doc.append_child(root, top).unwrap();
    let mut ids = vec![top];
    for i in 0..30 {
        let parent = ids[i / 3];
        let n = if i % 4 == 0 {
            doc.create_text("t").unwrap()
        } else {
            el(&mut doc, atoms::SPAN)
        };
        if doc.append_child(parent, n).is_ok() {
            ids.push(n);
        } else {
            doc.destroy(n).unwrap();
        }
        if i % 5 == 0 {
            let _ = doc.set_attribute(n, Namespace::None, atoms::CLASS, "c");
        }
    }
    let t = el(&mut doc, atoms::TEMPLATE);
    let f = doc.create_fragment().unwrap();
    let inside = el(&mut doc, atoms::B);
    doc.append_child(f, inside).unwrap();
    doc.set_template_contents(t, f).unwrap();
    doc.append_child(top, t).unwrap();
    ids.extend([t, f, inside]);
    let keep = el(&mut doc, atoms::FOOTER);
    doc.append_child(root, keep).unwrap();
    doc.destroy(top).unwrap();
    for id in &ids {
        assert!(!doc.is_alive(*id), "{id:?} survived");
    }
    assert!(doc.is_alive(keep));
    assert_eq!(doc.node_count(), 2);
    check(&doc);
    // Destroying a template contents fragment directly unhooks it from its template.
    let t = el(&mut doc, atoms::TEMPLATE);
    let f = doc.create_fragment().unwrap();
    doc.set_template_contents(t, f).unwrap();
    doc.destroy(f).unwrap();
    assert!(doc.get(t).unwrap().template_contents().is_none());
    check(&doc);
}

#[test]
fn deep_trees_need_no_recursion() {
    const DEPTH: usize = 200_000;
    let mut doc = Document::new();
    let root = doc.root();
    let mut cur = root;
    let mut first = None;
    for _ in 0..DEPTH {
        let n = el(&mut doc, atoms::DIV);
        doc.append_child(cur, n).unwrap();
        first.get_or_insert(n);
        cur = n;
    }
    let leaf = doc.create_text("bottom").unwrap();
    doc.append_child(cur, leaf).unwrap();
    assert_eq!(doc.get(root).unwrap().descendants().count(), DEPTH + 1);
    check(&doc);
    // The serializer's output grows with depth squared (indentation), so print a subtree
    // that is still far deeper than any recursion budget would allow.
    let near_bottom = doc
        .get(root)
        .unwrap()
        .descendants()
        .nth(DEPTH - 3_000)
        .unwrap()
        .id();
    let mut s = String::new();
    debug::write_html5lib_tree(&doc, near_bottom, &mut s).unwrap();
    assert_eq!(s.lines().count(), 3_000);
    assert!(s.ends_with("\"bottom\"\n"));
    doc.destroy(first.unwrap()).unwrap();
    assert_eq!(doc.node_count(), 1);
    check(&doc);
}

#[test]
fn reparent_children_moves_in_order() {
    let mut doc = Document::new();
    let root = doc.root();
    let from = el(&mut doc, atoms::DIV);
    let to = el(&mut doc, atoms::SECTION);
    doc.append_child(root, from).unwrap();
    doc.append_child(root, to).unwrap();
    let existing = doc.create_text("0").unwrap();
    doc.append_child(to, existing).unwrap();
    let kids: Vec<NodeId> = ["1", "2", "3"]
        .iter()
        .map(|s| {
            let t = doc.create_text(s).unwrap();
            doc.append_child(from, t).unwrap();
            t
        })
        .collect();
    let log = observed(&mut doc);
    doc.reparent_children(from, to).unwrap();
    assert_eq!(log_len(&log), 6);
    assert!(doc.get(from).unwrap().first_child().is_none());
    let got: Vec<&str> = doc
        .get(to)
        .unwrap()
        .children()
        .filter_map(|c| c.text())
        .collect();
    assert_eq!(got, vec!["0", "1", "2", "3"]);
    assert_eq!(doc.get(kids[2]).unwrap().parent().unwrap().id(), to);
    // Nothing to move: still a successful call.
    let v = doc.version();
    doc.reparent_children(from, to).unwrap();
    assert_eq!(doc.version(), v + 1);
    check(&doc);
}

#[test]
fn text_append_in_place_and_by_copy() {
    let mut doc = Document::new();
    let a = doc.create_text("ab").unwrap();
    doc.append_text(a, "cd").unwrap();
    let before = doc.memory_usage();
    let b = doc.create_text("zz").unwrap();
    doc.append_text(a, "ef").unwrap(); // not last: copied
    doc.append_text(b, "!").unwrap();
    assert_eq!(doc.get(a).unwrap().text(), Some("abcdef"));
    assert_eq!(doc.get(b).unwrap().text(), Some("zz!"));
    doc.set_text(a, "new").unwrap();
    assert_eq!(doc.get(a).unwrap().text(), Some("new"));
    doc.set_text(a, "").unwrap();
    assert_eq!(doc.get(a).unwrap().text(), Some(""));
    let c = doc.create_comment("c").unwrap();
    doc.append_text(c, "omment").unwrap();
    assert_eq!(doc.get(c).unwrap().text(), Some("comment"));
    let _ = before;
    check(&doc);
}

#[test]
fn attributes_set_replace_remove_relocate() {
    let mut doc = Document::new();
    let a = el(&mut doc, atoms::DIV);
    let b = el(&mut doc, atoms::DIV);
    let names = [
        atoms::ID,
        atoms::CLASS,
        atoms::TITLE,
        atoms::LANG,
        atoms::DIR,
        atoms::HIDDEN,
        atoms::STYLE,
        atoms::ROLE,
        atoms::NAME,
    ];
    // Interleave so ranges must move to the end of the pool.
    for (i, n) in names.iter().enumerate() {
        doc.set_attribute(a, Namespace::None, *n, &format!("a{i}"))
            .unwrap();
        doc.set_attribute(b, Namespace::None, *n, &format!("b{i}"))
            .unwrap();
    }
    check(&doc);
    for (i, n) in names.iter().enumerate() {
        assert_eq!(doc.get(a).unwrap().attr(*n), Some(format!("a{i}").as_str()));
        assert_eq!(doc.get(b).unwrap().attr(*n), Some(format!("b{i}").as_str()));
    }
    // Same local name in another namespace is a different attribute.
    doc.set_attribute(a, Namespace::XLink, atoms::HREF, "x")
        .unwrap();
    doc.set_attribute(a, Namespace::None, atoms::HREF, "h")
        .unwrap();
    assert_eq!(doc.get(a).unwrap().attr(atoms::HREF), Some("h"));
    assert_eq!(
        doc.get(a).unwrap().attr_ns(Namespace::XLink, atoms::HREF),
        Some("x")
    );
    // Replace keeps the position.
    doc.set_attribute(a, Namespace::None, atoms::ID, "replaced")
        .unwrap();
    assert_eq!(
        doc.get(a).unwrap().attrs().next().unwrap().value,
        "replaced"
    );
    // Remove keeps the order of the rest.
    assert_eq!(
        doc.remove_attribute(a, Namespace::None, atoms::CLASS),
        Ok(true)
    );
    assert_eq!(
        doc.remove_attribute(a, Namespace::None, atoms::CLASS),
        Ok(false)
    );
    let order: Vec<&str> = doc.get(a).unwrap().attrs().map(|x| x.name_str).collect();
    assert_eq!(
        order,
        vec![
            "id", "title", "lang", "dir", "hidden", "style", "role", "name", "href", "href"
        ]
    );
    // Empty values.
    doc.set_attribute(b, Namespace::None, atoms::ID, "")
        .unwrap();
    assert_eq!(doc.get(b).unwrap().attr(atoms::ID), Some(""));
    check(&doc);
}

#[test]
fn compact_keeps_ids_and_content() {
    let mut doc = Document::new();
    let root = doc.root();
    let mut keep = Vec::new();
    for i in 0..200 {
        let e = el(&mut doc, atoms::LI);
        doc.append_child(root, e).unwrap();
        doc.set_attribute(e, Namespace::None, atoms::ID, &format!("id{i}"))
            .unwrap();
        doc.set_attribute(e, Namespace::None, atoms::ID, &format!("v{i}"))
            .unwrap();
        let t = doc.create_text(&format!("text {i}")).unwrap();
        doc.append_child(e, t).unwrap();
        if i % 2 == 0 {
            doc.destroy(e).unwrap();
        } else {
            keep.push((e, t, i));
        }
    }
    let tpl = el(&mut doc, atoms::TEMPLATE);
    let frag = doc.create_fragment().unwrap();
    doc.set_template_contents(tpl, frag).unwrap();
    doc.append_child(root, tpl).unwrap();
    let dt = doc.create_doctype("html", "pub", "sys").unwrap();
    doc.insert_before(
        root,
        dt,
        doc.get(root).unwrap().first_child().map(|n| n.id()),
    )
    .unwrap();
    let before_tree = tree(&doc);
    let before_mem = doc.memory_usage();
    let v = doc.version();
    doc.compact();
    assert_eq!(doc.version(), v);
    assert_eq!(tree(&doc), before_tree);
    let after = doc.memory_usage();
    assert!(after.structural() < before_mem.structural());
    assert!(after.text_bytes < before_mem.text_bytes);
    for (e, t, i) in keep {
        assert_eq!(
            doc.get(e).unwrap().attr(atoms::ID),
            Some(format!("v{i}").as_str())
        );
        assert_eq!(
            doc.get(t).unwrap().text(),
            Some(format!("text {i}").as_str())
        );
    }
    assert_eq!(
        doc.get(tpl).unwrap().template_contents().unwrap().id(),
        frag
    );
    check(&doc);
    // Still fully usable afterwards.
    let e = el(&mut doc, atoms::P);
    doc.append_child(root, e).unwrap();
    doc.set_attribute(e, Namespace::None, atoms::CLASS, "after")
        .unwrap();
    check(&doc);
}

#[test]
fn memory_usage_fields() {
    let mut doc = Document::new();
    let e = el(&mut doc, atoms::DIV);
    doc.set_attribute(e, Namespace::None, atoms::ID, "value")
        .unwrap();
    let _ = doc.create_text("some text").unwrap();
    let _ = doc.intern("x-dyn").unwrap();
    let m = doc.memory_usage();
    assert!(m.nodes >= 3 * 36);
    assert!(m.element_data >= 12);
    assert!(m.attrs >= 16);
    assert!(m.attr_values >= 5);
    assert!(m.text_records >= 8);
    assert!(m.text_bytes >= 9);
    assert!(m.atoms > 0);
    assert_eq!(m.total(), m.structural() + m.text_bytes);
}

// ---------------------------------------------------------------- serializer

#[test]
fn html5lib_tree_format() {
    let mut doc = Document::new();
    let root = doc.root();
    let dt = doc
        .create_doctype("html", "-//W3C//DTD HTML 4.01//EN", "")
        .unwrap();
    doc.append_child(root, dt).unwrap();
    let c0 = doc.create_comment(" top ").unwrap();
    doc.append_child(root, c0).unwrap();
    let html = el(&mut doc, atoms::HTML);
    doc.append_child(root, html).unwrap();
    let head = el(&mut doc, atoms::HEAD);
    let body = el(&mut doc, atoms::BODY);
    doc.append_child(html, head).unwrap();
    doc.append_child(html, body).unwrap();
    let div = el(&mut doc, atoms::DIV);
    doc.append_child(body, div).unwrap();
    // Attributes are printed sorted by name, not in insertion order.
    doc.set_attribute(div, Namespace::None, atoms::TITLE, "t")
        .unwrap();
    doc.set_attribute(div, Namespace::None, atoms::CLASS, "c")
        .unwrap();
    doc.set_attribute(div, Namespace::None, atoms::ID, "i")
        .unwrap();
    let t = doc.create_text("line1\nline2").unwrap();
    doc.append_child(div, t).unwrap();
    let svg = doc.create_element(Namespace::Svg, atoms::SVG).unwrap();
    doc.append_child(body, svg).unwrap();
    doc.set_attribute(svg, Namespace::None, atoms::VIEW_BOX, "0 0 1 1")
        .unwrap();
    doc.set_attribute(svg, Namespace::XLink, atoms::HREF, "#a")
        .unwrap();
    doc.set_attribute(svg, Namespace::Xml, atoms::LANG, "en")
        .unwrap();
    doc.set_attribute(
        svg,
        Namespace::XmlNs,
        atoms::XMLNS,
        "http://www.w3.org/2000/svg",
    )
    .unwrap();
    let fo = doc
        .create_element(Namespace::Svg, atoms::FOREIGN_OBJECT)
        .unwrap();
    doc.append_child(svg, fo).unwrap();
    let math = doc.create_element(Namespace::MathMl, atoms::MATH).unwrap();
    doc.append_child(body, math).unwrap();
    let mi = doc.create_element(Namespace::MathMl, atoms::MI).unwrap();
    doc.append_child(math, mi).unwrap();
    doc.set_attribute(math, Namespace::None, atoms::DEFINITION_URL, "u")
        .unwrap();
    let tpl = el(&mut doc, atoms::TEMPLATE);
    doc.append_child(body, tpl).unwrap();
    doc.set_attribute(tpl, Namespace::None, atoms::LANG, "x")
        .unwrap();
    let frag = doc.create_fragment().unwrap();
    doc.set_template_contents(tpl, frag).unwrap();
    let inner = el(&mut doc, atoms::SPAN);
    doc.append_child(frag, inner).unwrap();
    let inner_t = doc.create_text("in").unwrap();
    doc.append_child(inner, inner_t).unwrap();
    let after_tpl = doc.create_comment("after").unwrap();
    doc.append_child(body, after_tpl).unwrap();
    let custom_name = doc.intern("my-element").unwrap();
    let custom = el(&mut doc, custom_name);
    doc.append_child(body, custom).unwrap();

    let expected = "\
| <!DOCTYPE html \"-//W3C//DTD HTML 4.01//EN\" \"\">
| <!--  top  -->
| <html>
|   <head>
|   <body>
|     <div>
|       class=\"c\"
|       id=\"i\"
|       title=\"t\"
|       \"line1
line2\"
|     <svg svg>
|       viewBox=\"0 0 1 1\"
|       xlink href=\"#a\"
|       xml lang=\"en\"
|       xmlns xmlns=\"http://www.w3.org/2000/svg\"
|       <svg foreignObject>
|     <math math>
|       definitionURL=\"u\"
|       <math mi>
|     <template>
|       lang=\"x\"
|       content
|         <span>
|           \"in\"
|     <!-- after -->
|     <my-element>
";
    assert_eq!(tree(&doc), expected);

    // Subtree roots: only descendants are printed, at depth 0.
    let mut s = String::new();
    debug::write_html5lib_tree(&doc, tpl, &mut s).unwrap();
    assert_eq!(s, "| content\n|   <span>\n|     \"in\"\n");
    s.clear();
    debug::write_html5lib_tree(&doc, frag, &mut s).unwrap();
    assert_eq!(s, "| <span>\n|   \"in\"\n");
    // Doctype variants.
    let mut d = Document::new();
    let r = d.root();
    for (n, p, sy) in [("html", "", ""), ("", "", ""), ("potato", "", "taco")] {
        let x = d.create_doctype(n, p, sy).unwrap();
        d.append_child(r, x).unwrap();
    }
    assert_eq!(
        tree(&d),
        "| <!DOCTYPE html>\n| <!DOCTYPE >\n| <!DOCTYPE potato \"\" \"taco\">\n"
    );
    // A dead root prints nothing.
    let gone = el(&mut d, atoms::P);
    d.destroy(gone).unwrap();
    s.clear();
    debug::write_html5lib_tree(&d, gone, &mut s).unwrap();
    assert!(s.is_empty());
}

#[test]
fn template_children_follow_content() {
    let mut doc = Document::new();
    let root = doc.root();
    let tpl = el(&mut doc, atoms::TEMPLATE);
    doc.append_child(root, tpl).unwrap();
    let frag = doc.create_fragment().unwrap();
    doc.set_template_contents(tpl, frag).unwrap();
    let a = el(&mut doc, atoms::A);
    doc.append_child(frag, a).unwrap();
    let real = el(&mut doc, atoms::B);
    doc.append_child(tpl, real).unwrap();
    let after = el(&mut doc, atoms::I);
    doc.append_child(root, after).unwrap();
    assert_eq!(
        tree(&doc),
        "| <template>\n|   content\n|     <a>\n|   <b>\n| <i>\n"
    );
    // Empty contents still print the `content` line.
    let mut d = Document::new();
    let r = d.root();
    let t = el(&mut d, atoms::TEMPLATE);
    d.append_child(r, t).unwrap();
    let f = d.create_fragment().unwrap();
    d.set_template_contents(t, f).unwrap();
    assert_eq!(tree(&d), "| <template>\n|   content\n");
}

// ---------------------------------------------------------------- random mutations

#[test]
fn random_mutations_keep_invariants() {
    let mut rng = Rng(0xd00d_5eed);
    let mut doc = Document::with_limits(DomLimits {
        max_nodes: 400,
        ..DomLimits::default()
    });
    let log = observed(&mut doc);
    let mut ids: Vec<NodeId> = vec![doc.root()];
    let mut dead: Vec<NodeId> = Vec::new();
    let names = [
        atoms::DIV,
        atoms::SPAN,
        atoms::TEMPLATE,
        atoms::P,
        atoms::SVG,
    ];
    let attr_names = [atoms::ID, atoms::CLASS, atoms::HREF, atoms::TITLE];
    let texts = ["", "a", "hello", "ไทย", "longer text value"];
    let mut ok_ops = 0u32;
    for step in 0..10_000u32 {
        let pick = |rng: &mut Rng, ids: &Vec<NodeId>, dead: &Vec<NodeId>| {
            if !dead.is_empty() && rng.below(10) == 0 {
                dead[rng.below(dead.len())]
            } else {
                ids[rng.below(ids.len())]
            }
        };
        let a = pick(&mut rng, &ids, &dead);
        let b = pick(&mut rng, &ids, &dead);
        let v = doc.version();
        let records = log_len(&log);
        let result: Result<(), DomError> = match rng.below(16) {
            0 | 1 => {
                let ns = if rng.below(4) == 0 {
                    Namespace::Svg
                } else {
                    Namespace::Html
                };
                doc.create_element(ns, names[rng.below(names.len())])
                    .map(|id| ids.push(id))
            }
            2 => doc
                .create_text(texts[rng.below(texts.len())])
                .map(|id| ids.push(id)),
            3 => doc.create_comment("c").map(|id| ids.push(id)),
            4 => doc.create_fragment().map(|id| ids.push(id)),
            5 | 6 => doc.append_child(a, b),
            7 => {
                let r = doc
                    .get(a)
                    .and_then(|n| n.children().nth(rng.below(3)))
                    .map(|n| n.id());
                doc.insert_before(a, b, r)
            }
            8 => doc.detach(a),
            9 => doc.reparent_children(a, b),
            10 => {
                // Collect the subtree first so its ids can be checked afterwards.
                let sub: Vec<NodeId> = match doc.get(a) {
                    Some(n) => core::iter::once(n.id())
                        .chain(n.descendants().map(|d| d.id()))
                        .collect(),
                    None => Vec::new(),
                };
                let r = doc.destroy(a);
                if r.is_ok() {
                    for id in sub {
                        assert!(!doc.is_alive(id), "step {step}: destroyed id alive");
                        ids.retain(|x| *x != id);
                        dead.push(id);
                    }
                    ids.retain(|x| doc.is_alive(*x));
                }
                r
            }
            11 => doc.set_attribute(
                a,
                if rng.below(3) == 0 {
                    Namespace::XLink
                } else {
                    Namespace::None
                },
                attr_names[rng.below(attr_names.len())],
                texts[rng.below(texts.len())],
            ),
            12 => doc
                .remove_attribute(a, Namespace::None, attr_names[rng.below(attr_names.len())])
                .map(drop),
            13 => doc.append_text(a, texts[rng.below(texts.len())]),
            14 => doc.set_template_contents(a, b),
            _ => {
                if rng.below(20) == 0 {
                    doc.compact();
                    Ok(())
                } else {
                    doc.set_text(a, "set")
                }
            }
        };
        match result {
            Ok(()) => {
                ok_ops += 1;
                assert!(doc.version() >= v, "step {step}");
            }
            Err(DomError::StaleNode) => {}
            Err(_) => {
                assert_eq!(doc.version(), v, "step {step}: failed op bumped version");
                assert_eq!(log_len(&log), records, "step {step}: failed op recorded");
            }
        }
        if let Err(e) = doc.check_invariants() {
            panic!("step {step}: {e}");
        }
        for d in dead.iter().take(8) {
            assert!(doc.get(*d).is_none(), "step {step}: dead id readable");
        }
        // Drop dead ids from the live pool (destroyed via an ancestor or contents).
        ids.retain(|x| doc.is_alive(*x));
        if ids.is_empty() {
            ids.push(doc.root());
        }
    }
    assert!(ok_ops > 3000, "only {ok_ops} successful ops");
    let mut s = String::new();
    debug::write_html5lib_tree(&doc, doc.root(), &mut s).unwrap();
}

#[test]
fn set_attributes_matches_set_attribute() {
    let mut doc = Document::new();
    let a = el(&mut doc, atoms::DIV);
    let b = el(&mut doc, atoms::DIV);
    doc.set_attribute(a, Namespace::None, atoms::ID, "old")
        .unwrap();
    doc.set_attribute(b, Namespace::None, atoms::ID, "old")
        .unwrap();
    let mut owned: Vec<(Namespace, Atom, String)> = vec![
        (Namespace::None, atoms::ID, "new".to_string()),
        (Namespace::XLink, atoms::HREF, "h".to_string()),
        (Namespace::None, atoms::HREF, "plain".to_string()),
        (Namespace::None, atoms::CLASS, "first".to_string()),
        (Namespace::None, atoms::CLASS, "second".to_string()),
    ];
    for i in 0..40 {
        let name = doc.intern(&format!("data-x{i}")).unwrap();
        owned.push((Namespace::None, name, format!("v{i}")));
    }
    let list: Vec<(Namespace, Atom, &str)> =
        owned.iter().map(|(n, a, v)| (*n, *a, v.as_str())).collect();
    doc.set_attributes(a, &list).unwrap();
    for &(ns, name, value) in &list {
        doc.set_attribute(b, ns, name, value).unwrap();
    }
    let attrs = |doc: &Document, e: NodeId| -> Vec<(Namespace, String, String)> {
        doc.get(e)
            .unwrap()
            .attrs()
            .map(|x| (x.ns, x.name_str.to_string(), x.value.to_string()))
            .collect()
    };
    assert_eq!(attrs(&doc, a), attrs(&doc, b));
    assert_eq!(doc.get(a).unwrap().attr(atoms::CLASS), Some("second"));
    assert_eq!(doc.get(a).unwrap().attrs().len(), 44);
    check(&doc);
}

#[test]
fn set_attributes_refusals_change_nothing() {
    let mut doc = Document::with_limits(DomLimits {
        max_attrs_per_element: 3,
        ..DomLimits::default()
    });
    let e = el(&mut doc, atoms::DIV);
    doc.set_attribute(e, Namespace::None, atoms::ID, "x")
        .unwrap();
    let before = doc.version();
    let too_many = [
        (Namespace::None, atoms::CLASS, "a"),
        (Namespace::None, atoms::HREF, "b"),
        (Namespace::None, atoms::TITLE, "c"),
    ];
    assert_eq!(
        doc.set_attributes(e, &too_many),
        Err(DomError::LimitExceeded)
    );
    let other = Document::new().intern("never-issued-here").unwrap();
    let foreign_atom = [(Namespace::None, other, "v")];
    assert_eq!(
        doc.set_attributes(e, &foreign_atom),
        Err(DomError::WrongKind)
    );
    assert_eq!(doc.version(), before);
    assert_eq!(doc.get(e).unwrap().attrs().len(), 1);
    // Replacing existing names does not count against the limit.
    let fits = [
        (Namespace::None, atoms::ID, "y"),
        (Namespace::None, atoms::CLASS, "a"),
        (Namespace::None, atoms::HREF, "b"),
    ];
    doc.set_attributes(e, &fits).unwrap();
    assert_eq!(doc.get(e).unwrap().attrs().len(), 3);
    check(&doc);
}
