//! [`Page`]: one document with its styles, box tree and fragment tree, painted on demand.

use std::sync::Arc;

use patina_css::{CssLimits, Origin, StyleEngine, Styles, parse_stylesheet};
use patina_dom::Document;
use patina_gfx::{Canvas, DisplayList, Rasterizer, Rect, Rgba};
use patina_html::{ByteInput, ParseOptions};
use patina_layout::adapters::{CssStyles, TextBreaker, TextShaper};
use patina_layout::{
    FragmentKind, FragmentTree, LayoutInput, LayoutLimits, LayoutState, ListStyleType, PX, Shaper,
};
use patina_paint::{LayoutTree, build_display_list};
use patina_text::{FontSet, Script};

use crate::fonts::{FontGlyphs, embedded_fonts};
use crate::sheets::{self, NoResources, ResourceLoader};

/// Largest canvas side (phase-2 design §13): a viewport side or a full-page height.
pub const MAX_SIDE: u32 = patina_gfx::MAX_CANVAS_SIDE;

/// Default viewport of `render` and of the window of `open`.
pub const DEFAULT_VIEWPORT: Viewport = Viewport {
    width: 1280,
    height: 800,
};

/// Background where no element paints (the canvas when the root and body are transparent).
pub const CANVAS_BACKGROUND: Rgba = Rgba::WHITE;

/// Size of the page viewport in CSS px (= device px in phase 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Viewport {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl Viewport {
    /// A viewport with both sides clamped to `1..=MAX_SIDE`.
    pub fn new(width: u32, height: u32) -> Viewport {
        Viewport {
            width: width.clamp(1, MAX_SIDE),
            height: height.clamp(1, MAX_SIDE),
        }
    }
}

/// A rectangle in whole pixels (canvas coordinates).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PxRect {
    /// Left.
    pub x: i32,
    /// Top.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl PxRect {
    /// `PxRect { x, y, width, height }`.
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> PxRect {
        PxRect {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether the point is inside.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let (x, y) = (i64::from(x), i64::from(y));
        x >= i64::from(self.x)
            && x < i64::from(self.x) + i64::from(self.width)
            && y >= i64::from(self.y)
            && y < i64::from(self.y) + i64::from(self.height)
    }

    /// The rectangle in display-list units (1/64 px), saturating.
    pub fn to_units(&self) -> Rect {
        let u = |v: i64| (v * i64::from(PX)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        Rect::new(
            u(i64::from(self.x)),
            u(i64::from(self.y)),
            u(i64::from(self.width)),
            u(i64::from(self.height)),
        )
    }
}

/// Counters of one page, for tests and benchmarks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageStats {
    /// Author style sheets applied.
    pub sheets: usize,
    /// Elements styled.
    pub elements: usize,
    /// Distinct computed styles (style groups).
    pub style_groups: usize,
    /// Boxes in the box tree.
    pub boxes: usize,
    /// Fragments of the current layout.
    pub fragments: usize,
    /// Calls to the shaper's `patina_text::shape`.
    pub shape_calls: u64,
    /// Shaped pieces that stayed truncated by the lookup budget (should be 0).
    pub shape_truncated: u64,
    /// A layout limit dropped content.
    pub layout_truncated: bool,
}

/// Options of [`Page::from_document_with`].
pub struct LoadOptions<'a> {
    /// Loads `<link rel=stylesheet>`.
    pub loader: &'a dyn ResourceLoader,
    /// Fonts (default: [`embedded_fonts`]).
    pub fonts: Arc<FontSet>,
    /// Layout limits.
    pub limits: LayoutLimits,
}

impl Default for LoadOptions<'_> {
    fn default() -> Self {
        LoadOptions {
            loader: &NoResources,
            fonts: embedded_fonts(),
            limits: LayoutLimits::default(),
        }
    }
}

/// A loaded page: document, computed styles, box tree (with all shaped text) and the
/// fragment tree of the current width. Owns no window and no I/O.
pub struct Page {
    doc: Document,
    engine: StyleEngine,
    styles: Styles,
    state: Option<LayoutState>,
    tree: LayoutTree,
    fonts: Arc<FontSet>,
    limits: LayoutLimits,
    raster: Rasterizer,
    viewport: Viewport,
    viewport_dependent: bool,
    stats: PageStats,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("viewport", &self.viewport)
            .field("stats", &self.stats)
            .finish()
    }
}

/// `true` if style sheet text may depend on the viewport size (`@media`, viewport units).
fn depends_on_viewport(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    ["@media", "vw", "vh", "vmin", "vmax"]
        .iter()
        .any(|k| lower.contains(k))
}

impl Page {
    /// Parse `html` (already decoded text) and lay it out for `viewport`, with the embedded
    /// fonts and no linked resources.
    pub fn load(html: &str, viewport: Viewport) -> Page {
        let doc = patina_html::parse_str(html, &ParseOptions::default()).document;
        Page::from_document(doc, viewport)
    }

    /// Decode `bytes` (HTML encoding sniffing; `charset` is the transport label, e.g. from a
    /// `Content-Type` header) and lay the document out for `viewport`.
    pub fn load_bytes(bytes: &[u8], charset: Option<&str>, viewport: Viewport) -> Page {
        let doc = patina_html::parse_bytes(
            &ByteInput {
                bytes,
                override_label: None,
                transport_label: charset.map(str::as_bytes),
                host: None,
                locale: None,
            },
            &ParseOptions::default(),
        )
        .document;
        Page::from_document(doc, viewport)
    }

    /// Lay out a parsed document with the default [`LoadOptions`].
    pub fn from_document(doc: Document, viewport: Viewport) -> Page {
        Page::from_document_with(doc, viewport, &LoadOptions::default())
    }

    /// Lay out a parsed document.
    pub fn from_document_with(doc: Document, viewport: Viewport, opts: &LoadOptions<'_>) -> Page {
        let viewport = Viewport::new(viewport.width, viewport.height);
        let css_viewport = patina_css::Viewport::from_px(viewport.width, viewport.height);
        let mut engine = StyleEngine::new(css_viewport);
        let texts = sheets::collect(&doc, opts.loader);
        let viewport_dependent = texts.iter().any(|t| depends_on_viewport(t));
        let limits = CssLimits::default();
        for css in &texts {
            let (sheet, _errors) = parse_stylesheet(css, Origin::Author, &limits);
            engine.add_sheet(sheet);
        }
        let styles = engine.style_document(&doc);
        let fonts = opts.fonts.clone();
        let (state, tree, shape) = build_layout(&doc, &styles, &fonts, viewport, &opts.limits);
        let mut page = Page {
            doc,
            engine,
            styles,
            state,
            tree,
            fonts,
            limits: opts.limits,
            raster: Rasterizer::new(),
            viewport,
            viewport_dependent,
            stats: PageStats {
                sheets: texts.len(),
                ..PageStats::default()
            },
        };
        page.update_stats(shape);
        page
    }

    fn update_stats(&mut self, shape: (u64, u64)) {
        self.stats.elements = self.styles.element_count();
        self.stats.style_groups = self.styles.group_count();
        self.stats.boxes = self.state.as_ref().map_or(0, LayoutState::box_count);
        self.stats.fragments = self.tree.tree().fragments.len();
        self.stats.shape_calls = shape.0;
        self.stats.shape_truncated = shape.1;
        self.stats.layout_truncated =
            self.state.as_ref().is_none_or(LayoutState::truncated) || self.tree.tree().truncated;
    }

    /// Lay the page out again for a new viewport size. When the style sheets depend on the
    /// viewport (`@media`, viewport units) the document is restyled and its text shaped
    /// again; otherwise only geometry is recomputed ([`Page::relayout`]).
    pub fn resize(&mut self, viewport: Viewport) {
        let viewport = Viewport::new(viewport.width, viewport.height);
        if viewport == self.viewport {
            return;
        }
        if self.viewport_dependent {
            self.engine.set_viewport(patina_css::Viewport::from_px(
                viewport.width,
                viewport.height,
            ));
            self.styles = self.engine.style_document(&self.doc);
            let (state, tree, shape) =
                build_layout(&self.doc, &self.styles, &self.fonts, viewport, &self.limits);
            self.state = state;
            self.tree = tree;
            self.viewport = viewport;
            self.update_stats(shape);
        } else {
            if let Some(st) = self.state.as_mut() {
                st.set_viewport_height(viewport.height.saturating_mul(PX as u32) as i32);
            }
            self.viewport.height = viewport.height;
            self.relayout(viewport.width);
        }
    }

    /// Lay the page out again at `width` px from the cached box tree: no restyle, no
    /// reshaping, no re-segmentation (phase-2 design §7 `relayout_width`).
    pub fn relayout(&mut self, width: u32) {
        let width = width.clamp(1, MAX_SIDE);
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let mut tree = state.layout_at(width as i32 * PX);
        fill_disc_markers(&mut tree, &self.fonts);
        self.tree = LayoutTree::new(tree);
        self.viewport.width = width;
        self.stats.fragments = self.tree.tree().fragments.len();
    }

    /// The document.
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The computed styles.
    pub fn styles(&self) -> &Styles {
        &self.styles
    }

    /// The fragment tree of the current layout.
    pub fn fragments(&self) -> &FragmentTree {
        self.tree.tree()
    }

    /// The fonts the page is shaped with (fragment `FontId(n)` is face `n`).
    pub fn fonts(&self) -> &Arc<FontSet> {
        &self.fonts
    }

    /// The current viewport.
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Counters (see [`PageStats`]).
    pub fn stats(&self) -> PageStats {
        self.stats
    }

    /// Height of the whole document in px (rounded up; at least the viewport height).
    pub fn content_height(&self) -> u32 {
        let h = i64::from(self.tree.tree().content_height.max(0));
        u32::try_from((h + i64::from(PX) - 1) / i64::from(PX)).unwrap_or(u32::MAX)
    }

    /// The colour of the canvas: the background of the root element, else of `<body>`, else
    /// [`CANVAS_BACKGROUND`] (CSS 2.1 §14.2).
    pub fn canvas_background(&self) -> Rgba {
        let t = self.tree.tree();
        let bg = |i: u32| -> Option<Rgba> {
            match &t.fragments.get(i as usize)?.kind {
                FragmentKind::Box { style, .. } => {
                    let c = t.style(*style)?.background_color;
                    (c.a > 0).then(|| Rgba::new(c.r, c.g, c.b, c.a))
                }
                _ => None,
            }
        };
        let Some(root) = t.fragments.get(t.root as usize) else {
            return CANVAS_BACKGROUND;
        };
        let html = root.children.start;
        if root.children.is_empty() {
            return CANVAS_BACKGROUND;
        }
        if let Some(c) = bg(html) {
            return over_white(c);
        }
        let body = t
            .fragments
            .get(html as usize)
            .map(|h| h.children.clone())
            .unwrap_or(0..0)
            .find(|&i| matches!(t.fragments[i as usize].kind, FragmentKind::Box { .. }));
        body.and_then(bg).map_or(CANVAS_BACKGROUND, over_white)
    }

    /// The display list of the page scrolled to `scroll_y` px, with document row `scroll_y`
    /// at canvas row `top`.
    pub fn display_list(&self, scroll_y: i32, top: i32) -> DisplayList {
        let shift = (i64::from(scroll_y) - i64::from(top)) * i64::from(PX);
        let shift = shift.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        build_display_list(&self.tree, &self.tree, shift)
    }

    /// Paint the page into `canvas`: document row `scroll_y` lands on canvas row
    /// `viewport.y`, document column 0 on canvas column 0, and only pixels inside `viewport`
    /// change. The area is cleared to [`Page::canvas_background`] first.
    pub fn paint(&mut self, scroll_y: i32, viewport: PxRect, canvas: &mut Canvas) {
        self.paint_region(scroll_y, viewport, viewport, canvas);
    }

    /// Like [`Page::paint`], but only repaint `dirty` (canvas pixels) inside `viewport`
    /// (used after `Canvas::scroll_rows` to fill the rows that scrolled in).
    pub fn paint_region(
        &mut self,
        scroll_y: i32,
        viewport: PxRect,
        dirty: PxRect,
        canvas: &mut Canvas,
    ) {
        let area = intersect(viewport, dirty);
        if area.width == 0 || area.height == 0 {
            return;
        }
        canvas.fill_rect_px(
            area.x,
            area.y,
            area.width.min(i32::MAX as u32) as i32,
            area.height.min(i32::MAX as u32) as i32,
            self.canvas_background(),
        );
        let list = self.display_list(scroll_y, viewport.y);
        self.raster
            .raster(&list, &FontGlyphs(&self.fonts), canvas, area.to_units());
    }

    /// Move a painted viewport from scroll offset `from` to `to` (px): the rows that stay
    /// visible are copied inside `viewport` (only full-width viewports are moved; others are
    /// repainted) and only the rows that scroll in are painted (phase-2 design §9: blit the
    /// rest). The result equals `paint(to, viewport, canvas)`.
    pub fn scroll_paint(&mut self, from: i32, to: i32, viewport: PxRect, canvas: &mut Canvas) {
        let dy = i64::from(to) - i64::from(from);
        let vh = i64::from(viewport.height);
        let stride = canvas.width as usize;
        let rows_ok = viewport.x == 0
            && viewport.width == canvas.width
            && viewport.y >= 0
            && i64::from(viewport.y) + vh <= i64::from(canvas.height)
            && canvas.pixels.len() >= stride * canvas.height as usize;
        if dy == 0 {
            return;
        }
        if dy.abs() >= vh || !rows_ok {
            self.paint(to, viewport, canvas);
            return;
        }
        let n = dy.unsigned_abs() as usize;
        let top = viewport.y as usize;
        let h = viewport.height as usize;
        let Some(region) = canvas.pixels.get_mut(top * stride..(top + h) * stride) else {
            self.paint(to, viewport, canvas);
            return;
        };
        let exposed = if dy > 0 {
            region.copy_within(n * stride.., 0);
            PxRect::new(0, viewport.y + (h - n) as i32, viewport.width, n as u32)
        } else {
            region.copy_within(..(h - n) * stride, n * stride);
            PxRect::new(0, viewport.y, viewport.width, n as u32)
        };
        self.paint_region(to, viewport, exposed, canvas);
    }

    /// The whole page (height = content height, at most [`MAX_SIDE`]) at the current width.
    pub fn render_full(&mut self) -> Canvas {
        let w = self.viewport.width;
        let h = self.content_height().clamp(1, MAX_SIDE);
        self.render_viewport(0, w, h)
    }

    /// A `width × height` canvas of the page scrolled to `scroll_y` px.
    pub fn render_viewport(&mut self, scroll_y: i32, width: u32, height: u32) -> Canvas {
        let (w, h) = (width.clamp(1, MAX_SIDE), height.clamp(1, MAX_SIDE));
        let mut canvas = Canvas::new(w, h).unwrap_or_default();
        self.paint(scroll_y, PxRect::new(0, 0, w, h), &mut canvas);
        canvas
    }
}

fn over_white(c: Rgba) -> Rgba {
    if c.a == 255 {
        return c;
    }
    let a = u32::from(c.a);
    let mix = |v: u8| ((u32::from(v) * a + 255 * (255 - a) + 127) / 255) as u8;
    Rgba::new(mix(c.r), mix(c.g), mix(c.b), 255)
}

fn intersect(a: PxRect, b: PxRect) -> PxRect {
    let x0 = i64::from(a.x).max(i64::from(b.x));
    let y0 = i64::from(a.y).max(i64::from(b.y));
    let x1 = (i64::from(a.x) + i64::from(a.width)).min(i64::from(b.x) + i64::from(b.width));
    let y1 = (i64::from(a.y) + i64::from(a.height)).min(i64::from(b.y) + i64::from(b.height));
    if x1 <= x0 || y1 <= y0 {
        return PxRect::default();
    }
    PxRect::new(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32)
}

/// Build the box tree and lay it out. Returns the state, the paintable tree and the shaper's
/// `(calls, truncated pieces)`.
fn build_layout(
    doc: &Document,
    styles: &Styles,
    fonts: &FontSet,
    viewport: Viewport,
    limits: &LayoutLimits,
) -> (Option<LayoutState>, LayoutTree, (u64, u64)) {
    let css = CssStyles::new(styles);
    let shaper = TextShaper::new(fonts);
    let width = viewport.width as i32 * PX;
    let input = LayoutInput {
        doc,
        styles: &css,
        fonts: &shaper,
        breaks: &TextBreaker,
        viewport_width: width,
        viewport_height: viewport.height as i32 * PX,
    };
    // Over the box limit: lay out an empty document instead (a few boxes; with the default
    // limits it cannot fail, and if it ever did the page is a blank tree).
    let empty;
    let state = match LayoutState::new(&input, limits) {
        Ok(s) => Some(s),
        Err(_) => {
            empty = patina_html::parse_str("", &ParseOptions::default()).document;
            let input = LayoutInput {
                doc: &empty,
                ..input
            };
            LayoutState::new(&input, &LayoutLimits::default()).ok()
        }
    };
    let mut state = state;
    let mut tree = match state.as_mut() {
        Some(s) => s.layout_at(width),
        None => blank_tree(width, viewport.height as i32 * PX),
    };
    fill_disc_markers(&mut tree, fonts);
    let counters = (shaper.shape_calls(), shaper.truncated_runs());
    (state, LayoutTree::new(tree), counters)
}

/// A tree with only the initial containing block.
fn blank_tree(width: i32, height: i32) -> FragmentTree {
    FragmentTree {
        fragments: vec![patina_layout::Fragment {
            kind: FragmentKind::Box {
                style: patina_layout::StyleId::ANONYMOUS,
                border_box: patina_layout::Rect::new(0, 0, width, height),
                border: patina_layout::Edges::ZERO,
            },
            children: 1..1,
            clip: None,
            node: None,
        }],
        root: 0,
        content_height: height,
        truncated: true,
        styles: Vec::new(),
    }
}

/// The bullet of `list-style-type: disc`.
const BULLET: &str = "\u{2022}";

/// Layout emits `disc` markers as an empty glyph run plus the bullet's rectangle. Shape a
/// bullet glyph into each one, its ink centred on the rectangle.
fn fill_disc_markers(tree: &mut FragmentTree, fonts: &FontSet) {
    let shaper = TextShaper::new(fonts);
    let Some(font_id) = fonts.font_for(Script::Common, '\u{2022}') else {
        return;
    };
    let Some(font) = fonts.get(font_id) else {
        return;
    };
    let mut cache: Option<(i32, patina_layout::GlyphRun)> = None;
    for f in &mut tree.fragments {
        let FragmentKind::Marker {
            marker: ListStyleType::Disc,
            rect,
            run,
            font: mfont,
            size_px,
            origin,
            ..
        } = &mut f.kind
        else {
            continue;
        };
        if !run.is_empty() {
            continue;
        }
        let size = (*size_px * PX as f32) as i32;
        if size <= 0 {
            continue;
        }
        let shaped = match &cache {
            Some((s, r)) if *s == size => r.clone(),
            _ => {
                let mut r = patina_layout::GlyphRun::default();
                shaper.shape(BULLET, patina_layout::FontId(font_id.0), size, &mut r);
                cache = Some((size, r.clone()));
                r
            }
        };
        let Some(&g) = shaped.glyphs.first() else {
            continue;
        };
        let m = font.metrics();
        let (cx, cy) = match font.glyph_bbox(g) {
            Some(b) => (
                m.to_px64((i32::from(b.x_min) + i32::from(b.x_max)) / 2, *size_px),
                m.to_px64((i32::from(b.y_min) + i32::from(b.y_max)) / 2, *size_px),
            ),
            None => (0, 0),
        };
        origin.x = rect.x.saturating_add(rect.width / 2).saturating_sub(cx);
        origin.y = rect.y.saturating_add(rect.height / 2).saturating_add(cy);
        *mfont = patina_layout::FontId(font_id.0);
        *run = shaped;
    }
}
