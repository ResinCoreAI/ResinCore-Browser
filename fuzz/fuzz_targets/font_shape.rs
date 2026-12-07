//! Fuzz target `font_shape` (phase-2 design §13): the shaper on hostile text with the bundled
//! fonts, and on hostile fonts (their GDEF/GSUB/GPOS lookups, the Thai PUA and bounding-box
//! fallbacks) with hostile text.
//!
//! Input: byte 0 picks the mode, script, size and feature switches. In font mode, bytes 1..3
//! are the text length (little-endian), then the text, then the font file. Otherwise the rest
//! is the text and byte 0 also picks a bundled font.
//!
//! Never panics; the four output vectors have the same length, which stays within
//! `max_glyphs_per_run`; clusters never decrease and point inside the text; every glyph id is
//! in the font; the lookup budget is respected.
#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use resincore_text::{
    Feature, Font, FontLimits, GlyphRun, Script, ShapeRequest, embedded_thai_font,
    embedded_ui_font, shape_with_stats,
};

const SARABUN: &[u8] = include_bytes!("../../crates/resincore-text/data/fonts/Sarabun-Regular.ttf");

const SCRIPTS: [Script; 4] = [Script::Thai, Script::Latin, Script::Common, Script::Other];
const SIZES: [f32; 4] = [16.0, 15.625, 0.5, 300.0];

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let limits = FontLimits {
        max_file_bytes: 1 << 20,
        max_glyphs_per_run: 4096,
        ..FontLimits::default()
    };
    let (font, text_bytes) = if mode & 1 == 1 {
        if rest.len() < 2 {
            return;
        }
        let n = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
        let body = &rest[2..];
        let n = n.min(body.len());
        let (text, file) = body.split_at(n);
        match Font::parse(Arc::from(file), 0, &limits) {
            Ok(f) => (f, text),
            Err(_) => return,
        }
    } else {
        let bytes: &'static [u8] = match (mode >> 1) % 3 {
            0 => embedded_thai_font(),
            1 => embedded_ui_font(),
            _ => SARABUN,
        };
        (Font::parse_static(bytes, 0, &limits).expect("bundled font"), rest)
    };
    let text = String::from_utf8_lossy(text_bytes);
    let features = [
        Feature::new(b"liga", u32::from(mode & 0x10 == 0)),
        Feature::new(b"kern", u32::from(mode & 0x20 == 0)),
    ];
    let req = ShapeRequest {
        text: &text,
        font: &font,
        size_px: SIZES[usize::from(mode >> 6)],
        script: SCRIPTS[usize::from((mode >> 2) & 3)],
        features: &features,
    };
    let mut out = GlyphRun::new();
    if let Ok(stats) = shape_with_stats(&req, &mut out) {
        let n = out.glyphs.len();
        assert_eq!(out.advances.len(), n);
        assert_eq!(out.offsets.len(), n);
        assert_eq!(out.clusters.len(), n);
        assert!(n <= limits.max_glyphs_per_run);
        assert!(out.clusters.windows(2).all(|w| w[0] <= w[1]));
        assert!(out.clusters.iter().all(|&c| (c as usize) < text.len()));
        assert!(text.is_empty() || n > 0 || stats.truncated);
        assert!(stats.lookup_applications <= limits.max_lookup_applications);
        assert!(out.glyphs.iter().all(|&g| g < font.num_glyphs().max(1)));
    }
});
