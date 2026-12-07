//! Fuzz target `css_selector` (phase-2 design §13).
//!
//! Input: a selector list (UTF-8, lossy), used as `SEL { min-width: 1px }` and
//! `:is(SEL) { min-height: 1px }` against a fixed document.
//! Invariants: no panic; for inputs that cannot leave the rule's prelude (no braces,
//! semicolons, quotes, comments, escapes, CDO/CDC), nest shallowly and form a valid rule on
//! their own, an element matches `SEL` exactly when it matches `:is(SEL)`; styling is
//! deterministic.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_css::{CssLimits, Length, Origin, StyleEngine, Viewport, parse_stylesheet};
use resincore_dom::Document;
use resincore_html::{ParseOptions, parse_str};

const HTML: &str = r#"<!DOCTYPE html><html lang=th><head><title>t</title></head><body>
<div id=a class="x y" title="hello world" data-v="abc-def"><p class=x>one</p><p>two<em>!</em></p>
<span class=y></span><a href="/x">l</a><a>m</a><input type=checkbox checked disabled><input required>
<ul><li>1</li><li class=x>2</li><li>3</li><li>4</li></ul><svg><circle/></svg><table><tr><td>c</td></tr></table>
</div><p lang=en-US id=last>end</p></body></html>"#;

fn doc() -> Document {
    parse_str(HTML, &ParseOptions::default()).document
}

fn simple_enough(sel: &str) -> bool {
    !sel.contains(['{', '}', ';', '"', '\'', '\\', '/', '<', '@'])
        && !sel.contains("-->")
        && sel.matches('(').count() <= 8
}

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let sel: &str = &text;
    if sel.len() > 4096 {
        return;
    }
    let limits = CssLimits {
        max_selector_nesting: 16,
        ..CssLimits::default()
    };
    let css = format!("{sel} {{ min-width: 1px }}\n:is({sel}) {{ min-height: 1px }}");
    let (sheet, _) = parse_stylesheet(&css, Origin::Author, &limits);
    let (sheet2, _) = parse_stylesheet(&css, Origin::Author, &limits);
    let d = &doc();
    let mut engine = StyleEngine::with_limits(Viewport::from_px(800, 600), limits);
    engine.add_sheet(sheet);
    let styles = engine.style_document(d);
    let mut engine2 = StyleEngine::with_limits(Viewport::from_px(800, 600), limits);
    engine2.add_sheet(sheet2);
    let styles2 = engine2.style_document(d);
    // A list with one invalid selector drops the plain rule but not `:is()` (forgiving), so
    // compare only when the plain rule is valid.
    let plain_ok = parse_stylesheet(
        &format!("{sel} {{ min-width: 1px }}"),
        Origin::Author,
        &limits,
    )
    .0
    .rule_count()
        == 1;
    let check = plain_ok && simple_enough(sel);
    let root = d.get(d.root()).expect("root");
    for n in root.descendants().filter(|n| n.is_element()) {
        let s = styles.get(n.id()).expect("every element is styled");
        assert_eq!(Some(s), styles2.get(n.id()), "styling is not deterministic");
        if check {
            let plain = s.min_width == Length::Px(64);
            let is = s.min_height == Length::Px(64);
            assert_eq!(
                plain,
                is,
                "{sel:?} and :is({sel:?}) disagree on <{}>",
                n.local_name()
            );
        }
    }
});
