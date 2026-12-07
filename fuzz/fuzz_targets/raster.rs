#![no_main]
//! Fuzz target `raster` (phase-2 design §13).
//!
//! Input: byte 0 and 1 pick the canvas size (at most 64 x 64), byte 2 the glyph cache budget,
//! bytes 3..19 the viewport, then a display list. The list comes from the display-list byte
//! format when it decodes, otherwise it is built item by item from the bytes, and it is
//! deliberately **not** validated: the rasterizer must cope with unbalanced clips, bad glyph
//! ranges, NaN sizes and extreme coordinates. Glyph outlines are generated from the input too.
//!
//! Invariants: no panic, no hang, the canvas keeps its size, a cached and an uncached
//! rasterizer produce the same pixels for a list whose glyphs stay inside the canvas, and
//! `encode_png` accepts the result.

use libfuzzer_sys::fuzz_target;
use resincore_gfx::{Canvas, GlyphSource, OutlineSink, Rasterizer, encode_png};
use resincore_paint::{DisplayList, FontId, GlyphInstance, Item, PaintLimits, Rect, Rgba};

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn u8(&mut self) -> u8 {
        match self.0.split_first() {
            Some((b, rest)) => {
                self.0 = rest;
                *b
            }
            None => 0,
        }
    }
    fn i32(&mut self) -> i32 {
        i32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }
    fn coord(&mut self) -> i32 {
        match self.u8() % 8 {
            0 => self.i32(),
            _ => (self.u8() as i32 - 64) * 64 + self.u8() as i32 % 64,
        }
    }
    fn rect(&mut self) -> Rect {
        Rect::new(self.coord(), self.coord(), self.coord(), self.coord())
    }
    fn rgba(&mut self) -> Rgba {
        Rgba::new(self.u8(), self.u8(), self.u8(), self.u8())
    }
}

/// Outlines derived from a byte string: glyph `g` reads commands starting at offset `g`.
struct FuzzFont<'a>(&'a [u8]);

impl GlyphSource for FuzzFont<'_> {
    fn outline(&self, font: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool {
        if font.0 % 5 == 4 {
            return false;
        }
        let mut b = Bytes(self.0.get(glyph as usize % (self.0.len() + 1)..).unwrap_or(&[]));
        let p = |b: &mut Bytes<'_>| {
            if font.0 % 7 == 6 {
                b.i32()
            } else {
                b.u8() as i32 * 2 - 256
            }
        };
        for _ in 0..(b.u8() % 32) {
            match b.u8() % 4 {
                0 => out.move_to(p(&mut b), p(&mut b)),
                1 => out.line_to(p(&mut b), p(&mut b)),
                2 => out.quad_to(p(&mut b), p(&mut b), p(&mut b), p(&mut b)),
                _ => out.close(),
            }
        }
        true
    }

    fn units_per_em(&self, font: FontId) -> u16 {
        match font.0 % 4 {
            0 => 1000,
            1 => 2048,
            2 => 1,
            _ => 0,
        }
    }
}

fn build_list(b: &mut Bytes<'_>) -> DisplayList {
    let mut l = DisplayList::new();
    for _ in 0..(b.u8() % 64) {
        l.glyphs.push(GlyphInstance {
            glyph: b.u8() as u16,
            x: b.coord(),
            y: b.coord(),
        });
    }
    for _ in 0..(b.u8() % 32) {
        let item = match b.u8() % 6 {
            0 => Item::FillRect {
                rect: b.rect(),
                color: b.rgba(),
            },
            1 => Item::Border {
                rect: b.rect(),
                widths: [b.coord(), b.coord(), b.coord(), b.coord()],
                colors: [b.rgba(), b.rgba(), b.rgba(), b.rgba()],
            },
            2 => Item::Glyphs {
                font: FontId(b.u8() as u32),
                size_px: if b.u8() & 1 == 0 {
                    b.u8() as f32 / 2.0
                } else {
                    f32::from_bits(b.i32() as u32)
                },
                color: b.rgba(),
                range: (b.u8() as u32 % 80)..(b.u8() as u32 % 80),
            },
            3 | 4 => Item::PushClip { rect: b.rect() },
            _ => Item::PopClip,
        };
        l.items.push(item);
    }
    l
}

fuzz_target!(|data: &[u8]| {
    let mut b = Bytes(data);
    let w = b.u8() as u32 % 65;
    let h = b.u8() as u32 % 65;
    let budget = b.u8() as usize * 4096;
    let viewport = Rect::new(b.coord(), b.coord(), b.i32(), b.i32());
    let rest = b.0;
    let limits = PaintLimits {
        max_items: 4096,
        max_glyphs: 4096,
        max_clip_depth: 64,
    };
    let list = match DisplayList::decode(rest, &limits) {
        Ok(l) => l,
        Err(_) => build_list(&mut Bytes(rest)),
    };
    let font = FuzzFont(data);
    let Ok(mut canvas) = Canvas::new(w, h) else {
        return;
    };
    let mut ras = Rasterizer::with_glyph_cache_bytes(budget);
    ras.raster(&list, &font, &mut canvas, viewport);
    // A second frame through the warm cache.
    ras.raster(&list, &font, &mut canvas, viewport);
    assert_eq!(canvas.pixels.len(), (w * h) as usize);
    let mut png = Vec::new();
    encode_png(&canvas, &mut png);
    assert_eq!(png.is_empty(), w == 0 || h == 0);

    // Cached and uncached drawing agree when nothing is clipped by the canvas edge: draw the
    // glyph runs alone onto a canvas far larger than their reach.
    let glyph_only = DisplayList {
        items: list
            .items
            .iter()
            .filter(|i| matches!(i, Item::Glyphs { .. }))
            .cloned()
            .collect(),
        glyphs: list
            .glyphs
            .iter()
            .map(|g| GlyphInstance {
                glyph: g.glyph,
                x: (g.x & 0x3F) + 64 * 24,
                y: (g.y & 0x3F) + 64 * 24,
            })
            .collect(),
        bounds: Rect::default(),
    };
    let small_font = FuzzFont(&data[..data.len().min(64)]);
    let reach_ok = glyph_only.items.iter().all(|i| match i {
        Item::Glyphs { size_px, font, .. } => {
            // Outline points span -256..254 units; with upem 1000/2048 and size <= 64 px
            // the ink stays within 24 px of the origin.
            size_px.is_finite() && *size_px <= 64.0 && matches!(font.0 % 4, 0 | 1) && font.0 % 7 != 6
        }
        _ => true,
    });
    if reach_ok {
        let mut a = Canvas::new(48, 48).unwrap_or_default();
        let mut c = a.clone();
        let full = Rect::from_px(0, 0, 48, 48);
        Rasterizer::new().raster(&glyph_only, &small_font, &mut a, full);
        Rasterizer::with_glyph_cache_bytes(0).raster(&glyph_only, &small_font, &mut c, full);
        assert!(a == c, "cached and uncached glyphs differ");
    }
});
