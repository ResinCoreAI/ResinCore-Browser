//! The glyph buffer used while shaping, and the steps that do not need lookups.

use super::GlyphRun;
use crate::font::layout::{CLASS_BASE, CLASS_MARK, Gdef};
use crate::font::{Font, scale_to_px64};

/// One glyph while shaping. Positions are in font units, y up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GlyphInfo {
    pub(crate) glyph: u16,
    /// Source code point (for generated glyphs: the code point they came from).
    pub(crate) cp: u32,
    /// Byte offset of the grapheme cluster in the text.
    pub(crate) cluster: u32,
    /// GDEF class (1 base, 2 ligature, 3 mark, 4 component; 0 unknown).
    pub(crate) class: u8,
    /// Ligature id (0 = none) and 1-based component index, for mark-to-ligature.
    pub(crate) lig_id: u16,
    pub(crate) lig_comp: u8,
    /// Number of components if this glyph is a ligature.
    pub(crate) lig_count: u8,
    pub(crate) x_adv: i32,
    pub(crate) x_off: i32,
    pub(crate) y_off: i32,
    /// Index + 1 of the glyph this one is attached to (0 = none).
    pub(crate) attach: u32,
}

/// Combining marks (general category Mn/Me in the ranges phase-2 fonts use, Thai marks).
pub(crate) fn is_mark_char(cp: u32) -> bool {
    matches!(cp,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0E31 | 0x0E34..=0x0E3A
        | 0x0E47..=0x0E4E | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0xFE20..=0xFE2F)
}

/// Characters that continue the grapheme cluster before them (UAX #29 Extend, SpacingMark for
/// Thai SARA AM, ZWJ/ZWNJ, variation selectors).
fn continues_cluster(cp: u32) -> bool {
    is_mark_char(cp) || matches!(cp, 0x0E33 | 0x200C | 0x200D | 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

/// Default ignorables that must not draw.
pub(crate) fn is_default_ignorable(cp: u32) -> bool {
    matches!(cp, 0x00AD | 0x034F | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064
        | 0xFE00..=0xFE0F | 0xFEFF | 0xE0100..=0xE01EF)
}

pub(crate) fn from_text(text: &str, _font: &Font) -> Vec<GlyphInfo> {
    let mut buf = Vec::with_capacity(text.len());
    let mut cluster = 0u32;
    for (i, ch) in text.char_indices() {
        let cp = ch as u32;
        if buf.is_empty() || !continues_cluster(cp) {
            cluster = i as u32;
        }
        buf.push(GlyphInfo {
            cp,
            cluster,
            ..GlyphInfo::default()
        });
    }
    buf
}

pub(crate) fn gdef(font: &Font) -> Option<Gdef<'_>> {
    Gdef::new(font.opt_table(font.tables.gdef)?)
}

/// Class of `glyph` for a glyph that came from `cp`.
pub(crate) fn class_of(gdef: Option<&Gdef<'_>>, glyph: u16, cp: u32) -> u8 {
    match gdef {
        Some(g) if g.has_glyph_classes() => g.glyph_class(glyph),
        _ => {
            if is_mark_char(cp) {
                CLASS_MARK
            } else {
                CLASS_BASE
            }
        }
    }
}

pub(crate) fn map_glyphs(buf: &mut [GlyphInfo], font: &Font) {
    let gdef = gdef(font);
    for g in buf.iter_mut() {
        g.glyph = font.glyph_index_u32(g.cp).unwrap_or(0);
        g.class = class_of(gdef.as_ref(), g.glyph, g.cp);
    }
}

pub(crate) fn set_advances(buf: &mut [GlyphInfo], font: &Font) {
    for g in buf.iter_mut() {
        g.x_adv = i32::from(font.advance_width(g.glyph));
    }
}

pub(crate) fn zero_mark_advances(buf: &mut [GlyphInfo]) {
    for g in buf.iter_mut() {
        if g.class == CLASS_MARK {
            g.x_adv = 0;
        }
    }
}

/// Turns attachment offsets (relative to the attached-to glyph's origin) into offsets relative
/// to each glyph's own pen position. Attachments always point backwards, so one forward pass
/// sees every parent resolved before its children.
pub(crate) fn resolve_attachments(buf: &mut [GlyphInfo]) {
    // pen[i] = sum of the advances before glyph i.
    let mut pen = Vec::with_capacity(buf.len() + 1);
    let mut acc = 0i64;
    for g in buf.iter() {
        pen.push(acc);
        acc += i64::from(g.x_adv);
    }
    for i in 0..buf.len() {
        let Some(&g) = buf.get(i) else { break };
        if g.attach == 0 {
            continue;
        }
        let j = (g.attach - 1) as usize;
        if j >= i {
            continue;
        }
        let Some(&parent) = buf.get(j) else { continue };
        let between = pen.get(i).copied().unwrap_or(0) - pen.get(j).copied().unwrap_or(0);
        if let Some(m) = buf.get_mut(i) {
            let x = i64::from(m.x_off) + i64::from(parent.x_off) - between;
            m.x_off = x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            m.y_off = m.y_off.saturating_add(parent.y_off);
        }
    }
}

/// Default ignorables (ZWSP, ZWJ, soft hyphen, ...) keep their cluster but draw nothing: they
/// become the space glyph (or keep their own glyph if the font has no space) with no advance.
pub(crate) fn hide_default_ignorables(buf: &mut [GlyphInfo], font: &Font) {
    let space = font.glyph_index(' ');
    for g in buf.iter_mut() {
        if is_default_ignorable(g.cp) {
            if let Some(s) = space {
                g.glyph = s;
            }
            g.x_adv = 0;
            g.x_off = 0;
            g.y_off = 0;
        }
    }
}

pub(crate) fn write_run(buf: &[GlyphInfo], upem: u16, size64: i64, out: &mut GlyphRun) {
    out.clear();
    out.glyphs.reserve(buf.len());
    out.advances.reserve(buf.len());
    out.offsets.reserve(buf.len());
    out.clusters.reserve(buf.len());
    for g in buf {
        out.glyphs.push(g.glyph);
        out.advances.push(scale_to_px64(g.x_adv, size64, upem));
        out.offsets.push((
            scale_to_px64(g.x_off, size64, upem),
            scale_to_px64(g.y_off.saturating_neg(), size64, upem),
        ));
        out.clusters.push(g.cluster);
    }
    // Defensive: keep clusters non-decreasing (merge to the smaller value, as a cluster can only
    // grow to the left).
    let mut min = u32::MAX;
    for c in out.clusters.iter_mut().rev() {
        if *c > min {
            *c = min;
        }
        min = (*c).min(min);
    }
}
