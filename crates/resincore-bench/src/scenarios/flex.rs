//! `layout.flex_static_ms` (phase-3 design §17): first layout of the committed flex test page
//! `crates/resincore-layout/tests/data/flex-static.html` at 1280 x 800 — a page built of flex
//! containers (header and nav, a sidebar and main column, four wrapping card grids whose cards
//! are column flex containers with nested rows, stretched rows, a wrapping footer), about
//! 32 KB and 616 elements (the static-10 pages are 32–82 KB). Styles are computed once
//! outside the measurement, as in `layout.*`.

use resincore_layout::adapters::{CssStyles, TextBreaker, TextShaper};
use resincore_layout::{LayoutInput, LayoutLimits, PX};
use resincore_render::{Page, Viewport, embedded_fonts};

use crate::harness::Ctx;

const PAGE: &str = "crates/resincore-layout/tests/data/flex-static.html";
const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let bytes = ctx.data().read(PAGE)?;
    let fonts = embedded_fonts();
    let limits = LayoutLimits::default();
    let loaded = Page::load_bytes(&bytes, Some("utf-8"), Viewport::new(WIDTH, HEIGHT));
    let doc = loaded.document();
    let styles = loaded.styles();
    let m = ctx.measure(|| {
        let css = CssStyles::new(styles);
        let shaper = TextShaper::new(&fonts).with_families(css.families());
        let input = LayoutInput {
            doc,
            styles: &css,
            fonts: &shaper,
            breaks: &TextBreaker,
            viewport_width: WIDTH as i32 * PX,
            viewport_height: HEIGHT as i32 * PX,
        };
        let tree = resincore_layout::layout(&input, &limits).map_err(|e| format!("{e:?}"))?;
        if tree.truncated {
            return Err("flex-static.html: layout truncated".into());
        }
        Ok((tree.fragments.len(), shaper.truncated_runs()))
    })?;
    if m.output.1 != 0 {
        return Err(format!(
            "flex-static.html: {} shaped runs truncated",
            m.output.1
        ));
    }
    if m.output.0 < 1_000 {
        return Err(format!("flex-static.html: only {} fragments", m.output.0));
    }
    ctx.millis("layout.flex_static_ms", &m);
    Ok(())
}
