//! Fuzz target `css_syntax` (phase-2 design §13).
//!
//! Input: UTF-8 text (invalid UTF-8 is decoded lossily), run through every CSS Syntax entry
//! point, the colour and `<an+b>` parsers, and `parse_stylesheet` under small limits.
//! Invariants: no panic; the flat component-value tree is well formed (every block's `end`
//! lies inside its parent); `parse_stylesheet` respects `max_rules` and `max_errors`; parsing
//! is deterministic.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_css::color::parse_color;
use resincore_css::syntax::{self, Item};
use resincore_css::{CssLimits, Origin, parse_stylesheet};

fn check_tree(items: &[Item]) {
    // Stack of open block ends: each `end` must not exceed the enclosing block's end.
    let mut open: Vec<usize> = vec![items.len()];
    for (i, it) in items.iter().enumerate() {
        while open.last().is_some_and(|&e| i >= e) {
            open.pop();
        }
        if let Item::Block { end, .. } = it {
            let end = *end as usize;
            let parent = *open.last().expect("root frame");
            assert!(
                end > i && end <= parent,
                "block end {end} at {i} outside parent {parent}"
            );
            open.push(end);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let css: &str = &text;
    for unicode_range in [false, true] {
        let p = syntax::parse_component_value_list(css, unicode_range);
        check_tree(&p.items);
        let _ = syntax::parse_anb(&p.items, 0, p.items.len());
        let _ = syntax::parse_one_component_value(css, unicode_range);
        let _ = syntax::parse_declaration_list(css, unicode_range);
        let _ = syntax::parse_blocks_contents(css, unicode_range);
        let _ = syntax::parse_one_declaration(css, unicode_range);
        let _ = syntax::parse_one_rule(css, unicode_range);
        let _ = syntax::parse_rule_list(css, unicode_range);
        let (p, nodes) = syntax::parse_stylesheet_nodes(css, unicode_range);
        check_tree(&p.items);
        let (_, again) = syntax::parse_stylesheet_nodes(css, unicode_range);
        assert_eq!(nodes, again, "parse is not deterministic");
    }
    let _ = parse_color(css);
    let limits = CssLimits {
        max_rules: 64,
        max_errors: 32,
        max_stylesheet_bytes: 1 << 16,
        max_selector_nesting: 8,
        max_rule_nesting: 4,
        ..CssLimits::default()
    };
    let (sheet, errors) = parse_stylesheet(css, Origin::Author, &limits);
    assert!(sheet.rule_count() <= limits.max_rules, "max_rules exceeded");
    assert!(errors.len() <= limits.max_errors, "max_errors exceeded");
    let (again, errors2) = parse_stylesheet(css, Origin::Author, &limits);
    assert_eq!(
        (sheet.rule_count(), sheet.declaration_count(), errors.len()),
        (again.rule_count(), again.declaration_count(), errors2.len()),
        "parse_stylesheet is not deterministic"
    );
});
