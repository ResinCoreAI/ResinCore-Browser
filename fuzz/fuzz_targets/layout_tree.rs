#![no_main]
//! Fuzz target `layout_tree` (phase-2 design §13).
//!
//! Input: byte 0 picks the adapters (bit 0: hostile shaper, bit 1: hostile break finder) and
//! byte 1 the viewport width; the rest is an HTML document (lossy UTF-8) whose `style`
//! attributes are applied by the fixture style source.
//! Invariants: no panic; the tree passes `validate()` (contiguous breadth-first child ranges,
//! root first); the fragment limit holds; `relayout_width` to another width and back gives
//! the same tree as the first layout.

use std::cell::Cell;

use libfuzzer_sys::fuzz_target;
use resincore_dom::DomLimits;
use resincore_html::{ParseLimits, ParseOptions, parse_str};
use resincore_layout::fixtures::{FixtureStyles, MonoShaper, SimpleBreaker};
use resincore_layout::{
    BreakKind, FontId, FontMetrics, FontQuery, GlyphRun, LayoutInput, LayoutLimits, LayoutState,
    LineBreakOptions, LineBreaker, PX, Shaper, relayout_width,
};

/// Deterministic generator seeded from the input.
struct Rng(Cell<u64>);

impl Rng {
    fn next(&self) -> u64 {
        let mut x = self.0.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0.set(x);
        x
    }

    fn below(&self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    fn wild(&self) -> i32 {
        match self.below(6) {
            0 => i32::MAX,
            1 => i32::MIN,
            2 => -(self.below(1 << 20) as i32),
            _ => self.below(1 << 14) as i32,
        }
    }
}

/// Wraps the fixture shaper and corrupts its answers.
struct Hostile {
    rng: Rng,
    mono: MonoShaper,
}

impl Shaper for Hostile {
    fn primary_font(&self, _font: &FontQuery) -> FontId {
        FontId(self.rng.next() as u32)
    }

    fn split_fonts(&self, text: &str, font: &FontQuery, out: &mut Vec<(u32, FontId)>) {
        self.mono.split_fonts(text, font, out);
        for _ in 0..self.rng.below(3) {
            out.push((self.rng.below(text.len() as u64 + 4) as u32, FontId(1)));
        }
    }

    fn metrics(&self, _font: FontId, _size: i32) -> FontMetrics {
        FontMetrics {
            ascent: self.rng.wild(),
            descent: self.rng.wild(),
            line_gap: self.rng.wild(),
            underline_offset: self.rng.wild(),
            underline_thickness: self.rng.wild(),
            strikeout_offset: self.rng.wild(),
        }
    }

    fn shape(&self, text: &str, font: FontId, size: i32, out: &mut GlyphRun) {
        self.mono.shape(text, font, size, out);
        for a in out.advances.iter_mut() {
            if self.rng.below(4) == 0 {
                *a = self.rng.wild();
            }
        }
        for c in out.clusters.iter_mut() {
            if self.rng.below(8) == 0 {
                *c = self.rng.below(text.len() as u64 + 8) as u32;
            }
        }
        if self.rng.below(4) == 0 {
            out.advances.pop();
        }
    }
}

impl LineBreaker for Hostile {
    fn line_breaks(&self, text: &str, _opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
        for _ in 0..self.rng.below(text.len() as u64 + 2) {
            let kind = if self.rng.below(6) == 0 {
                BreakKind::Mandatory
            } else {
                BreakKind::Allowed
            };
            out.push((self.rng.below(text.len() as u64 + 8) as u32, kind));
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let mode = data[0];
    let width = i32::from(data[1]) * 8 * PX;
    let html = String::from_utf8_lossy(&data[2..]);
    let options = ParseOptions {
        limits: ParseLimits {
            max_input_bytes: 1 << 20,
            max_depth: 4096,
            max_errors: 0,
            dom: DomLimits {
                max_nodes: 20_000,
                ..DomLimits::default()
            },
        },
        ..ParseOptions::default()
    };
    let doc = parse_str(&html, &options).document;
    let styles = FixtureStyles::new(&doc);
    let seed = data.iter().fold(0x9E37_79B9_7F4A_7C15u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3)
    }) | 1;
    let hostile = Hostile {
        rng: Rng(Cell::new(seed)),
        mono: MonoShaper::default(),
    };
    let mono = MonoShaper::default();
    let fonts: &dyn Shaper = if mode & 1 != 0 { &hostile } else { &mono };
    let breaks: &dyn LineBreaker = if mode & 2 != 0 {
        &hostile
    } else {
        &SimpleBreaker
    };
    let limits = LayoutLimits {
        max_boxes: 50_000,
        max_depth: 512,
        max_fragments: 200_000,
        max_text_bytes: 1 << 20,
    };
    let input = LayoutInput {
        doc: &doc,
        styles: &styles,
        fonts,
        breaks,
        viewport_width: width,
        viewport_height: 600 * PX,
    };
    let Ok(mut state) = LayoutState::new(&input, &limits) else {
        return;
    };
    let first = state.layout_at(width);
    if let Err(e) = first.validate() {
        panic!("invalid tree: {e}");
    }
    assert!(
        first.fragments.len() <= limits.max_fragments as usize,
        "fragment limit exceeded"
    );
    let other = relayout_width(&mut state, width / 2 + 13 * PX);
    if let Err(e) = other.validate() {
        panic!("invalid tree after relayout: {e}");
    }
    let back = relayout_width(&mut state, width);
    assert!(back == first, "relayout is not deterministic");
});
