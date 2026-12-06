//! [`super::Font::validate`]: walks every supported table with bounds checks.

use super::layout::{Gdef, LayoutTable};
use super::{Font, FontError, OutlineBuilder, cmap};

/// Most `cmap` mappings and `post` names walked.
const MAX_CMAP_WALK: usize = 200_000;
const MAX_NAME_WALK: u16 = 512;

struct Sink;

impl OutlineBuilder for Sink {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}

pub(crate) fn validate(font: &Font) -> Result<(), FontError> {
    // cmap: every mapping must point at an existing glyph.
    if let Some(sub) = font.cmap_sub {
        let mut bad = false;
        cmap::for_each(font.bytes(), sub, MAX_CMAP_WALK, |_, g| {
            if g >= font.num_glyphs {
                bad = true;
            }
        });
        if bad {
            return Err(FontError::Malformed("cmap glyph id"));
        }
    }
    // Metrics and outlines of every glyph.
    for g in 0..font.num_glyphs {
        let _ = font.advance_width(g);
        let _ = font.glyph_bbox(g);
        font.glyph_outline(g, &mut Sink)?;
    }
    // name and post.
    for id in 0..32 {
        let _ = font.name(id);
    }
    for g in 0..font.num_glyphs.min(MAX_NAME_WALK) {
        let _ = font.glyph_name(g);
    }
    // GDEF.
    if let Some(gdef) = font.opt_table(font.tables.gdef) {
        let gd = Gdef::new(gdef).ok_or(FontError::Malformed("GDEF header"))?;
        for g in 0..font.num_glyphs {
            let _ = gd.glyph_class(g);
            let _ = gd.mark_attach_class(g);
            let _ = gd.in_mark_set(0, g);
        }
    }
    // GSUB / GPOS headers, then every lookup applied to its own coverage glyphs.
    for (r, gpos, name) in [
        (font.tables.gsub, false, "GSUB header"),
        (font.tables.gpos, true, "GPOS header"),
    ] {
        if let Some(t) = font.opt_table(r) {
            if LayoutTable::new(t, gpos).is_none() {
                return Err(FontError::Malformed(name));
            }
        }
    }
    crate::shape::exercise_lookups(font)
}
