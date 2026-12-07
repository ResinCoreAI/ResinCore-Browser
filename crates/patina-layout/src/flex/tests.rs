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

#[test]
fn shrink_respects_automatic_minimum() {
    // 100px + 300px into 260px: shrinking by flex-basis × flex-shrink would give 65 + 195,
    // but `b` cannot go below its min-content width (a 25-character word: 200px), so it is
    // frozen there and `a` takes the rest.
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;width:260px">
        <div id=a style="flex:0 1 100px"></div><div id=b style="flex:0 1 300px">aaaaaaaaaaaaaaaaaaaaaaaaa</div></div>"#,
    );
    assert_eq!(rect(&b, "b"), (60, 0, 200, 16));
    assert_eq!(rect(&b, "a"), (0, 0, 60, 16));
}

#[test]
fn column_justify_and_align() {
    let b = lay(
        r#"<body style="margin:0"><div id=c style="display:flex;flex-direction:column;
        height:100px;width:100px;justify-content:space-between;align-items:center">
        <div id=a style="width:20px;height:10px"></div><div id=b style="width:40px;height:10px"></div></div>"#,
    );
    assert_eq!(rect(&b, "a"), (40, 0, 20, 10));
    assert_eq!(rect(&b, "b"), (30, 90, 40, 10));
}

#[test]
fn wrap_lines_gap_and_order() {
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;flex-wrap:wrap;width:100px;gap:5px 10px">
        <div id=a style="width:60px;height:10px"></div>
        <div id=b style="width:30px;height:20px"></div>
        <div id=c style="width:60px;height:10px;order:-1"></div></div>"#,
    );
    // Order: c, a, b. c and a do not fit in one line (60+10+60 > 100).
    assert_eq!(rect(&b, "c"), (0, 0, 60, 10));
    assert_eq!(rect(&b, "a"), (0, 15, 60, 10));
    // b joins a's line; the line is 20px tall and b is not stretched (height set).
    assert_eq!(rect(&b, "b"), (70, 15, 30, 20));
}

#[test]
fn row_reverse_and_auto_margins() {
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;flex-direction:row-reverse;width:100px;height:40px">
        <div id=a style="width:10px;height:10px"></div>
        <div id=b style="width:10px;height:10px;margin:auto"></div></div>"#,
    );
    assert_eq!(rect(&b, "a"), (90, 0, 10, 10));
    // b takes the free space on both sides in both axes.
    assert_eq!(rect(&b, "b"), (40, 15, 10, 10));
}

#[test]
fn baseline_alignment() {
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;align-items:baseline">
        <div id=a style="padding-top:20px">x</div><div id=b>y</div></div>"#,
    );
    // Baselines at 20 + 12 and 12: b moves down by 20.
    assert_eq!(rect(&b, "a").1, 0);
    assert_eq!(rect(&b, "b").1, 20);
}

#[test]
fn static_position_of_absolute_child() {
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;position:relative;padding:5px;width:100px">
        <div style="width:30px;height:10px"></div><div id=p style="position:absolute;width:5px;height:5px"></div></div>"#,
    );
    // Not a flex item: placed as if it were the only item (start alignment here).
    let (x, y, _, _) = rect(&b, "p");
    assert_eq!((x, y), (5, 5));
}

#[test]
fn static_position_follows_container_alignment() {
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;position:relative;width:200px;height:100px;
        justify-content:center;align-items:flex-end">
        <div id=p style="position:absolute;width:50px;height:20px;margin-left:10px"></div>
        <div id=q style="position:absolute;width:50px;height:20px;align-self:center"></div></div>"#,
    );
    // Margin box 60 wide centred in 200: margin edge at 70, border box at 80; bottom at 100.
    assert_eq!(rect(&b, "p"), (80, 80, 50, 20));
    assert_eq!(rect(&b, "q"), (75, 40, 50, 20));
}

#[test]
fn intrinsic_width_of_floated_row() {
    let b = lay(
        r#"<body style="margin:0"><div id=c style="float:left;display:flex;column-gap:4px">
        <div style="width:30px;height:5px"></div><div style="width:20px;height:5px;margin-left:-10px"></div></div>"#,
    );
    assert_eq!(rect(&b, "c").2, 30 + 4 + 20 - 10);
}

#[test]
fn relative_item_is_laid_out() {
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;width:100px;height:100px">
        <div id=a style="width:50px;height:50px;position:relative;top:50px;left:50px">
        <div id=k style="position:absolute;width:50px;height:50px;left:100%;top:100%"></div></div></div>"#,
    );
    assert_eq!(rect(&b, "a"), (50, 50, 50, 50));
    assert_eq!(rect(&b, "k"), (100, 100, 50, 50));
}

#[test]
fn abspos_child_splits_text_runs() {
    let b = lay(
        r#"<body style="margin:0"><div id=c style="display:flex;flex-direction:column">Two <span style="position:absolute"></span>lines</div>"#,
    );
    // Two anonymous items, one line each.
    assert_eq!(rect(&b, "c").3, 32);
}

#[test]
fn nested_column_shrinks_below_its_content() {
    // The inner column (min-height: 0) is flexed to 100px; its child shrinks with it.
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;flex-direction:column;height:100px">
        <div id=i style="display:flex;flex-direction:column;min-height:0">
        <div id=k style="height:300px"></div></div></div>"#,
    );
    assert_eq!(rect(&b, "i").3, 100);
    assert_eq!(rect(&b, "k").3, 100);
}

#[test]
fn nested_row_stretched_shorter_than_content() {
    // A row container (overflow hidden: no automatic minimum) stretched to a 40px line in a
    // column container whose items it shrinks: its own items follow the new height.
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;height:40px">
        <div id=i style="display:flex;flex-direction:column;overflow:hidden;align-self:stretch">
        <div id=k style="height:30px;min-height:0;flex:1 1 30px"></div>
        <div style="height:30px;min-height:0;flex:1 1 30px"></div></div></div>"#,
    );
    assert_eq!(rect(&b, "i").3, 40);
    assert_eq!(rect(&b, "k").3, 20);
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    // 3,000 nested flex containers (limited by the box-tree depth limit, laid out flat below
    // it) and 3,000 nested stretched rows: no recursion over depth, bounded relayout.
    let mut html = String::from("<body style='margin:0'>");
    for i in 0..3000 {
        let dir = if i % 2 == 0 { "row" } else { "column" };
        html.push_str(&format!("<div style='display:flex;flex-direction:{dir}'>"));
    }
    html.push('x');
    let b = lay(&html);
    assert!(b.is_empty());
    let mut html =
        String::from("<body style='margin:0'><div id=top style='display:flex;height:50px'>");
    for _ in 0..3000 {
        html.push_str("<div style='display:flex;flex:1'>");
    }
    let b = lay(&html);
    assert_eq!(rect(&b, "top").3, 50);
}

#[test]
fn zz_probe_dump() {
    let Ok(path) = std::env::var("PATINA_PROBE") else { return };
    let html = std::fs::read_to_string(path).expect("read");
    let doc = patina_html::parse_str(&html, &patina_html::ParseOptions::default()).document;
    let mut engine = patina_css::StyleEngine::new(patina_css::Viewport::from_px(800, 600));
    let mut rest = html.as_str();
    while let Some(a) = rest.find("<style") {
        let s = &rest[a..];
        let Some(b) = s.find('>') else { break };
        let Some(e) = s.find("</style>") else { break };
        let (sheet, _) = patina_css::parse_stylesheet(
            &s[b + 1..e],
            patina_css::Origin::Author,
            &patina_css::CssLimits::default(),
        );
        engine.add_sheet(sheet);
        rest = &s[e..];
    }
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
    let mut depth = vec![0usize; tree.fragments.len()];
    for (i, f) in tree.fragments.iter().enumerate() {
        for c in f.children.clone() {
            depth[c as usize] = depth[i] + 1;
        }
        let name = f.node.and_then(|n| doc.get(n)).map(|n| {
            let id = n.attr(patina_common::atoms::ID).unwrap_or("");
            format!("{:?}#{id}", n.kind())
        });
        let pad = "  ".repeat(depth[i]);
        match &f.kind {
            FragmentKind::Box { border_box: r, .. } => eprintln!(
                "{pad}{i} box {:?} ({} {} {} {})",
                name,
                r.x as f32 / 64.0,
                r.y as f32 / 64.0,
                r.width as f32 / 64.0,
                r.height as f32 / 64.0
            ),
            _ => eprintln!("{pad}{i} other {:?}", name),
        }
    }
}
