//! `layout.*` and `paint.*` (phase-2 design §12, M2.4 and M2.5), with the real adapters:
//! resincore-css styles, the resincore-text shaper (embedded fonts) and the line breaker with its
//! Thai dictionary.
//!
//! - `layout.static10_ms`: first layout of each static-10 page at 1280 x 800 (style
//!   conversion, shaping, line breaking, box and fragment trees); the gated value is the
//!   slowest page. `layout.static10_ms.<page>` per page. R1 target < 30 ms.
//! - `layout.relayout_ms`: relayout of a laid-out page at another width (shaped text is
//!   kept); slowest page. R1 target < 15 ms.
//! - `paint.scroll_frame_ms`: one wheel step (100 px) of scrolling a 1280 x 800 viewport:
//!   blit the kept rows and paint the exposed strip. The gated value is the 95th percentile
//!   over 40 steps of every page; the median is reported too. R1 target < 16.7 ms.

use std::time::Instant;

use resincore_layout::adapters::{CssStyles, TextBreaker, TextShaper};
use resincore_layout::{LayoutInput, LayoutLimits, PX};
use resincore_render::{Page, PxRect, Viewport, embedded_fonts};

use super::static10;
use crate::harness::{Ctx, Measured, round};
use crate::report::{Better, Kind, Metric};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;
const RELAYOUT_WIDTH: u32 = 1000;
const SCROLL_STEP: i32 = 100;
const SCROLL_STEPS: usize = 40;

fn slowest<T>(ms: &mut f64, median: &mut f64, m: &Measured<T>) {
    let v = m.min.as_secs_f64() * 1e3;
    if v > *ms {
        *ms = v;
        *median = m.median.as_secs_f64() * 1e3;
    }
}

fn wall(ctx: &mut Ctx<'_>, key: &str, value: f64, median: f64) {
    ctx.put(
        key,
        Metric {
            kind: Kind::Wall,
            unit: "ms",
            better: Better::Lower,
            value: round(value, 3),
            median: Some(round(median, 3)),
        },
    );
}

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let pages = static10::pages(ctx.data())?;
    let fonts = embedded_fonts();
    let limits = LayoutLimits::default();

    let (mut layout_ms, mut layout_median) = (0.0f64, 0.0f64);
    let (mut relayout_ms, mut relayout_median) = (0.0f64, 0.0f64);
    let mut frames: Vec<f64> = Vec::new();
    for page in &pages {
        // Style once, as the real pipeline does (author <style> sheets included).
        let loaded = Page::load_bytes(
            &page.bytes,
            Some(page.encoding.name()),
            Viewport::new(WIDTH, HEIGHT),
        );
        let doc = loaded.document();
        let styles = loaded.styles();
        let m = ctx.measure(|| {
            let css = CssStyles::new(styles);
            let shaper = TextShaper::new(&fonts);
            let input = LayoutInput {
                doc,
                styles: &css,
                fonts: &shaper,
                breaks: &TextBreaker,
                viewport_width: WIDTH as i32 * PX,
                viewport_height: HEIGHT as i32 * PX,
            };
            let tree = resincore_layout::layout(&input, &limits).map_err(|e| format!("{e:?}"))?;
            Ok((tree.fragments.len(), shaper.truncated_runs()))
        })?;
        if m.output.1 != 0 {
            return Err(format!(
                "{}: {} shaped runs truncated",
                page.file, m.output.1
            ));
        }
        ctx.millis(&format!("layout.static10_ms.{}", page.stem()), &m);
        slowest(&mut layout_ms, &mut layout_median, &m);

        // Relayout at alternating widths of the same page.
        let mut p = Page::load_bytes(
            &page.bytes,
            Some(page.encoding.name()),
            Viewport::new(WIDTH, HEIGHT),
        );
        let mut narrow = true;
        let m = ctx.measure(|| {
            let w = if narrow { RELAYOUT_WIDTH } else { WIDTH };
            narrow = !narrow;
            p.relayout(w);
            Ok(())
        })?;
        slowest(&mut relayout_ms, &mut relayout_median, &m);

        // Scroll frames.
        p.relayout(WIDTH);
        let vp = PxRect::new(0, 0, WIDTH, HEIGHT);
        let mut canvas = resincore_gfx::Canvas::new(WIDTH, HEIGHT).map_err(|e| format!("{e:?}"))?;
        p.paint(0, vp, &mut canvas);
        let max = (p.content_height() as i32 - HEIGHT as i32).max(0);
        let mut y = 0;
        for _ in 0..SCROLL_STEPS {
            let to = if y + SCROLL_STEP > max {
                0
            } else {
                y + SCROLL_STEP
            };
            let t = Instant::now();
            p.scroll_paint(y, to, vp, &mut canvas);
            frames.push(t.elapsed().as_secs_f64() * 1e3);
            std::hint::black_box(canvas.pixels.first());
            y = to;
        }
    }
    wall(ctx, "layout.static10_ms", layout_ms, layout_median);
    wall(ctx, "layout.relayout_ms", relayout_ms, relayout_median);
    frames.sort_by(f64::total_cmp);
    let pick = |q: f64| {
        let i = ((frames.len() as f64 * q).ceil() as usize).saturating_sub(1);
        frames.get(i).copied().unwrap_or(0.0)
    };
    wall(ctx, "paint.scroll_frame_ms", pick(0.95), pick(0.5));
    Ok(())
}
