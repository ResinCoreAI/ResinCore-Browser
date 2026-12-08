//! Fonts that only tests use, read from the source tree at run time.
//!
//! Nothing here is embedded: the font bytes stay in `crates/resincore-text/data/test-fonts/` and
//! are read with `std::fs` when a test asks for them, so the shipped binary never contains
//! them (a release build that does not call these functions does not even contain the path).
//!
//! # Registering Ahem in a test
//!
//! ```no_run
//! use std::sync::Arc;
//! use resincore_text::FontSet;
//! use resincore_text::font::test_fonts;
//!
//! // The embedded faces plus Ahem; `font-family: Ahem` then selects it.
//! let set: FontSet = test_fonts::with_ahem().expect("Ahem.ttf");
//! // or, on a set you already have:
//! let mut set = FontSet::with_embedded();
//! set.add(test_fonts::ahem().expect("Ahem.ttf"));
//! let fonts = Arc::new(set); // e.g. `resincore_render::LoadOptions { fonts, .. }`
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use super::{Font, FontLimits, FontSet};

/// Path of the vendored Ahem font (WPT `fonts/Ahem.ttf`; see `data/test-fonts/SOURCE.md`).
pub fn ahem_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/test-fonts/Ahem.ttf")
}

/// Path of a file in `data/test-fonts` (Ahem and its WOFF/WOFF2 conversions, the Lexend Zetta
/// WOFF2 subset; see `data/test-fonts/SOURCE.md`).
pub fn test_font_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("data/test-fonts")
        .join(name)
}

/// Reads and parses the Ahem test font (family name `Ahem`, 1000 units per em, ascent 800,
/// descent 200).
pub fn ahem() -> std::io::Result<Font> {
    let bytes = std::fs::read(ahem_path())?;
    Font::parse(Arc::from(bytes), 0, &FontLimits::default())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// [`FontSet::with_embedded`] plus Ahem (added after the embedded faces, so it is used only
/// where `font-family` names it).
pub fn with_ahem() -> std::io::Result<FontSet> {
    let mut set = FontSet::with_embedded();
    set.add(ahem()?)
        .ok_or_else(|| std::io::Error::other("font set full"))?;
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::{Family, FontId};
    use crate::shape::Script;

    #[test]
    fn ahem_parses_with_square_metrics() {
        let f = ahem().unwrap();
        assert_eq!(f.validate(), Ok(()));
        assert_eq!(f.family_name().as_deref(), Some("Ahem"));
        assert_eq!(f.units_per_em(), 1000);
        let m = f.metrics();
        assert_eq!((m.ascender, m.descender), (800, -200));
        let x = f.glyph_index('X').unwrap();
        assert_eq!(f.advance_width(x), 1000);
        let b = f.glyph_bbox(x).unwrap();
        assert_eq!((b.x_min, b.y_min, b.x_max, b.y_max), (0, -200, 1000, 800));
        // Space: a full advance and no ink.
        let sp = f.glyph_index(' ').unwrap();
        assert_eq!(f.advance_width(sp), 1000);
        assert!(f.glyph_bbox(sp).is_none());
        assert!(!f.has_glyph('ก'));
    }

    #[test]
    fn ahem_is_selected_by_name_only() {
        let set = with_ahem().unwrap();
        assert_eq!(set.len(), 3);
        let ahem = FontId(2);
        let mut m = Vec::new();
        set.match_families(&[Family::Named("AHEM".into())], 400, false, &mut m);
        assert_eq!(m, vec![ahem]);
        assert_eq!(set.select(&m, 400, false, Script::Latin, 'X'), Some(ahem));
        // Thai is not in Ahem: per-character fallback to the embedded Thai face.
        assert_eq!(
            set.select(&m, 400, false, Script::Thai, 'ก'),
            Some(FontId(1))
        );
        // Without the name, never Ahem.
        assert_eq!(
            set.select(&[], 400, false, Script::Latin, 'X'),
            Some(FontId(0))
        );
        assert!(!set.last_resort().contains(&ahem));
    }
}
