//! Benchmark-style test: a 1280x800 frame filled with text-like glyph runs.
//!
//! Prints frame times; never asserts on time (wall clock is noisy and this test also runs in
//! unoptimized builds). The phase-2 gate is `paint.scroll_frame_ms` p95 < 16.7 ms on the
//! reference machine (design §12), measured by the integration bench. For representative
//! numbers run:
//!
//! `cargo test --release -p resincore-gfx --test frame_time -- --nocapture`

mod common;

use std::time::{Duration, Instant};

use common::*;
use resincore_gfx::{Canvas, Rasterizer};
use resincore_paint::{DisplayList, FontId, GlyphInstance, Item, Rect, Rgba};

const W: i32 = 1280;
const H: i32 = 800;
const LINE: i32 = 20;

/// A page of text-like runs `lines` lines long, scrolled by `scroll` px.
fn page(lines: i32, scroll: i32) -> DisplayList {
    let mut l = DisplayList::new();
    l.items.push(Item::FillRect {
        rect: Rect::from_px(0, -scroll, W, lines * LINE + 16),
        color: Rgba::WHITE,
    });
    let glyphs = [
        G_BOX, G_RING, G_STEM, G_WEDGE, G_STAR, G_BOWL, G_STEM, G_RING,
    ];
    let size = 14.0f32;
    // Advances vary like proportional text: 4.4 to 9.1 px.
    for line in 0..lines {
        let y = (line * LINE + 16 - scroll) * 64;
        let start = l.glyphs.len() as u32;
        let mut x = 8 * 64;
        let mut k = line as usize;
        while x < (W - 16) * 64 {
            let g = glyphs[k % glyphs.len()];
            l.glyphs.push(GlyphInstance { glyph: g, x, y });
            x += 282 + ((k * 37) % 300) as i32;
            k += 1;
            if k % 7 == 0 {
                x += 250; // word space
            }
        }
        l.items.push(Item::Glyphs {
            font: FontId(0),
            size_px: size,
            color: Rgba::rgb(20, 20, 20),
            range: start..l.glyphs.len() as u32,
        });
    }
    l
}

fn percentile(v: &mut [Duration], p: usize) -> Duration {
    v.sort();
    let i = (v.len() * p / 100).min(v.len().saturating_sub(1));
    v[i]
}

#[test]
fn text_frame_1280x800() {
    let frames = if cfg!(debug_assertions) { 8 } else { 120 };
    let lines = 400; // a long document; 40 lines are visible.
    let mut c = Canvas::new(W as u32, H as u32).unwrap();
    let mut ras = Rasterizer::new();
    let full = Rect::from_px(0, 0, W, H);

    let list = page(lines, 0);
    let visible_glyphs: usize = list
        .glyphs
        .iter()
        .filter(|g| g.y >= 0 && g.y < H * 64)
        .count();
    let t = Instant::now();
    ras.raster(&list, &TestFont, &mut c, full);
    let cold = t.elapsed();

    // Full repaints at increasing scroll offsets (warm glyph cache).
    let mut full_times = Vec::new();
    for f in 0..frames {
        let list = page(lines, f * 7);
        c.fill(Rgba::TRANSPARENT);
        let t = Instant::now();
        ras.raster(&list, &TestFont, &mut c, full);
        full_times.push(t.elapsed());
    }

    // Scroll frames as the shell does them (design §9): blit, then repaint the exposed strip.
    let step = 40;
    let mut scroll_times = Vec::new();
    for f in 0..frames {
        let list = page(lines, f * step);
        let t = Instant::now();
        c.scroll_rows(step);
        c.fill_rect_px(0, H - step, W, step, Rgba::TRANSPARENT);
        ras.raster(
            &list,
            &TestFont,
            &mut c,
            Rect::from_px(0, H - step, W, step),
        );
        scroll_times.push(t.elapsed());
    }

    let profile = if cfg!(debug_assertions) {
        "debug (unoptimized; not representative)"
    } else {
        "release"
    };
    println!("frame_time [{profile}] 1280x800, {visible_glyphs} visible glyphs at 14 px");
    println!(
        "  cold first frame:      {:>9.3} ms",
        cold.as_secs_f64() * 1e3
    );
    let p50 = percentile(&mut full_times, 50);
    let p95 = percentile(&mut full_times, 95);
    println!(
        "  full repaint  p50/p95: {:>9.3} / {:.3} ms ({frames} frames)",
        p50.as_secs_f64() * 1e3,
        p95.as_secs_f64() * 1e3
    );
    let p50 = percentile(&mut scroll_times, 50);
    let p95 = percentile(&mut scroll_times, 95);
    println!(
        "  scroll {step} px  p50/p95: {:>9.3} / {:.3} ms ({frames} frames)",
        p50.as_secs_f64() * 1e3,
        p95.as_secs_f64() * 1e3
    );
    println!(
        "  glyph cache: {} masks, {} bytes",
        ras.glyph_cache_len(),
        ras.glyph_cache_bytes()
    );
    assert!(visible_glyphs > 5000);
}
