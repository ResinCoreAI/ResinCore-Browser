//! Text adapters: [`Shaper`] (font selection, metrics, shaping; phase-2 design §5) and
//! [`LineBreaker`] (break opportunities; §6), plus [`GlyphRun`] with the §5 field layout.
//!
//! Adapter output is treated as untrusted: [`sanitize_run`], [`sanitize_spans`] and
//! [`sanitize_breaks`] fix lengths, order and ranges before layout uses it.

use crate::geom::{MAX_COORD, PX};
use crate::style::{FontQuery, LineBreakStrictness, WordBreak};

/// A font chosen by the [`Shaper`]; opaque to layout, passed through to paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct FontId(pub u32);

/// Vertical metrics of a font at a given size, in 1/64 px.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct FontMetrics {
    /// Ascent above the baseline (positive).
    pub ascent: i32,
    /// Descent below the baseline (positive).
    pub descent: i32,
    /// Line gap.
    pub line_gap: i32,
    /// Underline position below the baseline (positive = below).
    pub underline_offset: i32,
    /// Underline and line-through thickness.
    pub underline_thickness: i32,
    /// Line-through position above the baseline (positive = above).
    pub strikeout_offset: i32,
}

impl FontMetrics {
    /// Clamp every field into a sane range (non-negative where it must be).
    pub fn sanitized(self) -> FontMetrics {
        let lim = MAX_COORD / 4;
        FontMetrics {
            ascent: self.ascent.clamp(-lim, lim),
            descent: self.descent.clamp(-lim, lim),
            line_gap: self.line_gap.clamp(0, lim),
            underline_offset: self.underline_offset.clamp(-lim, lim),
            underline_thickness: self.underline_thickness.clamp(0, lim),
            strikeout_offset: self.strikeout_offset.clamp(-lim, lim),
        }
    }
}

/// Shaped glyphs (same fields as `resincore_text::GlyphRun`, phase-2 design §5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlyphRun {
    /// Glyph ids.
    pub glyphs: Vec<u16>,
    /// Advances in 1/64 px. In a text fragment, justification space is already added.
    pub advances: Vec<i32>,
    /// `(x, y)` offsets in 1/64 px from mark positioning, **y up** (the GPOS convention paint
    /// reads; [`crate::adapters::TextShaper`] converts from `resincore_text`, which is y down).
    pub offsets: Vec<(i32, i32)>,
    /// Byte offset of each glyph's cluster in the shaped text (non-decreasing). In a text
    /// fragment whose `node` is a DOM text node: the offset in that node's data (phase 3);
    /// in other text fragments (alt text, `<wbr>`): relative to the start of the fragment's
    /// text.
    pub clusters: Vec<u32>,
}

impl GlyphRun {
    /// Remove every glyph.
    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.advances.clear();
        self.offsets.clear();
        self.clusters.clear();
    }

    /// Number of glyphs.
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    /// `true` without glyphs.
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// Sum of advances (clamped).
    pub fn width(&self) -> i32 {
        crate::geom::clamp(self.advances.iter().map(|&a| i64::from(a)).sum())
    }
}

/// Font selection, metrics and shaping.
///
/// WP-I implements this over `resincore_text::FontSet` + `resincore_text::shape`; the
/// [`crate::fixtures::MonoShaper`] is a fixed-advance test implementation.
pub trait Shaper {
    /// The first available font for `font` (used for struts and inline box content areas).
    fn primary_font(&self, font: &FontQuery) -> FontId;
    /// Split `text` into runs of one font each (font fallback): push `(end byte offset, font)`
    /// in order; the last end should be `text.len()`.
    fn split_fonts(&self, text: &str, font: &FontQuery, out: &mut Vec<(u32, FontId)>);
    /// Metrics of `font` at `size` (1/64 px).
    fn metrics(&self, font: FontId, size: i32) -> FontMetrics;
    /// Shape `text` (one font, one run) at `size` (1/64 px) into `out` (cleared first).
    fn shape(&self, text: &str, font: FontId, size: i32, out: &mut GlyphRun);
}

/// Kind of a break opportunity (as `resincore_text::BreakKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BreakKind {
    /// A forced break (layout handles newlines and `<br>` itself; others count as allowed).
    Mandatory,
    /// A soft wrap opportunity.
    Allowed,
}

/// Options of a line-breaking request (as `resincore_text::LineBreakOptions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct LineBreakOptions {
    /// `word-break`.
    pub word_break: WordBreak,
    /// `line-break`.
    pub line_break: LineBreakStrictness,
}

/// Break opportunities (UAX #14 + Thai word boundaries).
///
/// WP-I implements this with `resincore_text::line_breaks`; [`crate::fixtures::SimpleBreaker`]
/// breaks after spaces and ZWSP. Allowed breaks inside a line are also where `text-align:
/// justify` adds space (Thai word boundaries included).
pub trait LineBreaker {
    /// Push `(byte offset after the break, kind)` in increasing order.
    fn line_breaks(&self, text: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>);
}

/// Most glyphs layout keeps per shaped run (`FontLimits` glyphs per run, phase-2 design §13).
pub const MAX_GLYPHS_PER_RUN: usize = 1_000_000;

/// Largest advance or offset magnitude accepted from a shaper (2^16 px).
const MAX_ADVANCE: i32 = (1 << 16) * PX;

/// Make a shaped run safe: equal vector lengths, bounded glyph count, bounded advances and
/// offsets, and clusters that are non-decreasing char boundaries inside `text`.
pub fn sanitize_run(run: &mut GlyphRun, text: &str) {
    let n = run
        .glyphs
        .len()
        .min(run.advances.len())
        .min(run.clusters.len())
        .min(MAX_GLYPHS_PER_RUN);
    run.glyphs.truncate(n);
    run.advances.truncate(n);
    run.clusters.truncate(n);
    run.offsets.resize(n, (0, 0));
    for a in &mut run.advances {
        *a = (*a).clamp(-MAX_ADVANCE, MAX_ADVANCE);
    }
    for o in &mut run.offsets {
        o.0 = o.0.clamp(-MAX_ADVANCE, MAX_ADVANCE);
        o.1 = o.1.clamp(-MAX_ADVANCE, MAX_ADVANCE);
    }
    let len = u32::try_from(text.len()).unwrap_or(u32::MAX);
    let mut prev = 0u32;
    for c in &mut run.clusters {
        let mut v = (*c).clamp(prev, len.saturating_sub(1).max(prev));
        while v > prev && !text.is_char_boundary(v as usize) {
            v -= 1;
        }
        *c = v;
        prev = v;
    }
}

/// Make a font split safe: strictly increasing ends on char boundaries, the last one at
/// `text.len()`. An empty or useless split becomes one run of `fallback`.
pub fn sanitize_spans(spans: &mut Vec<(u32, FontId)>, text: &str, fallback: FontId) {
    let len = u32::try_from(text.len()).unwrap_or(u32::MAX);
    let mut out_len = 0;
    let mut prev = 0u32;
    for i in 0..spans.len() {
        let (mut end, font) = spans[i];
        end = end.min(len);
        while end < len && !text.is_char_boundary(end as usize) {
            end += 1;
        }
        if end <= prev {
            continue;
        }
        spans[out_len] = (end, font);
        out_len += 1;
        prev = end;
        if out_len > text.len() {
            break;
        }
    }
    spans.truncate(out_len);
    match spans.last_mut() {
        Some(last) => last.0 = len,
        None => spans.push((len, fallback)),
    }
}

/// Make break opportunities safe: offsets in `1..=text.len()` on char boundaries, strictly
/// increasing.
pub fn sanitize_breaks(breaks: &mut Vec<(u32, BreakKind)>, text: &str) {
    let len = text.len();
    breaks.retain(|&(o, _)| {
        let o = o as usize;
        o > 0 && o <= len && text.is_char_boundary(o)
    });
    breaks.sort_by_key(|b| b.0);
    breaks.dedup_by_key(|b| b.0);
}
