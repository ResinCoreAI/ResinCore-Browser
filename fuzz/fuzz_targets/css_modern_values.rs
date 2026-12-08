//! Fuzz target `css_modern_values` (modern-css design §10).
//!
//! Input: a property value, UTF-8 lossy. It is set as the value of every property whose
//! parser the modern-css work package added or extended (grid, gradients, shadows, radii,
//! transforms, `color-mix()`, math functions, text, multi-column) on one element, then cascaded and computed,
//! which parses each value again with real lengths and colors.
//! Invariants: no panic; computing the same sheet twice gives the same style; the box
//! decoration is built from the computed style without panicking.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_css::decor::BoxDecor;
use resincore_css::{CssLimits, Origin, StyleEngine, Viewport, parse_stylesheet};
use resincore_html::{ParseOptions, parse_str};

const PROPS: &[&str] = &[
    "grid-template-columns",
    "grid-template-rows",
    "grid-template-areas",
    "grid-auto-columns",
    "grid-auto-flow",
    "grid-row",
    "grid-area",
    "grid-column",
    "grid-template",
    "grid",
    "background-image",
    "background",
    "box-shadow",
    "border-radius",
    "transform",
    "translate",
    "rotate",
    "scale",
    "color",
    "width",
    "letter-spacing",
    "text-transform",
    "margin-inline",
    "columns",
    "column-count",
    "column-width",
    "column-fill",
];

fuzz_target!(|data: &[u8]| {
    if data.len() > 4096 {
        return;
    }
    let value = String::from_utf8_lossy(data);
    let mut css = String::from("#t{display:grid;");
    for p in PROPS {
        css.push_str(p);
        css.push(':');
        css.push_str(&value);
        css.push(';');
    }
    css.push('}');
    let doc = parse_str(
        "<div id=t><p>x</p></div>",
        &ParseOptions {
            scripting: false,
            ..ParseOptions::default()
        },
    )
    .document;
    let limits = CssLimits {
        max_rules: 64,
        max_errors: 16,
        max_stylesheet_bytes: 1 << 17,
        max_selector_nesting: 8,
        max_var_depth: 16,
        max_var_result_bytes: 1 << 14,
        max_rule_nesting: 4,
    };
    let mut engine = StyleEngine::with_limits(Viewport::from_px(800, 600), limits);
    engine.add_sheet(parse_stylesheet(&css, Origin::Author, &limits).0);
    let a = engine.style_document(&doc);
    let b = engine.style_document(&doc);
    let root = doc.get(doc.root()).expect("root");
    for n in root.descendants().filter(|n| n.is_element()) {
        let s = a.get(n.id()).expect("every element is styled");
        assert_eq!(Some(s), b.get(n.id()), "styling is not deterministic");
        let _ = BoxDecor::of(s);
    }
});
