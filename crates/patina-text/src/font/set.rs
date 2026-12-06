//! [`FontSet`]: the faces layout may use, with a fallback order per script and the embedded faces
//! as the last resort.

use super::{Font, FontLimits, embedded_thai_font, embedded_ui_font};
use crate::shape::Script;

/// Index of a face in a [`FontSet`]. Layout stores it in text fragments; paint and raster pass it
/// back to look up outlines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontId(pub u32);

/// Most faces in one set.
pub const MAX_FONTS_IN_SET: usize = 4096;

/// Faces plus a fallback order per script. Embedded faces are always tried last.
#[derive(Clone, Debug, Default)]
pub struct FontSet {
    fonts: Vec<Font>,
    order: Vec<(Script, Vec<FontId>)>,
    last_resort: Vec<FontId>,
}

impl FontSet {
    /// An empty set (no last resort; [`FontSet::font_for`] returns `None` until faces are added).
    pub fn new() -> FontSet {
        FontSet::default()
    }

    /// A set holding the embedded faces (Noto Sans, then Noto Sans Thai) as last resort.
    pub fn with_embedded() -> FontSet {
        let mut set = FontSet::new();
        let limits = FontLimits::default();
        // The embedded bytes are checked by tests; a failure here would be a build defect, and
        // the set then simply has no last resort.
        if let Ok(f) = Font::parse_static(embedded_ui_font(), 0, &limits) {
            if let Some(id) = set.add(f) {
                set.last_resort.push(id);
            }
        }
        if let Ok(f) = Font::parse_static(embedded_thai_font(), 0, &limits) {
            if let Some(id) = set.add(f) {
                set.last_resort.push(id);
            }
        }
        set
    }

    /// Adds a face and returns its id (`None` when the set is full).
    pub fn add(&mut self, font: Font) -> Option<FontId> {
        if self.fonts.len() >= MAX_FONTS_IN_SET {
            return None;
        }
        self.fonts.push(font);
        Some(FontId(self.fonts.len() as u32 - 1))
    }

    /// The face for `id`.
    pub fn get(&self, id: FontId) -> Option<&Font> {
        self.fonts.get(id.0 as usize)
    }

    /// Number of faces.
    pub fn len(&self) -> usize {
        self.fonts.len()
    }

    /// True if the set has no faces.
    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty()
    }

    /// Sets the preferred faces for `script`, best first (ids not in the set are ignored).
    pub fn set_fallback(&mut self, script: Script, order: &[FontId]) {
        let ids: Vec<FontId> = order
            .iter()
            .copied()
            .filter(|id| (id.0 as usize) < self.fonts.len())
            .collect();
        match self.order.iter_mut().find(|(s, _)| *s == script) {
            Some((_, v)) => *v = ids,
            None => self.order.push((script, ids)),
        }
    }

    /// The faces tried last, in order.
    pub fn last_resort(&self) -> &[FontId] {
        &self.last_resort
    }

    /// First face that maps `ch`: the script's order, then the last resort faces. If none maps
    /// it, the first face of the script's order (or of the last resort) so the caller still gets
    /// a `.notdef` glyph; `None` only for an empty set.
    pub fn font_for(&self, script: Script, ch: char) -> Option<FontId> {
        let order: &[FontId] = self
            .order
            .iter()
            .find(|(s, _)| *s == script)
            .map(|(_, v)| v.as_slice())
            .unwrap_or(&[]);
        let covers = |id: &&FontId| self.get(**id).is_some_and(|f| f.has_glyph(ch));
        order
            .iter()
            .find(covers)
            .or_else(|| self.last_resort.iter().find(covers))
            .or_else(|| order.first())
            .or_else(|| self.last_resort.first())
            .copied()
            .or_else(|| (!self.fonts.is_empty()).then_some(FontId(0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fallback_covers_latin_and_thai() {
        let set = FontSet::with_embedded();
        assert_eq!(set.len(), 2);
        let latin = set.font_for(Script::Latin, 'A').unwrap();
        let thai = set.font_for(Script::Thai, 'ก').unwrap();
        assert_ne!(latin, thai);
        assert!(set.get(thai).unwrap().has_glyph('ก'));
        // Unknown character: still a face (for .notdef).
        assert!(set.font_for(Script::Common, '\u{10FFFD}').is_some());
        assert_eq!(FontSet::new().font_for(Script::Latin, 'A'), None);
    }

    #[test]
    fn script_order_comes_first() {
        let mut set = FontSet::with_embedded();
        let thai = set.font_for(Script::Thai, 'ก').unwrap();
        set.set_fallback(Script::Latin, &[thai, FontId(99)]);
        // The Thai face has no 'A', so Latin falls through to the last resort.
        let a = set.font_for(Script::Latin, 'A').unwrap();
        assert_ne!(a, thai);
        // But it has U+0E01 and is first in the Latin order.
        assert_eq!(set.font_for(Script::Latin, 'ก'), Some(thai));
    }
}
