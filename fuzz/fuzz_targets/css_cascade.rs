//! Fuzz target `css_cascade` (phase-2 design §13).
//!
//! Input: `html \0 css` (bytes before the first NUL are the document, parsed with
//! `parse_bytes` under small limits; the rest is an author stylesheet, UTF-8 lossy). The
//! document's own `<style>` elements and `style=""` attributes are styled too.
//! Invariants: no panic; every element gets a style and every text node with an element
//! parent shares its parent's style; `group_count() <= element_count()`; styling the same
//! document twice gives the same styles.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_css::{CssLimits, Origin, StyleEngine, Viewport, parse_stylesheet};
use resincore_dom::{DomLimits, NodeKind};
use resincore_html::{ByteInput, ParseLimits, ParseOptions, parse_bytes};

fuzz_target!(|data: &[u8]| {
    let (html, css) = match data.iter().position(|&b| b == 0) {
        Some(i) => (&data[..i], &data[i + 1..]),
        None => (data, &[][..]),
    };
    let opts = ParseOptions {
        scripting: false,
        limits: ParseLimits {
            max_input_bytes: 1 << 18,
            max_depth: 256,
            max_errors: 16,
            dom: DomLimits {
                max_nodes: 5_000,
                ..DomLimits::default()
            },
        },
        collect_errors: false,
    };
    let input = ByteInput {
        bytes: html,
        ..ByteInput::default()
    };
    let doc = parse_bytes(&input, &opts).document;
    let limits = CssLimits {
        max_rules: 256,
        max_errors: 32,
        max_stylesheet_bytes: 1 << 16,
        max_selector_nesting: 8,
        max_var_depth: 16,
        max_var_result_bytes: 1 << 14,
        max_rule_nesting: 4,
    };
    let mut engine = StyleEngine::with_limits(Viewport::from_px(800, 600), limits);
    let root = doc.get(doc.root()).expect("root");
    for el in root
        .descendants()
        .filter(|n| n.is_element() && n.local_name() == "style")
    {
        let text: String = el.children().filter_map(|c| c.text()).collect();
        engine.add_sheet(parse_stylesheet(&text, Origin::Author, &limits).0);
    }
    let css = String::from_utf8_lossy(css);
    engine.add_sheet(parse_stylesheet(&css, Origin::Author, &limits).0);
    let a = engine.style_document(&doc);
    let b = engine.style_document(&doc);
    assert!(
        a.group_count() <= a.element_count().max(1),
        "more groups than elements"
    );
    assert_eq!(
        a.group_count(),
        b.group_count(),
        "styling is not deterministic"
    );
    for n in root.descendants() {
        match n.kind() {
            NodeKind::Element => {
                let s = a.get(n.id()).expect("every element is styled");
                assert_eq!(Some(s), b.get(n.id()), "styling is not deterministic");
            }
            NodeKind::Text => {
                if let Some(p) = n.parent().filter(|p| p.is_element()) {
                    assert_eq!(a.style_id(n.id()), a.style_id(p.id()), "text style differs");
                }
            }
            _ => {}
        }
    }
});
