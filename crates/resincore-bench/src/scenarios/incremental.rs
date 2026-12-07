//! `layout.incremental_*` (phase-3 design §6.2, §17; WP-L4): one text edit in a paragraph of
//! each static-10 page at 1280 x 800, laid out incrementally.
//!
//! - `layout.incremental_text_ms`: rebuild of the box tree (shaping and line breaks from the
//!   page's shaping cache) plus the incremental layout after the text of the page's longest
//!   paragraph changed; slowest page (`layout.incremental_text_ms.<page>` per page). Each run
//!   edits the text again (it alternates between two versions). Styles are computed outside
//!   the measurement, as in `layout.*`.
//! - `layout.incremental_boxes`: boxes laid out (not reused) by that layout after the first
//!   edit; the largest over the pages (`layout.incremental_boxes.<page>` per page). Design
//!   target: at most 64.

use resincore_css::{CssLimits, Origin, StyleEngine, StyleOptions, Styles, parse_stylesheet};
use resincore_dom::{Document, NodeId, NodeKind};
use resincore_layout::adapters::{CssStyles, ShapeCache, TextShaper};
use resincore_layout::{LayoutInput, LayoutLimits, LayoutState, NoReplaced, PX};
use resincore_render::{NoResources, embedded_fonts};
use resincore_text::FontSet;

use super::static10;
use crate::harness::Ctx;
use crate::report::{Better, Kind, Metric};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;

/// Styles of `doc` as the page computes them (author sheets, presentational hints, controls).
fn style(doc: &Document) -> Styles {
    let mut engine = StyleEngine::new(resincore_css::Viewport::from_px(WIDTH, HEIGHT));
    engine.set_options(StyleOptions {
        presentational_hints: true,
        form_controls: true,
    });
    for css in resincore_render::sheets::collect(doc, &NoResources) {
        let (sheet, _) = parse_stylesheet(&css, Origin::Author, &CssLimits::default());
        engine.add_sheet(sheet);
    }
    engine.style_document(doc)
}

/// The first text child of the `<p>` with the most text.
fn longest_paragraph(doc: &Document) -> Option<NodeId> {
    let root = doc.get(doc.root())?;
    root.descendants()
        .filter(|n| n.kind() == NodeKind::Element && n.local_name() == "p")
        .filter_map(|p| {
            let t = p.children().find(|c| c.kind() == NodeKind::Text)?;
            Some((t.text().map_or(0, str::len), t.id()))
        })
        .max()
        .map(|(_, id)| id)
}

/// Rebuild the box tree of `state` for `doc` and lay it out; boxes laid out.
fn update(
    state: &mut LayoutState,
    doc: &Document,
    styles: &Styles,
    fonts: &FontSet,
    cache: &ShapeCache,
) -> Result<u64, String> {
    let css = CssStyles::new(styles);
    let shaper = TextShaper::new(fonts)
        .with_families(css.families())
        .with_cache(cache);
    let breaker = cache.breaker();
    let input = LayoutInput {
        doc,
        styles: &css,
        fonts: &shaper,
        breaks: &breaker,
        viewport_width: WIDTH as i32 * PX,
        viewport_height: HEIGHT as i32 * PX,
    };
    state
        .update(&input, &NoReplaced)
        .map_err(|e| format!("{e:?}"))?;
    let tree = state.layout_at(WIDTH as i32 * PX);
    cache.sweep();
    std::hint::black_box(tree.fragments.len());
    Ok(state.incremental_stats().boxes_laid_out)
}

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let pages = static10::pages(ctx.data())?;
    let fonts = embedded_fonts();
    let limits = LayoutLimits::default();
    let (mut worst_ms, mut worst_median) = (0.0f64, 0.0f64);
    let mut worst_boxes = 0u64;
    for page in &pages {
        let mut doc = resincore_html::parse_bytes(
            &resincore_html::ByteInput {
                bytes: &page.bytes,
                override_label: None,
                transport_label: Some(page.encoding.name().as_bytes()),
                host: None,
                locale: None,
            },
            &resincore_html::ParseOptions::default(),
        )
        .document;
        let text = longest_paragraph(&doc).ok_or_else(|| format!("{}: no paragraph", page.file))?;
        let before = doc
            .get(text)
            .and_then(|n| n.text())
            .unwrap_or("")
            .to_owned();
        let after = format!("{before} edited");
        let styles_before = style(&doc);
        doc.set_text(text, &after).map_err(|e| format!("{e:?}"))?;
        let styles_after = style(&doc);
        doc.set_text(text, &before).map_err(|e| format!("{e:?}"))?;

        let cache = ShapeCache::new();
        let mut state = {
            let css = CssStyles::new(&styles_before);
            let shaper = TextShaper::new(&fonts)
                .with_families(css.families())
                .with_cache(&cache);
            let breaker = cache.breaker();
            let input = LayoutInput {
                doc: &doc,
                styles: &css,
                fonts: &shaper,
                breaks: &breaker,
                viewport_width: WIDTH as i32 * PX,
                viewport_height: HEIGHT as i32 * PX,
            };
            LayoutState::new(&input, &limits).map_err(|e| format!("{e:?}"))?
        };
        let _ = state.layout_at(WIDTH as i32 * PX);
        cache.sweep();

        // The first edit: boxes laid out (deterministic).
        doc.set_text(text, &after).map_err(|e| format!("{e:?}"))?;
        let boxes = update(&mut state, &doc, &styles_after, &fonts, &cache)?;
        ctx.det(
            &format!("layout.incremental_boxes.{}", page.stem()),
            "count",
            boxes as f64,
            true,
        );
        worst_boxes = worst_boxes.max(boxes);

        // Timed: edit back and forth.
        let mut edited = true;
        let m = ctx.measure(|| {
            edited = !edited;
            let (t, s) = if edited {
                (&after, &styles_after)
            } else {
                (&before, &styles_before)
            };
            doc.set_text(text, t).map_err(|e| format!("{e:?}"))?;
            update(&mut state, &doc, s, &fonts, &cache)?;
            Ok(())
        })?;
        ctx.millis(&format!("layout.incremental_text_ms.{}", page.stem()), &m);
        let v = m.min.as_secs_f64() * 1e3;
        if v > worst_ms {
            worst_ms = v;
            worst_median = m.median.as_secs_f64() * 1e3;
        }
    }
    ctx.det(
        "layout.incremental_boxes",
        "count",
        worst_boxes as f64,
        true,
    );
    ctx.put(
        "layout.incremental_text_ms",
        Metric {
            kind: Kind::Wall,
            unit: "ms",
            better: Better::Lower,
            value: crate::harness::round(worst_ms, 3),
            median: Some(crate::harness::round(worst_median, 3)),
        },
    );
    Ok(())
}
