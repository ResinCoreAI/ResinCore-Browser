//! CSS Grid through the whole pipeline (modern-css design §4): real style sheets, the
//! `CssStyles` adapter and grid layout, checked against border boxes worked out by hand
//! from CSS Grid Layout 1.

use resincore_common::atoms;
use resincore_dom::NodeId;
use resincore_layout::{FragmentKind, PX};
use resincore_render::{Page, Viewport};

fn page(html: &str) -> Page {
    Page::load(html, Viewport::new(800, 600))
}

fn by_id(page: &Page, id: &str) -> NodeId {
    let doc = page.document();
    doc.get(doc.root())
        .expect("root")
        .descendants()
        .find(|n| n.attr(atoms::ID) == Some(id))
        .map(|n| n.id())
        .unwrap_or_else(|| panic!("no #{id}"))
}

/// Border box (px) of the first box fragment of `#id`.
fn bbox(page: &Page, id: &str) -> (i32, i32, i32, i32) {
    let node = by_id(page, id);
    page.fragments()
        .fragments
        .iter()
        .find_map(|f| match (&f.kind, f.node) {
            (FragmentKind::Box { border_box: r, .. }, Some(n)) if n == node => {
                Some((r.x / PX, r.y / PX, r.width / PX, r.height / PX))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no box for #{id}"))
}

#[test]
fn fixed_and_flexible_columns() {
    let p = page(
        "<body style='margin:0'><div style='display:grid;grid-template-columns:100px 1fr 2fr;\
         column-gap:10px;row-gap:5px'>\
         <div id=a style='height:20px'></div><div id=b style='height:30px'></div>\
         <div id=c></div><div id=d style='height:10px'></div></div><p id=after style='margin:0'>x</p>",
    );
    // 800 - 100 - 20 gap = 680 for 3fr: 226.67 / 453.33.
    let (x, y, w, h) = bbox(&p, "a");
    assert_eq!((x, y, w, h), (0, 0, 100, 20), "a has its own height");
    let (x, _, w, _) = bbox(&p, "b");
    assert_eq!((x, w), (110, 226));
    let (x, _, w, h) = bbox(&p, "c");
    assert_eq!((x, w, h), (346, 453, 30));
    assert_eq!(bbox(&p, "d"), (0, 35, 100, 10));
    assert_eq!(bbox(&p, "after").1, 45);
}

#[test]
fn repeat_auto_fill_minmax() {
    let p = page(
        "<style>.g{display:grid;grid-template-columns:repeat(auto-fill,minmax(150px,1fr));gap:20px}\
         .g>div{height:10px}</style><body style='margin:0'><div class=g style='width:700px'>\
         <div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div></div>",
    );
    // (700 + 20) / (150 + 20) = 4 columns of (700 - 60) / 4 = 160.
    assert_eq!(bbox(&p, "a"), (0, 0, 160, 10));
    assert_eq!(bbox(&p, "d"), (540, 0, 160, 10));
    assert_eq!(bbox(&p, "e"), (0, 30, 160, 10));
}

#[test]
fn areas_and_line_placement() {
    let p = page(
        "<style>.g{display:grid;grid-template-columns:200px 1fr;grid-template-rows:50px auto 40px;\
         grid-template-areas:'head head' 'side main' 'foot foot'}</style>\
         <body style='margin:0'><div class=g>\
         <div id=main style='grid-area:main;height:100px'></div>\
         <div id=head style='grid-area:head'></div>\
         <div id=side style='grid-area:side'></div>\
         <div id=foot style='grid-row:-2;grid-column:1/-1'></div></div>",
    );
    assert_eq!(bbox(&p, "head"), (0, 0, 800, 50));
    assert_eq!(bbox(&p, "side"), (0, 50, 200, 100));
    assert_eq!(bbox(&p, "main"), (200, 50, 600, 100));
    assert_eq!(bbox(&p, "foot"), (0, 150, 800, 40));
}

#[test]
fn alignment_and_spans() {
    let p = page(
        "<body style='margin:0'><div style='display:grid;grid-template-columns:repeat(4,100px);\
         grid-auto-rows:60px;justify-content:center;place-items:center'>\
         <div id=a style='grid-column:span 2;width:50px;height:20px'></div>\
         <div id=b style='justify-self:end;width:10px;height:10px'></div>\
         <div id=c style='grid-column:2/span 3;grid-row:2;place-self:stretch'></div></div>",
    );
    // Tracks start at (800 - 400) / 2 = 200.
    assert_eq!(bbox(&p, "a"), (275, 20, 50, 20));
    assert_eq!(bbox(&p, "b"), (490, 25, 10, 10));
    assert_eq!(bbox(&p, "c"), (300, 60, 300, 60));
}

#[test]
fn auto_columns_size_to_content() {
    let p = page(
        "<body style='margin:0'><div id=g style='display:inline-grid;\
         grid-template-columns:auto auto;column-gap:4px'>\
         <div id=a style='width:30px'></div><div id=b style='width:50px'></div></div>",
    );
    assert_eq!(bbox(&p, "g").2, 84);
    assert_eq!(bbox(&p, "b").0, 34);
}

#[test]
fn named_lines_breakout_layout() {
    // The "breakout" pattern: named lines around a content column.
    let p = page(
        "<style>.g{display:grid;grid-template-columns:[full-start] 100px [content-start] 1fr \
         [content-end] 100px [full-end]}.g>*{height:10px}</style><body style='margin:0'>\
         <div class=g><div id=a style='grid-column:content'></div>\
         <div id=b style='grid-column:full'></div>\
         <div id=c style='grid-column:content-start / full-end'></div>\
         <div id=d style='grid-column:1 / span content-end'></div></div>",
    );
    assert_eq!(bbox(&p, "a"), (100, 0, 600, 10));
    assert_eq!(bbox(&p, "b"), (0, 10, 800, 10));
    assert_eq!(bbox(&p, "c"), (100, 20, 700, 10));
    assert_eq!(bbox(&p, "d"), (0, 30, 700, 10));
}

#[test]
fn grid_shorthand_with_areas_and_auto_flow() {
    let p = page(
        "<body style='margin:0'><div style=\"display:grid;grid:'h h' 30px 's m' 50px / 100px 1fr\">\
         <div id=m style='grid-area:m'></div><div id=h style='grid-area:h'></div>\
         <div id=s style='grid-area:s'></div></div>\
         <div id=g2 style='display:grid;grid:auto-flow 20px / repeat(2, 100px)'>\
         <div id=x></div><div id=y></div><div id=z></div></div>",
    );
    assert_eq!(bbox(&p, "h"), (0, 0, 800, 30));
    assert_eq!(bbox(&p, "s"), (0, 30, 100, 50));
    assert_eq!(bbox(&p, "m"), (100, 30, 700, 50));
    assert_eq!(bbox(&p, "x"), (0, 80, 100, 20));
    assert_eq!(bbox(&p, "y"), (100, 80, 100, 20));
    assert_eq!(bbox(&p, "z"), (0, 100, 100, 20));
}

#[test]
fn multi_column_through_the_pipeline() {
    let p = page(
        "<style>p{margin:0;height:20px}</style><body style='margin:0'>\
         <div id=m style='columns:3 100px;column-gap:20px;width:340px'>\
         <p id=a></p><p id=b></p><p id=c></p><p id=d></p><p id=e></p><p id=f></p></div>\
         <div id=after style='height:5px'></div>",
    );
    // 3 columns of (340 + 20) / 3 - 20 = 100; 120 px of content balance to 40 px.
    assert_eq!(bbox(&p, "m"), (0, 0, 340, 40));
    assert_eq!(bbox(&p, "a"), (0, 0, 100, 20));
    assert_eq!(bbox(&p, "c"), (120, 0, 100, 20));
    assert_eq!(bbox(&p, "f"), (240, 20, 100, 20));
    assert_eq!(bbox(&p, "after").1, 40);
}

#[test]
fn auto_rows_stretch_into_min_height() {
    // §11.8: with `height: auto`, a definite `min-height` is the space `auto` rows stretch
    // into, so `align-items: center` centres the items in it (a `display: grid` button with
    // `min-height`, as on tab bars). Content box 60 - 2 * 5 padding = 50 px.
    let p = page(
        "<body style='margin:0'>\
         <button id=g style='display:grid;align-items:center;min-height:60px;padding:5px;\
         border:0;box-sizing:border-box;width:200px'><span id=a style='display:block;height:20px'></span></button>\
         <div id=two style='display:grid;min-height:100px'><div id=b style='height:10px'></div>\
         <div id=c style='height:30px'></div></div>\
         <div id=keep style='display:grid;align-content:start;min-height:100px'>\
         <div id=d style='height:10px'></div></div>",
    );
    assert_eq!(bbox(&p, "g").3, 60);
    // Row 50 px: the 20 px item 15 px below the content-box top.
    assert_eq!(bbox(&p, "a").1, 5 + 15);
    // Two auto rows share the 60 px left: 10 + 30 and 30 + 30, items stretched.
    let two = bbox(&p, "two").1;
    assert_eq!(bbox(&p, "two").3, 100);
    assert_eq!(bbox(&p, "b").1 - two, 0);
    assert_eq!(bbox(&p, "c").1 - two, 40);
    // `align-content: start` does not stretch the rows.
    let keep = bbox(&p, "keep").1;
    assert_eq!(bbox(&p, "d").1 - keep, 0);
    assert_eq!(bbox(&p, "d").3, 10);
}
