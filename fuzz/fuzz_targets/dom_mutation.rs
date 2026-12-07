#![no_main]
//! Fuzz target `dom_mutation` (phase-1 design §13).
//!
//! Bytes are a program of DOM commands (create/append/insert/detach/reparent/destroy/
//! set_attribute/…) on ids picked from a table that also keeps destroyed ids. Invariants: no
//! panic, `check_invariants()` holds after every command, failed commands change nothing, and
//! dead ids are rejected by every method.

use libfuzzer_sys::fuzz_target;
use resincore_common::atoms;
use resincore_dom::{debug, Document, DomError, DomLimits, Namespace, NodeId, QuirksMode};

const TAGS: [resincore_common::Atom; 6] = [
    atoms::DIV,
    atoms::SPAN,
    atoms::TEMPLATE,
    atoms::TABLE,
    atoms::SVG,
    atoms::FOREIGN_OBJECT,
];
const ATTRS: [resincore_common::Atom; 4] = [atoms::ID, atoms::CLASS, atoms::HREF, atoms::LANG];
const NAMESPACES: [Namespace; 4] = [Namespace::Html, Namespace::Svg, Namespace::None, Namespace::XLink];
const TEXTS: [&str; 4] = ["", "a", "ไทย", "some longer text"];
const MAX_IDS: usize = 64;

struct Input<'a> {
    bytes: &'a [u8],
}

impl Input<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.bytes.split_first()?;
        self.bytes = rest;
        Some(b)
    }
}

fn pick(ids: &[NodeId], b: u8) -> NodeId {
    ids[usize::from(b) % ids.len()]
}

fuzz_target!(|data: &[u8]| {
    let mut doc = Document::with_limits(DomLimits {
        max_nodes: 256,
        max_text_bytes: 1 << 16,
        max_attr_value_bytes: 1 << 16,
        max_atoms: 16,
        max_depth: 64,
        ..DomLimits::default()
    });
    let mut ids: Vec<NodeId> = vec![doc.root()];
    let mut dead: Vec<NodeId> = Vec::new();
    let mut input = Input { bytes: data };
    while let Some(op) = input.byte() {
        let a = input.byte().unwrap_or(0);
        let b = input.byte().unwrap_or(0);
        // Ids come from live and dead entries alike.
        let all: Vec<NodeId> = ids.iter().chain(&dead).copied().collect();
        let x = pick(&all, a);
        let y = pick(&all, b);
        let before = (doc.version(), doc.node_count());
        let mut created = None;
        let mut destroyed = Vec::new();
        let result: Result<(), DomError> = match op % 18 {
            0 => doc
                .create_element(NAMESPACES[usize::from(b) % 2], TAGS[usize::from(a) % TAGS.len()])
                .map(|id| created = Some(id)),
            1 => doc.create_text(TEXTS[usize::from(a) % TEXTS.len()]).map(|id| created = Some(id)),
            2 => doc.create_comment("c").map(|id| created = Some(id)),
            3 => doc.create_doctype("html", "", "").map(|id| created = Some(id)),
            4 => doc.create_fragment().map(|id| created = Some(id)),
            5 => doc.append_child(x, y),
            6 => {
                let reference = doc
                    .get(x)
                    .and_then(|n| n.children().nth(usize::from(b >> 4)))
                    .map(|n| n.id());
                doc.insert_before(x, y, reference)
            }
            7 => doc.detach(x),
            8 => doc.reparent_children(x, y),
            9 => {
                if let Some(n) = doc.get(x) {
                    destroyed.push(n.id());
                    destroyed.extend(n.descendants().map(|d| d.id()));
                }
                doc.destroy(x)
            }
            10 => doc.set_attribute(
                x,
                NAMESPACES[usize::from(b) % NAMESPACES.len()],
                ATTRS[usize::from(b >> 2) % ATTRS.len()],
                TEXTS[usize::from(b >> 4) % TEXTS.len()],
            ),
            11 => doc
                .remove_attribute(x, NAMESPACES[usize::from(b) % NAMESPACES.len()], ATTRS[usize::from(b >> 2) % ATTRS.len()])
                .map(drop),
            12 => doc.append_text(x, TEXTS[usize::from(b) % TEXTS.len()]),
            13 => doc.set_text(x, TEXTS[usize::from(b) % TEXTS.len()]),
            14 => doc.set_template_contents(x, y),
            15 => {
                let name = ["x-a", "x-b", "x-c", "my-element"][usize::from(a) % 4];
                doc.intern(name)
                    .and_then(|atom| doc.create_element(Namespace::Html, atom))
                    .map(|id| created = Some(id))
            }
            16 => {
                doc.set_quirks_mode(QuirksMode::Quirks);
                Ok(())
            }
            _ => {
                doc.compact();
                Ok(())
            }
        };
        match result {
            Ok(()) => {
                if let Some(id) = created {
                    if ids.len() < MAX_IDS {
                        ids.push(id);
                    }
                }
                for id in destroyed {
                    assert!(!doc.is_alive(id), "destroyed id is alive");
                    if dead.len() < MAX_IDS {
                        dead.push(id);
                    }
                }
            }
            Err(_) => {
                assert_eq!((doc.version(), doc.node_count()), before, "failed op changed the document");
            }
        }
        ids.retain(|id| doc.is_alive(*id));
        if ids.is_empty() {
            ids.push(doc.root());
        }
        if let Err(e) = doc.check_invariants() {
            panic!("invariant violated: {e}");
        }
        for &d in &dead {
            assert!(doc.get(d).is_none(), "dead id readable");
            assert_eq!(doc.detach(d), Err(DomError::StaleNode));
            assert_eq!(
                doc.set_attribute(d, Namespace::None, atoms::ID, "x"),
                Err(DomError::StaleNode)
            );
            assert_eq!(doc.append_text(d, "x"), Err(DomError::StaleNode));
        }
    }
    let mut out = String::new();
    let _ = debug::write_html5lib_tree(&doc, doc.root(), &mut out);
});
