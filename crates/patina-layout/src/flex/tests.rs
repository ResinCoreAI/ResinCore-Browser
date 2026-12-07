//! Flex layout through the real cascade (`patina_css`) and the fixture shaper (8 px per
//! character at 16 px, line height 16 px, ascent 12 px).

use crate::adapters::CssStyles;
use crate::fixtures::{MonoShaper, SimpleBreaker};
use crate::{FragmentKind, LayoutInput, LayoutLimits, PX, Rect, layout};

/// Lay out `html` at 800 x 600; returns the border boxes of the elements with an `id`.
fn lay(html: &str) -> Vec<(String, Rect)> {
    let doc = patina_html::parse_str(html, &patina_html::ParseOptions::default()).document;
    let mut engine = patina_css::StyleEngine::new(patina_css::Viewport::from_px(800, 600));
    let styles = engine.style_document(&doc);
    let css = CssStyles::new(&styles);
    let shaper = MonoShaper::default();
    let input = LayoutInput {
        doc: &doc,
        styles: &css,
        fonts: &shaper,
        breaks: &SimpleBreaker,
        viewport_width: 800 * PX,
        viewport_height: 600 * PX,
    };
    let tree = layout(&input, &LayoutLimits::default()).expect("layout");
    let mut out = Vec::new();
    for f in &tree.fragments {
        if let (FragmentKind::Box { border_box, .. }, Some(node)) = (&f.kind, f.node) {
            if let Some(id) = doc.get(node).and_then(|n| n.attr(patina_common::atoms::ID)) {
                out.push((id.to_owned(), *border_box));
            }
        }
    }
    out
}

/// The border box of `#id` in px: `(x, y, w, h)`.
fn rect(boxes: &[(String, Rect)], id: &str) -> (i32, i32, i32, i32) {
    let r = boxes
        .iter()
        .find(|(n, _)| n == id)
        .map(|(_, r)| *r)
        .unwrap_or_else(|| panic!("no #{id}"));
    (r.x / PX, r.y / PX, r.width / PX, r.height / PX)
}

#[test]
fn row_grow_and_stretch() {
    let b = lay(
        r#"<body style="margin:0"><div id=c style="display:flex;width:300px;height:50px">
        <div id=a style="flex:1"></div><div id=b style="flex:2;height:20px"></div></div>"#,
    );
    assert_eq!(rect(&b, "c"), (0, 0, 300, 50));
    assert_eq!(rect(&b, "a"), (0, 0, 100, 50));
    assert_eq!(rect(&b, "b"), (100, 0, 200, 20));
}
