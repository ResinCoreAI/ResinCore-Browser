//! Golden-image tests (phase-2 design §14.3 row G). Images live in `tests/data/`; regenerate
//! with `RESINCORE_BLESS=1 cargo test -p resincore-gfx --test golden` and review every image by eye
//! before committing.

mod common;

use common::*;
use resincore_gfx::{Canvas, Path, Rasterizer, fill_path};
use resincore_paint::{DisplayList, FontId, GlyphInstance, Item, Rect, Rgba};

const W: u32 = 96;
const H: u32 = 64;

fn white(w: u32, h: u32) -> Canvas {
    let mut c = Canvas::new(w, h).unwrap();
    c.fill(Rgba::WHITE);
    c
}

fn draw(list: &DisplayList, c: &mut Canvas) {
    let vp = Rect::from_px(0, 0, c.width as i32, c.height as i32);
    Rasterizer::new().raster(list, &TestFont, c, vp);
}

/// Appends a run of glyphs starting at `(x, y)` (1/64 px) with the test advance.
fn run(
    list: &mut DisplayList,
    font: FontId,
    size_px: f32,
    color: Rgba,
    x: i32,
    y: i32,
    glyphs: &[u16],
) {
    let start = list.glyphs.len() as u32;
    let upem = if font.0 == 0 { 1000 } else { 2048 };
    let adv_fu = if font.0 == 0 {
        ADVANCE
    } else {
        ADVANCE * 2048 / 1000
    };
    let adv = ((adv_fu as f32 * size_px * 64.0) / upem as f32).round() as i32;
    for (i, &g) in glyphs.iter().enumerate() {
        list.glyphs.push(GlyphInstance {
            glyph: g,
            x: x + adv * i as i32,
            y,
        });
    }
    list.items.push(Item::Glyphs {
        font,
        size_px,
        color,
        range: start..list.glyphs.len() as u32,
    });
}

#[test]
fn rects() {
    let mut l = DisplayList::new();
    let fill =
        |l: &mut DisplayList, rect: Rect, color: Rgba| l.items.push(Item::FillRect { rect, color });
    // Pixel-aligned opaque.
    fill(&mut l, Rect::from_px(4, 4, 20, 12), Rgba::rgb(200, 30, 30));
    // Fractional edges: x 28.25..47.75, y 4.5..15.875.
    fill(
        &mut l,
        Rect::new(28 * 64 + 16, 4 * 64 + 32, 19 * 64 + 32, 11 * 64 + 24),
        Rgba::rgb(30, 120, 200),
    );
    // Translucent overlap.
    fill(
        &mut l,
        Rect::from_px(52, 4, 24, 20),
        Rgba::new(255, 0, 0, 128),
    );
    fill(
        &mut l,
        Rect::from_px(64, 12, 24, 20),
        Rgba::new(0, 0, 255, 128),
    );
    // Sub-pixel sizes: 0.5 x 0.5 px, 0.25 px wide line, 1/64 px tall line.
    fill(
        &mut l,
        Rect::new(8 * 64 + 16, 24 * 64 + 16, 32, 32),
        Rgba::BLACK,
    );
    fill(
        &mut l,
        Rect::new(14 * 64, 22 * 64, 16, 10 * 64),
        Rgba::BLACK,
    );
    fill(&mut l, Rect::new(20 * 64, 26 * 64, 30 * 64, 1), Rgba::BLACK);
    // A grid of 1.5 px squares at quarter-pixel offsets.
    for i in 0..8 {
        let o = i * 16;
        fill(
            &mut l,
            Rect::new((4 + i * 4) * 64 + o, 36 * 64 + o, 96, 96),
            Rgba::rgb(0, 140, 60),
        );
    }
    // Empty and negative rects draw nothing.
    fill(&mut l, Rect::new(60 * 64, 40 * 64, 0, 64 * 10), Rgba::BLACK);
    fill(&mut l, Rect::new(60 * 64, 40 * 64, -640, 640), Rgba::BLACK);
    // A rect larger than the canvas, clipped by the canvas, translucent.
    fill(
        &mut l,
        Rect::new(-1000 * 64, 46 * 64, 3000 * 64, 8 * 64),
        Rgba::new(250, 200, 0, 160),
    );
    let mut c = white(W, H);
    draw(&l, &mut c);
    check_golden("rects", &c);
}

#[test]
fn paths() {
    let mut c = white(W, H);
    let clip = Rect::from_px(0, 0, W as i32, H as i32);
    let px = |v: i32| v * 64;
    // Pentagram (self-intersecting): nonzero fills the centre.
    let mut p = Path::new();
    p.move_to(px(16), px(4));
    p.line_to(px(26), px(30));
    p.line_to(px(2), px(13));
    p.line_to(px(30), px(13));
    p.line_to(px(6), px(30));
    p.close();
    fill_path(&mut c, &p, Rgba::rgb(220, 120, 0), clip);
    // Circle from four quadratics, with a reversed inner contour: a ring.
    let mut p = Path::new();
    let (cx, cy, r, ri) = (px(50), px(17), px(14), px(8));
    p.move_to(cx, cy - r);
    p.quad_to(cx + r, cy - r, cx + r, cy);
    p.quad_to(cx + r, cy + r, cx, cy + r);
    p.quad_to(cx - r, cy + r, cx - r, cy);
    p.quad_to(cx - r, cy - r, cx, cy - r);
    p.move_to(cx, cy - ri);
    p.quad_to(cx - ri, cy - ri, cx - ri, cy);
    p.quad_to(cx - ri, cy + ri, cx, cy + ri);
    p.quad_to(cx + ri, cy + ri, cx + ri, cy);
    p.quad_to(cx + ri, cy - ri, cx, cy - ri);
    p.close();
    fill_path(&mut c, &p, Rgba::rgb(20, 60, 160), clip);
    // Thin slanted strokes at several angles.
    for i in 0..6 {
        let x = px(70 + i * 4);
        let mut p = Path::new();
        p.move_to(x, px(4));
        p.line_to(x + 40, px(4));
        p.line_to(x + 40 + i * 40, px(30));
        p.line_to(x + i * 40, px(30));
        p.close();
        fill_path(&mut c, &p, Rgba::BLACK, clip);
    }
    // Translucent overlapping triangles with opposite winding: the overlap is a hole
    // (winding 0) under nonzero.
    let mut p = Path::new();
    p.move_to(px(4), px(60));
    p.line_to(px(30), px(36));
    p.line_to(px(56), px(60));
    p.close();
    p.move_to(px(18), px(40));
    p.line_to(px(30), px(62));
    p.line_to(px(42), px(40));
    p.close();
    fill_path(&mut c, &p, Rgba::new(160, 0, 160, 200), clip);
    // A curve clipped by a clip rect at fractional pixels (rounded to 64..90 x 38..58).
    let mut p = Path::new();
    p.move_to(px(60), px(62));
    p.quad_to(px(76), px(20), px(94), px(62));
    p.close();
    fill_path(
        &mut c,
        &p,
        Rgba::rgb(0, 150, 140),
        Rect::new(px(64) - 20, px(38) + 20, px(26), px(20)),
    );
    check_golden("paths", &c);
}

#[test]
fn borders() {
    let mut l = DisplayList::new();
    let red = Rgba::rgb(210, 40, 40);
    let green = Rgba::rgb(40, 160, 60);
    let blue = Rgba::rgb(40, 80, 210);
    let gold = Rgba::rgb(230, 170, 20);
    let px = |v: i32| v * 64;
    let mut border = |rect: Rect, widths: [i32; 4], colors: [Rgba; 4]| {
        l.items.push(Item::Border {
            rect,
            widths,
            colors,
        })
    };
    // Same colour, 2 px.
    border(Rect::from_px(4, 4, 24, 18), [px(2); 4], [blue; 4]);
    // Four colours, 5 px: mitred corners.
    border(
        Rect::from_px(34, 4, 26, 22),
        [px(5); 4],
        [red, green, blue, gold],
    );
    // Fractional widths 1.5 / 0.5 / 2.25 / 1 px at a fractional position.
    border(
        Rect::new(px(66) + 32, px(4) + 16, px(24), px(18)),
        [96, 32, 144, 64],
        [Rgba::BLACK; 4],
    );
    // Uneven widths with different colours.
    border(
        Rect::from_px(4, 30, 26, 24),
        [px(1), px(6), px(3), px(10)],
        [red, green, blue, gold],
    );
    // Only the bottom side (an underline-style border), translucent.
    border(
        Rect::from_px(36, 34, 24, 10),
        [0, 0, px(3), 0],
        [
            Rgba::TRANSPARENT,
            Rgba::TRANSPARENT,
            Rgba::new(0, 0, 0, 128),
            Rgba::TRANSPARENT,
        ],
    );
    // Borders wider than the box fill it completely.
    border(Rect::from_px(66, 30, 12, 10), [px(8); 4], [green; 4]);
    border(
        Rect::from_px(80, 30, 12, 10),
        [px(8), px(8), px(8), px(8)],
        [red, red, gold, gold],
    );
    let mut c = white(W, H);
    draw(&l, &mut c);
    check_golden("borders", &c);
}

#[test]
fn clips() {
    let mut l = DisplayList::new();
    let px = |v: i32| v * 64;
    l.items.push(Item::PushClip {
        rect: Rect::from_px(8, 8, 60, 40),
    });
    l.items.push(Item::FillRect {
        rect: Rect::from_px(0, 0, W as i32, H as i32),
        color: Rgba::rgb(220, 220, 250),
    });
    // Nested clip at fractional edges (rounds to 20..50 x 14..39).
    l.items.push(Item::PushClip {
        rect: Rect::new(px(20) - 20, px(14) + 20, px(30), px(25)),
    });
    l.items.push(Item::FillRect {
        rect: Rect::from_px(0, 0, W as i32, H as i32),
        color: Rgba::rgb(250, 230, 200),
    });
    run(
        &mut l,
        FontId(0),
        24.0,
        Rgba::rgb(20, 20, 20),
        px(10),
        px(36),
        &[G_BOX, G_RING, G_STAR, G_WEDGE],
    );
    l.items.push(Item::PopClip);
    // Back in the outer clip: the border is cut at 68 px.
    l.items.push(Item::Border {
        rect: Rect::from_px(40, 30, 40, 26),
        widths: [px(3); 4],
        colors: [Rgba::rgb(200, 0, 0); 4],
    });
    l.items.push(Item::PopClip);
    // Unclipped again.
    l.items.push(Item::FillRect {
        rect: Rect::from_px(70, 4, 22, 8),
        color: Rgba::rgb(0, 120, 0),
    });
    // An empty clip hides everything inside it.
    l.items.push(Item::PushClip {
        rect: Rect::new(px(80), px(20), 0, px(30)),
    });
    l.items.push(Item::FillRect {
        rect: Rect::from_px(0, 0, W as i32, H as i32),
        color: Rgba::BLACK,
    });
    l.items.push(Item::PopClip);
    assert!(l.validate().is_ok());
    let mut c = white(W, H);
    draw(&l, &mut c);
    check_golden("clips", &c);
}

#[test]
fn glyphs() {
    let mut l = DisplayList::new();
    let px = |v: i32| v * 64;
    let all = [G_BOX, G_RING, G_STAR, G_STEM, G_WEDGE, G_BOWL];
    let ink = Rgba::rgb(10, 10, 10);
    run(&mut l, FontId(0), 9.0, ink, px(2), px(9), &all);
    run(&mut l, FontId(0), 12.0, ink, px(44), px(10), &all);
    run(&mut l, FontId(0), 16.0, ink, px(2), px(26), &all);
    // Same glyphs at 2048 units per em must match font 0 closely.
    run(
        &mut l,
        FontId(1),
        16.0,
        Rgba::rgb(0, 60, 160),
        px(2),
        px(42),
        &all,
    );
    // Horizontal subpixel positions: stems at x + 0, 1/4, 1/2, 3/4 px (rows of 4 at 12 px).
    for i in 0..4 {
        run(
            &mut l,
            FontId(0),
            12.0,
            ink,
            px(62 + i * 8) + i * 16,
            px(26),
            &[G_STEM],
        );
    }
    // A stacked mark: base glyph plus a mark offset up by 2 px.
    run(&mut l, FontId(0), 20.0, ink, px(62), px(48), &[G_BOX]);
    run(
        &mut l,
        FontId(0),
        20.0,
        Rgba::rgb(200, 0, 0),
        px(62),
        px(46),
        &[G_MARK],
    );
    // Large glyph, translucent; unknown glyph and empty glyph draw nothing.
    run(
        &mut l,
        FontId(0),
        30.0,
        Rgba::new(0, 140, 0, 140),
        px(74),
        px(62),
        &[G_RING, 999, G_EMPTY],
    );
    // Unknown font draws nothing.
    run(&mut l, FontId(7), 20.0, ink, px(40), px(60), &[G_BOX]);
    let mut c = white(W, H);
    draw(&l, &mut c);
    check_golden("glyphs", &c);
}

#[test]
fn alpha_on_transparent() {
    let mut l = DisplayList::new();
    l.items.push(Item::FillRect {
        rect: Rect::from_px(4, 4, 30, 24),
        color: Rgba::new(255, 0, 0, 100),
    });
    l.items.push(Item::FillRect {
        rect: Rect::new(20 * 64 + 32, 12 * 64, 30 * 64, 24 * 64),
        color: Rgba::new(0, 0, 255, 200),
    });
    run(
        &mut l,
        FontId(0),
        20.0,
        Rgba::new(0, 0, 0, 255),
        6 * 64,
        58 * 64,
        &[G_RING, G_STAR],
    );
    let mut c = Canvas::new(64, 64).unwrap();
    draw(&l, &mut c);
    check_golden("alpha", &c);
}
