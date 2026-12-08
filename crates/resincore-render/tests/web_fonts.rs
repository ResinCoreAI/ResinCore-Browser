//! `@font-face` web fonts through the real pipeline (ADR 0027): which faces are requested,
//! URL resolution against the style sheet, source fallback, and a local WOFF2 fixture
//! (Lexend Zetta, latin subset) that changes glyph widths against the fallback font.

use resincore_ipc::renderer::ResourceError;
use resincore_ipc::types::{ReqId, ResourceKind};
use resincore_layout::FragmentKind;
use resincore_render::{LoadOptions, Page, PageOutput, ResourceLoader, Viewport};
use resincore_text::font::test_fonts;

const DOC_URL: &str = "file:///site/index.html";

fn zetta() -> Vec<u8> {
    std::fs::read(test_fonts::test_font_path("LexendZetta-latin.woff2")).expect("fixture")
}

struct Sheets(&'static [(&'static str, &'static str)]);

impl ResourceLoader for Sheets {
    fn stylesheet(&self, href: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(h, _)| *h == href)
            .map(|(_, css)| (*css).to_owned())
    }
}

fn page(html: &str, sheets: &'static [(&'static str, &'static str)]) -> Page {
    let doc = resincore_html::parse_str(html, &Default::default()).document;
    let opts = LoadOptions {
        loader: &Sheets(sheets),
        ..LoadOptions::default()
    };
    let mut p = Page::from_document_with(doc, Viewport::new(800, 600), &opts);
    p.set_image_base_url(DOC_URL);
    p
}

/// Font requests among `out`.
fn font_requests(out: &[PageOutput]) -> Vec<(ReqId, String)> {
    out.iter()
        .filter_map(|o| match o {
            PageOutput::RequestResource { req, url, kind } if *kind == ResourceKind::Font => {
                Some((*req, url.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Total advance (1/64 px) and font ids of the page's text.
fn text_width(p: &Page) -> (i64, Vec<u32>) {
    let mut w = 0i64;
    let mut fonts = Vec::new();
    for f in &p.fragments().fragments {
        if let FragmentKind::Text { run, font, .. } = &f.kind {
            w += run.advances.iter().map(|&a| i64::from(a)).sum::<i64>();
            if !fonts.contains(&font.0) {
                fonts.push(font.0);
            }
        }
    }
    (w, fonts)
}

const ZETTA_PAGE: &str = "<style>@font-face { font-family: 'Zetta'; \
     src: url(fonts/zetta.woff2) format('woff2'); font-weight: 100 900; font-display: swap }\
     p { font: 40px Zetta, sans-serif }</style><p>Mammoth Minimum</p>";

#[test]
fn woff2_face_changes_glyph_widths() {
    let mut p = page(ZETTA_PAGE, &[]);
    let (before, fonts_before) = text_width(&p);
    assert!(before > 0);
    let reqs = font_requests(&p.pending_resources());
    assert_eq!(
        reqs.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(),
        ["file:///site/fonts/zetta.woff2"]
    );
    // Each request is handed out once.
    assert!(font_requests(&p.pending_resources()).is_empty());
    let out = p.resource_arrived(reqs[0].0, Ok(&zetta()));
    assert!(out.iter().any(|o| matches!(o, PageOutput::Redraw(_))));
    assert_eq!(p.web_fonts().loaded(), 1);
    assert!(p.web_fonts().bytes() > 0);
    let (after, fonts_after) = text_width(&p);
    assert_ne!(fonts_before, fonts_after, "text uses the web font");
    // Lexend Zetta is a very wide face: the same text grows by more than a third.
    assert!(
        after * 3 > before * 4,
        "width {before} -> {after} (1/64 px)"
    );
    // A duplicate answer changes nothing.
    assert!(p.resource_arrived(reqs[0].0, Ok(&zetta())).is_empty());
    // The page still paints.
    let list = p.display_list(0, 0);
    assert!(!list.items.is_empty());
}

#[test]
fn failed_source_moves_to_the_next() {
    let mut p = page(
        "<style>@font-face { font-family: Zetta; src: local(Lexend Zetta), \
         url(missing.woff2) format('woff2'), url(bad.svg) format('svg'), \
         url(zetta.woff2) }\
         p { font-family: Zetta }</style><p>Hello</p>",
        &[],
    );
    let reqs = font_requests(&p.pending_resources());
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, "file:///site/missing.woff2");
    let next = font_requests(&p.resource_arrived(reqs[0].0, Err(ResourceError::Network)));
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].1, "file:///site/zetta.woff2");
    // Bytes that are not a font fail the last source: the fallback stays.
    let (before, _) = text_width(&p);
    assert!(p.resource_arrived(next[0].0, Ok(b"not a font")).is_empty());
    assert_eq!(p.web_fonts().loaded(), 0);
    assert_eq!(p.web_fonts().outstanding(), 0);
    assert_eq!(text_width(&p).0, before);
}

#[test]
fn urls_resolve_against_the_style_sheet() {
    let mut p = page(
        "<link rel=stylesheet href=css/site.css><p>Text</p>",
        &[(
            "css/site.css",
            "@font-face { font-family: A; src: url(../fonts/a.woff2) format('woff2') }\
             p { font-family: A }",
        )],
    );
    let reqs = font_requests(&p.pending_resources());
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, "file:///site/fonts/a.woff2");
}

#[test]
fn only_needed_faces_are_requested() {
    let mut p = page(
        "<style>\
         @font-face { font-family: F; src: url(latin-400.woff2); unicode-range: U+0000-00FF }\
         @font-face { font-family: F; src: url(latin-700.woff2); font-weight: 700; \
                      unicode-range: U+0000-00FF }\
         @font-face { font-family: F; src: url(thai-400.woff2); unicode-range: U+0E00-0E7F }\
         @font-face { font-family: Unused; src: url(unused.woff2) }\
         @font-face { font-family: F; src: url(italic.woff2); font-style: italic }\
         p { font-family: F, sans-serif } b { font-weight: 700 }\
         </style><p>Plain <b>bold</b></p><div style='font-family: Unused; display: none'></div>",
        &[],
    );
    let mut urls: Vec<String> = font_requests(&p.pending_resources())
        .into_iter()
        .map(|r| r.1)
        .collect();
    urls.sort();
    assert_eq!(
        urls,
        [
            "file:///site/latin-400.woff2",
            "file:///site/latin-700.woff2"
        ]
    );
}

#[test]
fn pages_without_font_faces_request_no_fonts() {
    let mut p = page("<p style='font-family: Missing'>x</p>", &[]);
    assert!(font_requests(&p.pending_resources()).is_empty());
    assert_eq!(p.web_fonts().face_count(), 0);
}
