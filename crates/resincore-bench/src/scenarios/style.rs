//! `css.*` and `style.*` (phase-2 design §12, M2.1).
//!
//! - `css.parse_mb_s`: `parse_stylesheet` throughput over the `<style>` text of the static-10
//!   pages, repeated to at least 1 MiB (information only).
//! - `style.groups_per_element`: style groups / elements over all ten pages together, as
//!   `resincore-render` styles them (gate ≤ 0.10); `style.groups_per_element.<page>` per page
//!   (information).
//! - `style.ua_parse_at_startup`: style sheets parsed while creating a `StyleEngine` and
//!   styling a document without author CSS (gate = 0: the UA sheet is compiled, not parsed).

use resincore_css::{
    CssLimits, Origin, StyleEngine, Viewport, parse_stylesheet, stylesheet_parse_count,
};
use resincore_html::{ByteInput, ParseOptions};

use super::static10;
use crate::harness::{Ctx, round};

/// Smallest CSS corpus for the throughput metric.
const CSS_CORPUS_BYTES: usize = 1 << 20;

fn parse(bytes: &[u8], label: &str) -> resincore_dom::Document {
    resincore_html::parse_bytes(
        &ByteInput {
            bytes,
            override_label: Some(label.as_bytes()),
            transport_label: None,
            host: None,
            locale: None,
        },
        &ParseOptions::default(),
    )
    .document
}

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let pages = static10::pages(ctx.data())?;
    let docs: Vec<_> = pages
        .iter()
        .map(|p| parse(&p.bytes, p.encoding.name()))
        .collect();

    // css.parse_mb_s
    let mut unit = String::new();
    for doc in &docs {
        for sheet in resincore_render::sheets::collect(doc, &resincore_render::NoResources) {
            unit.push_str(&sheet);
            unit.push('\n');
        }
    }
    if unit.trim().is_empty() {
        ctx.unavailable("css.parse_mb_s", "the static-10 pages have no <style> text");
    } else {
        let mut corpus = String::with_capacity(CSS_CORPUS_BYTES + unit.len());
        while corpus.len() < CSS_CORPUS_BYTES {
            corpus.push_str(&unit);
        }
        let limits = CssLimits::default();
        let m = ctx.measure(|| {
            let (sheet, errors) = parse_stylesheet(&corpus, Origin::Author, &limits);
            Ok((sheet.rule_count(), errors.len()))
        })?;
        ctx.throughput("css.parse_mb_s", corpus.len() as u64, &m);
    }

    // style.groups_per_element: through the real pipeline (author <style> sheets included;
    // the pages' linked sheets are not in the repository).
    let (mut groups, mut elements) = (0usize, 0usize);
    for page in &pages {
        let load = || {
            let p = resincore_render::Page::load_bytes(
                &page.bytes,
                Some(page.encoding.name()),
                resincore_render::Viewport::new(1280, 800),
            );
            (p.stats().style_groups, p.stats().elements)
        };
        let (g, e) = load();
        let stable = load() == (g, e);
        groups += g;
        elements += e;
        let ratio = if e > 0 { g as f64 / e as f64 } else { 0.0 };
        ctx.det(
            &format!("style.groups_per_element.{}", page.stem()),
            "groups/element",
            round(ratio, 4),
            stable,
        );
    }
    let ratio = if elements > 0 {
        groups as f64 / elements as f64
    } else {
        0.0
    };
    ctx.det(
        "style.groups_per_element",
        "groups/element",
        round(ratio, 4),
        true,
    );

    // style.ua_parse_at_startup
    let blank = parse(b"<!DOCTYPE html><title>t</title><p>text</p>", "utf-8");
    let before = stylesheet_parse_count();
    let mut engine = StyleEngine::new(Viewport::from_px(1280, 800));
    let styles = engine.style_document(&blank);
    std::hint::black_box(styles.group_count());
    let parsed = stylesheet_parse_count() - before;
    ctx.det("style.ua_parse_at_startup", "count", parsed as f64, true);
    Ok(())
}
