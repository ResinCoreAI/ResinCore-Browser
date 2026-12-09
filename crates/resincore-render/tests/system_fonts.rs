//! Platform fallback fonts through the real pipeline: characters no face maps are asked for
//! with `SystemFont` requests, and the answer (here built from mock sources: the embedded
//! faces stand in for the OS fonts) draws them.

use std::sync::Arc;

use resincore_ipc::renderer::ResourceError;
use resincore_ipc::types::{ReqId, ResourceKind};
use resincore_layout::FragmentKind;
use resincore_render::{LoadOptions, Page, PageOutput, Viewport};
use resincore_text::font::fallback::{self, FallbackClass, MAX_SUBSET_BYTES};
use resincore_text::{Font, FontLimits, FontSet, embedded_thai_font, embedded_ui_font};

fn ui() -> Font {
    Font::parse_static(embedded_ui_font(), 0, &FontLimits::default()).unwrap()
}

fn thai() -> Font {
    Font::parse_static(embedded_thai_font(), 0, &FontLimits::default()).unwrap()
}

/// A font set with only the Latin face: Thai has no face, as CJK has none in the real set.
fn latin_only() -> Arc<FontSet> {
    let mut set = FontSet::new();
    set.add(ui()).unwrap();
    Arc::new(set)
}

fn page(html: &str) -> Page {
    let doc = resincore_html::parse_str(html, &Default::default()).document;
    let opts = LoadOptions {
        fonts: latin_only(),
        ..LoadOptions::default()
    };
    Page::from_document_with(doc, Viewport::new(800, 600), &opts)
}

fn system_requests(out: &[PageOutput]) -> Vec<(ReqId, FallbackClass, Vec<char>)> {
    out.iter()
        .filter_map(|o| match o {
            PageOutput::RequestResource { req, url, kind } if *kind == ResourceKind::SystemFont => {
                let (class, chars) = fallback::parse_request(url).expect("request URL");
                Some((*req, class, chars))
            }
            _ => None,
        })
        .collect()
}

/// What the browser does, over mock font sources instead of the OS font directories.
fn answer(sources: &[Font], chars: &[char]) -> Option<Vec<u8>> {
    let i = fallback::pick_face(sources, chars)?;
    fallback::subset_font(&sources[i], chars, MAX_SUBSET_BYTES).ok()
}

/// Font ids of the text fragments, in order, with their text length in glyphs.
fn text_fonts(p: &Page) -> Vec<(u32, usize)> {
    p.fragments()
        .fragments
        .iter()
        .filter_map(|f| match &f.kind {
            FragmentKind::Text { font, run, .. } => Some((font.0, run.glyphs.len())),
            _ => None,
        })
        .collect()
}

#[test]
fn uncovered_characters_are_asked_for_and_drawn_with_the_answer() {
    let mut p = page("<p>English, <b>ไทย</b>, ไทย and more</p>");
    p.set_system_fonts(true);
    // Before: everything is drawn with the only face (Thai as `.notdef`).
    assert!(
        text_fonts(&p)
            .iter()
            .all(|&(f, _)| resincore_text::FontId(f).face().0 == 0)
    );
    let reqs = system_requests(&p.pending_resources());
    assert_eq!(reqs.len(), 1);
    let (req, class, chars) = reqs[0].clone();
    assert_eq!(class, FallbackClass::Thai);
    // Each character once, Latin not at all.
    assert_eq!(chars, vec!['ท', 'ย', 'ไ']);
    assert!(system_requests(&p.pending_resources()).is_empty());
    // The Latin source comes first but has no Thai: the Thai one answers.
    let bytes = answer(&[ui(), thai()], &chars).expect("a source has the glyphs");
    let out = p.resource_arrived(req, Ok(&bytes));
    assert!(out.iter().any(|o| matches!(o, PageOutput::Redraw(_))));
    assert_eq!(p.system_fonts().loaded(), 1);
    let fb = p.fonts().fallback_faces().to_vec();
    assert_eq!(fb.len(), 1);
    let fb = fb[0];
    assert!(p.fonts().get(fb).unwrap().has_glyph('ไ'));
    // After: the Thai runs use the fallback face (bold ones with synthetic bold), Latin the
    // first face.
    let fonts = text_fonts(&p);
    assert!(fonts.iter().any(|&(f, _)| f == 0));
    let thai_runs: Vec<u32> = fonts
        .iter()
        .map(|&(f, _)| f)
        .filter(|&f| resincore_text::FontId(f).face() == fb)
        .collect();
    assert_eq!(thai_runs.len(), 2, "{fonts:?}");
    assert!(
        thai_runs
            .iter()
            .any(|&f| resincore_text::FontId(f).synthetic_bold())
    );
    // A repeat answer is ignored.
    assert!(p.resource_arrived(req, Ok(&bytes)).is_empty());
    assert_eq!(p.fonts().fallback_faces().len(), 1);
}

#[test]
fn off_by_default_and_failures_keep_the_fallback() {
    let html = "<p>ไทย</p>";
    let mut p = page(html);
    assert!(system_requests(&p.pending_resources()).is_empty());

    // A failed request: nothing added, the characters are not asked for again.
    let mut p = page(html);
    p.set_system_fonts(true);
    let reqs = system_requests(&p.pending_resources());
    assert_eq!(reqs.len(), 1);
    assert!(
        p.resource_arrived(reqs[0].0, Err(ResourceError::Blocked))
            .is_empty()
    );
    assert!(p.fonts().fallback_faces().is_empty());
    assert!(system_requests(&p.pending_resources()).is_empty());

    // Garbage, or a font that maps none of the characters, is refused.
    for bytes in [
        b"not a font".to_vec(),
        fallback::subset_font(&ui(), &['A'], MAX_SUBSET_BYTES).unwrap(),
    ] {
        let mut p = page(html);
        p.set_system_fonts(true);
        let reqs = system_requests(&p.pending_resources());
        assert!(p.resource_arrived(reqs[0].0, Ok(&bytes)).is_empty());
        assert!(p.fonts().fallback_faces().is_empty());
    }

    // Covered text asks for nothing; the embedded set covers Thai.
    let doc = resincore_html::parse_str(html, &Default::default()).document;
    let mut p = Page::from_document_with(doc, Viewport::new(800, 600), &LoadOptions::default());
    p.set_system_fonts(true);
    assert!(system_requests(&p.pending_resources()).is_empty());
}

#[test]
fn han_is_asked_for_in_the_class_of_its_language() {
    let mut p = page(
        "<p lang=ja>日本</p><div lang=ko><p>韓国 한국</p></div><p>中文</p>\
         <p>カナと漢字</p><p lang=zh-TW>繁體</p><p lang=mul>English, 語</p>",
    );
    p.set_system_fonts(true);
    let mut reqs: Vec<(FallbackClass, Vec<char>)> = system_requests(&p.pending_resources())
        .into_iter()
        .map(|(_, c, chars)| (c, chars))
        .collect();
    reqs.sort();
    let mut want = vec![
        (
            FallbackClass::Japanese,
            vec!['と', 'カ', 'ナ', '字', '日', '本', '漢'],
        ),
        (FallbackClass::Korean, vec!['国', '韓', '국', '한']),
        (FallbackClass::ChineseSimplified, vec!['中', '文', '語']),
        (FallbackClass::ChineseTraditional, vec!['繁', '體']),
    ];
    for w in &mut want {
        w.1.sort();
    }
    want.sort();
    assert_eq!(reqs, want);
}
