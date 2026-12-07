//! Latin shaping with the embedded Noto Sans: `kern` (GPOS 2 and 8), `liga` (GSUB 4 with
//! IgnoreMarks), `mark`/`mkmk` on combining marks, feature toggles and scaling.
//!
//! Expected values come from the font's own tables via a separate reference shaper (see
//! `shape_thai.rs`), drawn and checked by eye. Shaped at 15.625 px so 1/64 px = 1 font unit.

use std::sync::Arc;

use resincore_text::{
    Feature, Font, FontLimits, GlyphRun, Script, ShapeRequest, embedded_ui_font, shape,
};

type G = (u16, i32, i32, i32, u32);

const fn g(id: u16, adv: i32, x: i32, y: i32, cluster: u32) -> G {
    (id, adv, x, y, cluster)
}

fn font() -> Font {
    Font::parse(Arc::from(embedded_ui_font()), 0, &FontLimits::default()).unwrap()
}

fn run_with(font: &Font, text: &str, size_px: f32, features: &[Feature]) -> GlyphRun {
    let mut out = GlyphRun::new();
    shape(
        &ShapeRequest {
            text,
            font,
            size_px,
            script: Script::Latin,
            features,
        },
        &mut out,
    )
    .unwrap();
    out
}

fn tuples(r: &GlyphRun) -> Vec<G> {
    (0..r.len())
        .map(|i| {
            (
                r.glyphs[i],
                r.advances[i],
                r.offsets[i].0,
                r.offsets[i].1,
                r.clusters[i],
            )
        })
        .collect()
}

#[test]
fn shape_latin_cases() {
    let f = font();
    for (name, text, expected) in CASES {
        let got = tuples(&run_with(&f, text, 15.625, &[]));
        assert_eq!(&got[..], *expected, "{name} ({text})");
    }
}

#[test]
fn shape_latin_features_toggle() {
    let f = font();
    // No liga: f and i stay separate.
    let r = run_with(&f, "fi", 15.625, &[Feature::new(b"liga", 0)]);
    assert_eq!(r.len(), 2);
    assert_eq!(r.glyphs[0], f.glyph_index('f').unwrap());
    // No kern: raw hmtx advances (A = 639 units).
    let r = run_with(&f, "AV", 15.625, &[Feature::new(b"kern", 0)]);
    assert_eq!(r.advances, vec![639, 600]);
}

#[test]
fn shape_latin_scaling() {
    let f = font();
    // 16 px: advance = round(units * 1024 / 1000).
    let r = run_with(&f, "Hello", 16.0, &[]);
    assert_eq!(r.advances, vec![759, 578, 264, 264, 620]);
    assert_eq!(r.width(), 759 + 578 + 264 + 264 + 620);
}

#[test]
fn shape_latin_errors_and_empty() {
    let f = font();
    let mut out = GlyphRun::new();
    let bad = ShapeRequest {
        text: "a",
        font: &f,
        size_px: f32::NAN,
        script: Script::Latin,
        features: &[],
    };
    assert!(shape(&bad, &mut out).is_err());
    let r = run_with(&f, "", 12.0, &[]);
    assert!(r.is_empty());
    // Unknown characters get glyph 0 (.notdef) with its advance; ZWSP draws nothing.
    let r = run_with(&f, "a\u{200B}\u{10FFFD}", 15.625, &[]);
    assert_eq!(r.len(), 3);
    assert_eq!(r.advances[1], 0);
    assert_eq!(r.glyphs[2], 0);
}

static CASES: &[(&str, &str, &[G])] = &[
    (
        "kern_av",
        "AV",
        &[
            g(36, 599, 0, 0, 0), /* A */
            g(57, 600, 0, 0, 1), /* V */
        ],
    ),
    (
        "kern_to",
        "To",
        &[
            g(55, 486, 0, 0, 0), /* T */
            g(82, 605, 0, 0, 1), /* o */
        ],
    ),
    (
        "kern_ta",
        "Ta",
        &[
            g(55, 476, 0, 0, 0), /* T */
            g(68, 561, 0, 0, 1), /* a */
        ],
    ),
    (
        "kern_yo",
        "Yo.",
        &[
            g(60, 516, 0, 0, 0), /* Y */
            g(82, 605, 0, 0, 1), /* o */
            g(17, 268, 0, 0, 2), /* period */
        ],
    ),
    (
        "kern_lt",
        "LT",
        &[
            g(47, 504, 0, 0, 0), /* L */
            g(55, 556, 0, 0, 1), /* T */
        ],
    ),
    (
        "liga_fi",
        "final",
        &[
            g(1654, 602, 0, 0, 0), /* fi */
            g(81, 618, 0, 0, 2),   /* n */
            g(68, 561, 0, 0, 3),   /* a */
            g(79, 258, 0, 0, 4),   /* l */
        ],
    ),
    (
        "liga_fl",
        "flow",
        &[
            g(1655, 602, 0, 0, 0), /* fl */
            g(82, 585, 0, 0, 2),   /* o */
            g(90, 786, 0, 0, 3),   /* w */
        ],
    ),
    (
        "liga_ffi",
        "office",
        &[
            g(82, 605, 0, 0, 0),   /* o */
            g(1656, 946, 0, 0, 1), /* f_f_i */
            g(70, 480, 0, 0, 4),   /* c */
            g(72, 564, 0, 0, 5),   /* e */
        ],
    ),
    (
        "liga_ff",
        "off",
        &[
            g(82, 605, 0, 0, 0),   /* o */
            g(1653, 688, 0, 0, 1), /* f_f */
        ],
    ),
    (
        "plain",
        "Hello",
        &[
            g(43, 741, 0, 0, 0), /* H */
            g(72, 564, 0, 0, 1), /* e */
            g(79, 258, 0, 0, 2), /* l */
            g(79, 258, 0, 0, 3), /* l */
            g(82, 605, 0, 0, 4), /* o */
        ],
    ),
    (
        "mark_acute",
        "e\u{0301}",
        &[
            g(72, 564, 0, 0, 0),  /* e */
            g(2665, 0, -7, 0, 0), /* acutecomb */
        ],
    ),
    (
        "mark_two",
        "a\u{0301}\u{0308}",
        &[
            g(68, 561, 0, 0, 0),       /* a */
            g(2665, 0, -8, 0, 0),      /* acutecomb */
            g(2662, 0, -279, -229, 0), /* uni0308 */
        ],
    ),
    (
        "mark_cap",
        "E\u{0301}",
        &[
            g(40, 556, 0, 0, 0),     /* E */
            g(2665, 0, 21, -178, 0), /* acutecomb */
        ],
    ),
    (
        "quote",
        "\u{0022}quoted\u{0022}",
        &[
            g(5, 348, 0, 0, 0),  /* quotedbl */
            g(84, 615, 0, 0, 1), /* q */
            g(88, 618, 0, 0, 2), /* u */
            g(82, 605, 0, 0, 3), /* o */
            g(87, 361, 0, 0, 4), /* t */
            g(72, 564, 0, 0, 5), /* e */
            g(71, 615, 0, 0, 6), /* d */
            g(5, 408, 0, 0, 7),  /* quotedbl */
        ],
    ),
];
