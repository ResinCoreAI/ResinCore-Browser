//! Thai shaping cases (phase-2 design §5, acceptance row T): every case is shaped with both
//! reference fonts and its `GlyphRun` (glyph ids, advances, offsets, clusters) is compared with
//! expected values.
//!
//! **Where the expected values come from.** They were computed from each font's own `cmap`,
//! `GDEF`, `GSUB` and `GPOS` data by a separate reference shaper (written in Python on top of
//! fontTools' table reader, independently of this crate's lookup code), then drawn as outlines
//! and checked by eye for overlaps, wrong forms and misplaced marks. Glyph names from the font's
//! `post` table are in the comments.
//!
//! **Coverage.** Each of the four tone marks appears alone, on each upper vowel (ั ิ ี ึ ื),
//! with each lower vowel (ุ ู) and with SARA AM. MAITAIKHU, PHINTHU and a bare NIKHAHIT never
//! carry a tone mark in Thai spelling, so those pairs are not listed.
//!
//! **Units.** Fonts are shaped at 15.625 px, where 1/64 px equals one font unit (both fonts have
//! 1000 units per em), so the numbers are the font's own. Offsets are y-down (screen), so a
//! positive y moves a mark down.
//!
//! **To check visually later** (a Thai reader, rendering through the real pipeline once WP-G
//! and WP-L land; the forms below come from the font designs, which is why they need a human):
//! - `tall_po_thanthakhat` (Noto): THANTHAKHAT.narrow touches the ascender of ป.
//! - `tall_fo_fan_han_akat_ek`, `word_fang`, `tall_fo_fan_sara_uee_tho` (Noto): tone mark moved
//!   far left (x = -209 / -220) by `mkmk` on the narrow upper vowel.
//! - `tall_lo_chula_*` (both): Noto shortens ฬ (`uni0E2C.short`) instead of moving marks.
//! - `yo_ying_*`, `tho_than_*` (both): Noto swaps in the descender-less forms (`.less`); Sarabun
//!   keeps the glyph and relies on its own design.
//! - `do_chada_sara_u`, `to_patak_sara_uu`, `ru_sara_u` (both): lower vowel under a descender.
//! - `ru_lakkhangyao`, `lu_lakkhangyao` (Noto): ligature glyphs for ฤๅ / ฦๅ.
//! - `sara_am_*`, `word_nam` (both): NIKHAHIT before the tone mark, tone stacked above it.

use std::sync::Arc;

use resincore_text::{Font, FontLimits, GlyphRun, Script, ShapeRequest, shape};

/// One expected glyph: id, advance, x offset, y offset (down), cluster.
type G = (u16, i32, i32, i32, u32);

const fn g(id: u16, adv: i32, x: i32, y: i32, cluster: u32) -> G {
    (id, adv, x, y, cluster)
}

struct Case {
    name: &'static str,
    text: &'static str,
    noto: &'static [G],
    sarabun: &'static [G],
}

fn font(bytes: &'static [u8]) -> Font {
    Font::parse(Arc::from(bytes), 0, &FontLimits::default()).expect("reference font parses")
}

fn noto() -> Font {
    font(include_bytes!("../data/fonts/NotoSansThai-Regular.ttf"))
}

fn sarabun() -> Font {
    font(include_bytes!("../data/fonts/Sarabun-Regular.ttf"))
}

fn run(font: &Font, text: &str) -> Vec<G> {
    let mut out = GlyphRun::new();
    let req = ShapeRequest {
        text,
        font,
        size_px: 15.625,
        script: Script::Thai,
        features: &[],
    };
    shape(&req, &mut out).expect("shapes");
    assert!(
        out.clusters.windows(2).all(|w| w[0] <= w[1]),
        "clusters decrease"
    );
    (0..out.len())
        .map(|i| {
            (
                out.glyphs[i],
                out.advances[i],
                out.offsets[i].0,
                out.offsets[i].1,
                out.clusters[i],
            )
        })
        .collect()
}

fn check(which: &str, font: &Font, pick: fn(&Case) -> &'static [G]) {
    let mut failures = Vec::new();
    for c in CASES {
        let got = run(font, c.text);
        if got != pick(c) {
            failures.push(format!(
                "{which} {} ({}):\n  got      {got:?}\n  expected {:?}",
                c.name,
                c.text,
                pick(c)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        CASES.len(),
        failures.join("\n")
    );
}

#[test]
fn shape_thai_case_count() {
    assert!(
        CASES.len() >= 60,
        "acceptance row T asks for at least 60 cases"
    );
}

#[test]
fn shape_thai_noto_sans_thai() {
    check("Noto Sans Thai", &noto(), |c| c.noto);
}

#[test]
fn shape_thai_sarabun() {
    check("Sarabun", &sarabun(), |c| c.sarabun);
}

static CASES: &[Case] = &[
    Case {
        name: "tone_ek_alone",
        text: "\u{0E01}\u{0E48}", // ก่
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(42, 0, -2, 0, 0),  // uni0E48
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(735, 0, -9, 0, 0),  // uni0E48
        ],
    },
    Case {
        name: "tone_tho_alone",
        text: "\u{0E01}\u{0E49}", // ก้
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(47, 0, -2, 0, 0),  // uni0E49
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(738, 0, -10, 0, 0), // uni0E49
        ],
    },
    Case {
        name: "tone_tri_alone",
        text: "\u{0E01}\u{0E4A}", // ก๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(50, 0, -2, 0, 0),  // uni0E4A
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(741, 0, -10, 0, 0), // uni0E4A
        ],
    },
    Case {
        name: "tone_chattawa_alone",
        text: "\u{0E01}\u{0E4B}", // ก๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(39, 0, -2, 0, 0),  // uni0E4B
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(744, 0, -10, 0, 0), // uni0E4B
        ],
    },
    Case {
        name: "thanthakhat_alone",
        text: "\u{0E01}\u{0E4C}", // ก์
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(112, 0, -2, 0, 0), // uni0E4C
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(746, 0, -10, 0, 0), // uni0E4C
        ],
    },
    Case {
        name: "sara_i",
        text: "\u{0E01}\u{0E34}", // กิ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(92, 0, -2, 0, 0),  // uni0E34
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(752, 0, -10, 0, 0), // uni0E34
        ],
    },
    Case {
        name: "sara_ii",
        text: "\u{0E01}\u{0E35}", // กี
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(94, 0, -2, 0, 0),  // uni0E35
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(754, 0, -10, 0, 0), // uni0E35
        ],
    },
    Case {
        name: "sara_ue",
        text: "\u{0E01}\u{0E36}", // กึ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(99, 0, -2, 0, 0),  // uni0E36
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(756, 0, -10, 0, 0), // uni0E36
        ],
    },
    Case {
        name: "sara_uee",
        text: "\u{0E01}\u{0E37}", // กื
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(101, 0, -2, 0, 0), // uni0E37
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(758, 0, -10, 0, 0), // uni0E37
        ],
    },
    Case {
        name: "mai_han_akat",
        text: "\u{0E01}\u{0E31}", // กั
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(45, 0, -2, 0, 0),  // uni0E31
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(733, 0, -10, 0, 0), // uni0E31
        ],
    },
    Case {
        name: "maitaikhu",
        text: "\u{0E01}\u{0E47}", // ก็
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(53, 0, -2, 0, 0),  // uni0E47
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(749, 0, -10, 0, 0), // uni0E47
        ],
    },
    Case {
        name: "nikhahit",
        text: "\u{0E01}\u{0E4D}", // กํ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(59, 0, -2, 0, 0),  // uni0E4D
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(760, 0, -10, 0, 0), // uni0E4D
        ],
    },
    Case {
        name: "sara_i_ek",
        text: "\u{0E01}\u{0E34}\u{0E48}", // กิ่
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(92, 0, -2, 0, 0),  // uni0E34
            g(44, 0, -2, 59, 0), // uni0E48.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(752, 0, -10, 0, 0),  // uni0E34
            g(736, 0, -10, 46, 0), // uni0E48.small
        ],
    },
    Case {
        name: "sara_i_tho",
        text: "\u{0E01}\u{0E34}\u{0E49}", // กิ้
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(92, 0, -2, 0, 0),  // uni0E34
            g(49, 0, -2, 59, 0), // uni0E49.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(752, 0, -10, 0, 0),  // uni0E34
            g(739, 0, -10, 46, 0), // uni0E49.small
        ],
    },
    Case {
        name: "sara_i_tri",
        text: "\u{0E01}\u{0E34}\u{0E4A}", // กิ๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(92, 0, -2, 0, 0),  // uni0E34
            g(52, 0, -2, 59, 0), // uni0E4A.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(752, 0, -10, 0, 0),  // uni0E34
            g(742, 0, -10, 46, 0), // uni0E4A.small
        ],
    },
    Case {
        name: "sara_i_chattawa",
        text: "\u{0E01}\u{0E34}\u{0E4B}", // กิ๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(92, 0, -2, 0, 0),  // uni0E34
            g(41, 0, -2, 59, 0), // uni0E4B.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(752, 0, -10, 0, 0),  // uni0E34
            g(745, 0, -10, 46, 0), // uni0E4B.small
        ],
    },
    Case {
        name: "sara_ii_ek",
        text: "\u{0E01}\u{0E35}\u{0E48}", // กี่
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(94, 0, -2, 0, 0),  // uni0E35
            g(44, 0, -2, 0, 0),  // uni0E48.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(754, 0, -10, 0, 0), // uni0E35
            g(736, 0, -11, 0, 0), // uni0E48.small
        ],
    },
    Case {
        name: "sara_ii_tho",
        text: "\u{0E01}\u{0E35}\u{0E49}", // กี้
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(94, 0, -2, 0, 0),  // uni0E35
            g(49, 0, -2, 0, 0),  // uni0E49.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(754, 0, -10, 0, 0), // uni0E35
            g(739, 0, -11, 0, 0), // uni0E49.small
        ],
    },
    Case {
        name: "sara_ii_tri",
        text: "\u{0E01}\u{0E35}\u{0E4A}", // กี๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(94, 0, -2, 0, 0),  // uni0E35
            g(52, 0, -2, 0, 0),  // uni0E4A.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(754, 0, -10, 0, 0), // uni0E35
            g(742, 0, -11, 0, 0), // uni0E4A.small
        ],
    },
    Case {
        name: "sara_ii_chattawa",
        text: "\u{0E01}\u{0E35}\u{0E4B}", // กี๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(94, 0, -2, 0, 0),  // uni0E35
            g(41, 0, -2, 0, 0),  // uni0E4B.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(754, 0, -10, 0, 0), // uni0E35
            g(745, 0, -11, 0, 0), // uni0E4B.small
        ],
    },
    Case {
        name: "sara_ue_ek",
        text: "\u{0E01}\u{0E36}\u{0E48}", // กึ่
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(99, 0, -2, 0, 0),  // uni0E36
            g(44, 0, -31, 0, 0), // uni0E48.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(756, 0, -10, 0, 0), // uni0E36
            g(736, 0, -19, 5, 0), // uni0E48.small
        ],
    },
    Case {
        name: "sara_ue_tho",
        text: "\u{0E01}\u{0E36}\u{0E49}", // กึ้
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(99, 0, -2, 0, 0),  // uni0E36
            g(49, 0, -31, 0, 0), // uni0E49.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(756, 0, -10, 0, 0), // uni0E36
            g(739, 0, -19, 5, 0), // uni0E49.small
        ],
    },
    Case {
        name: "sara_ue_tri",
        text: "\u{0E01}\u{0E36}\u{0E4A}", // กึ๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(99, 0, -2, 0, 0),  // uni0E36
            g(52, 0, -31, 0, 0), // uni0E4A.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(756, 0, -10, 0, 0), // uni0E36
            g(742, 0, -19, 5, 0), // uni0E4A.small
        ],
    },
    Case {
        name: "sara_ue_chattawa",
        text: "\u{0E01}\u{0E36}\u{0E4B}", // กึ๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(99, 0, -2, 0, 0),  // uni0E36
            g(41, 0, -31, 0, 0), // uni0E4B.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(756, 0, -10, 0, 0), // uni0E36
            g(745, 0, -19, 5, 0), // uni0E4B.small
        ],
    },
    Case {
        name: "sara_uee_ek",
        text: "\u{0E01}\u{0E37}\u{0E48}", // กื่
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(101, 0, -2, 0, 0), // uni0E37
            g(44, 0, -67, 0, 0), // uni0E48.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(758, 0, -10, 0, 0), // uni0E37
            g(736, 0, -69, 0, 0), // uni0E48.small
        ],
    },
    Case {
        name: "sara_uee_tho",
        text: "\u{0E01}\u{0E37}\u{0E49}", // กื้
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(101, 0, -2, 0, 0), // uni0E37
            g(49, 0, -67, 0, 0), // uni0E49.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(758, 0, -10, 0, 0), // uni0E37
            g(739, 0, -69, 0, 0), // uni0E49.small
        ],
    },
    Case {
        name: "sara_uee_tri",
        text: "\u{0E01}\u{0E37}\u{0E4A}", // กื๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(101, 0, -2, 0, 0), // uni0E37
            g(52, 0, -67, 0, 0), // uni0E4A.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(758, 0, -10, 0, 0), // uni0E37
            g(742, 0, -69, 0, 0), // uni0E4A.small
        ],
    },
    Case {
        name: "sara_uee_chattawa",
        text: "\u{0E01}\u{0E37}\u{0E4B}", // กื๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(101, 0, -2, 0, 0), // uni0E37
            g(41, 0, -67, 0, 0), // uni0E4B.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(758, 0, -10, 0, 0), // uni0E37
            g(745, 0, -69, 0, 0), // uni0E4B.small
        ],
    },
    Case {
        name: "han_akat_ek",
        text: "\u{0E01}\u{0E31}\u{0E48}", // กั่
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(45, 0, -2, 0, 0),  // uni0E31
            g(44, 0, 28, 57, 0), // uni0E48.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(733, 0, -10, 0, 0),  // uni0E31
            g(736, 0, -19, 32, 0), // uni0E48.small
        ],
    },
    Case {
        name: "han_akat_tho",
        text: "\u{0E01}\u{0E31}\u{0E49}", // กั้
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(45, 0, -2, 0, 0),  // uni0E31
            g(49, 0, 28, 57, 0), // uni0E49.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(733, 0, -10, 0, 0),  // uni0E31
            g(739, 0, -19, 32, 0), // uni0E49.small
        ],
    },
    Case {
        name: "han_akat_tri",
        text: "\u{0E01}\u{0E31}\u{0E4A}", // กั๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(45, 0, -2, 0, 0),  // uni0E31
            g(52, 0, 28, 57, 0), // uni0E4A.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(733, 0, -10, 0, 0),  // uni0E31
            g(742, 0, -19, 32, 0), // uni0E4A.small
        ],
    },
    Case {
        name: "han_akat_chattawa",
        text: "\u{0E01}\u{0E31}\u{0E4B}", // กั๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(45, 0, -2, 0, 0),  // uni0E31
            g(41, 0, 28, 57, 0), // uni0E4B.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(733, 0, -10, 0, 0),  // uni0E31
            g(745, 0, -19, 32, 0), // uni0E4B.small
        ],
    },
    Case {
        name: "sara_i_thanthakhat",
        text: "\u{0E01}\u{0E34}\u{0E4C}", // กิ์
        noto: &[
            g(29, 600, 0, 0, 0),  // uni0E01
            g(92, 0, -2, 0, 0),   // uni0E34
            g(114, 0, -2, 59, 0), // uni0E4C.small
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0),  // uni0E01
            g(752, 0, -10, 0, 0),  // uni0E34
            g(747, 0, -10, 46, 0), // uni0E4C.small
        ],
    },
    Case {
        name: "sara_u",
        text: "\u{0E01}\u{0E38}", // กุ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(97, 0, 9, 0, 0),   // uni0E38
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(767, 0, 0, 0, 0),   // uni0E38
        ],
    },
    Case {
        name: "sara_uu",
        text: "\u{0E01}\u{0E39}", // กู
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(103, 0, 9, 0, 0),  // uni0E39
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(769, 0, 0, 0, 0),   // uni0E39
        ],
    },
    Case {
        name: "phinthu",
        text: "\u{0E01}\u{0E3A}", // กฺ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(75, 0, 9, 0, 0),   // uni0E3A
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(765, 0, 0, 0, 0),   // uni0E3A
        ],
    },
    Case {
        name: "sara_u_ek",
        text: "\u{0E01}\u{0E38}\u{0E48}", // กุ่
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(97, 0, 9, 0, 0),   // uni0E38
            g(42, 0, -2, 0, 0),  // uni0E48
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(767, 0, 0, 0, 0),   // uni0E38
            g(735, 0, -9, 0, 0),  // uni0E48
        ],
    },
    Case {
        name: "sara_u_tho",
        text: "\u{0E01}\u{0E38}\u{0E49}", // กุ้
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(97, 0, 9, 0, 0),   // uni0E38
            g(47, 0, -2, 0, 0),  // uni0E49
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(767, 0, 0, 0, 0),   // uni0E38
            g(738, 0, -10, 0, 0), // uni0E49
        ],
    },
    Case {
        name: "sara_uu_tri",
        text: "\u{0E01}\u{0E39}\u{0E4A}", // กู๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(103, 0, 9, 0, 0),  // uni0E39
            g(50, 0, -2, 0, 0),  // uni0E4A
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(769, 0, 0, 0, 0),   // uni0E39
            g(741, 0, -10, 0, 0), // uni0E4A
        ],
    },
    Case {
        name: "sara_uu_chattawa",
        text: "\u{0E01}\u{0E39}\u{0E4B}", // กู๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(103, 0, 9, 0, 0),  // uni0E39
            g(39, 0, -2, 0, 0),  // uni0E4B
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(769, 0, 0, 0, 0),   // uni0E39
            g(744, 0, -10, 0, 0), // uni0E4B
        ],
    },
    Case {
        name: "sara_am",
        text: "\u{0E01}\u{0E33}", // กำ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(59, 0, -2, 0, 0),  // uni0E4D
            g(86, 406, 0, 0, 0), // uni0E32
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(760, 0, -10, 0, 0), // uni0E4D
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "sara_am_ek",
        text: "\u{0E01}\u{0E48}\u{0E33}", // ก่ำ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(59, 0, -2, 0, 0),  // uni0E4D
            g(44, 0, -31, 0, 0), // uni0E48.small
            g(86, 406, 0, 0, 0), // uni0E32
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(761, 0, -10, 0, 0), // uni0E4D0E48
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "sara_am_tho",
        text: "\u{0E19}\u{0E49}\u{0E33}", // น้ำ
        noto: &[
            g(71, 613, 0, 0, 0), // uni0E19
            g(59, 0, 0, 0, 0),   // uni0E4D
            g(49, 0, -29, 0, 0), // uni0E49.small
            g(86, 406, 0, 0, 0), // uni0E32
        ],
        sarabun: &[
            g(462, 637, 0, 0, 0), // uni0E19
            g(762, 0, 0, 0, 0),   // uni0E4D0E49
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "sara_am_tri",
        text: "\u{0E01}\u{0E4A}\u{0E33}", // ก๊ำ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(59, 0, -2, 0, 0),  // uni0E4D
            g(52, 0, -31, 0, 0), // uni0E4A.small
            g(86, 406, 0, 0, 0), // uni0E32
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(763, 0, -10, 0, 0), // uni0E4D0E4A
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "sara_am_chattawa",
        text: "\u{0E01}\u{0E4B}\u{0E33}", // ก๋ำ
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(59, 0, -2, 0, 0),  // uni0E4D
            g(41, 0, -31, 0, 0), // uni0E4B.small
            g(86, 406, 0, 0, 0), // uni0E32
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(764, 0, -10, 0, 0), // uni0E4D0E4B
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "tall_po_sara_i",
        text: "\u{0E1B}\u{0E34}", // ปิ
        noto: &[
            g(80, 605, 0, 0, 0), // uni0E1B
            g(93, 0, 0, 0, 0),   // uni0E34.narrow
        ],
        sarabun: &[
            g(464, 655, 0, 0, 0), // uni0E1B
            g(753, 0, 0, 0, 0),   // uni0E34.narrow
        ],
    },
    Case {
        name: "tall_po_ek",
        text: "\u{0E1B}\u{0E48}", // ป่
        noto: &[
            g(80, 605, 0, 0, 0), // uni0E1B
            g(43, 0, 1, 0, 0),   // uni0E48.narrow
        ],
        sarabun: &[
            g(464, 655, 0, 0, 0), // uni0E1B
            g(737, 0, 0, 0, 0),   // uni0E48.narrow
        ],
    },
    Case {
        name: "tall_po_sara_ii_ek",
        text: "\u{0E1B}\u{0E35}\u{0E48}", // ปี่
        noto: &[
            g(80, 605, 0, 0, 0),  // uni0E1B
            g(95, 0, 0, 0, 0),    // uni0E35.narrow
            g(44, 0, -138, 0, 0), // uni0E48.small
        ],
        sarabun: &[
            g(464, 655, 0, 0, 0),  // uni0E1B
            g(755, 0, 0, 0, 0),    // uni0E35.narrow
            g(736, 0, -147, 0, 0), // uni0E48.small
        ],
    },
    Case {
        name: "tall_po_sara_u_ek",
        text: "\u{0E1B}\u{0E38}\u{0E48}", // ปุ่
        noto: &[
            g(80, 605, 0, 0, 0), // uni0E1B
            g(97, 0, -14, 0, 0), // uni0E38
            g(43, 0, 1, 0, 0),   // uni0E48.narrow
        ],
        sarabun: &[
            g(464, 655, 0, 0, 0), // uni0E1B
            g(767, 0, -10, 0, 0), // uni0E38
            g(737, 0, 0, 0, 0),   // uni0E48.narrow
        ],
    },
    Case {
        name: "tall_fo_fan_han_akat_ek",
        text: "\u{0E1D}\u{0E31}\u{0E48}", // ฝั่
        noto: &[
            g(15, 652, 0, 0, 0),   // uni0E1D
            g(46, 0, -22, 0, 0),   // uni0E31.narrow
            g(44, 0, -209, 40, 0), // uni0E48.small
        ],
        sarabun: &[
            g(466, 622, 0, 0, 0),   // uni0E1D
            g(734, 0, 0, 0, 0),     // uni0E31.narrow
            g(736, 0, -163, 32, 0), // uni0E48.small
        ],
    },
    Case {
        name: "tall_fo_fan_sara_uee_tho",
        text: "\u{0E1D}\u{0E37}\u{0E49}", // ฝื้
        noto: &[
            g(15, 652, 0, 0, 0),  // uni0E1D
            g(102, 0, -22, 0, 0), // uni0E37.narrow
            g(49, 0, -220, 0, 0), // uni0E49.small
        ],
        sarabun: &[
            g(466, 622, 0, 0, 0),  // uni0E1D
            g(759, 0, 0, 0, 0),    // uni0E37.narrow
            g(739, 0, -205, 0, 0), // uni0E49.small
        ],
    },
    Case {
        name: "tall_fo_fa_tho",
        text: "\u{0E1F}\u{0E49}", // ฟ้
        noto: &[
            g(16, 682, 0, 0, 0), // uni0E1F
            g(48, 0, 23, 1, 0),  // uni0E49.narrow
        ],
        sarabun: &[
            g(468, 720, 0, 0, 0), // uni0E1F
            g(740, 0, 0, 0, 0),   // uni0E49.narrow
        ],
    },
    Case {
        name: "tall_fo_fa_sara_ue",
        text: "\u{0E1F}\u{0E36}", // ฟึ
        noto: &[
            g(16, 682, 0, 0, 0), // uni0E1F
            g(100, 0, 22, 0, 0), // uni0E36.narrow
        ],
        sarabun: &[
            g(468, 720, 0, 0, 0), // uni0E1F
            g(757, 0, 0, 0, 0),   // uni0E36.narrow
        ],
    },
    Case {
        name: "tall_fo_fa_sara_am",
        text: "\u{0E1F}\u{0E49}\u{0E33}", // ฟ้ำ
        noto: &[
            g(16, 682, 0, 0, 0),  // uni0E1F
            g(60, 0, 23, 0, 0),   // uni0E4D.narrow
            g(49, 0, -182, 0, 0), // uni0E49.small
            g(86, 406, 0, 0, 0),  // uni0E32
        ],
        sarabun: &[
            g(468, 720, 0, 0, 0), // uni0E1F
            g(774, 0, 0, 0, 0),   // uni0E4D0E49.narrow
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "tall_lo_chula_ek",
        text: "\u{0E2C}\u{0E48}", // ฬ่
        noto: &[
            g(32, 649, 0, 0, 0), // uni0E2C.short
            g(42, 0, -8, 0, 0),  // uni0E48
        ],
        sarabun: &[
            g(484, 720, 0, 0, 0), // loChulathai.short
            g(735, 0, 1, 0, 0),   // uni0E48
        ],
    },
    Case {
        name: "tall_lo_chula_sara_i",
        text: "\u{0E2C}\u{0E34}", // ฬิ
        noto: &[
            g(32, 649, 0, 0, 0), // uni0E2C.short
            g(92, 0, -8, 0, 0),  // uni0E34
        ],
        sarabun: &[
            g(484, 720, 0, 0, 0), // loChulathai.short
            g(752, 0, 0, 0, 0),   // uni0E34
        ],
    },
    Case {
        name: "tall_lo_chula_sara_ii_tho",
        text: "\u{0E2C}\u{0E35}\u{0E49}", // ฬี้
        noto: &[
            g(32, 649, 0, 0, 0), // uni0E2C.short
            g(94, 0, -8, 0, 0),  // uni0E35
            g(49, 0, -8, 0, 0),  // uni0E49.small
        ],
        sarabun: &[
            g(484, 720, 0, 0, 0), // loChulathai.short
            g(754, 0, 0, 0, 0),   // uni0E35
            g(739, 0, -1, 0, 0),  // uni0E49.small
        ],
    },
    Case {
        name: "tall_po_thanthakhat",
        text: "\u{0E1B}\u{0E4C}", // ป์
        noto: &[
            g(80, 605, 0, 0, 0), // uni0E1B
            g(113, 0, 58, 0, 0), // uni0E4C.narrow
        ],
        sarabun: &[
            g(464, 655, 0, 0, 0), // uni0E1B
            g(748, 0, 0, 0, 0),   // uni0E4C.narrow
        ],
    },
    Case {
        name: "yo_ying_sara_u",
        text: "\u{0E0D}\u{0E38}", // ญุ
        noto: &[
            g(138, 891, 0, 0, 0), // uni0E0D.less
            g(97, 0, -10, 0, 0),  // uni0E38
        ],
        sarabun: &[
            g(447, 830, 0, 0, 0), // yoYingthai.less
            g(767, 0, -10, 0, 0), // uni0E38
        ],
    },
    Case {
        name: "yo_ying_sara_uu",
        text: "\u{0E0D}\u{0E39}", // ญู
        noto: &[
            g(138, 891, 0, 0, 0), // uni0E0D.less
            g(103, 0, -10, 0, 0), // uni0E39
        ],
        sarabun: &[
            g(447, 830, 0, 0, 0), // yoYingthai.less
            g(769, 0, -10, 0, 0), // uni0E39
        ],
    },
    Case {
        name: "tho_than_sara_u",
        text: "\u{0E10}\u{0E38}", // ฐุ
        noto: &[
            g(119, 547, 0, 0, 0), // uni0E10.less
            g(97, 0, -31, 0, 0),  // uni0E38
        ],
        sarabun: &[
            g(453, 539, 0, 0, 0), // thoThanthai.less
            g(767, 0, -14, 0, 0), // uni0E38
        ],
    },
    Case {
        name: "tho_than_sara_uu",
        text: "\u{0E10}\u{0E39}", // ฐู
        noto: &[
            g(119, 547, 0, 0, 0), // uni0E10.less
            g(103, 0, -31, 0, 0), // uni0E39
        ],
        sarabun: &[
            g(453, 539, 0, 0, 0), // thoThanthai.less
            g(769, 0, -14, 0, 0), // uni0E39
        ],
    },
    Case {
        name: "yo_ying_phinthu",
        text: "\u{0E0D}\u{0E3A}", // ญฺ
        noto: &[
            g(138, 891, 0, 0, 0), // uni0E0D.less
            g(75, 0, -10, 0, 0),  // uni0E3A
        ],
        sarabun: &[
            g(447, 830, 0, 0, 0), // yoYingthai.less
            g(765, 0, -10, 0, 0), // uni0E3A
        ],
    },
    Case {
        name: "do_chada_sara_u",
        text: "\u{0E0E}\u{0E38}", // ฎุ
        noto: &[
            g(11, 603, 0, 0, 0), // uni0E0E.short
            g(98, 0, 0, -1, 0),  // uni0E38.small
        ],
        sarabun: &[
            g(449, 612, 0, 0, 0), // doChadathai.short
            g(768, 0, 0, 0, 0),   // uni0E38.small
        ],
    },
    Case {
        name: "to_patak_sara_uu",
        text: "\u{0E0F}\u{0E39}", // ฏู
        noto: &[
            g(125, 603, 0, 0, 0), // uni0E0F.short
            g(104, 0, -1, -1, 0), // uni0E39.small
        ],
        sarabun: &[
            g(451, 612, 0, 0, 0), // toPatakthai.short
            g(770, 0, 0, 0, 0),   // uni0E39.small
        ],
    },
    Case {
        name: "yo_ying_plain",
        text: "\u{0E0D}", // ญ
        noto: &[
            g(137, 909, 0, 0, 0), // uni0E0D
        ],
        sarabun: &[
            g(446, 830, 0, 0, 0), // uni0E0D
        ],
    },
    Case {
        name: "tho_than_plain",
        text: "\u{0E10}", // ฐ
        noto: &[
            g(118, 547, 0, 0, 0), // uni0E10
        ],
        sarabun: &[
            g(452, 539, 0, 0, 0), // uni0E10
        ],
    },
    Case {
        name: "ru_lakkhangyao",
        text: "\u{0E24}\u{0E45}", // ฤๅ
        noto: &[
            g(84, 942, 0, 0, 0), // uni0E240E45
        ],
        sarabun: &[
            g(444, 880, 0, 0, 0), // uni0E240E45
        ],
    },
    Case {
        name: "lu_lakkhangyao",
        text: "\u{0E26}\u{0E45}", // ฦๅ
        noto: &[
            g(36, 943, 0, 0, 0), // uni0E260E45
        ],
        sarabun: &[
            g(445, 911, 0, 0, 0), // uni0E260E45
        ],
    },
    Case {
        name: "ru_sara_u",
        text: "\u{0E24}\u{0E38}", // ฤุ
        noto: &[
            g(83, 602, 0, 0, 0), // uni0E24.short
            g(98, 0, 0, -1, 0),  // uni0E38.small
        ],
        sarabun: &[
            g(474, 581, 0, 0, 0), // uni0E24.short
            g(768, 0, 0, -45, 0), // uni0E38.small
        ],
    },
    Case {
        name: "word_nam",
        text: "\u{0E19}\u{0E49}\u{0E33}", // น้ำ
        noto: &[
            g(71, 613, 0, 0, 0), // uni0E19
            g(59, 0, 0, 0, 0),   // uni0E4D
            g(49, 0, -29, 0, 0), // uni0E49.small
            g(86, 406, 0, 0, 0), // uni0E32
        ],
        sarabun: &[
            g(462, 637, 0, 0, 0), // uni0E19
            g(762, 0, 0, 0, 0),   // uni0E4D0E49
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "word_thi",
        text: "\u{0E17}\u{0E35}\u{0E48}", // ที่
        noto: &[
            g(117, 609, 0, 0, 0), // uni0E17
            g(94, 0, -3, 0, 0),   // uni0E35
            g(44, 0, -3, 0, 0),   // uni0E48.small
        ],
        sarabun: &[
            g(460, 657, 0, 0, 0), // uni0E17
            g(754, 0, -10, 0, 0), // uni0E35
            g(736, 0, -11, 0, 0), // uni0E48.small
        ],
    },
    Case {
        name: "word_pi",
        text: "\u{0E1B}\u{0E35}\u{0E48}", // ปี่
        noto: &[
            g(80, 605, 0, 0, 0),  // uni0E1B
            g(95, 0, 0, 0, 0),    // uni0E35.narrow
            g(44, 0, -138, 0, 0), // uni0E48.small
        ],
        sarabun: &[
            g(464, 655, 0, 0, 0),  // uni0E1B
            g(755, 0, 0, 0, 0),    // uni0E35.narrow
            g(736, 0, -147, 0, 0), // uni0E48.small
        ],
    },
    Case {
        name: "word_fa",
        text: "\u{0E1F}\u{0E49}\u{0E32}", // ฟ้า
        noto: &[
            g(16, 682, 0, 0, 0), // uni0E1F
            g(48, 0, 23, 1, 0),  // uni0E49.narrow
            g(86, 406, 0, 0, 6), // uni0E32
        ],
        sarabun: &[
            g(468, 720, 0, 0, 0), // uni0E1F
            g(740, 0, 0, 0, 0),   // uni0E49.narrow
            g(488, 485, 0, 0, 6), // uni0E32
        ],
    },
    Case {
        name: "word_fang",
        text: "\u{0E1D}\u{0E31}\u{0E48}\u{0E07}", // ฝั่ง
        noto: &[
            g(15, 652, 0, 0, 0),   // uni0E1D
            g(46, 0, -22, 0, 0),   // uni0E31.narrow
            g(44, 0, -209, 40, 0), // uni0E48.small
            g(58, 537, 0, 0, 9),   // uni0E07
        ],
        sarabun: &[
            g(466, 622, 0, 0, 0),   // uni0E1D
            g(734, 0, 0, 0, 0),     // uni0E31.narrow
            g(736, 0, -163, 32, 0), // uni0E48.small
            g(438, 454, 0, 0, 9),   // uni0E07
        ],
    },
    Case {
        name: "word_yipun",
        text: "\u{0E0D}\u{0E35}\u{0E48}\u{0E1B}\u{0E38}\u{0E48}\u{0E19}", // ญี่ปุ่น
        noto: &[
            g(137, 909, 0, 0, 0), // uni0E0D
            g(94, 0, 0, 0, 0),    // uni0E35
            g(44, 0, 0, 0, 0),    // uni0E48.small
            g(80, 605, 0, 0, 9),  // uni0E1B
            g(97, 0, -14, 0, 9),  // uni0E38
            g(43, 0, 1, 0, 9),    // uni0E48.narrow
            g(71, 613, 0, 0, 18), // uni0E19
        ],
        sarabun: &[
            g(446, 830, 0, 0, 0),  // uni0E0D
            g(754, 0, 0, 0, 0),    // uni0E35
            g(736, 0, -1, 0, 0),   // uni0E48.small
            g(464, 655, 0, 0, 9),  // uni0E1B
            g(767, 0, -10, 0, 9),  // uni0E38
            g(737, 0, 0, 0, 9),    // uni0E48.narrow
            g(462, 637, 0, 0, 18), // uni0E19
        ],
    },
    Case {
        name: "word_kung",
        text: "\u{0E01}\u{0E38}\u{0E49}\u{0E07}", // กุ้ง
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(97, 0, 9, 0, 0),   // uni0E38
            g(47, 0, -2, 0, 0),  // uni0E49
            g(58, 537, 0, 0, 9), // uni0E07
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(767, 0, 0, 0, 0),   // uni0E38
            g(738, 0, -10, 0, 0), // uni0E49
            g(438, 454, 0, 0, 9), // uni0E07
        ],
    },
    Case {
        name: "word_kep",
        text: "\u{0E40}\u{0E01}\u{0E47}\u{0E1A}", // เก็บ
        noto: &[
            g(91, 295, 0, 0, 0), // uni0E40
            g(29, 600, 0, 0, 3), // uni0E01
            g(53, 0, -2, 0, 3),  // uni0E47
            g(5, 604, 0, 0, 9),  // uni0E1A
        ],
        sarabun: &[
            g(490, 310, 0, 0, 0), // uni0E40
            g(432, 576, 0, 0, 3), // uni0E01
            g(749, 0, -10, 0, 3), // uni0E47
            g(463, 645, 0, 0, 9), // uni0E1A
        ],
    },
    Case {
        name: "word_sin",
        text: "\u{0E28}\u{0E34}\u{0E25}\u{0E1B}\u{0E4C}", // ศิลป์
        noto: &[
            g(108, 628, 0, 0, 0), // uni0E28
            g(92, 0, -11, 0, 0),  // uni0E34
            g(33, 571, 0, 0, 6),  // uni0E25
            g(80, 605, 0, 0, 9),  // uni0E1B
            g(113, 0, 58, 0, 9),  // uni0E4C.narrow
        ],
        sarabun: &[
            g(479, 602, 0, 0, 0), // uni0E28
            g(752, 0, 0, 0, 0),   // uni0E34
            g(475, 580, 0, 0, 6), // uni0E25
            g(464, 655, 0, 0, 9), // uni0E1B
            g(748, 0, 0, 0, 9),   // uni0E4C.narrow
        ],
    },
    Case {
        name: "word_kham",
        text: "\u{0E04}\u{0E33}", // คำ
        noto: &[
            g(26, 614, 0, 0, 0), // uni0E04
            g(59, 0, -3, 0, 0),  // uni0E4D
            g(86, 406, 0, 0, 0), // uni0E32
        ],
        sarabun: &[
            g(435, 603, 0, 0, 0), // uni0E04
            g(760, 0, -10, 0, 0), // uni0E4D
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "word_tham",
        text: "\u{0E17}\u{0E33}", // ทำ
        noto: &[
            g(117, 609, 0, 0, 0), // uni0E17
            g(59, 0, -3, 0, 0),   // uni0E4D
            g(86, 406, 0, 0, 0),  // uni0E32
        ],
        sarabun: &[
            g(460, 657, 0, 0, 0), // uni0E17
            g(760, 0, -10, 0, 0), // uni0E4D
            g(488, 485, 0, 0, 0), // uni0E32
        ],
    },
    Case {
        name: "word_khwam",
        text: "\u{0E04}\u{0E27}\u{0E32}\u{0E21}", // ความ
        noto: &[
            g(26, 614, 0, 0, 0),  // uni0E04
            g(134, 492, 0, 0, 3), // uni0E27
            g(86, 406, 0, 0, 6),  // uni0E32
            g(56, 614, 0, 0, 9),  // uni0E21
        ],
        sarabun: &[
            g(435, 603, 0, 0, 0), // uni0E04
            g(478, 512, 0, 0, 3), // uni0E27
            g(488, 485, 0, 0, 6), // uni0E32
            g(470, 614, 0, 0, 9), // uni0E21
        ],
    },
    Case {
        name: "word_phu",
        text: "\u{0E1C}\u{0E39}\u{0E49}", // ผู้
        noto: &[
            g(78, 648, 0, 0, 0), // uni0E1C
            g(103, 0, 1, 0, 0),  // uni0E39
            g(47, 0, 1, 0, 0),   // uni0E49
        ],
        sarabun: &[
            g(465, 622, 0, 0, 0), // uni0E1C
            g(769, 0, 0, 0, 0),   // uni0E39
            g(738, 0, 0, 0, 0),   // uni0E49
        ],
    },
    Case {
        name: "word_maitri",
        text: "\u{0E42}\u{0E15}\u{0E4A}\u{0E30}", // โต๊ะ
        noto: &[
            g(96, 298, 0, 0, 0),  // uni0E42
            g(126, 636, 0, 0, 3), // uni0E15
            g(50, 0, -4, 0, 3),   // uni0E4A
            g(85, 338, 0, 0, 9),  // uni0E30
        ],
        sarabun: &[
            g(492, 379, 0, 0, 0), // uni0E42
            g(458, 607, 0, 0, 3), // uni0E15
            g(741, 0, -10, 0, 3), // uni0E4A
            g(487, 534, 0, 0, 9), // uni0E30
        ],
    },
    Case {
        name: "word_yamakkan",
        text: "\u{0E01}\u{0E4E}", // ก๎
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(135, 0, -2, 0, 0), // uni0E4E
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(751, 0, -10, 0, 0), // uni0E4E
        ],
    },
    Case {
        name: "word_thai",
        text: "\u{0E20}\u{0E32}\u{0E29}\u{0E32}\u{0E44}\u{0E17}\u{0E22}", // ภาษาไทย
        noto: &[
            g(79, 603, 0, 0, 0),   // uni0E20
            g(86, 406, 0, 0, 3),   // uni0E32
            g(107, 640, 0, 0, 6),  // uni0E29
            g(86, 406, 0, 0, 9),   // uni0E32
            g(88, 304, 0, 0, 12),  // uni0E44
            g(117, 609, 0, 0, 15), // uni0E17
            g(136, 594, 0, 0, 18), // uni0E22
        ],
        sarabun: &[
            g(469, 616, 0, 0, 0),  // uni0E20
            g(488, 485, 0, 0, 3),  // uni0E32
            g(480, 677, 0, 0, 6),  // uni0E29
            g(488, 485, 0, 0, 9),  // uni0E32
            g(494, 390, 0, 0, 12), // uni0E44
            g(460, 657, 0, 0, 15), // uni0E17
            g(471, 572, 0, 0, 18), // uni0E22
        ],
    },
    Case {
        name: "word_rup",
        text: "\u{0E23}\u{0E39}\u{0E1B}", // รูป
        noto: &[
            g(81, 488, 0, 0, 0), // uni0E23
            g(103, 0, 0, 0, 0),  // uni0E39
            g(80, 605, 0, 0, 6), // uni0E1B
        ],
        sarabun: &[
            g(472, 484, 0, 0, 0), // uni0E23
            g(769, 0, -27, 0, 0), // uni0E39
            g(464, 655, 0, 0, 6), // uni0E1B
        ],
    },
    Case {
        name: "tall_po_sara_uu_ek",
        text: "\u{0E1B}\u{0E39}\u{0E48}", // ปู่
        noto: &[
            g(80, 605, 0, 0, 0),  // uni0E1B
            g(103, 0, -14, 0, 0), // uni0E39
            g(43, 0, 1, 0, 0),    // uni0E48.narrow
        ],
        sarabun: &[
            g(464, 655, 0, 0, 0), // uni0E1B
            g(769, 0, -10, 0, 0), // uni0E39
            g(737, 0, 0, 0, 0),   // uni0E48.narrow
        ],
    },
    Case {
        name: "tone_tri_sara_u",
        text: "\u{0E01}\u{0E38}\u{0E4A}", // กุ๊
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(97, 0, 9, 0, 0),   // uni0E38
            g(50, 0, -2, 0, 0),  // uni0E4A
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(767, 0, 0, 0, 0),   // uni0E38
            g(741, 0, -10, 0, 0), // uni0E4A
        ],
    },
    Case {
        name: "tone_chattawa_sara_u",
        text: "\u{0E01}\u{0E38}\u{0E4B}", // กุ๋
        noto: &[
            g(29, 600, 0, 0, 0), // uni0E01
            g(97, 0, 9, 0, 0),   // uni0E38
            g(39, 0, -2, 0, 0),  // uni0E4B
        ],
        sarabun: &[
            g(432, 576, 0, 0, 0), // uni0E01
            g(767, 0, 0, 0, 0),   // uni0E38
            g(744, 0, -10, 0, 0), // uni0E4B
        ],
    },
];
