//! `prefers-color-scheme` and the root's `color-scheme` through the real pipeline: the
//! preference passed to the page decides which rules match, and a dark root scheme gives a
//! dark canvas and light default text.

use resincore_gfx::Rgba;
use resincore_render::{
    CANVAS_BACKGROUND, ColorScheme, DARK_CANVAS_BACKGROUND, LoadOptions, Page, Viewport,
};

fn page(html: &str, scheme: ColorScheme) -> Page {
    let doc = resincore_html::parse_str(html, &Default::default()).document;
    let opts = LoadOptions {
        color_scheme: scheme,
        ..LoadOptions::default()
    };
    Page::from_document_with(doc, Viewport::new(200, 100), &opts)
}

fn pixel(p: &mut Page, x: u32, y: u32) -> Rgba {
    let c = p.render_viewport(0, 200, 100);
    let v = c.pixels[(y * c.width + x) as usize];
    Rgba::new((v >> 16) as u8, (v >> 8) as u8, v as u8, 255)
}

const MEDIA: &str = "<style>body { margin: 0; background: #fff }
    @media (prefers-color-scheme: dark) { body { background: #102030 } }</style><p>x";

#[test]
fn media_query_follows_the_preference_and_its_changes() {
    let mut p = page(MEDIA, ColorScheme::Light);
    assert_eq!(p.color_scheme(), ColorScheme::Light);
    assert_eq!(p.canvas_background(), Rgba::WHITE);
    p.set_color_scheme(ColorScheme::Dark);
    assert_eq!(p.color_scheme(), ColorScheme::Dark);
    assert_eq!(p.canvas_background(), Rgba::new(0x10, 0x20, 0x30, 255));
    assert_eq!(pixel(&mut p, 150, 90), Rgba::new(0x10, 0x20, 0x30, 255));
    p.set_color_scheme(ColorScheme::Light);
    assert_eq!(p.canvas_background(), Rgba::WHITE);
    // Given at load.
    let p = page(MEDIA, ColorScheme::Dark);
    assert_eq!(p.canvas_background(), Rgba::new(0x10, 0x20, 0x30, 255));
}

#[test]
fn root_color_scheme_sets_canvas_and_text_defaults() {
    let html = "<style>:root { color-scheme: light dark }</style><p id=t>x";
    let light = page(html, ColorScheme::Light);
    assert_eq!(light.used_color_scheme(), ColorScheme::Light);
    assert_eq!(light.canvas_background(), CANVAS_BACKGROUND);
    let dark = page(html, ColorScheme::Dark);
    assert_eq!(dark.used_color_scheme(), ColorScheme::Dark);
    assert_eq!(dark.canvas_background(), DARK_CANVAS_BACKGROUND);
    let root = dark.document().get(dark.document().root()).unwrap();
    let t = root
        .descendants()
        .find(|n| n.attr(resincore_common::atoms::ID) == Some("t"))
        .unwrap();
    let c = dark.styles().get(t.id()).unwrap().color;
    assert_eq!((c.r, c.g, c.b), (255, 255, 255));
    // A page without `color-scheme` stays light for a dark preference.
    let plain = page("<p>x", ColorScheme::Dark);
    assert_eq!(plain.used_color_scheme(), ColorScheme::Light);
    assert_eq!(plain.canvas_background(), CANVAS_BACKGROUND);
    // A translucent root background is composited over the dark canvas.
    let p = page(
        "<style>:root { color-scheme: dark; background: rgba(255, 255, 255, 0.5) }</style>",
        ColorScheme::Light,
    );
    let bg = p.canvas_background();
    assert!(bg.r > 0x80 && bg.r < 0xa0, "{bg:?}");
}
