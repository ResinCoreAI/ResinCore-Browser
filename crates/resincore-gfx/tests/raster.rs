//! Behaviour tests: PNG round trip, strip repaint, glyph cache, limits and hostile input.

mod common;

use common::*;
use resincore_gfx::{
    Canvas, FontId, GlyphSource, MAX_CANVAS_SIDE, MAX_CLIP_DEPTH, MAX_GLYPH_CACHE_BYTES,
    OutlineSink, Rasterizer, encode_png, premultiply, raster, unpack,
};
use resincore_paint::{DisplayList, GlyphInstance, Item, Rect, Rgba};

/// Deterministic pseudo-random numbers (xorshift).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn vp(c: &Canvas) -> Rect {
    Rect::from_px(0, 0, c.width as i32, c.height as i32)
}

/// A busy scene: rects, borders, clips and glyph runs at random positions and sizes.
fn scene(seed: u64, w: i32, h: i32) -> DisplayList {
    let mut r = Rng(seed);
    let mut l = DisplayList::new();
    l.items.push(Item::FillRect {
        rect: Rect::from_px(0, 0, w, h),
        color: Rgba::WHITE,
    });
    for i in 0..60 {
        let x = r.below((w * 64) as u64) as i32 - 640;
        let y = r.below((h * 64) as u64) as i32 - 640;
        let color = Rgba::new(
            r.below(256) as u8,
            r.below(256) as u8,
            r.below(256) as u8,
            (r.below(200) + 56) as u8,
        );
        match i % 4 {
            0 => l.items.push(Item::FillRect {
                rect: Rect::new(x, y, r.below(40 * 64) as i32, r.below(30 * 64) as i32),
                color,
            }),
            1 => l.items.push(Item::Border {
                rect: Rect::new(x, y, r.below(50 * 64) as i32, r.below(40 * 64) as i32),
                widths: [
                    r.below(400) as i32,
                    r.below(400) as i32,
                    r.below(400) as i32,
                    r.below(400) as i32,
                ],
                colors: [color, color, Rgba::BLACK, color],
            }),
            2 => {
                let start = l.glyphs.len() as u32;
                for k in 0..8 {
                    l.glyphs.push(GlyphInstance {
                        glyph: (r.below(8) + 1) as u16,
                        x: x + k * (r.below(900) as i32 + 300),
                        y: y + r.below(40) as i32,
                    });
                }
                l.items.push(Item::Glyphs {
                    font: FontId(r.below(2) as u32),
                    size_px: (r.below(40) + 6) as f32 + 0.5,
                    color,
                    range: start..l.glyphs.len() as u32,
                });
            }
            _ => {
                l.items.push(Item::PushClip {
                    rect: Rect::new(x, y, r.below(60 * 64) as i32, r.below(60 * 64) as i32),
                });
                l.items.push(Item::FillRect {
                    rect: Rect::new(x - 640, y - 640, 80 * 64, 80 * 64),
                    color,
                });
                l.items.push(Item::PopClip);
            }
        }
    }
    l
}

#[test]
fn png_round_trip_through_test_decoder() {
    // 300 x 100 RGBA is 120,100 raw bytes: several stored blocks.
    let mut c = Canvas::new(300, 100).unwrap();
    let mut r = Rng(7);
    for p in &mut c.pixels {
        let color = Rgba::new(
            r.below(256) as u8,
            r.below(256) as u8,
            r.below(256) as u8,
            r.below(256) as u8,
        );
        *p = premultiply(color);
    }
    let mut png = Vec::new();
    encode_png(&c, &mut png);
    let img = decode_png(&png).unwrap();
    assert_eq!((img.width, img.height), (300, 100));
    assert_eq!(img.rgba, c.to_rgba8());
    // Opaque pixels survive exactly.
    let mut o = Canvas::new(5, 3).unwrap();
    o.fill(Rgba::rgb(1, 2, 3));
    let mut png = Vec::new();
    encode_png(&o, &mut png);
    let img = decode_png(&png).unwrap();
    assert_eq!(&img.rgba[..4], &[1, 2, 3, 255]);
}

#[test]
fn png_edge_sizes() {
    let mut out = Vec::new();
    encode_png(&Canvas::new(0, 10).unwrap(), &mut out);
    assert!(out.is_empty());
    // Short pixel buffer: missing pixels are transparent.
    let c = Canvas {
        width: 4,
        height: 4,
        pixels: vec![0xFFFF_FFFF; 5],
    };
    encode_png(&c, &mut out);
    let img = decode_png(&out).unwrap();
    assert_eq!(&img.rgba[16..24], &[255, 255, 255, 255, 0, 0, 0, 0]);
    // Exactly one full stored block (65535 bytes) plus remainder.
    for w in [16383u32, 16384] {
        let c = Canvas::new(w, 1).unwrap();
        let mut out = Vec::new();
        encode_png(&c, &mut out);
        let img = decode_png(&out).unwrap();
        assert_eq!(img.width, w);
    }
}

#[test]
fn strips_equal_full_repaint() {
    let (w, h) = (160, 120);
    let list = scene(42, w, h);
    let mut full = Canvas::new(w as u32, h as u32).unwrap();
    let area = vp(&full);
    Rasterizer::new().raster(&list, &TestFont, &mut full, area);
    for strip in [1, 7, 16, 33] {
        let mut c = Canvas::new(w as u32, h as u32).unwrap();
        let mut ras = Rasterizer::new();
        let mut y = 0;
        while y < h {
            ras.raster(&list, &TestFont, &mut c, Rect::from_px(0, y, w, strip));
            y += strip;
        }
        assert!(c == full, "strip height {strip} differs from full repaint");
    }
}

#[test]
fn scroll_blit_plus_strip_equals_repaint() {
    let (w, h) = (120, 90);
    let list_at = |scroll: i32| {
        let mut l = scene(9, w, h * 3);
        for it in &mut l.items {
            match it {
                Item::FillRect { rect, .. }
                | Item::Border { rect, .. }
                | Item::PushClip { rect } => rect.y -= scroll,
                _ => {}
            }
        }
        for g in &mut l.glyphs {
            g.y -= scroll;
        }
        l
    };
    let mut ras = Rasterizer::new();
    let mut c = Canvas::new(w as u32, h as u32).unwrap();
    let area = vp(&c);
    ras.raster(&list_at(0), &TestFont, &mut c, area);
    // Scroll by 13 px: move rows up, clear and repaint the exposed strip.
    let dy = 13;
    c.scroll_rows(dy);
    c.fill_rect_px(0, h - dy, w, dy, Rgba::TRANSPARENT);
    ras.raster(
        &list_at(dy * 64),
        &TestFont,
        &mut c,
        Rect::from_px(0, h - dy, w, dy),
    );
    let mut fresh = Canvas::new(w as u32, h as u32).unwrap();
    let area = vp(&fresh);
    ras.raster(&list_at(dy * 64), &TestFont, &mut fresh, area);
    assert!(c == fresh);
}

#[test]
fn glyph_cache_does_not_change_pixels() {
    let (w, h) = (200, 140);
    let list = scene(1234, w, h);
    let mut cached = Canvas::new(w as u32, h as u32).unwrap();
    let mut ras = Rasterizer::new();
    let area = vp(&cached);
    ras.raster(&list, &TestFont, &mut cached, area);
    assert!(ras.glyph_cache_len() > 0);
    // Second frame from a warm cache.
    let mut warm = Canvas::new(w as u32, h as u32).unwrap();
    let area = vp(&warm);
    ras.raster(&list, &TestFont, &mut warm, area);
    assert!(warm == cached);

    // Without a cache every glyph is filled straight onto the canvas. Glyphs that cross the
    // canvas edge may round differently where the edge splits an outline, so compare a list
    // whose glyphs are fully inside.
    let mut l = DisplayList::new();
    for (i, size) in [7.0f32, 11.5, 16.0, 23.25, 40.0].iter().enumerate() {
        let start = l.glyphs.len() as u32;
        for k in 0..6 {
            l.glyphs.push(GlyphInstance {
                glyph: (k % 7 + 1) as u16,
                x: 64 * 4 + k * (*size * 40.0) as i32 + k * 13,
                y: 64 * (12 + i as i32 * 26),
            });
        }
        l.items.push(Item::Glyphs {
            font: FontId(i as u32 % 2),
            size_px: *size,
            color: Rgba::new(20, 30, 40, 230),
            range: start..l.glyphs.len() as u32,
        });
    }
    let mut a = Canvas::new(w as u32, h as u32).unwrap();
    let mut b = Canvas::new(w as u32, h as u32).unwrap();
    let area = vp(&a);
    Rasterizer::new().raster(&l, &TestFont, &mut a, area);
    let mut nocache = Rasterizer::with_glyph_cache_bytes(0);
    let area = vp(&b);
    nocache.raster(&l, &TestFont, &mut b, area);
    assert_eq!(nocache.glyph_cache_len(), 0);
    assert!(a == b, "uncached glyphs differ from cached glyphs");
}

#[test]
fn glyph_cache_stays_under_budget() {
    let mut l = DisplayList::new();
    // Many sizes and subpixel positions of large glyphs: far more than 8 MiB of masks.
    let mut items = Vec::new();
    for size in (20..400).step_by(3) {
        let s = l.glyphs.len() as u32;
        for q in 0..4 {
            l.glyphs.push(GlyphInstance {
                glyph: G_BOX,
                x: 64 * 10 + q * 16,
                y: 64 * 300,
            });
        }
        items.push(Item::Glyphs {
            font: FontId(0),
            size_px: size as f32,
            color: Rgba::BLACK,
            range: s..l.glyphs.len() as u32,
        });
    }
    l.items = items;
    let mut c = Canvas::new(400, 400).unwrap();
    let mut ras = Rasterizer::new();
    let area = vp(&c);
    ras.raster(&l, &TestFont, &mut c, area);
    assert!(ras.glyph_cache_bytes() <= MAX_GLYPH_CACHE_BYTES);
    assert!(ras.glyph_cache_len() > 0);
}

#[test]
fn huge_glyph_is_filled_without_huge_mask() {
    // 16384 px glyph: its mask would be ~8192 x 11469 px; it must be filled through the clip.
    let mut l = DisplayList::new();
    l.glyphs.push(GlyphInstance {
        glyph: G_BOX,
        x: -64 * 1400,
        y: 64 * 5000,
    });
    l.items.push(Item::Glyphs {
        font: FontId(0),
        size_px: 16384.0,
        color: Rgba::BLACK,
        range: 0..1,
    });
    let mut c = Canvas::new(32, 32).unwrap();
    let mut ras = Rasterizer::new();
    let area = vp(&c);
    ras.raster(&l, &TestFont, &mut c, area);
    assert_eq!(ras.glyph_cache_len(), 0);
    // The box spans x -89..7120 px, y -6469..5000 px: the canvas is fully covered.
    assert!(c.pixels.iter().all(|&p| p == 0xFF00_0000));
}

#[test]
fn deep_and_unbalanced_clips_do_not_panic() {
    let mut l = DisplayList::new();
    for _ in 0..(MAX_CLIP_DEPTH + 100) {
        l.items.push(Item::PushClip {
            rect: Rect::from_px(1, 1, 10, 10),
        });
    }
    l.items.push(Item::FillRect {
        rect: Rect::from_px(0, 0, 20, 20),
        color: Rgba::BLACK,
    });
    for _ in 0..(MAX_CLIP_DEPTH + 300) {
        l.items.push(Item::PopClip);
    }
    l.items.push(Item::FillRect {
        rect: Rect::from_px(15, 15, 5, 5),
        color: Rgba::BLACK,
    });
    let mut c = Canvas::new(20, 20).unwrap();
    let area = vp(&c);
    raster(&l, &TestFont, &mut c, area);
    assert_eq!(c.pixel(0, 0), Some(0));
    // The fill sits deeper than MAX_CLIP_DEPTH, so it is not drawn.
    assert_eq!(c.pixel(5, 5), Some(0));
    assert_eq!(c.pixel(17, 17), Some(0xFF00_0000));
    assert!(l.validate().is_err());
}

/// A glyph source that produces hostile outlines.
struct Hostile;
impl GlyphSource for Hostile {
    fn outline(&self, _: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool {
        match glyph {
            0 => {
                out.move_to(i32::MIN, i32::MIN);
                out.quad_to(i32::MAX, i32::MIN, i32::MAX, i32::MAX);
                out.line_to(i32::MIN, i32::MAX);
            }
            1 => {
                // Many tiny segments, never closed.
                for i in 0..300_000 {
                    out.line_to(i % 977, (i * 31) % 1013);
                }
            }
            2 => {
                out.close();
                out.quad_to(5, 5, 5, 5);
                out.close();
                out.close();
            }
            _ => return false,
        }
        true
    }
    fn units_per_em(&self, font: FontId) -> u16 {
        if font.0 == 0 { 1 } else { 0 }
    }
}

#[test]
fn hostile_input_does_not_panic() {
    let mut l = DisplayList::new();
    let big = Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
    l.items.push(Item::FillRect {
        rect: big,
        color: Rgba::new(1, 2, 3, 4),
    });
    l.items.push(Item::FillRect {
        rect: Rect::new(i32::MAX, i32::MAX, i32::MAX, i32::MAX),
        color: Rgba::BLACK,
    });
    l.items.push(Item::Border {
        rect: big,
        widths: [i32::MAX, i32::MIN, -5, i32::MAX],
        colors: [Rgba::BLACK, Rgba::WHITE, Rgba::BLACK, Rgba::WHITE],
    });
    l.items.push(Item::PopClip);
    for (i, size) in [f32::NAN, f32::INFINITY, -3.0, 0.0, 1e-9, 16384.0, 1e30]
        .iter()
        .enumerate()
    {
        l.glyphs.push(GlyphInstance {
            glyph: (i % 4) as u16,
            x: i32::MIN + i as i32,
            y: i32::MAX - i as i32,
        });
        l.glyphs.push(GlyphInstance {
            glyph: (i % 4) as u16,
            x: 64 * 3,
            y: 64 * 3,
        });
        l.items.push(Item::Glyphs {
            font: FontId(i as u32 % 2),
            size_px: *size,
            color: Rgba::BLACK,
            range: 0..l.glyphs.len() as u32,
        });
    }
    l.items.push(Item::Glyphs {
        font: FontId(0),
        size_px: 12.0,
        color: Rgba::BLACK,
        range: core::ops::Range { start: 5, end: 2 },
    });
    l.items.push(Item::Glyphs {
        font: FontId(0),
        size_px: 12.0,
        color: Rgba::BLACK,
        range: 0..u32::MAX,
    });
    l.items.push(Item::PushClip { rect: big });
    for c in [
        Canvas::new(16, 16).unwrap(),
        Canvas::new(0, 0).unwrap(),
        Canvas {
            width: 10,
            height: 10,
            pixels: vec![0; 15],
        },
        Canvas {
            width: u32::MAX,
            height: u32::MAX,
            pixels: vec![0; 3],
        },
        Canvas {
            width: 3,
            height: u32::MAX,
            pixels: vec![0; 9],
        },
    ] {
        let mut c = c;
        for viewport in [big, Rect::from_px(0, 0, 16, 16), Rect::new(5, 5, -10, 3)] {
            let mut ras = Rasterizer::new();
            ras.raster(&l, &Hostile, &mut c, viewport);
            ras.raster(&l, &TestFont, &mut c, viewport);
        }
    }
}

#[test]
fn inconsistent_canvases_do_not_panic() {
    let bad = [
        Canvas {
            width: u32::MAX,
            height: 2,
            pixels: vec![],
        },
        Canvas {
            width: 3,
            height: u32::MAX,
            pixels: vec![7; 4],
        },
        Canvas {
            width: 0,
            height: 9,
            pixels: vec![1; 9],
        },
        Canvas {
            width: 5,
            height: 5,
            pixels: vec![u32::MAX; 40],
        },
    ];
    for mut c in bad {
        let _ = c.pixel(u32::MAX, u32::MAX);
        let _ = c.pixel(2, 1);
        c.fill_rect_px(i32::MIN, i32::MIN, i32::MAX, i32::MAX, Rgba::BLACK);
        c.scroll_rows(i32::MIN);
        c.scroll_rows(1);
        c.scroll_rows(-1);
        let mut out = vec![0u32; 7];
        c.copy_to_xrgb(&mut out);
        let rgba = c.to_rgba8();
        assert_eq!(
            rgba.len(),
            c.width.min(MAX_CANVAS_SIDE) as usize * c.height.min(MAX_CANVAS_SIDE) as usize * 4
        );
        let mut png = Vec::new();
        encode_png(&c, &mut png);
        c.fill(Rgba::WHITE);
    }
    // Both sides u32::MAX: every method stays within the 16384 x 16384 limit (1 GiB for the
    // byte exports, so only the cheap methods are exercised here).
    let mut c = Canvas {
        width: u32::MAX,
        height: u32::MAX,
        pixels: vec![0; 3],
    };
    let _ = c.pixel(1, 1);
    c.fill_rect_px(0, 0, 10, 10, Rgba::BLACK);
    c.scroll_rows(5);
    raster(
        &DisplayList::new(),
        &TestFont,
        &mut c,
        Rect::from_px(0, 0, 9, 9),
    );
}

#[test]
fn canvas_limits() {
    assert!(Canvas::new(MAX_CANVAS_SIDE + 1, 1).is_err());
    assert!(Canvas::new(1, MAX_CANVAS_SIDE + 1).is_err());
    assert!(Canvas::new(MAX_CANVAS_SIDE, 1).is_ok());
}

#[test]
fn copy_to_xrgb_composites_over_white() {
    let mut c = Canvas::new(2, 1).unwrap();
    c.pixels[0] = premultiply(Rgba::rgb(10, 20, 30));
    c.pixels[1] = premultiply(Rgba::new(0, 0, 0, 128));
    let mut out = [0u32; 2];
    c.copy_to_xrgb(&mut out);
    assert_eq!(out[0], 0x000A_141E);
    assert_eq!(out[1], 0x007F_7F7F);
    let (a, ..) = unpack(c.pixels[1]);
    assert_eq!(a, 128);
}

/// Glyph 1 ends mid-contour; glyph 2 starts with `line_to` and no `move_to`.
struct NoMoveTo;
impl GlyphSource for NoMoveTo {
    fn outline(&self, _: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool {
        if glyph == 1 {
            out.move_to(100, 100);
            out.line_to(900, 100);
            out.line_to(900, 900);
        } else {
            out.line_to(500, 0);
            out.line_to(500, 700);
            out.line_to(0, 700);
        }
        true
    }
    fn units_per_em(&self, _: FontId) -> u16 {
        1000
    }
}

#[test]
fn outline_without_move_to_starts_at_origin_regardless_of_cache() {
    let list = |glyphs: &[u16]| {
        let mut l = DisplayList::new();
        for (i, &g) in glyphs.iter().enumerate() {
            l.glyphs.push(GlyphInstance {
                glyph: g,
                x: 64 * (4 + 40 * i as i32),
                y: 64 * 24,
            });
        }
        l.items.push(Item::Glyphs {
            font: FontId(0),
            size_px: 20.0,
            color: Rgba::BLACK,
            range: 0..glyphs.len() as u32,
        });
        l
    };
    let area = Rect::from_px(0, 0, 80, 32);
    let right_half = |c: &Canvas| -> Vec<u32> {
        (0..32)
            .flat_map(|y| (40..80).map(move |x| (x, y)))
            .map(|(x, y)| c.pixel(x, y).unwrap())
            .collect()
    };
    // Glyph 2 alone in the second slot (the first glyph is culled far away).
    let mut alone = Canvas::new(80, 32).unwrap();
    let mut l = list(&[1, 2]);
    l.glyphs[0].x = -64 * 1000;
    Rasterizer::new().raster(&l, &NoMoveTo, &mut alone, area);
    assert!(right_half(&alone).iter().any(|&p| p != 0));
    // After glyph 1, with and without the cache, glyph 2 draws the same.
    for budget in [MAX_GLYPH_CACHE_BYTES, 0] {
        let mut c = Canvas::new(80, 32).unwrap();
        let mut ras = Rasterizer::with_glyph_cache_bytes(budget);
        ras.raster(&list(&[1, 2]), &NoMoveTo, &mut c, area);
        assert_eq!(right_half(&c), right_half(&alone), "budget {budget}");
    }
}
