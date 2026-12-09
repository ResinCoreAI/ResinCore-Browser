//! `prefers-color-scheme` follows the preference the engine is given, and the root's
//! `color-scheme` picks the default text colour.

use resincore_css::{
    ColorScheme, ColorSchemes, CssLimits, Origin, Rgba, StyleEngine, Viewport, parse_stylesheet,
};
use resincore_dom::{Document, NodeId};
use resincore_html::{ParseOptions, parse_str};

fn setup(css: &str, html: &str) -> (Document, StyleEngine) {
    let d = parse_str(html, &ParseOptions::default()).document;
    let mut engine = StyleEngine::new(Viewport::from_px(1000, 500));
    let (sheet, _) = parse_stylesheet(css, Origin::Author, &CssLimits::default());
    engine.add_sheet(sheet);
    (d, engine)
}

fn by_id(d: &Document, id: &str) -> NodeId {
    let root = d.get(d.root()).expect("root");
    root.descendants()
        .find(|n| n.is_element() && n.attr(resincore_common::atoms::ID) == Some(id))
        .expect("element")
        .id()
}

const RED: Rgba = Rgba::new(255, 0, 0, 255);
const GREEN: Rgba = Rgba::new(0, 128, 0, 255);

#[test]
fn media_query_follows_the_preference() {
    let css = "#a { color: red }
        @media (prefers-color-scheme: dark) { #a { color: green } }";
    let (d, mut engine) = setup(css, "<!DOCTYPE html><p id=a>x");
    assert_eq!(engine.color_scheme(), ColorScheme::Light);
    let s = engine.style_document(&d);
    assert_eq!(s.get(by_id(&d, "a")).unwrap().color, RED);
    engine.set_color_scheme(ColorScheme::Dark);
    assert_eq!(engine.media_prefs().color_scheme, ColorScheme::Dark);
    let s = engine.style_document(&d);
    assert_eq!(s.get(by_id(&d, "a")).unwrap().color, GREEN);
    engine.set_color_scheme(ColorScheme::Light);
    let s = engine.style_document(&d);
    assert_eq!(s.get(by_id(&d, "a")).unwrap().color, RED);
}

#[test]
fn color_scheme_property_parses_and_inherits() {
    let css = "#a { color-scheme: light dark } #b { color-scheme: only dark }
        #c { color-scheme: normal } #d { color-scheme: dark foo }
        #e { color-scheme: only } #f { color-scheme: light only dark }";
    let html = "<!DOCTYPE html><div id=a><p id=a1>x</p></div><p id=b><p id=c><p id=d>\
        <p id=e><p id=f>";
    let (d, mut engine) = setup(css, html);
    let s = engine.style_document(&d);
    let cs = |id: &str| s.get(by_id(&d, id)).unwrap().color_scheme;
    let both = ColorSchemes {
        light: true,
        dark: true,
        only: false,
    };
    assert_eq!(cs("a"), both);
    // Inherited.
    assert_eq!(cs("a1"), both);
    assert_eq!(
        cs("b"),
        ColorSchemes {
            light: false,
            dark: true,
            only: true,
        }
    );
    assert_eq!(cs("c"), ColorSchemes::default());
    // Unknown names are allowed and ignored.
    assert!(cs("d").dark && !cs("d").light);
    // Invalid values are dropped.
    assert_eq!(cs("e"), ColorSchemes::default());
    assert_eq!(cs("f"), ColorSchemes::default());
    // Used scheme.
    assert_eq!(both.used(ColorScheme::Dark), ColorScheme::Dark);
    assert_eq!(both.used(ColorScheme::Light), ColorScheme::Light);
    assert_eq!(cs("b").used(ColorScheme::Light), ColorScheme::Dark);
    assert_eq!(cs("c").used(ColorScheme::Dark), ColorScheme::Light);
}

#[test]
fn dark_root_scheme_makes_default_text_light() {
    let html = "<!DOCTYPE html><p id=a>x<p id=b>y";
    let css = ":root { color-scheme: light dark } #b { color: red }";
    let (d, mut engine) = setup(css, html);
    let s = engine.style_document(&d);
    assert_eq!(s.get(by_id(&d, "a")).unwrap().color, Rgba::BLACK);
    engine.set_color_scheme(ColorScheme::Dark);
    let s = engine.style_document(&d);
    assert_eq!(s.get(by_id(&d, "a")).unwrap().color, Rgba::WHITE);
    // An author colour still wins.
    assert_eq!(s.get(by_id(&d, "b")).unwrap().color, RED);
    // Without `color-scheme` the page stays light whatever the preference.
    let (d, mut engine) = setup("", html);
    engine.set_color_scheme(ColorScheme::Dark);
    let s = engine.style_document(&d);
    assert_eq!(s.get(by_id(&d, "a")).unwrap().color, Rgba::BLACK);
    // `only dark` is dark for a light preference too.
    let (d, mut engine) = setup(":root { color-scheme: only dark }", html);
    let s = engine.style_document(&d);
    assert_eq!(s.get(by_id(&d, "a")).unwrap().color, Rgba::WHITE);
}
