//! Image sizing through the whole pipeline: the `width`/`height` attributes as presentational
//! hints (`width`, `height`, `aspect-ratio: auto w / h`, HTML §15.4.3), `max-width: 100%`
//! with `height: auto` keeping the proportions before and after the image decodes (CSS 2.1
//! §10.4), `srcset` / `sizes` source selection and density (HTML §4.8.4.3), and
//! `text-wrap: balance` / `pretty` line breaking (CSS Text 4 §6.2).

use std::sync::Arc;

use resincore_common::atoms;
use resincore_dom::NodeId;
use resincore_ipc::types::ReqId;
use resincore_layout::{FragmentKind, PX};
use resincore_render::{LoadOptions, Page, PageOutput, Viewport};
use resincore_text::font::test_fonts;

fn page(html: &str, w: u32, h: u32) -> Page {
    Page::load(html, Viewport::new(w, h))
}

fn by_id(page: &Page, id: &str) -> NodeId {
    let doc = page.document();
    doc.get(doc.root())
        .expect("root")
        .descendants()
        .find(|n| n.attr(atoms::ID) == Some(id))
        .map(|n| n.id())
        .unwrap_or_else(|| panic!("no #{id}"))
}

/// Border box of the first box fragment of `#id`, in 1/64 px.
fn bbox64(page: &Page, id: &str) -> (i32, i32, i32, i32) {
    let node = by_id(page, id);
    page.fragments()
        .fragments
        .iter()
        .find_map(|f| match (&f.kind, f.node) {
            (FragmentKind::Box { border_box: r, .. }, Some(n)) if n == node => {
                Some((r.x, r.y, r.width, r.height))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no box for #{id}"))
}

/// Border box size of `#id` in px, rounded to 1/100 px.
fn size(page: &Page, id: &str) -> (f64, f64) {
    let (_, _, w, h) = bbox64(page, id);
    let r = |v: i32| (f64::from(v) / f64::from(PX) * 100.0).round() / 100.0;
    (r(w), r(h))
}

/// `RequestResource`s of `out` as (request, URL).
fn requests(out: &[PageOutput]) -> Vec<(ReqId, String)> {
    out.iter()
        .filter_map(|o| match o {
            PageOutput::RequestResource { req, url, .. } => Some((*req, url.clone())),
            _ => None,
        })
        .collect()
}

/// An SVG image of `w` × `h` CSS px.
fn svg(w: u32, h: u32) -> Vec<u8> {
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}'>\
         <rect width='{w}' height='{h}' fill='red'/></svg>"
    )
    .into_bytes()
}

/// The rscraft.resincore.tech hero: a 1366 × 736 screenshot in a 594 px wide box with 10 px
/// padding, under `img { max-width: 100%; height: auto }`.
const HERO: &str = r##"<!doctype html><style>
body { margin: 0 }
img, svg { max-width: 100%; display: block }
img { height: auto }
.slab { width: 574px; padding: 0 10px 10px; }
.slab img { border: 1px solid #ccc }
</style>
<div class=slab><img id=i src="http://x.test/home.svg" width="1366" height="736" alt="Home"></div>
<p id=next>next</p>"##;

#[test]
fn max_width_and_height_auto_keep_the_attribute_ratio_before_the_image_arrives() {
    let p = page(HERO, 1280, 800);
    // `max-width: 100%` caps the content box at the 574 px of the slab (576 px with the
    // border); the height comes from `aspect-ratio: auto 1366 / 736`, not the attribute.
    let (w, h) = size(&p, "i");
    assert_eq!(w, 576.0);
    let want = 574.0 * 736.0 / 1366.0 + 2.0;
    assert!((h - want).abs() < 0.05, "height {h}, want {want}");
}

#[test]
fn max_width_and_height_auto_keep_the_natural_ratio_after_the_image_arrives() {
    let mut p = page(HERO, 1280, 800);
    let before = size(&p, "i");
    let next_before = bbox64(&p, "next");
    let reqs = requests(&p.pending_resources());
    assert_eq!(reqs.len(), 1);
    p.resource_arrived(reqs[0].0, Ok(&svg(1366, 736)));
    p.sync_replaced();
    assert_eq!(size(&p, "i"), before);
    assert_eq!(bbox64(&p, "next"), next_before, "nothing moves on arrival");
}

#[test]
fn author_height_auto_beats_the_height_attribute_without_max_width() {
    // `width` comes from the attribute, `height: auto` from the author: the ratio decides.
    let html = r##"<body style="margin:0"><img id=i src="http://x.test/a.svg" width="400"
        height="300" style="display:block;height:auto;width:200px"></body>"##;
    let p = page(html, 800, 600);
    assert_eq!(size(&p, "i"), (200.0, 150.0));
}

#[test]
fn percentage_width_takes_the_attribute_ratio_before_the_image_arrives() {
    let html = r##"<body style="margin:0"><div style="width:300px"><img id=i
        src="http://x.test/a.svg" width="800" height="400" alt="x"
        style="display:block;width:100%;height:auto"></div></body>"##;
    let p = page(html, 800, 600);
    assert_eq!(size(&p, "i"), (300.0, 150.0));
}

#[test]
fn aspect_ratio_hint_needs_both_attributes() {
    // Only a width: no ratio until the image arrives, then the natural one.
    let html = r##"<body style="margin:0"><div style="width:300px"><img id=i
        src="http://x.test/a.svg" width="800" style="display:block;max-width:100%;height:auto">
        </div></body>"##;
    let mut p = page(html, 800, 600);
    let reqs = requests(&p.pending_resources());
    p.resource_arrived(reqs[0].0, Ok(&svg(200, 100)));
    p.sync_replaced();
    assert_eq!(size(&p, "i"), (300.0, 150.0));
}

#[test]
fn natural_size_is_capped_by_max_width() {
    // No attributes at all: the natural 800 × 400 shrinks to the 300 px container and the
    // height follows (CSS 2.1 §10.4).
    let html = r##"<body style="margin:0"><div style="width:300px"><img id=i
        src="http://x.test/a.svg" style="display:block;max-width:100%;height:auto"></div>"##;
    let mut p = page(html, 800, 600);
    let reqs = requests(&p.pending_resources());
    p.resource_arrived(reqs[0].0, Ok(&svg(800, 400)));
    p.sync_replaced();
    assert_eq!(size(&p, "i"), (300.0, 150.0));
}

#[test]
fn srcset_w_descriptor_picks_by_sizes_and_sets_the_density() {
    // sizes 400px: 800w is density 2, 1600w density 4; the smallest density of at least 1
    // is chosen, and the natural size is the image's size over the density.
    let html = r##"<body style="margin:0"><img id=i src="http://x.test/fallback.svg"
        srcset="http://x.test/big.svg 1600w, http://x.test/mid.svg 800w"
        sizes="(max-width: 500px) 100vw, 400px" style="display:block"></body>"##;
    let mut p = page(html, 800, 600);
    let reqs = requests(&p.pending_resources());
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, "http://x.test/mid.svg");
    p.resource_arrived(reqs[0].0, Ok(&svg(800, 600)));
    p.sync_replaced();
    assert_eq!(size(&p, "i"), (400.0, 300.0));
}

#[test]
fn srcset_sizes_media_condition_and_x_descriptors() {
    // A 400 px viewport matches the first `sizes` entry: 100vw = 400px, so 800w is 2x and
    // 400w is 1x (chosen).
    let html = r##"<body style="margin:0"><img id=i
        srcset="http://x.test/a.svg 800w, http://x.test/b.svg 400w"
        sizes="(max-width: 500px) 100vw, 50px" style="display:block"></body>"##;
    let mut p = page(html, 400, 300);
    let reqs = requests(&p.pending_resources());
    assert_eq!(reqs[0].1, "http://x.test/b.svg");
    // `x` descriptors: `src` is the 1x candidate; 2x is not needed at ratio 1.
    let html = r##"<body style="margin:0"><img id=i src="http://x.test/one.svg"
        srcset="http://x.test/two.svg 2x" style="display:block"></body>"##;
    let mut p = page(html, 400, 300);
    let reqs = requests(&p.pending_resources());
    assert_eq!(reqs[0].1, "http://x.test/one.svg");
    // Only a 2x candidate: it is used at half its size.
    let html = r##"<body style="margin:0"><img id=i srcset="http://x.test/two.svg 2x"
        style="display:block"></body>"##;
    let mut p = page(html, 400, 300);
    let reqs = requests(&p.pending_resources());
    assert_eq!(reqs[0].1, "http://x.test/two.svg");
    p.resource_arrived(reqs[0].0, Ok(&svg(100, 60)));
    p.sync_replaced();
    assert_eq!(size(&p, "i"), (50.0, 30.0));
}

/// A page whose fonts include Ahem (every glyph 1em wide).
fn ahem_page(html: &str) -> Page {
    let doc = resincore_html::parse_str(html, &Default::default()).document;
    let opts = LoadOptions {
        fonts: Arc::new(test_fonts::with_ahem().expect("vendored Ahem.ttf")),
        ..LoadOptions::default()
    };
    Page::from_document_with(doc, Viewport::new(800, 600), &opts)
}

/// The lines of the text inside `#id`, top to bottom, each the text of its fragments.
fn lines(page: &Page, id: &str) -> Vec<String> {
    let node = by_id(page, id);
    let doc = page.document();
    let inside = |n: NodeId| {
        let mut cur = doc.get(n);
        while let Some(c) = cur {
            if c.id() == node {
                return true;
            }
            cur = c.parent();
        }
        false
    };
    let mut rows: Vec<(i32, i32, String)> = Vec::new();
    for f in &page.fragments().fragments {
        let FragmentKind::Text { run, origin, .. } = &f.kind else {
            continue;
        };
        let Some(n) = f.node.filter(|&n| inside(n)) else {
            continue;
        };
        let data = doc.get(n).and_then(|t| t.text()).unwrap_or("");
        let (Some(&a), Some(&b)) = (run.clusters.iter().min(), run.clusters.iter().max()) else {
            continue;
        };
        let b = b as usize + data[b as usize..].chars().next().map_or(0, char::len_utf8);
        let text = &data[a as usize..b];
        match rows.iter_mut().find(|r| (r.0 - origin.y).abs() < PX) {
            Some(r) => r.2.push_str(text),
            None => rows.push((origin.y, origin.x, text.to_string())),
        }
    }
    rows.sort_by_key(|r| (r.0, r.1));
    rows.into_iter()
        .map(|r| r.2.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// Ahem: every glyph is 1em wide, so a 10 px font makes lines of 10 px per character.
const AHEM: &str = "font:10px/10px Ahem";

#[test]
fn balance_evens_out_the_lines_and_keeps_their_count() {
    // 110 px: greedy gives "aaaa bbbb c" / "dd" (11 + 2 characters); balanced, the two
    // lines are as even as the words allow.
    let html = format!(
        "<body style='margin:0'><h1 id=b style='{AHEM};width:110px;margin:0;text-wrap:balance'>\
         aaaa bbbb c dd</h1><h1 id=g style='{AHEM};width:110px;margin:0'>aaaa bbbb c dd</h1>"
    );
    let p = ahem_page(&html);
    assert_eq!(lines(&p, "g"), ["aaaa bbbb c", "dd"]);
    assert_eq!(lines(&p, "b"), ["aaaa", "bbbb c dd"]);
}

#[test]
fn balance_breaks_the_hero_heading_like_browsers() {
    // A monospace heading 13 characters wide: greedy makes "all in one / place."; balanced,
    // the tie between "all in / one place." and "all in one / place." goes to the shorter
    // first line.
    let html = format!(
        "<style>h1, h2 {{ text-wrap: balance }}</style><body style='margin:0'>\
         <h1 id=h style='{AHEM};width:130px;margin:0'>Modded Minecraft, \
         <span style='display:inline-block'>all in one place.</span></h1>"
    );
    let p = ahem_page(&html);
    assert_eq!(
        lines(&p, "h"),
        ["Modded", "Minecraft,", "all in", "one place."]
    );
}

#[test]
fn balance_leaves_long_blocks_and_single_lines_alone() {
    let words = "aa bb cc dd ee ff gg hh ii jj kk ll mm nn oo pp";
    let html = format!(
        "<body style='margin:0'><div id=long style='{AHEM};width:50px;text-wrap:balance'>{words}</div>\
         <div id=one style='{AHEM};width:500px;text-wrap:balance'>aa bb</div>"
    );
    let p = ahem_page(&html);
    // 16 words of two letters, two per 50 px line: 8 lines, more than balance handles.
    assert_eq!(lines(&p, "long").len(), 8);
    assert_eq!(lines(&p, "long")[0], "aa bb");
    assert_eq!(lines(&p, "one"), ["aa bb"]);
}

#[test]
fn pretty_takes_a_second_word_to_the_last_line() {
    let html = format!(
        "<body style='margin:0'><p id=p style='{AHEM};width:120px;margin:0;text-wrap:pretty'>\
         aaaa bbbb cc dd</p><p id=a style='{AHEM};width:120px;margin:0'>aaaa bbbb cc dd</p>"
    );
    let p = ahem_page(&html);
    assert_eq!(lines(&p, "a"), ["aaaa bbbb cc", "dd"]);
    assert_eq!(lines(&p, "p"), ["aaaa bbbb", "cc dd"]);
}
