//! Fuzz target `font_tables` (phase-2 design §13): hostile font files through every table
//! parser (table directory and `ttcf`, `head`, `hhea`, `hmtx`, `maxp`, `cmap`, `loca`/`glyf`,
//! `OS/2`, `name`, `post`, `GDEF`, `GSUB`, `GPOS` via `Font::validate`), every glyph outline,
//! and the font index cache decoder. Never panics; outlines are well formed and finite; an
//! index that decodes re-encodes to the same bytes.
#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use resincore_text::font::FontIndex;
use resincore_text::{Font, FontLimits, OutlineBuilder};

#[derive(Default)]
struct Check {
    open: bool,
    commands: usize,
}

impl Check {
    fn point(&mut self, x: f32, y: f32) {
        assert!(x.is_finite() && y.is_finite());
        self.commands += 1;
    }
}

impl OutlineBuilder for Check {
    fn move_to(&mut self, x: f32, y: f32) {
        assert!(!self.open);
        self.open = true;
        self.point(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        assert!(self.open);
        self.point(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        assert!(self.open);
        self.point(x1, y1);
        self.point(x, y);
    }
    fn close(&mut self) {
        assert!(self.open);
        self.open = false;
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(index) = FontIndex::decode(data) {
        assert_eq!(index.encode(), data);
    }

    let limits = FontLimits {
        max_file_bytes: 1 << 20,
        ..FontLimits::default()
    };
    let bytes: Arc<[u8]> = Arc::from(data);
    let faces = Font::face_count(data).min(4);
    for face in 0..faces.max(1) {
        let Ok(font) = Font::parse(bytes.clone(), face, &limits) else {
            continue;
        };
        let _ = font.validate();
        let m = font.metrics();
        assert!(m.units_per_em > 0);
        let _ = font.family_name();
        let _ = font.weight();
        let _ = font.is_italic();
        for ch in ['a', 'A', '\u{0E01}', '\u{0E33}', '\u{FFFD}', '\u{1F600}'] {
            let _ = font.glyph_index(ch);
        }
        let n = font.num_glyphs().min(2048);
        for gid in 0..n {
            let mut c = Check::default();
            if font.glyph_outline(gid, &mut c).is_ok() {
                assert!(!c.open, "outline left a contour open");
            }
            let _ = font.glyph_bbox(gid);
            let _ = font.glyph_name(gid);
            let _ = font.advance_width(gid);
        }
    }
});
