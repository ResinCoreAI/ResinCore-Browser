//! Shaper limits: `max_glyphs_per_run` (counted after SARA AM decomposition) and the lookup
//! budget, which stops substitution and positioning early but keeps the run complete.

use resincore_text::{
    Font, FontLimits, GlyphRun, Script, ShapeError, ShapeRequest, ShapeStats, embedded_thai_font,
    embedded_ui_font, shape_with_stats,
};

fn run(font: &Font, text: &str, script: Script) -> (Result<ShapeStats, ShapeError>, GlyphRun) {
    let mut out = GlyphRun::new();
    let r = shape_with_stats(
        &ShapeRequest {
            text,
            font,
            size_px: 16.0,
            script,
            features: &[],
        },
        &mut out,
    );
    (r, out)
}

#[test]
fn shape_limits_glyphs_per_run() {
    let limits = FontLimits {
        max_glyphs_per_run: 3,
        ..FontLimits::default()
    };
    let thai = Font::parse_static(embedded_thai_font(), 0, &limits).unwrap();
    assert_eq!(run(&thai, "กกก", Script::Thai).1.len(), 3);
    // Three characters, but SARA AM becomes NIKHAHIT + SARA AA: four glyphs.
    let (r, out) = run(&thai, "กำก", Script::Thai);
    assert_eq!(r.err(), Some(ShapeError::TooManyGlyphs));
    assert!(out.is_empty());
    let (r, _) = run(&thai, "กกกก", Script::Thai);
    assert_eq!(r.err(), Some(ShapeError::TooManyGlyphs));
}

#[test]
fn shape_limits_lookup_budget() {
    let none = FontLimits {
        max_lookup_applications: 0,
        ..FontLimits::default()
    };
    let font = Font::parse_static(embedded_ui_font(), 0, &none).unwrap();
    let (r, out) = run(&font, "fi AV", Script::Latin);
    let stats = r.unwrap();
    assert!(stats.truncated);
    assert_eq!(stats.lookup_applications, 0);
    // No ligature and no kerning, but every character still has its glyph.
    assert_eq!(out.len(), 5);
    assert_eq!(out.glyphs[0], font.glyph_index('f').unwrap());

    // Default budget on a long run: stops early, stays complete and ordered.
    let font = Font::parse_static(embedded_ui_font(), 0, &FontLimits::default()).unwrap();
    let text = "office AV ".repeat(3000);
    let (r, out) = run(&font, &text, Script::Latin);
    let stats = r.unwrap();
    assert!(stats.truncated);
    assert_eq!(stats.lookup_applications, 10_000);
    assert!(out.len() >= text.len() - 3000);
    assert!(out.clusters.windows(2).all(|w| w[0] <= w[1]));
    // Short runs are not truncated.
    let (r, _) = run(&font, "office AV", Script::Latin);
    assert!(!r.unwrap().truncated);
}
