//! Generated content: `::before` / `::after` boxes through the whole pipeline (empty-content
//! decorations, absolutely positioned pseudo-elements, flex and grid items, counters).

use resincore_common::atoms;
use resincore_dom::NodeId;
use resincore_gfx::Canvas;
use resincore_layout::{FragmentKind, PX};
use resincore_render::{Page, PxRect, Viewport};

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

/// Border boxes (px) of the box fragments of `#id`, in fragment order.
fn boxes(page: &Page, id: &str) -> Vec<(i32, i32, i32, i32)> {
    let node = by_id(page, id);
    page.fragments()
        .fragments
        .iter()
        .filter_map(|f| match (&f.kind, f.node) {
            (FragmentKind::Box { border_box: r, .. }, Some(n)) if n == node => {
                Some((r.x / PX, r.y / PX, r.width / PX, r.height / PX))
            }
            _ => None,
        })
        .collect()
}

fn bbox(page: &Page, id: &str) -> (i32, i32, i32, i32) {
    *boxes(page, id)
        .first()
        .unwrap_or_else(|| panic!("no box for #{id}"))
}

fn paint(page: &mut Page, w: u32, h: u32) -> Canvas {
    let mut c = Canvas::new(w, h).unwrap();
    page.paint(0, PxRect::new(0, 0, w, h), &mut c);
    c
}

fn px(c: &Canvas, x: i32, y: i32) -> u32 {
    c.pixel(x as u32, y as u32).unwrap()
}

/// An absolutely positioned `::after` of a `position: relative` inline span is placed against
/// the span's fragments (CSS 2.1 §10.1 item 4), not the block around it: an underline bar.
#[test]
fn absolute_after_of_relative_inline_span() {
    let html = r#"<style>
body { margin: 0; font: 20px/30px sans-serif }
.hot { position: relative }
.hot::after { content: ""; display: block; position: absolute; left: 0; right: 10px;
  bottom: -4px; height: 3px; background: #00f }
.hot::before { content: ""; position: absolute; right: 0; bottom: -7px; width: 9px;
  height: 9px; background: #f00 }
</style><div style="width:400px;padding-left:40px">Text <span class=hot id=hot>one place.</span></div>"#;
    let (w, h) = (500, 80);
    let mut p = page(html, w, h);
    let (sx, sy, sw, sh) = bbox(&p, "hot");
    assert!(sx > 40 && sw > 40, "span at {sx} width {sw}");
    let c = paint(&mut p, w, h);
    // The bar: 3px high, its bottom 4px below the span's padding box, from the span's left
    // edge to 10px before its right edge.
    let bar_y = sy + sh + 4 - 2;
    assert_eq!(px(&c, sx + 2, bar_y), BLUE, "bar start");
    assert_eq!(px(&c, sx + sw - 14, bar_y), BLUE, "bar end");
    assert_eq!(px(&c, sx - 3, bar_y), WHITE, "left of the bar");
    // Not stretched over the block: nothing right of the span.
    assert_eq!(px(&c, sx + sw + 20, bar_y), WHITE, "right of the span");
    // The square at the right end of the span, 7px below its bottom.
    assert_eq!(px(&c, sx + sw - 4, sy + sh + 7 - 4), RED, "square");
    assert_eq!(
        px(&c, sx + sw - 12, sy + sh + 7 - 1),
        WHITE,
        "left of the square"
    );
}

/// The containing block of a positioned inline split over two lines spans its first and last
/// fragments.
#[test]
fn absolute_child_of_inline_over_two_lines() {
    let html = r#"<style>
body { margin: 0; font: 20px/30px sans-serif }
.hot { position: relative }
.hot::after { content: ""; position: absolute; left: 0; right: 0; bottom: 0; height: 2px;
  background: #00f }
</style><div style="width:200px">xxxxxx xxxxx <span class=hot id=hot>yyy yyyy zzzzzzzz</span></div>"#;
    let (w, h) = (300, 120);
    let mut p = page(html, w, h);
    let frags = boxes(&p, "hot");
    assert!(frags.len() >= 2, "{frags:?}");
    let first = frags[0];
    let last = frags[frags.len() - 1];
    assert!(last.1 > first.1);
    let c = paint(&mut p, w, h);
    // The bar is at the bottom of the last line, from the left of the last fragment.
    let y = last.1 + last.3 - 1;
    assert_eq!(px(&c, last.0 + 1, y), BLUE);
    assert_eq!(px(&c, first.0 + first.2 - 2, y), BLUE);
    // Nothing at the bottom of the first line.
    assert_ne!(px(&c, first.0 + 2, first.1 + first.3 - 1), BLUE);
}

/// A `::before` with `content: ""` and a size in a flex container is a blockified flex item:
/// a square before the other items.
#[test]
fn flex_item_before_with_size() {
    let html = r#"<style>
body { margin: 0; font: 16px/20px sans-serif }
.kicker { display: inline-flex; align-items: center; gap: 8px }
.kicker::before { content: ""; width: 7px; height: 7px; background: #f00 }
.btn { display: flex; align-items: center; gap: 4px; margin-top: 10px }
.btn::before { content: ""; width: 6px; height: 6px; background: #0f0 }
</style><span class=kicker id=k><span id=n>01</span> / Features</span>
<a class=btn id=b><span id=t>Go</span></a>"#;
    let (w, h) = (300, 100);
    let mut p = page(html, w, h);
    let (kx, ky, _, kh) = bbox(&p, "k");
    let (nx, _, _, _) = bbox(&p, "n");
    // 7px square, then the 8px gap.
    assert_eq!(
        nx - kx,
        15,
        "the number starts after the square and the gap"
    );
    let (tx, _, _, _) = bbox(&p, "t");
    let (bx, by, _, bh) = bbox(&p, "b");
    assert_eq!(tx - bx, 10, "the label starts after the dot and the gap");
    let c = paint(&mut p, w, h);
    let mid = ky + kh / 2;
    assert_eq!(px(&c, kx + 3, mid), RED, "square");
    assert_eq!(px(&c, kx + 10, mid), WHITE, "gap");
    assert_eq!(px(&c, bx + 3, by + bh / 2), GREEN, "dot");
}

/// `position: absolute; inset: 0` pseudo-elements cover their positioned element (an overlay
/// sheen, a glow).
#[test]
fn inset_zero_overlay_pseudo_elements() {
    let html = r#"<style>
body { margin: 0 }
.btn { display: inline-flex; position: relative; width: 100px; height: 40px; margin: 20px }
.btn::after { content: ""; position: absolute; inset: 0;
  background: linear-gradient(90deg, #0f0 0 50%, #00f 50% 100%) }
.card { position: relative; width: 60px; height: 30px; margin: 0 20px }
.card::before { content: ""; position: absolute; inset: 0; background: #f00 }
</style><a class=btn id=b></a><div class=card id=c></div>"#;
    let (w, h) = (200, 120);
    let mut p = page(html, w, h);
    let (bx, by, bw, bh) = bbox(&p, "b");
    assert_eq!((bw, bh), (100, 40));
    let (cx, cy, cw, ch) = bbox(&p, "c");
    let c = paint(&mut p, w, h);
    assert_eq!(px(&c, bx + 2, by + 2), GREEN);
    assert_eq!(px(&c, bx + bw - 3, by + bh - 3), BLUE);
    assert_eq!(px(&c, bx - 2, by + 2), WHITE);
    assert_eq!(px(&c, cx + 1, cy + 1), RED);
    assert_eq!(px(&c, cx + cw - 2, cy + ch - 2), RED);
    assert_eq!(px(&c, cx + cw + 2, cy + 2), WHITE);
}

/// Corner marks drawn by sized, positioned gradient layers of an `inset: -1px` `::after`.
#[test]
fn corner_marks_from_gradient_layers() {
    let html = r#"<style>
body { margin: 0 }
.card { position: relative; width: 100px; height: 60px; margin: 20px }
.card::after { content: ""; position: absolute; inset: -1px; pointer-events: none;
  background: linear-gradient(#00f, #00f) top left / 12px 2px no-repeat,
    linear-gradient(#00f, #00f) top left / 2px 12px no-repeat,
    linear-gradient(#00f, #00f) bottom right / 12px 2px no-repeat,
    linear-gradient(#00f, #00f) bottom right / 2px 12px no-repeat }
</style><div class=card id=c></div>"#;
    let (w, h) = (200, 120);
    let mut p = page(html, w, h);
    let (x, y, cw, ch) = bbox(&p, "c");
    assert_eq!((x, y, cw, ch), (20, 20, 100, 60));
    let c = paint(&mut p, w, h);
    // Top-left: a 12×2 and a 2×12 mark from (19, 19).
    assert_eq!(px(&c, 19 + 10, 19), BLUE);
    assert_eq!(px(&c, 19, 19 + 10), BLUE);
    assert_eq!(px(&c, 19 + 13, 19), WHITE);
    assert_eq!(px(&c, 19 + 5, 19 + 5), WHITE);
    // Bottom-right, ending at (121, 81).
    assert_eq!(px(&c, 120 - 10, 80), BLUE);
    assert_eq!(px(&c, 120, 80 - 10), BLUE);
    assert_eq!(px(&c, 120 - 13, 80), WHITE);
    // No marks at the other corners.
    assert_eq!(px(&c, 120, 19), WHITE);
    assert_eq!(px(&c, 19, 80), WHITE);
}

/// A numbered badge: `li::before` with `content: counter(...)` is a grid item spanning two
/// rows in the first column; the item's children go to the second column.
#[test]
fn counter_badge_is_a_grid_item_spanning_two_rows() {
    let html = r#"<style>
body { margin: 0; font: 14px/18px sans-serif }
ol { counter-reset: route; display: grid; gap: 4px; margin: 0; padding: 0; list-style: none }
li { counter-increment: route; display: grid; grid-template-columns: 36px minmax(0, 1fr);
  gap: 2px 16px; padding: 10px 0; position: relative }
li::before { content: counter(route, decimal-leading-zero); grid-row: span 2; width: 36px;
  height: 36px; background: #f00; color: #fff; display: grid; place-items: center }
</style><ol style="width:300px">
<li id=l1><b id=b1>playit.gg</b><span id=s1>The tunnel your friends join through.</span></li>
<li id=l2><b id=b2>Relay</b><span id=s2>Second step.</span></li>
</ol>"#;
    let (w, h) = (320, 200);
    let mut p = page(html, w, h);
    let (lx, ly, _, _) = bbox(&p, "l1");
    let (bx, by, _, bh) = bbox(&p, "b1");
    let (sx, sy, _, _) = bbox(&p, "s1");
    // Both children in the second column (36px + 16px gap), on two rows.
    assert_eq!(bx - lx, 52, "title column");
    assert_eq!(sx - lx, 52, "text column");
    assert!(sy >= by + bh, "the text is below the title");
    assert_eq!(by - ly, 10, "padding-top");
    let (l2x, l2y, _, _) = bbox(&p, "l2");
    let (b2x, _, _, _) = bbox(&p, "b2");
    assert_eq!(b2x - l2x, 52);
    let c = paint(&mut p, w, h);
    // The badges: 36×36 at the start of each item's content box.
    assert_eq!(px(&c, lx + 1, ly + 11), RED);
    assert_eq!(px(&c, lx + 34, ly + 44), RED);
    assert_eq!(px(&c, lx + 40, ly + 20), WHITE);
    assert_eq!(px(&c, l2x + 1, l2y + 11), RED);
    // The number is drawn in white inside the badge.
    let mut white = 0;
    for y in ly + 10..ly + 46 {
        for x in lx..lx + 36 {
            if px(&c, x, y) != RED {
                white += 1;
            }
        }
    }
    assert!(white > 10, "badge text pixels: {white}");
}
