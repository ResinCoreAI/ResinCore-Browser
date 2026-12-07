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
