//! Positioned layout, overflow, stacking, replaced elements and presentational attributes
//! through the whole pipeline (phase-3 §20.3 row L1).

use resincore_common::atoms;
use resincore_dom::NodeId;
use resincore_gfx::{Canvas, premultiply, unpack};
use resincore_ipc::types::ReqId;
use resincore_layout::{FragmentKind, PX};
use resincore_render::{Page, PageOutput, PxRect, Viewport};

const RED: u32 = 0xFFFF_0000;
const GREEN: u32 = 0xFF00_FF00;
const BLUE: u32 = 0xFF00_00FF;
const WHITE: u32 = 0xFFFF_FFFF;

fn page(html: &str, w: u32, h: u32) -> Page {
    Page::load(html, Viewport::new(w, h))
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

fn paint_at(page: &mut Page, scroll: i32, w: u32, h: u32) -> Canvas {
    let mut c = Canvas::new(w, h).unwrap();
    page.paint(scroll, PxRect::new(0, 0, w, h), &mut c);
    c
}

fn px(c: &Canvas, x: u32, y: u32) -> u32 {
    c.pixel(x, y).unwrap()
}

// ----- fixed and sticky during scroll -----

const SCROLLER: &str = r##"<body style="margin:0">
<div id=fixed style="position:fixed;top:10px;left:0;width:50px;height:20px;background:#f00"></div>
<div id=sticky style="position:sticky;top:5px;margin:200px 0 0 60px;width:50px;height:20px;background:#00f"></div>
<div style="height:1000px"></div>
<div id=limit style="height:3000px"></div>
</body>"##;

#[test]
fn fixed_and_sticky_while_scrolling() {
    let (w, h) = (200, 150);
    let mut p = page(SCROLLER, w, h);
    assert!(
        p.fragments()
            .fragments
            .iter()
            .any(|f| f.paint.fixed && f.node == Some(by_id(&p, "fixed")))
    );
    for scroll in [0, 50, 194, 195, 600, 900, 1100] {
        let c = paint_at(&mut p, scroll, w, h);
        // The fixed box stays at rows 10..30 whatever the scroll offset.
        assert_eq!(px(&c, 25, 9), WHITE, "above fixed at {scroll}");
        assert_eq!(px(&c, 25, 10), RED, "fixed at {scroll}");
        assert_eq!(px(&c, 25, 29), RED, "fixed at {scroll}");
        assert_eq!(px(&c, 25, 30), WHITE, "below fixed at {scroll}");
        // The sticky box scrolls with the page until its top reaches 5 px, then stays there
        // until its containing block (the body, 1220 px + 3000 px) ends.
        let top = (200 - scroll).max(5);
        if top < h as i32 {
            let top = top as u32;
            assert_eq!(px(&c, 85, top), BLUE, "sticky top at {scroll}");
            assert_eq!(px(&c, 85, top + 19), BLUE, "sticky bottom at {scroll}");
            if top > 0 {
                assert_eq!(px(&c, 85, top - 1), WHITE, "above sticky at {scroll}");
            }
            assert_eq!(px(&c, 85, top + 20), WHITE, "below sticky at {scroll}");
        }
    }
}

#[test]
fn scroll_paint_with_fixed_and_sticky_equals_paint() {
    let (w, h) = (200, 150);
    let mut p = page(SCROLLER, w, h);
    let mut c = paint_at(&mut p, 0, w, h);
    let mut at = 0;
    for to in [3, 40, 41, 190, 260, 255, 900, 0] {
        p.scroll_paint(at, to, PxRect::new(0, 0, w, h), &mut c);
        assert!(c == paint_at(&mut p, to, w, h), "scroll {at} -> {to}");
        at = to;
    }
}

#[test]
fn sticky_inside_a_scroll_container() {
    let html = r##"<body style="margin:0">
<div id=s style="overflow:auto;width:100px;height:100px">
  <div style="height:50px"></div>
  <div id=st style="position:sticky;top:0;height:10px;background:#00f"></div>
  <div style="height:400px"></div>
</div></body>"##;
    let (w, h) = (120, 120);
    let mut p = page(html, w, h);
    let s = by_id(&p, "s");
    let c = paint_at(&mut p, 0, w, h);
    assert_eq!(px(&c, 50, 50), BLUE);
    p.set_element_scroll(s, 0, 30);
    let c = paint_at(&mut p, 0, w, h);
    assert_eq!(px(&c, 50, 20), BLUE);
    assert_eq!(px(&c, 50, 19), WHITE);
    p.set_element_scroll(s, 0, 200);
    let c = paint_at(&mut p, 0, w, h);
    assert_eq!(px(&c, 50, 0), BLUE, "stuck to the scrollport top");
    assert_eq!(px(&c, 50, 10), WHITE);
}

// ----- overflow and scroll containers -----

#[test]
fn scroll_container_offset_moves_content_inside_its_clip() {
    let html = r##"<body style="margin:0">
<div id=s style="overflow:auto;width:100px;height:100px;margin:10px">
  <div style="height:100px;background:#f00"></div>
  <div style="height:100px;background:#0f0"></div>
  <div style="height:100px;background:#00f"></div>
</div></body>"##;
    let (w, h) = (150, 150);
    let mut p = page(html, w, h);
    let s = by_id(&p, "s");
    assert_eq!(p.element_scroll(s), Some(((0, 0), (0, 200))));
    let c = paint_at(&mut p, 0, w, h);
    assert_eq!(px(&c, 50, 50), RED);
    assert_eq!(
        px(&c, 50, 115),
        WHITE,
        "content below the scrollport is clipped"
    );
    p.set_element_scroll(s, 0, 100);
    let c = paint_at(&mut p, 0, w, h);
    assert_eq!(px(&c, 50, 50), GREEN);
    assert_eq!(
        px(&c, 50, 9),
        WHITE,
        "content above the scrollport is clipped"
    );
    // Clamped to the range.
    p.set_element_scroll(s, 0, 5000);
    assert_eq!(p.element_scroll(s), Some(((0, 200), (0, 200))));
    let c = paint_at(&mut p, 0, w, h);
    assert_eq!(px(&c, 50, 50), BLUE);
}

#[test]
fn overflow_x_hidden_scrolls_both_axes_and_clip_is_not_a_scroll_container() {
    let html = r##"<body style="margin:0">
<div id=x style="overflow-x:hidden;overflow-y:visible;width:50px;height:50px">
  <div style="width:100px;height:100px;background:#f00"></div></div>
<div id=c style="overflow:clip;width:50px;height:50px;margin-top:60px">
  <div style="width:100px;height:100px;background:#00f"></div></div>
</body>"##;
    let (w, h) = (200, 300);
    let mut p = page(html, w, h);
    let c = paint_at(&mut p, 0, w, h);
    // `overflow-x: hidden` makes `overflow-y: visible` compute to `auto`, so the box is a
    // scroll container that clips on both axes.
    assert_eq!(px(&c, 25, 25), RED);
    assert_eq!(px(&c, 75, 25), WHITE);
    assert_eq!(px(&c, 25, 75), WHITE);
    assert!(p.element_scroll(by_id(&p, "x")).is_some());
    // overflow: clip clips both axes without scrolling.
    assert_eq!(px(&c, 25, 135), BLUE);
    assert_eq!(px(&c, 75, 135), WHITE);
    assert_eq!(px(&c, 25, 165), WHITE);
    assert_eq!(p.element_scroll(by_id(&p, "c")), None);
}

#[test]
fn root_overflow_goes_to_the_viewport() {
    // `overflow: hidden` on the body applies to the viewport: the body does not clip.
    let html = r##"<body style="margin:0;overflow:hidden;height:20px">
<div style="height:100px;background:#0f0"></div></body>"##;
    let mut p = page(html, 100, 100);
    let c = paint_at(&mut p, 0, 100, 100);
    assert_eq!(px(&c, 50, 80), GREEN);
}

// ----- stacking and paint order -----

#[test]
fn z_index_and_opacity_paint_order() {
    let html = r##"<body style="margin:0">
<div style="height:20px;background:#0f0"></div>
<div style="position:relative;z-index:-1;top:-20px;height:20px;background:#f00"></div>
<div style="height:20px;background:#0f0"></div>
<div style="position:relative;z-index:1;top:-20px;height:20px;background:#00f"></div>
<div style="position:absolute;top:80px;left:0;width:40px;height:20px;background:#00f;z-index:2"></div>
<div style="position:absolute;top:80px;left:0;width:40px;height:20px;background:#f00;z-index:1"></div>
<div style="position:absolute;top:110px;left:0;width:40px;height:20px;background:#000;opacity:0.5"></div>
</body>"##;
    let mut p = page(html, 100, 150);
    let c = paint_at(&mut p, 0, 100, 150);
    // Negative z-index paints below in-flow blocks.
    assert_eq!(px(&c, 50, 10), GREEN);
    // Positive z-index paints above them.
    assert_eq!(px(&c, 50, 50), BLUE);
    assert_eq!(px(&c, 50, 30), WHITE);
    // Higher z-index wins regardless of tree order.
    assert_eq!(px(&c, 20, 90), BLUE);
    // Group opacity 0.5 over white.
    let (a, r, g, b) = unpack(px(&c, 20, 120));
    assert_eq!(a, 255);
    assert!((126..=129).contains(&r) && r == g && g == b, "{r} {g} {b}");
}

#[test]
fn opacity_applies_to_the_group_not_each_box() {
    let html = r##"<body style="margin:0">
<div style="opacity:0.5;position:absolute;top:0;left:0">
  <div style="width:40px;height:40px;background:#f00"></div>
  <div style="width:40px;height:40px;background:#f00;margin-top:-20px"></div>
</div></body>"##;
    let mut p = page(html, 100, 100);
    let c = paint_at(&mut p, 0, 100, 100);
    // The overlap (rows 20..40) is as light as the rest: the group is composited once.
    assert_eq!(px(&c, 10, 10), px(&c, 10, 30));
    assert_eq!(px(&c, 10, 30), px(&c, 10, 50));
    assert_ne!(px(&c, 10, 30), RED);
}

#[test]
fn visibility_hidden_and_collapse() {
    let html = r##"<body style="margin:0">
<div style="visibility:hidden;background:#f00;height:20px">
  <div style="visibility:visible;background:#0f0;height:10px"></div></div>
<div style="visibility:collapse;background:#f00;height:20px">x</div>
<div style="background:#00f;height:10px"></div></body>"##;
    let mut p = page(html, 100, 100);
    let c = paint_at(&mut p, 0, 100, 100);
    assert_eq!(px(&c, 50, 5), GREEN);
    assert_eq!(px(&c, 50, 15), WHITE);
    // Collapse on a non-table box is hidden: it keeps its space.
    for x in 0..100 {
        for y in 20..40 {
            assert_eq!(px(&c, x, y), WHITE, "({x}, {y})");
        }
    }
    assert_eq!(px(&c, 50, 45), BLUE);
}

// ----- positioned layout -----

#[test]
fn absolute_fixed_and_relative_geometry() {
    let html = r##"<body style="margin:0">
<div id=cb style="position:relative;margin:10px;width:200px;height:100px;padding:5px;border:1px solid">
  <div id=a style="position:absolute;right:10px;bottom:10px;width:30px;height:20px"></div>
  <span>text <span id=st style="position:absolute">static</span></span>
  <div id=r style="position:relative;left:7px;top:-3px;height:10px"></div>
</div>
<div id=f style="position:fixed;bottom:0;right:0;width:10px;height:10px"></div>
</body>"##;
    let p = page(html, 400, 300);
    // Absolute against the padding box of the containing block (10 + 1 border).
    assert_eq!(
        bbox(&p, "a"),
        (11 + 210 - 10 - 30, 11 + 110 - 10 - 20, 30, 20)
    );
    // Fixed against the viewport.
    assert_eq!(bbox(&p, "f"), (390, 290, 10, 10));
    // Relative moves the box but not its neighbours.
    let r = bbox(&p, "r");
    assert_eq!(r.0, 16 + 7);
    // Static position of an inline-level absolute box: after "text ".
    let st = bbox(&p, "st");
    assert!(st.0 > 16 && st.1 >= 16, "{st:?}");
}

#[test]
fn relative_inline_moves_the_block_inside_it() {
    let html = r##"<body style="margin:0"><div style="height:100px">
<span style="position:relative;top:30px;left:20px"><div id=b style="height:10px"></div></span>
</div></body>"##;
    let p = page(html, 200, 200);
    let (x, y, _, _) = bbox(&p, "b");
    assert_eq!((x, y), (20, 30));
}

// ----- replaced elements -----

/// A 2×2 GIF: red, green / blue, white.
fn gif_2x2() -> Vec<u8> {
    let mut g = b"GIF89a\x02\x00\x02\x00\x81\x00\x00".to_vec();
    g.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
    g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 2, 0, 2, 0, 0, 2]);
    let codes = [4u32, 0, 1, 2, 3, 5];
    let (mut acc, mut n, mut bytes) = (0u32, 0, Vec::new());
    for c in codes {
        acc |= c << n;
        n += 3;
        while n >= 8 {
            bytes.push(acc as u8);
            acc >>= 8;
            n -= 8;
        }
    }
    if n > 0 {
        bytes.push(acc as u8);
    }
    g.push(bytes.len() as u8);
    g.extend_from_slice(&bytes);
    g.extend_from_slice(&[0, 0x3B]);
    g
}

fn requests(out: &[PageOutput]) -> Vec<ReqId> {
    out.iter()
        .filter_map(|o| match o {
            PageOutput::RequestResource { req, .. } => Some(*req),
            _ => None,
        })
        .collect()
}

#[test]
fn img_with_width_and_height_does_not_move_layout_when_the_image_arrives() {
    let html = r##"<body style="margin:0"><p>before <img id=i src="http://x.test/a.gif" width="40" height="30"> after</p>
<p id=next>next</p></body>"##;
    let (w, h) = (300, 200);
    let mut p = page(html, w, h);
    let _ = paint_at(&mut p, 0, w, h);
    let before = p.fragments().clone();
    assert_eq!(bbox(&p, "i").2, 40);
    assert_eq!(bbox(&p, "i").3, 30);
    let reqs = requests(&p.pending_resources());
    assert_eq!(reqs.len(), 1);
    p.resource_arrived(reqs[0], Ok(&gif_2x2()));
    // Layout hears the natural size (and lays out again), but the fragment tree is the same.
    assert!(p.sync_replaced());
    assert_eq!(*p.fragments(), before);
    // The image is drawn in its box, in paint order.
    let c = paint_at(&mut p, 0, w, h);
    let (x, y, _, _) = bbox(&p, "i");
    assert_eq!(px(&c, x as u32 + 2, y as u32 + 2), RED);
    assert_eq!(px(&c, x as u32 + 37, y as u32 + 27), WHITE);
    assert_eq!(px(&c, x as u32 + 37, y as u32 + 2), GREEN);
    let list = p.display_list(0, 0);
    assert_eq!(
        list.items
            .iter()
            .filter(|i| matches!(i, resincore_paint::Item::Image { .. }))
            .count(),
        1
    );
}

#[test]
fn img_without_size_takes_the_natural_size_when_it_arrives() {
    let html = r##"<body style="margin:0"><img id=i src="http://x.test/a.gif" style="display:block"><p id=next>next</p></body>"##;
    let (w, h) = (300, 200);
    let mut p = page(html, w, h);
    let _ = paint_at(&mut p, 0, w, h);
    let next_before = bbox(&p, "next");
    let reqs = requests(&p.pending_resources());
    p.resource_arrived(reqs[0], Ok(&gif_2x2()));
    let _ = paint_at(&mut p, 0, w, h);
    assert_eq!(bbox(&p, "i").2, 2);
    assert_eq!(bbox(&p, "i").3, 2);
    assert_ne!(bbox(&p, "next"), next_before);
    // Width alone: height from the natural ratio.
    let html = r##"<body style="margin:0"><img id=i src="http://x.test/a.gif" width=50 style="display:block"></body>"##;
    let mut p = page(html, w, h);
    let reqs = requests(&p.pending_resources());
    p.resource_arrived(reqs[0], Ok(&gif_2x2()));
    let _ = paint_at(&mut p, 0, w, h);
    assert_eq!(bbox(&p, "i"), (0, 0, 50, 50));
}

#[test]
fn form_controls_get_their_natural_size() {
    let html = r##"<body style="margin:0"><input id=t size=10 style="font-size:16px;padding:0;border:0">
<input id=c type=checkbox style="margin:0;border:0;padding:0"></body>"##;
    let p = page(html, 400, 100);
    assert_eq!(bbox(&p, "t").2, 80);
    assert_eq!(bbox(&p, "c").2, 13);
}

// ----- presentational attributes (phase-3 design §6.1) -----

fn same_pixels(a: &str, b: &str) {
    let (w, h) = (300, 120);
    let ca = page(a, w, h).render_viewport(0, w, h);
    let cb = page(b, w, h).render_viewport(0, w, h);
    assert!(ca == cb, "renders differ:\n{a}\n{b}");
    assert!(
        ca.pixels
            .iter()
            .any(|p| *p != premultiply(resincore_gfx::Rgba::WHITE)),
        "draws nothing: {a}"
    );
}

#[test]
fn presentational_attributes_match_their_css() {
    // bgcolor on body, table and cells; width and height; align on cells and paragraphs.
    same_pixels(
        r##"<body bgcolor="#ffff00" style="margin:0"><p align=right>Right</p></body>"##,
        r##"<body style="margin:0;background-color:#ffff00"><p style="text-align:right">Right</p></body>"##,
    );
    same_pixels(
        r##"<body style="margin:0"><table bgcolor=#00ff00 width=200 height=60 style="border-spacing:0"><tr><td align=center bgcolor=blue height=30>x</td></tr><tr><td>y</td></tr></table></body>"##,
        r##"<body style="margin:0"><table style="background-color:#00ff00;width:200px;height:60px;border-spacing:0"><tr><td style="text-align:center;background-color:blue;height:30px">x</td></tr><tr><td>y</td></tr></table></body>"##,
    );
    // <font color size face>.
    same_pixels(
        r##"<body style="margin:0"><font color="#ff0000" size=5 face="serif">Big</font> <font size="-1">small</font></body>"##,
        r##"<body style="margin:0"><span style="color:#ff0000;font-size:x-large;font-family:serif">Big</span> <span style="font-size:small">small</span></body>"##,
    );
    // <center>.
    same_pixels(
        r##"<body style="margin:0"><center>Middle</center></body>"##,
        r##"<body style="margin:0"><div style="text-align:center">Middle</div></body>"##,
    );
    // border on a table.
    same_pixels(
        r##"<body style="margin:0"><table border=3 bordercolor=#0000ff style="border-style:solid"><tr><td style="border:0">cell</td></tr></table></body>"##,
        r##"<body style="margin:0"><table style="border:3px solid #0000ff"><tr><td style="border:0">cell</td></tr></table></body>"##,
    );
}

#[test]
fn presentational_sizes_and_alignment_of_replaced_boxes() {
    let p = page(
        r##"<body style="margin:0"><div style="width:300px"><table id=t width="50%"><tr><td>a</td></tr></table></div>
<img id=i width=40 height=30 border=2 src="http://x.test/a.gif">
<img id=f align=right width=20 height=20 src="http://x.test/b.gif"></body>"##,
        400,
        200,
    );
    assert_eq!(bbox(&p, "t").2, 150);
    let i = bbox(&p, "i");
    assert_eq!((i.2, i.3), (44, 34));
    // align=right floats the image to the right edge.
    let f = bbox(&p, "f");
    assert_eq!(f.0 + f.2, 400);
}
