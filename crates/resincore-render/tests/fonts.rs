//! Phase-3 WP-FT: `font-family` selection over the embedded fonts and the Ahem test font,
//! synthetic bold/italic, and `text-decoration-color`, through the real pipeline.

use std::sync::Arc;

use resincore_gfx::{Canvas, DisplayList, GlyphInstance, Item, Rasterizer, Rect, Rgba};
use resincore_layout::FragmentKind;
use resincore_paint::FontId as PaintFontId;
use resincore_render::{FontGlyphs, LoadOptions, Page, Viewport, embedded_fonts};
use resincore_text::font::test_fonts;
use resincore_text::{FontId, FontSet};

/// Ids in `test_fonts::with_ahem()`: Noto Sans, Noto Sans Thai, Ahem.
const NOTO: u32 = 0;
const NOTO_THAI: u32 = 1;
const AHEM: u32 = 2;

fn ahem_set() -> Arc<FontSet> {
    Arc::new(test_fonts::with_ahem().expect("vendored Ahem.ttf"))
}

fn page_with(html: &str, fonts: Arc<FontSet>, w: u32, h: u32) -> Page {
    let doc = resincore_html::parse_str(html, &Default::default()).document;
    let opts = LoadOptions {
        fonts,
        ..LoadOptions::default()
    };
    Page::from_document_with(doc, Viewport::new(w, h), &opts)
}

/// `(font id, glyph count)` of every text fragment, in fragment order.
fn text_fonts(page: &Page) -> Vec<(u32, usize)> {
    page.fragments()
        .fragments
        .iter()
        .filter_map(|f| match &f.kind {
            FragmentKind::Text { font, run, .. } => Some((font.0, run.glyphs.len())),
            _ => None,
        })
        .collect()
}

fn px(c: &Canvas, x: u32, y: u32) -> u32 {
    c.pixels[(y * c.width + x) as usize]
}

const BLACK: u32 = 0xFF00_0000;
const WHITE: u32 = 0xFFFF_FFFF;

#[test]
fn ahem_renders_exact_squares() {
    let mut page = page_with(
        "<body style='margin:0'><div style='font: 20px/1 Ahem; color: black'>XX X</div>",
        ahem_set(),
        100,
        30,
    );
    assert_eq!(text_fonts(&page), vec![(AHEM, 4)]);
    let c = page.render_viewport(0, 100, 30);
    for y in 0..30 {
        for x in 0..100 {
            // Two squares at 0..40, a space at 40..60, a square at 60..80, one line 20 px tall.
            let ink = y < 20 && (x < 40 || (60..80).contains(&x));
            let want = if ink { BLACK } else { WHITE };
            assert_eq!(px(&c, x, y), want, "pixel ({x}, {y})");
        }
    }
}

#[test]
fn family_list_is_walked_in_order() {
    let fonts = ahem_set();
    let first = |list: &str| {
        let html = format!("<div style=\"font-family: {list}\">X</div>");
        text_fonts(&page_with(&html, fonts.clone(), 200, 50))[0].0
    };
    assert_eq!(first("Missing, 'Also Missing', Ahem, serif"), AHEM);
    assert_eq!(first("'AHEM'"), AHEM);
    assert_eq!(first("sans-serif, Ahem"), NOTO);
    assert_eq!(first("Missing"), NOTO);
    assert_eq!(first("'Noto Sans Thai', Ahem"), AHEM); // no 'X' in the Thai face
    // Without Ahem registered (the default embedded set) the name matches nothing.
    let html = "<div style='font-family: Ahem'>X</div>";
    assert_eq!(
        text_fonts(&page_with(html, embedded_fonts(), 200, 50))[0].0,
        NOTO
    );
}

#[test]
fn per_character_fallback_from_ahem() {
    // Thai is not in Ahem: it falls back to the embedded Thai face; Latin stays in Ahem.
    let page = page_with(
        "<div style='font: 20px Ahem'>Xกข</div>",
        ahem_set(),
        200,
        50,
    );
    assert_eq!(text_fonts(&page), vec![(AHEM, 1), (NOTO_THAI, 2)]);
}

#[test]
fn generic_families_map_to_the_embedded_faces() {
    let render = |family: &str| {
        let html = format!(
            "<body style='margin:4px'><p style=\"font: 18px {family}\">Hello, ภาษาไทย 123</p>"
        );
        page_with(&html, ahem_set(), 300, 60)
            .render_viewport(0, 300, 60)
            .pixels
    };
    let sans = render("sans-serif");
    for g in [
        "serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "ui-monospace",
        "math",
        "Unknown, serif",
    ] {
        assert!(render(g) == sans, "{g} differs from sans-serif");
    }
    assert!(render("Ahem") != sans);
}

#[test]
fn bold_and_italic_select_synthetic_faces() {
    // One case per paragraph, all at the same depth (fragments are stored breadth-first).
    let page = page_with(
        "<p><span>a</span></p><p><b>b</b></p><p><i>c</i></p>\
         <p style='font-weight: bold'><i>d</i></p><p><span style='font-weight:500'>e</span></p>\
         <p><span style='font-weight:600'>ก</span></p><p><em style='font-style:oblique'>f</em></p>",
        embedded_fonts(),
        400,
        400,
    );
    let ids: Vec<FontId> = text_fonts(&page).iter().map(|&(f, _)| FontId(f)).collect();
    let noto = FontId(NOTO);
    assert_eq!(
        ids,
        vec![
            noto,
            noto.with_synthesis(true, false),
            noto.with_synthesis(false, true),
            noto.with_synthesis(true, true),
            noto,
            FontId(NOTO_THAI).with_synthesis(true, false),
            noto.with_synthesis(false, true),
        ]
    );
}

#[test]
fn synthesis_keeps_layout_and_changes_only_ink() {
    // Advances are unchanged, so bold/italic text lays out exactly like regular text.
    let geometry = |style: &str| {
        let html = format!("<p style='{style}'>Synthetic ตัวหนา and italic</p>");
        let page = page_with(&html, embedded_fonts(), 400, 80);
        page.fragments()
            .fragments
            .iter()
            .filter_map(|f| match &f.kind {
                FragmentKind::Text { run, origin, .. } => {
                    Some((origin.x, origin.y, run.advances.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let regular = geometry("");
    assert_eq!(geometry("font-weight: bold"), regular);
    assert_eq!(geometry("font-style: italic"), regular);
    assert_eq!(geometry("font-weight: 900; font-style: italic"), regular);
}

/// FNV-1a 64 of the canvas pixels.
fn hash(c: &Canvas) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in c.pixels.iter().flat_map(|p| p.to_le_bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Glyphs of the embedded faces drawn regular, bold, italic and bold-italic, at two sizes and
/// non-zero subpixel offsets, hashed. Integer synthesis: the same hashes on every OS and
/// profile (pinned on Windows x86_64, debug and release; CI runs Linux and macOS).
#[test]
fn synthetic_glyph_masks_have_fixed_hashes() {
    let set = embedded_fonts();
    let noto = set.get(FontId(NOTO)).unwrap();
    let thai = set.get(FontId(NOTO_THAI)).unwrap();
    // Latin 'A', 'g', 'o' and Thai ก with a mark (U+0E34 sara i) and ป (tall ascender).
    let latin: Vec<u16> = "Ago"
        .chars()
        .map(|c| noto.glyph_index(c).unwrap())
        .collect();
    let thai_g: Vec<u16> = "กิป".chars().map(|c| thai.glyph_index(c).unwrap()).collect();
    let mut got = Vec::new();
    for (size, sub_x) in [(16.0f32, 16), (37.0, 43)] {
        for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut list = DisplayList::default();
            let size_64 = (size * 64.0) as i32;
            for (row, (face, glyphs)) in [(NOTO, &latin), (NOTO_THAI, &thai_g)].iter().enumerate() {
                let start = list.glyphs.len() as u32;
                for (i, &g) in glyphs.iter().enumerate() {
                    list.glyphs.push(GlyphInstance {
                        glyph: g,
                        x: 64 * 4 + sub_x + i as i32 * size_64,
                        y: (row as i32 + 1) * size_64 * 3 / 2,
                    });
                }
                let end = list.glyphs.len() as u32;
                let id = FontId(*face).with_synthesis(bold, italic);
                list.items.push(Item::Glyphs {
                    font: PaintFontId(id.0),
                    size_px: size,
                    color: Rgba::new(0, 0, 0, 255),
                    range: start..end,
                });
            }
            let mut canvas = Canvas::new(200, 130).unwrap();
            canvas.fill(Rgba::new(255, 255, 255, 255));
            Rasterizer::new().raster(
                &list,
                &FontGlyphs(&set),
                &mut canvas,
                Rect::from_px(0, 0, 200, 130),
            );
            got.push(hash(&canvas));
        }
    }
    // Every variant differs from the others at the same size.
    for pair in got.chunks(4) {
        for i in 0..4 {
            for j in i + 1..4 {
                assert_ne!(pair[i], pair[j]);
            }
        }
    }
    assert_eq!(got, EXPECTED_GLYPH_HASHES, "{got:#018x?}");
}

const EXPECTED_GLYPH_HASHES: [u64; 8] = [
    0xb6b1_7097_747e_357a,
    0xc263_5c43_a38a_5e59,
    0x54d9_cf70_2d47_82d4,
    0x88d0_904c_6c66_cda0,
    0xb6e9_3252_bc6d_a97a,
    0x81a6_a05f_98be_4fc9,
    0xef0a_0db6_187a_11d9,
    0xdaca_eac0_75cb_ee6b,
];

#[test]
fn decoration_uses_text_decoration_color() {
    let render = |inner: &str| {
        let html = format!(
            "<body style='margin:0'><div style='font: 40px/80px sans-serif; color: black; \
             text-decoration: underline; {inner}'>xxxx <span style='color: blue'>xxxx</span>\
             </div>"
        );
        page_with(&html, embedded_fonts(), 400, 80).render_viewport(0, 400, 80)
    };
    let count = |c: &Canvas, want: u32| c.pixels.iter().filter(|&&p| p == want).count();
    const RED: u32 = 0xFFFF_0000;
    const BLUE: u32 = 0xFF00_00FF;
    // Explicit colour: the underline is red under both the black and the blue text.
    let c = render("text-decoration-color: rgb(255, 0, 0)");
    let red_rows: Vec<u32> = (0..80)
        .filter(|&y| (0..c.width).filter(|&x| px(&c, x, y) == RED).count() > 150)
        .collect();
    assert!(!red_rows.is_empty(), "no red underline");
    assert!(count(&c, BLUE) > 0, "blue text still drawn");
    // Default (`currentcolor` of the decorating box): black under the blue span too, so the
    // underline rows have no blue.
    let c = render("");
    for &y in &red_rows {
        assert_eq!(
            (0..c.width).filter(|&x| px(&c, x, y) == BLUE).count(),
            0,
            "row {y}"
        );
        assert!((0..c.width).filter(|&x| px(&c, x, y) == BLACK).count() > 150);
    }
}
