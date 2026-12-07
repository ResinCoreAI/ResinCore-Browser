//! Scroll containers (`PushScroll` offset) and opacity groups (`PushStackingContext`) in the
//! rasterizer (phase-3 design §6, WP-L1).

mod common;

use common::*;
use resincore_gfx::{Canvas, FontId, MAX_LAYERS, Rasterizer, premultiply};
use resincore_paint::{DisplayList, GlyphInstance, Item, Rect, Rgba};

const RED: Rgba = Rgba::rgb(255, 0, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 255);

fn draw(list: &DisplayList, w: u32, h: u32) -> Canvas {
    let mut c = Canvas::new(w, h).unwrap();
    c.fill(Rgba::WHITE);
    Rasterizer::new().raster(
        list,
        &TestFont,
        &mut c,
        Rect::from_px(0, 0, w as i32, h as i32),
    );
    c
}

fn list(items: Vec<Item>) -> DisplayList {
    DisplayList {
        items,
        ..DisplayList::default()
    }
}

fn fill(x: i32, y: i32, w: i32, h: i32, color: Rgba) -> Item {
    Item::FillRect {
        rect: Rect::from_px(x, y, w, h),
        color,
    }
}

#[test]
fn scroll_offset_moves_content_but_not_the_clip() {
    // A 20 x 20 scrollport at (10, 10), scrolled down 5 px and right 2 px.
    let scrolled = list(vec![
        Item::PushScroll {
            clip: Rect::from_px(10, 10, 20, 20),
            offset: [2 * 64, 5 * 64],
        },
        // Content at y 12..17 moves to 7..12: the clip keeps rows 10 and 11.
        fill(12, 12, 4, 5, RED),
        // Content far below moves into view at y 25..30.
        fill(12, 30, 4, 5, BLUE),
        Item::PopScroll,
        // After the pop nothing moves.
        fill(0, 0, 2, 2, BLUE),
    ]);
    let expect = list(vec![
        Item::PushClip {
            rect: Rect::from_px(10, 10, 20, 20),
        },
        fill(10, 7, 4, 5, RED),
        fill(10, 25, 4, 5, BLUE),
        Item::PopClip,
        fill(0, 0, 2, 2, BLUE),
    ]);
    assert!(draw(&scrolled, 40, 40) == draw(&expect, 40, 40));
    let c = draw(&scrolled, 40, 40);
    assert_eq!(c.pixel(10, 10), Some(premultiply(RED)));
    assert_eq!(c.pixel(10, 9), Some(premultiply(Rgba::WHITE)));
}

#[test]
fn nested_scroll_offsets_add_up_and_glyphs_move_too() {
    let mut scrolled = list(vec![
        Item::PushScroll {
            clip: Rect::from_px(0, 0, 60, 60),
            offset: [0, 3 * 64],
        },
        Item::PushScroll {
            clip: Rect::from_px(0, 5, 60, 50),
            offset: [64, 4 * 64],
        },
        Item::Glyphs {
            font: FontId(0),
            size_px: 20.0,
            color: Rgba::BLACK,
            range: 0..2,
        },
        Item::PopScroll,
        Item::PopScroll,
    ]);
    scrolled.glyphs = vec![
        GlyphInstance {
            glyph: 1,
            x: 10 * 64 + 17,
            y: 40 * 64,
        },
        GlyphInstance {
            glyph: 2,
            x: 25 * 64 + 17,
            y: 40 * 64,
        },
    ];
    // The inner clip is in the outer container's content space: it moves up by 3 px.
    let mut expect = list(vec![
        Item::PushClip {
            rect: Rect::from_px(0, 0, 60, 60),
        },
        Item::PushClip {
            rect: Rect::from_px(0, 2, 60, 50),
        },
        Item::Glyphs {
            font: FontId(0),
            size_px: 20.0,
            color: Rgba::BLACK,
            range: 0..2,
        },
        Item::PopClip,
        Item::PopClip,
    ]);
    expect.glyphs = scrolled
        .glyphs
        .iter()
        .map(|g| GlyphInstance {
            x: g.x - 64,
            y: g.y - 7 * 64,
            ..*g
        })
        .collect();
    let a = draw(&scrolled, 60, 60);
    assert!(a == draw(&expect, 60, 60));
    assert!(a.pixels.iter().any(|p| *p != premultiply(Rgba::WHITE)));
}

#[test]
fn group_opacity_applies_once_to_the_whole_group() {
    // Two overlapping opaque fills in a 50% group look like one 50% fill, not two.
    let grouped = list(vec![
        Item::PushStackingContext { opacity: 128 },
        fill(2, 2, 10, 10, RED),
        fill(6, 6, 10, 10, RED),
        Item::PopStackingContext,
    ]);
    let red_half = Rgba::new(255, 0, 0, 128);
    let flat = list(vec![
        fill(2, 2, 10, 10, red_half),
        fill(12, 6, 4, 10, red_half),
        fill(6, 12, 6, 4, red_half),
    ]);
    assert!(draw(&grouped, 20, 20) == draw(&flat, 20, 20));

    // Opacity 255 is the plain drawing; opacity 0 draws nothing.
    let inner = vec![fill(2, 2, 10, 10, RED), fill(6, 6, 10, 10, BLUE)];
    let mut opaque = vec![Item::PushStackingContext { opacity: 255 }];
    opaque.extend(inner.clone());
    opaque.push(Item::PopStackingContext);
    assert!(draw(&list(opaque), 20, 20) == draw(&list(inner.clone()), 20, 20));
    let mut hidden = vec![Item::PushStackingContext { opacity: 0 }];
    hidden.extend(inner);
    hidden.push(Item::PopStackingContext);
    hidden.push(fill(0, 0, 1, 1, BLUE));
    assert!(draw(&list(hidden), 20, 20) == draw(&list(vec![fill(0, 0, 1, 1, BLUE)]), 20, 20));
}

#[test]
fn nested_groups_multiply_and_respect_clips() {
    let nested = list(vec![
        Item::PushClip {
            rect: Rect::from_px(0, 0, 10, 20),
        },
        Item::PushStackingContext { opacity: 128 },
        Item::PushStackingContext { opacity: 128 },
        fill(0, 0, 20, 20, RED),
        Item::PopStackingContext,
        Item::PopStackingContext,
        Item::PopClip,
    ]);
    let c = draw(&nested, 20, 20);
    // Inside the clip: red at about 25%; outside: untouched.
    let (a, r, g, b) = resincore_gfx::unpack(c.pixel(1, 1).unwrap());
    assert_eq!(a, 255);
    assert!(
        r == 255 && (185..=195).contains(&g) && g == b,
        "{r} {g} {b}"
    );
    assert_eq!(c.pixel(15, 1), Some(premultiply(Rgba::WHITE)));
}

/// A scene with groups and scroll containers mixed in.
fn grouped_scene(w: i32, h: i32) -> DisplayList {
    let mut l = DisplayList::new();
    l.items.push(fill(0, 0, w, h, Rgba::WHITE));
    let mut open = Vec::new();
    for i in 0..80i32 {
        let x = (i * 37) % w - 5;
        let y = (i * 53) % h - 5;
        let color = Rgba::new((i * 40) as u8, (i * 90) as u8, (i * 20) as u8, 200);
        match i % 7 {
            0 if open.len() < 6 => {
                l.items.push(Item::PushStackingContext {
                    opacity: (60 + i * 3) as u8,
                });
                open.push(Item::PopStackingContext);
            }
            1 if open.len() < 6 => {
                l.items.push(Item::PushScroll {
                    clip: Rect::new(x * 64 + 13, y * 64 + 7, 70 * 64, 50 * 64),
                    offset: [i * 11, i * 29],
                });
                open.push(Item::PopScroll);
            }
            2 => {
                if let Some(pop) = open.pop() {
                    l.items.push(pop);
                }
            }
            3 => {
                let start = l.glyphs.len() as u32;
                for k in 0..5 {
                    l.glyphs.push(GlyphInstance {
                        glyph: (k % 8 + 1) as u16,
                        x: x * 64 + k * 700 + 5,
                        y: y * 64 + 900,
                    });
                }
                l.items.push(Item::Glyphs {
                    font: FontId(0),
                    size_px: 15.5,
                    color,
                    range: start..l.glyphs.len() as u32,
                });
            }
            _ => l.items.push(Item::FillRect {
                rect: Rect::new(x * 64 + 21, y * 64 + 9, 30 * 64 + 5, 20 * 64 + 40),
                color,
            }),
        }
    }
    while let Some(pop) = open.pop() {
        l.items.push(pop);
    }
    l
}

#[test]
fn strips_with_groups_and_scrolls_equal_full_repaint() {
    let (w, h) = (150, 130);
    let list = grouped_scene(w, h);
    assert_eq!(list.validate(), Ok(()));
    let full = draw(&list, w as u32, h as u32);
    for strip in [1, 9, 32] {
        let mut c = Canvas::new(w as u32, h as u32).unwrap();
        c.fill(Rgba::WHITE);
        let mut ras = Rasterizer::new();
        let mut y = 0;
        while y < h {
            ras.raster(&list, &TestFont, &mut c, Rect::from_px(0, y, w, strip));
            y += strip;
        }
        assert!(c == full, "strip height {strip} differs from full repaint");
    }
    // Column strips too (layers are cut to the repainted area).
    let mut c = Canvas::new(w as u32, h as u32).unwrap();
    c.fill(Rgba::WHITE);
    let mut ras = Rasterizer::new();
    for x in (0..w).step_by(17) {
        ras.raster(&list, &TestFont, &mut c, Rect::from_px(x, 0, 17, h));
    }
    assert!(c == full);
}

#[test]
fn deep_and_unbalanced_groups_do_not_panic() {
    // Deeper than the layer limit: the inner groups draw straight onto their parent.
    let mut items = Vec::new();
    for _ in 0..MAX_LAYERS + 10 {
        items.push(Item::PushStackingContext { opacity: 200 });
    }
    items.push(fill(0, 0, 4, 4, RED));
    for _ in 0..MAX_LAYERS + 10 {
        items.push(Item::PopStackingContext);
    }
    let c = draw(&list(items), 8, 8);
    assert_ne!(c.pixel(1, 1), Some(premultiply(Rgba::WHITE)));

    // Unbalanced and mismatched pops, groups left open, huge offsets.
    let hostile = list(vec![
        Item::PopStackingContext,
        Item::PopScroll,
        Item::PushStackingContext { opacity: 100 },
        Item::PopClip,
        Item::PushScroll {
            clip: Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
            offset: [i32::MAX, i32::MAX],
        },
        Item::PushScroll {
            clip: Rect::new(-5, -5, -10, 10),
            offset: [-4, i32::MIN],
        },
        fill(0, 0, 4, 4, RED),
        Item::PopStackingContext,
        Item::PushStackingContext { opacity: 1 },
        fill(0, 0, 4, 4, BLUE),
    ]);
    let _ = draw(&hostile, 8, 8);
    // A group left open still shows its content.
    let open = list(vec![
        Item::PushStackingContext { opacity: 255 },
        Item::PushStackingContext { opacity: 128 },
        fill(0, 0, 4, 4, RED),
    ]);
    let c = draw(&open, 8, 8);
    assert_ne!(c.pixel(1, 1), Some(premultiply(Rgba::WHITE)));
}
