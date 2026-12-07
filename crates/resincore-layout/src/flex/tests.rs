//! Flex layout through the real cascade (`resincore_css`) and the fixture shaper (8 px per
//! character at 16 px, line height 16 px, ascent 12 px).

use crate::adapters::CssStyles;
use crate::fixtures::{MonoShaper, SimpleBreaker};
use crate::{FragmentKind, LayoutInput, LayoutLimits, PX, Rect, layout};

/// Lay out `html` at 800 x 600; returns the border boxes of the elements with an `id`.
fn lay(html: &str) -> Vec<(String, Rect)> {
    let doc = resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
    let mut engine = resincore_css::StyleEngine::new(resincore_css::Viewport::from_px(800, 600));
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
            if let Some(id) = doc
                .get(node)
                .and_then(|n| n.attr(resincore_common::atoms::ID))
            {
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

// ---------------------------------------------------------------- second pass (WP-L2b)

#[test]
fn flex_fraction_intrinsic_size() {
    // §9.9.1: the max-content size holds the flex base size of an item that cannot shrink
    // (the old algorithm gave its content, 0).
    let b = lay(
        r#"<body style="margin:0"><div id=c style="float:left;display:flex;height:10px">
        <div style="flex:1 0 100px"></div></div>"#,
    );
    assert_eq!(rect(&b, "c").2, 100);
    // Items grow in proportion to their flex-grow: the container is the size at which the
    // largest desired flex fraction is met (60px per unit here), not the sum of contents.
    let b = lay(
        r#"<body style="margin:0"><div id=c style="float:left;display:flex;height:10px">
        <div style="flex:1 1 0;width:60px;min-width:0"><div style="width:60px"></div></div>
        <div style="flex:2 1 0;min-width:0"><div style="width:30px"></div></div></div>"#,
    );
    assert_eq!(rect(&b, "c").2, 180);
}

#[test]
fn column_wrap_intrinsic_width() {
    // Two 60px-tall items do not fit one 100px column: the max-content width is two columns.
    let b = lay(
        r#"<body style="margin:0"><div id=c style="float:left;display:flex;flex-flow:column wrap;height:100px">
        <div style="width:30px;height:60px;flex:none"></div><div style="width:40px;height:60px;flex:none"></div></div>"#,
    );
    assert_eq!(rect(&b, "c").2, 70);
}

#[test]
fn size_keywords_end_to_end() {
    // `min-content` / `max-content` widths are resolved to lengths; `fit-content` is
    // shrink-to-fit at layout. "aaaa bb" is 56px wide on one line, "aaaa" 32px.
    let b = lay(
        r#"<body style="margin:0"><div id=a style="width:min-content">aaaa bb</div>
        <div id=b style="width:max-content">aaaa bb</div>
        <div id=f style="width:fit-content">aaaa bb</div>
        <div id=m style="width:200px;max-width:min-content">aaaa bb</div>"#,
    );
    assert_eq!(rect(&b, "a").2, 32);
    assert_eq!(rect(&b, "b").2, 56);
    assert_eq!(rect(&b, "f").2, 56);
    assert_eq!(rect(&b, "m").2, 32);
}

#[test]
fn collapsed_item_is_a_strut() {
    // The collapsed item takes no width but keeps the line as tall as itself; the stretched
    // item follows the line.
    let b = lay(
        r#"<body style="margin:0"><div id=c style="float:left;display:flex">
        <div id=x style="visibility:collapse;width:20px;height:40px"></div>
        <div id=s style="width:20px"></div></div>"#,
    );
    assert_eq!(rect(&b, "c"), (0, 0, 20, 40));
    assert_eq!(rect(&b, "s"), (0, 0, 20, 40));
}

#[test]
fn table_item_not_below_its_content() {
    // Row: a table item does not shrink below its min-content width, whatever its min-width.
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;width:100px">
        <div id=t style="display:table;min-width:50px"><div style="display:table-cell">
        <div style="width:100px;height:10px"></div></div></div>
        <div id=o style="flex-basis:100px;min-width:0;height:10px"></div></div>"#,
    );
    assert_eq!(rect(&b, "t").2, 100);
    assert_eq!(rect(&b, "o").2, 0);
    // Column: nor below its content height.
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;flex-direction:column;height:0;width:100px">
        <div id=t style="display:table;min-height:0;width:100px"><div style="display:table-cell">
        <div style="height:50px"></div></div></div></div>"#,
    );
    assert_eq!(rect(&b, "t").3, 50);
}

#[test]
fn column_baseline_aligns_items_as_a_group() {
    // No baseline in a column's cross axis: the baseline-aligned items line up on their left
    // edges as a group, which sits at the cross start (the right, with wrap-reverse).
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;flex-flow:column wrap-reverse;align-items:baseline">
        <div id=a style="width:100px;height:10px"></div><div id=b style="width:60px;height:10px"></div></div>"#,
    );
    assert_eq!(rect(&b, "a").0, 700);
    assert_eq!(rect(&b, "b").0, 700);
}

#[test]
fn wrap_reverse_baselines() {
    // With wrap-reverse the cross-start is the bottom: the baseline-aligned group sits there.
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;flex-wrap:wrap-reverse;align-items:baseline;width:40px;height:40px">
        <div id=a style="height:20px;flex:1">a</div></div>"#,
    );
    assert_eq!(rect(&b, "a").1, 20);
    // The container's first baseline comes from its visually first (top) line, the last one.
    let b = lay(
        r#"<body style="margin:0;line-height:16px"><span id=x>x</span><div style="display:inline-flex;flex-wrap:wrap-reverse;width:20px;height:40px">
        <div style="width:20px;height:20px"></div><div style="width:20px;height:20px">y</div></div></body>"#,
    );
    // "y" is in the top line, 12px down to its baseline: "x" shares that baseline. (From the
    // bottom line, an empty item, the baseline would be its bottom edge, 40px down.)
    assert_eq!(rect(&b, "x").1, 0);
}

#[test]
fn baseline_below_the_item_does_not_grow_the_line() {
    // The distance from the baseline to the cross-end edge is negative (§9.4 step 8).
    let b = lay(
        r#"<body style="margin:0"><div id=c style="display:flex;width:100px;align-items:baseline">
        <div style="height:100px;min-width:100px"><div style="margin-top:200px">x</div></div></div>"#,
    );
    assert_eq!(rect(&b, "c").3, 100);
}

#[test]
fn relative_percentage_top_in_stretched_item() {
    // The stretched item is laid out again at its definite height, so `top: -100%` of its
    // child resolves against it.
    let b = lay(
        r#"<body style="margin:0"><div style="display:flex;width:100px;margin-top:100px">
        <div style="height:100px"></div><div style="width:100px">
        <div id=g style="height:100px;position:relative;top:-100%"></div></div></div>"#,
    );
    assert_eq!(rect(&b, "g").1, 0);
}

#[test]
fn aspect_ratio_of_non_replaced_items() {
    // Row item with a definite height: its width comes through the ratio (§9.2 step 3 E).
    let b = lay(r#"<body style="margin:0"><div style="display:flex">
        <div id=a style="height:40px;aspect-ratio:2/1"></div></div>"#);
    assert_eq!(rect(&b, "a"), (0, 0, 80, 40));
    // In flow: the height from the width, grown by content that does not fit.
    let b = lay(
        r#"<body style="margin:0"><div id=r style="width:100px;aspect-ratio:2/1"></div>
        <div id=g style="width:16px;aspect-ratio:2/1;line-height:16px">aa aa</div>"#,
    );
    assert_eq!(rect(&b, "r").3, 50);
    assert_eq!(rect(&b, "g").3, 32);
}

// Shared layout code changed by WP-L2b, checked through the same cascade.

#[test]
fn vertical_align_top_and_bottom_of_atomic_inlines() {
    // A 10px and a 40px inline-block: `top` / `bottom` put the short one at the line box
    // edge; the line box holds the tall one.
    let b = lay(
        r#"<body style="margin:0;line-height:0"><div id=l><span id=t style="display:inline-block;width:10px;height:10px;vertical-align:top"></span><span style="display:inline-block;width:10px;height:40px"></span><span id=m style="display:inline-block;width:10px;height:10px;vertical-align:bottom"></span></div>"#,
    );
    assert_eq!(rect(&b, "t").1, 0);
    assert_eq!(rect(&b, "m").1, 30);
    assert_eq!(rect(&b, "l").3, 40);
}

#[test]
fn floats_sit_side_by_side_in_max_content() {
    let b = lay(
        r#"<body style="margin:0"><div id=c style="float:left"><div style="float:left;width:50px;height:5px"></div><div style="float:left;width:50px;height:5px"></div></div>"#,
    );
    assert_eq!(rect(&b, "c").2, 100);
    // `clear` starts a new max-content line.
    let b = lay(
        r#"<body style="margin:0"><div id=c style="float:left"><div style="float:left;width:50px;height:5px"></div><div style="float:left;clear:left;width:50px;height:5px"></div></div>"#,
    );
    assert_eq!(rect(&b, "c").2, 50);
}

#[test]
fn block_level_abspos_static_position_ignores_floats() {
    // A block-level absolutely positioned box starts at the content edge, not after the
    // float that shares its line; an inline-level one sits after the float.
    let b = lay(
        r#"<body style="margin:0"><div><div id=a style="position:absolute;width:5px;height:5px"></div><span id=i style="position:absolute;width:5px;height:5px"></span><div style="float:left;width:100px;height:10px"></div></div>"#,
    );
    assert_eq!(rect(&b, "a").0, 0);
    assert_eq!(rect(&b, "i").0, 100);
}

#[test]
fn orphan_table_cell_shrinks_to_fit() {
    // A table cell outside a table gets the width of the anonymous table around it.
    let b = lay(
        r#"<body style="margin:0"><div id=c style="display:table-cell"><div style="width:300px;height:5px"></div></div>"#,
    );
    assert_eq!(rect(&b, "c").2, 300);
}
