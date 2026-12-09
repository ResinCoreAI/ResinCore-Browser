//! Acceptance tests of the integrated pipeline (phase-2 WP-I): each one goes through the real
//! adapters (`CssStyles`, `TextShaper`, `TextBreaker`, `LayoutTree`, `FontGlyphs`), never
//! through layout's or paint's test fixtures. Layout sanitizes whatever an adapter returns,
//! so a wrong adapter shows up as wrong geometry or pixels, which is what these check.

use std::cell::RefCell;

use resincore_layout::adapters::{CssStyles, TextBreaker, TextShaper};
use resincore_layout::{
    BreakKind, FragmentKind, FragmentTree, GlyphRun, LayoutInput, LayoutLimits, LayoutState,
    LineBreakOptions, LineBreaker, PX, Shaper,
};
use resincore_render::{Page, PxRect, Viewport, embedded_fonts};
use resincore_text::{Font, FontSet, Script, ShapeRequest, thai_clusters};

/// The static-10 pages with the charset of their simulated `Content-Type`.
fn static10() -> Vec<(String, Vec<u8>, Option<String>)> {
    let dir = resincore_testutil::workspace_root().join("tests/data/static-10");
    let manifest = std::fs::read_to_string(dir.join("MANIFEST.toml")).expect("manifest");
    let mut out = Vec::new();
    let mut file = None;
    for line in manifest.lines().map(str::trim) {
        let value = |key: &str| -> Option<String> {
            let rest = line
                .strip_prefix(key)?
                .trim_start()
                .strip_prefix('=')?
                .trim();
            Some(rest.strip_prefix('"')?.strip_suffix('"')?.to_owned())
        };
        if let Some(f) = value("file") {
            file = Some(f);
        } else if let Some(ct) = value("content_type") {
            let f = file.take().expect("file before content_type");
            let charset = ct
                .split(';')
                .find_map(|p| p.trim().strip_prefix("charset="))
                .map(str::to_owned);
            let bytes = std::fs::read(dir.join(&f)).expect("page");
            out.push((f, bytes, charset));
        }
    }
    assert_eq!(out.len(), 10, "static-10 has ten pages");
    out
}

/// Thai text without spaces, `chars` characters long, with leading vowels, stacked marks and
/// SARA AM.
fn thai_paragraph(chars: usize) -> String {
    let words = [
        "ภาษาไทย",
        "เป็น",
        "ภาษา",
        "ที่",
        "มี",
        "วรรณยุกต์",
        "เก็บเกี่ยว",
        "แปลงโฉม",
        "ใบไม้",
        "น้ำใจ",
        "ปี่พาทย์",
        "ฟื้นฟู",
        "ญี่ปุ่น",
        "โรงเรียน",
        "เศรษฐกิจ",
        "ฝั่ง",
    ];
    let mut s = String::new();
    let mut n = 0;
    'outer: loop {
        for w in words {
            for c in w.chars() {
                if n == chars {
                    break 'outer;
                }
                s.push(c);
                n += 1;
            }
        }
    }
    s
}

fn thai_font(set: &FontSet) -> (resincore_text::FontId, &Font) {
    let id = set.font_for(Script::Thai, 'ก').expect("thai face");
    (id, set.get(id).expect("face"))
}

#[test]
fn static10_shapes_within_the_lookup_budget() {
    for (file, bytes, charset) in static10() {
        let mut page = Page::load_bytes(&bytes, charset.as_deref(), Viewport::new(1280, 800));
        let s = page.stats();
        assert_eq!(s.shape_truncated, 0, "{file}: {s:?}");
        assert!(s.shape_calls > 50 && s.fragments > 200, "{file}: {s:?}");
        assert!(!s.layout_truncated, "{file}: {s:?}");
        // Relayout at another width keeps the shaped text.
        page.relayout(800);
        assert_eq!(page.stats().shape_truncated, 0, "{file}");
    }
}

#[test]
fn thai_50k_paragraph_is_shaped_in_pieces() {
    let set = embedded_fonts();
    let text = thai_paragraph(50_000);
    assert_eq!(text.chars().count(), 50_000);
    assert!(!text.contains(' '));
    let (id, font) = thai_font(&set);

    // One shaping call over the whole paragraph runs out of lookups: the test would be
    // vacuous otherwise.
    let mut whole = resincore_text::GlyphRun::new();
    let stats = resincore_text::shape_with_stats(
        &ShapeRequest {
            text: &text,
            font,
            size_px: 16.0,
            script: Script::Thai,
            features: &[],
        },
        &mut whole,
    )
    .expect("shape");
    assert!(
        stats.truncated,
        "50,000 characters must exceed the budget in one call"
    );

    // The adapter output (before layout's sanitizing) is complete, in budget and ordered.
    let shaper = TextShaper::new(&set);
    let mut run = GlyphRun::default();
    shaper.shape(&text, resincore_layout::FontId(id.0), 16 * PX, &mut run);
    assert_eq!(shaper.truncated_runs(), 0);
    assert!(
        shaper.shape_calls() >= 10,
        "pieces: {}",
        shaper.shape_calls()
    );
    assert_eq!(run.glyphs.len(), run.clusters.len());
    assert!(run.glyphs.len() >= 50_000, "{} glyphs", run.glyphs.len());
    assert!(
        run.clusters.windows(2).all(|w| w[0] <= w[1]),
        "clusters decrease"
    );
    assert!(
        run.clusters
            .iter()
            .all(|&c| (c as usize) < text.len() && text.is_char_boundary(c as usize))
    );
    // Every Thai cluster start appears, so nothing was dropped between pieces.
    let mut tcc = Vec::new();
    thai_clusters(&text, &mut tcc);
    let starts: std::collections::BTreeSet<u32> = run.clusters.iter().copied().collect();
    let missing = tcc
        .iter()
        .filter(|&&b| (b as usize) < text.len() && !starts.contains(&b))
        .count();
    assert_eq!(missing, 0, "cluster starts without glyphs");
    // Cutting into pieces does not change the shaping: a prefix that fits the budget in one
    // call (about two pieces long) gives the same glyphs, advances and offsets (y flipped).
    let prefix = thai_paragraph(2_000);
    let mut one = resincore_text::GlyphRun::new();
    let stats = resincore_text::shape_with_stats(
        &ShapeRequest {
            text: &prefix,
            font,
            size_px: 16.0,
            script: Script::Thai,
            features: &[],
        },
        &mut one,
    )
    .expect("shape");
    assert!(!stats.truncated);
    // ฝั่ง moves its tone mark down by mark-to-mark positioning (y = +41 font units, y down,
    // checked against an independent reference in resincore-text's shape_thai tests), so the
    // y flip below is exercised, not only x offsets.
    assert!(
        one.offsets.iter().any(|o| o.1 > 0),
        "no vertical mark offsets"
    );
    let pieces = TextShaper::new(&set);
    let mut split = GlyphRun::default();
    pieces.shape(&prefix, resincore_layout::FontId(id.0), 16 * PX, &mut split);
    assert!(
        pieces.shape_calls() >= 2,
        "prefix shaped in {} calls",
        pieces.shape_calls()
    );
    assert_eq!(split.glyphs, one.glyphs);
    assert_eq!(split.advances, one.advances);
    let flipped: Vec<(i32, i32)> = one.offsets.iter().map(|&(x, y)| (x, -y)).collect();
    assert_eq!(split.offsets, flipped);

    // Through layout: one paragraph of it.
    let page = Page::load(
        &format!("<meta charset=utf-8><p>{text}</p>"),
        Viewport::new(600, 800),
    );
    assert_eq!(page.stats().shape_truncated, 0);
    assert!(page.content_height() > 2000);
}

#[test]
fn content_height_rounds_to_the_nearest_pixel() {
    // Like Chrome's snapped scrollHeight: 1000.25 px -> 1000, 1000.5 px -> 1001.
    let tall = |h: &str| {
        Page::load(
            &format!("<body style=margin:0><div style=height:{h}px></div>"),
            Viewport::new(400, 300),
        )
        .content_height()
    };
    assert_eq!(tall("1000.25"), 1000);
    assert_eq!(tall("1000.5"), 1001);
    assert_eq!(tall("1000.75"), 1001);
    assert_eq!(tall("10"), 300, "at least the viewport");
}

/// Records every text passed to `line_breaks`.
struct Recording {
    calls: RefCell<Vec<String>>,
}

impl LineBreaker for Recording {
    fn line_breaks(&self, text: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
        self.calls.borrow_mut().push(text.to_owned());
        TextBreaker.line_breaks(text, opts, out);
    }
}

#[test]
fn line_breaks_see_the_whole_paragraph() {
    let html =
        "<meta charset=utf-8><p>ภาษา<b>ไทย</b>ง่าย <i>มาก</i>นะ<span>ครับ</span></p><p>two</p>";
    let doc = resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
    let mut engine = resincore_css::StyleEngine::new(resincore_css::Viewport::from_px(800, 600));
    let styles = engine.style_document(&doc);
    let css = CssStyles::new(&styles);
    let set = embedded_fonts();
    let shaper = TextShaper::new(&set);
    let rec = Recording {
        calls: RefCell::new(Vec::new()),
    };
    let input = LayoutInput {
        doc: &doc,
        styles: &css,
        fonts: &shaper,
        breaks: &rec,
        viewport_width: 800 * PX,
        viewport_height: 600 * PX,
    };
    let _ = LayoutState::new(&input, &LayoutLimits::default()).expect("layout");
    let calls = rec.calls.borrow();
    assert_eq!(
        *calls,
        ["ภาษาไทยง่าย มากนะครับ", "two"],
        "one call per inline formatting context"
    );
}

/// Byte offsets where each line after the first starts, for a page whose only text is
/// `text` (one block, one font).
fn line_starts(tree: &FragmentTree, text: &str, set: &FontSet) -> Vec<u32> {
    let frags: Vec<&GlyphRun> = tree
        .fragments
        .iter()
        .filter_map(|f| match &f.kind {
            FragmentKind::Text { run, .. } => Some(&**run),
            _ => None,
        })
        .collect();
    let (id, _) = thai_font(set);
    let shaper = TextShaper::new(set);
    let mut full = GlyphRun::default();
    shaper.shape(text, resincore_layout::FontId(id.0), 20 * PX, &mut full);
    let joined: Vec<u16> = frags
        .iter()
        .flat_map(|r| r.glyphs.iter().copied())
        .collect();
    assert_eq!(joined, full.glyphs, "fragments cover the paragraph");
    let mut starts = Vec::new();
    let mut n = 0;
    for r in &frags[..frags.len() - 1] {
        n += r.glyphs.len();
        starts.push(full.clusters[n]);
    }
    starts
}

#[test]
fn emergency_breaks_in_thai_fall_on_cluster_boundaries() {
    let set = embedded_fonts();
    let text = "เก็บเกี่ยวแปลงโฉมใบไม้ใจเย็นเอาแต่ใจโรงเรียน";
    let mut tcc = Vec::new();
    thai_clusters(text, &mut tcc);
    let mut graphemes = Vec::new();
    resincore_text::grapheme_boundaries(text, &mut graphemes);
    // The text has grapheme boundaries inside Thai clusters (after leading vowels), so a
    // grapheme-based break would be caught.
    assert!(graphemes.iter().any(|b| !tcc.contains(b)));

    for (wrap, width) in [("anywhere", 20), ("break-word", 20), ("anywhere", 45)] {
        let html = format!(
            "<meta charset=utf-8><body style='margin:0'><div style='width:{width}px;\
             overflow-wrap:{wrap};font-size:20px'>{text}</div>"
        );
        let page = Page::load(&html, Viewport::new(400, 300));
        let starts = line_starts(page.fragments(), text, &set);
        assert!(
            starts.len() >= 6,
            "{wrap} {width}: {} lines",
            starts.len() + 1
        );
        for s in &starts {
            assert!(
                tcc.contains(s),
                "{wrap} {width}: break at {s} is not a Thai cluster boundary"
            );
        }
    }
}

/// Ink bounds `(top, bottom)` in 1/64 px (y down) of glyph `i` of a text fragment.
fn ink(set: &FontSet, f: &FragmentKind, i: usize) -> Option<(i32, i32)> {
    let FragmentKind::Text {
        run,
        font,
        size_px,
        origin,
        ..
    } = f
    else {
        return None;
    };
    let face = set.get(resincore_text::FontId(font.0))?;
    let b = face.glyph_bbox(run.glyphs[i])?;
    let m = face.metrics();
    let gy = origin.y - run.offsets[i].1;
    Some((
        gy - m.to_px64(i32::from(b.y_max), *size_px),
        gy - m.to_px64(i32::from(b.y_min), *size_px),
    ))
}

#[test]
fn stacked_thai_marks_stay_inside_their_line_box() {
    let set = embedded_fonts();
    for words in ["ปี่ ฟื้น ญุ่ น้ำ", "ฝั่ง ฬ้ ปั้น ฎุ่ ฐู้", "ปี่<br>ฟื้น ญุ่"]
    {
        let html = format!(
            "<meta charset=utf-8><body style='margin:0'><div style='overflow:hidden;\
             font-size:40px;line-height:normal'>{words}</div>"
        );
        let page = Page::load(&html, Viewport::new(800, 400));
        let tree = page.fragments();
        let (div, lines) = tree
            .fragments
            .iter()
            .find_map(|f| match &f.kind {
                FragmentKind::Box { border_box, .. } if f.clip.is_some() => Some(*border_box),
                _ => None,
            })
            .map(|b| (b, if words.contains("<br>") { 2 } else { 1 }))
            .expect("clipping div");
        let band = div.height / lines;
        let mut checked = 0;
        for f in &tree.fragments {
            let FragmentKind::Text { run, origin, .. } = &f.kind else {
                continue;
            };
            let line = ((origin.y - div.y) / band.max(1)).clamp(0, lines - 1);
            let (top, bottom) = (div.y + line * band, div.y + (line + 1) * band);
            for i in 0..run.glyphs.len() {
                if let Some((t, b)) = ink(&set, &f.kind, i) {
                    assert!(
                        t >= top && b <= bottom,
                        "{words}: glyph {i} ink {t}..{b} outside line {top}..{bottom}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked >= 6, "{words}: {checked} glyphs checked");
    }

    // The marks stack: in ปี่ the tone mark sits above SARA II, not on it.
    let page = Page::load(
        "<meta charset=utf-8><div style='font-size:40px'>ปี่</div>",
        Viewport::new(400, 200),
    );
    let t = page
        .fragments()
        .fragments
        .iter()
        .find(|f| matches!(f.kind, FragmentKind::Text { .. }))
        .expect("text");
    let FragmentKind::Text { run, .. } = &t.kind else {
        unreachable!()
    };
    assert_eq!(run.glyphs.len(), 3);
    let vowel = ink(&set, &t.kind, 1).expect("vowel ink");
    let tone = ink(&set, &t.kind, 2).expect("tone ink");
    assert!(
        tone.1 <= vowel.0 + PX,
        "tone {tone:?} overlaps vowel {vowel:?}"
    );
}

#[test]
fn underline_reaches_descendants() {
    let body = |deco: &str| {
        format!(
            "<meta charset=utf-8><body style='margin:0'><p style='text-decoration:{deco};\
             font-size:20px;margin:0'>plain <span style='color:rgb(255,0,0)'>red ไทย</span> \
             <b>bold</b></p><p style='font-size:20px'>none</p>"
        )
    };
    let mut page = Page::load(&body("underline"), Viewport::new(600, 200));
    // resincore-css does not inherit text-decoration-line: the span's computed value is none,
    // so the underline under it comes from layout's propagation.
    let doc = page.document();
    let span = doc
        .get(doc.root())
        .expect("root")
        .descendants()
        .find(|n| n.local_name() == "span")
        .expect("span");
    let cs = page.styles().get(span.id()).expect("span style");
    assert!(cs.text_decoration_line.is_none());

    let mut underlined = 0;
    let mut plain = 0;
    // x range (px) and underline row of the red span's text.
    let mut red: Option<(i32, i32, i32)> = None;
    for f in &page.fragments().fragments {
        if let FragmentKind::Text {
            decoration,
            color,
            origin,
            run,
            ..
        } = &f.kind
        {
            if origin.y < 30 * PX {
                assert!(decoration.underline, "first paragraph text is underlined");
                underlined += 1;
                if color.r == 255 && color.g == 0 {
                    let (x0, x1) = (origin.x / PX, (origin.x + run.width()) / PX);
                    let y =
                        (origin.y + decoration.underline_offset + decoration.thickness / 2) / PX;
                    red = Some(match red {
                        Some((a, b, _)) => (a.min(x0), b.max(x1), y),
                        None => (x0, x1, y),
                    });
                }
            } else {
                assert!(!decoration.underline);
                plain += 1;
            }
        }
    }
    assert!(underlined >= 3 && plain >= 1, "{underlined} {plain}");

    // Pixels: against the same page without the decoration, the underline rows under the red
    // span change across the span's whole width (the space inside it included), not only in
    // a few glyph pixels, and they are drawn in the decorating box's `text-decoration-color`
    // (the paragraph's black), not in the span's red (phase 3, WP-FT).
    let (x0, x1, y) = red.expect("red span");
    assert!(x1 - x0 > 40, "span {x0}..{x1}");
    let with = page.render_viewport(0, 600, 200);
    let without = Page::load(&body("none"), Viewport::new(600, 200)).render_viewport(0, 600, 200);
    let columns = (x0 + 1..x1 - 1)
        .filter(|&x| {
            (y - 1..=y + 1).any(|row| {
                let a = with.pixel(x as u32, row as u32);
                let (_, r, g, bl) = resincore_gfx::unpack(a.unwrap_or(0));
                a != without.pixel(x as u32, row as u32) && r < 160 && r == g && g == bl
            })
        })
        .count() as i32;
    assert_eq!(
        columns,
        x1 - x0 - 2,
        "black underline under the span {x0}..{x1}, row {y}"
    );
}

#[test]
fn invisible_characters_draw_no_missing_glyph_boxes() {
    let html = "<meta charset=utf-8><p>a\u{200B}b\u{00AD}c\u{200D}d\u{FEFF}e ภาษา\u{200B}ไทย</p>\
                <pre>tab\there\u{200B}x</pre>";
    let page = Page::load(html, Viewport::new(600, 200));
    let mut glyphs = 0;
    for f in &page.fragments().fragments {
        if let FragmentKind::Text { run, .. } = &f.kind {
            assert!(!run.glyphs.contains(&0), "notdef in {:?}", run.glyphs);
            glyphs += run.glyphs.len();
        }
    }
    assert!(glyphs >= 15, "{glyphs} glyphs");
}

#[test]
fn rendering_is_deterministic_and_scrolling_matches_repainting() {
    let (_, bytes, charset) = static10()
        .into_iter()
        .find(|p| p.0 == "th-wiki.html")
        .expect("th-wiki");
    let mut a = Page::load_bytes(&bytes, charset.as_deref(), Viewport::new(1280, 800));
    let mut b = Page::load_bytes(&bytes, charset.as_deref(), Viewport::new(1280, 800));
    let ca = a.render_viewport(1000, 1280, 800);
    assert!(ca == b.render_viewport(1000, 1280, 800));
    // Scroll by blitting + painting the exposed rows = painting from scratch.
    let vp = PxRect::new(0, 40, 1280, 760);
    let mut canvas = resincore_gfx::Canvas::new(1280, 800).expect("canvas");
    a.paint(0, vp, &mut canvas);
    let mut scroll = 0;
    for dy in [17, 250, -64, 759, -3, 1000] {
        let to = (scroll + dy).max(0);
        a.scroll_paint(scroll, to, vp, &mut canvas);
        scroll = to;
        let mut fresh = resincore_gfx::Canvas::new(1280, 800).expect("canvas");
        b.paint(scroll, vp, &mut fresh);
        assert!(canvas == fresh, "scroll to {scroll} differs");
    }
}
