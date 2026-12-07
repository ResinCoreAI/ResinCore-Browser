//! Adapters that return hostile data: wrong lengths, out-of-range and unsorted offsets,
//! offsets inside UTF-8 sequences, extreme metrics and styles. Layout must not panic and must
//! still produce a valid tree.

use std::cell::Cell;

use resincore_dom::NodeId;
use resincore_layout::fixtures::FixtureStyles;
use resincore_layout::{
    BreakKind, Display, FontId, FontMetrics, FontQuery, GlyphRun, LayoutStyle, Length,
    LineBreakOptions, LineBreaker, LineHeight, Position, Shaper, StyleId, StyleSource,
};

/// Small deterministic generator (xorshift).
#[derive(Debug)]
pub struct Rng(Cell<u64>);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(Cell::new(seed | 1))
    }

    pub fn next(&self) -> u64 {
        let mut x = self.0.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0.set(x);
        x
    }

    pub fn below(&self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    pub fn i32_wild(&self) -> i32 {
        match self.below(8) {
            0 => i32::MAX,
            1 => i32::MIN,
            2 => 0,
            3 => -(self.below(1 << 20) as i32),
            4 => self.below(1 << 30) as i32,
            _ => self.below(64 * 64) as i32,
        }
    }
}

/// A shaper whose every answer may be wrong.
#[derive(Debug)]
pub struct HostileShaper {
    pub rng: Rng,
}

impl Shaper for HostileShaper {
    fn primary_font(&self, _font: &FontQuery) -> FontId {
        FontId(self.rng.next() as u32)
    }

    fn split_fonts(&self, text: &str, _font: &FontQuery, out: &mut Vec<(u32, FontId)>) {
        let n = self.rng.below(6);
        for _ in 0..n {
            let off = self.rng.below(text.len() as u64 + 8) as u32;
            out.push((off, FontId(self.rng.below(4) as u32)));
        }
        if self.rng.below(2) == 0 {
            out.push((text.len() as u32, FontId(1)));
        }
    }

    fn metrics(&self, _font: FontId, _size: i32) -> FontMetrics {
        FontMetrics {
            ascent: self.rng.i32_wild(),
            descent: self.rng.i32_wild(),
            line_gap: self.rng.i32_wild(),
            underline_offset: self.rng.i32_wild(),
            underline_thickness: self.rng.i32_wild(),
            strikeout_offset: self.rng.i32_wild(),
        }
    }

    fn shape(&self, text: &str, _font: FontId, _size: i32, out: &mut GlyphRun) {
        let n = match self.rng.below(5) {
            0 => 0,
            1 => text.len() + self.rng.below(4) as usize,
            _ => text.chars().count(),
        };
        for i in 0..n {
            out.glyphs.push(self.rng.next() as u16);
            out.clusters.push(match self.rng.below(4) {
                0 => self.rng.below(text.len() as u64 + 10) as u32,
                _ => i as u32,
            });
            out.offsets.push((self.rng.i32_wild(), self.rng.i32_wild()));
        }
        // Lengths of the parallel arrays disagree on purpose.
        let m = n + self.rng.below(3) as usize;
        for _ in 0..m.saturating_sub(self.rng.below(2) as usize) {
            out.advances.push(self.rng.i32_wild());
        }
    }
}

/// A break finder that returns garbage offsets.
#[derive(Debug)]
pub struct HostileBreaker {
    pub rng: Rng,
}

impl LineBreaker for HostileBreaker {
    fn line_breaks(&self, text: &str, _opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
        let n = self.rng.below(text.len() as u64 + 4);
        for _ in 0..n {
            let off = self.rng.below(text.len() as u64 + 16) as u32;
            let kind = if self.rng.below(5) == 0 {
                BreakKind::Mandatory
            } else {
                BreakKind::Allowed
            };
            out.push((off, kind));
        }
    }
}

/// Fixture styles with extreme values mixed in, missing ids, and unknown style ids.
#[derive(Debug)]
pub struct HostileStyles {
    pub inner: FixtureStyles,
    pub rng: Rng,
}

fn wild_len(r: &Rng) -> Length {
    match r.below(6) {
        0 => Length::Auto,
        1 => Length::Percent(r.i32_wild()),
        _ => Length::Px(r.i32_wild()),
    }
}

impl StyleSource for HostileStyles {
    fn style_id(&self, node: NodeId) -> Option<StyleId> {
        match self.rng.below(16) {
            0 => None,
            1 => Some(StyleId(self.rng.next() as u32)),
            _ => self.inner.style_id(node),
        }
    }

    fn layout_style(&self, id: StyleId) -> Option<LayoutStyle> {
        let mut s = self.inner.layout_style(id).unwrap_or_default();
        let r = &self.rng;
        if r.below(3) == 0 {
            s.width = wild_len(r);
            s.height = wild_len(r);
            s.min_width = wild_len(r);
            s.max_width = wild_len(r);
            s.min_height = wild_len(r);
            s.max_height = wild_len(r);
            for k in 0..4 {
                s.margin[k] = wild_len(r);
                s.padding[k] = wild_len(r);
                s.inset[k] = wild_len(r);
                s.border_width[k] = r.i32_wild();
            }
            s.text_indent = wild_len(r);
            s.font.size = r.i32_wild();
            s.line_height = match r.below(3) {
                0 => LineHeight::Number(r.i32_wild()),
                1 => LineHeight::Px(r.i32_wild()),
                _ => LineHeight::Normal,
            };
        }
        if r.below(8) == 0 {
            s.display = match r.below(5) {
                0 => Display::Inline,
                1 => Display::InlineBlock,
                2 => Display::ListItem,
                3 => Display::None,
                _ => Display::Block,
            };
        }
        if r.below(10) == 0 {
            s.position = match r.below(3) {
                0 => Position::Absolute,
                1 => Position::Fixed,
                _ => Position::Relative,
            };
        }
        if r.below(20) == 0 {
            return None;
        }
        Some(s)
    }
}
