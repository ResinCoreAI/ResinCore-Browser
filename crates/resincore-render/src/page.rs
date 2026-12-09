//! [`Page`]: one document with its styles, box tree and fragment tree, painted on demand.

use std::sync::Arc;

use resincore_css::{CssLimits, Origin, StyleEngine, Styles, parse_stylesheet};
use resincore_dom::Document;
use resincore_gfx::{Canvas, DisplayList, Rasterizer, Rect, Rgba};
use resincore_html::{ByteInput, ParseOptions};
use resincore_layout::adapters::{CssStyles, ShapeCache, TextShaper};
use resincore_layout::{
    FragmentKind, FragmentTree, LayoutInput, LayoutLimits, LayoutState, ListStyleType, PX, Shaper,
};
use resincore_paint::{
    CanvasBackground, LayoutTree, PaintLimits, PaintParams, build_display_list_params,
};
use resincore_text::{FontSet, Script};

use crate::fonts::{FontGlyphs, embedded_fonts};
use crate::sheets::{self, NoResources, ResourceLoader};

/// Largest canvas side (phase-2 design §13): a viewport side or a full-page height.
pub const MAX_SIDE: u32 = resincore_gfx::MAX_CANVAS_SIDE;

/// Default viewport of `render` and of the window of `open`.
pub const DEFAULT_VIEWPORT: Viewport = Viewport {
    width: 1280,
    height: 800,
};

/// Background where no element paints (the canvas when the root and body are transparent).
pub const CANVAS_BACKGROUND: Rgba = Rgba::WHITE;

/// The canvas of a page drawn in the dark colour scheme (`color-scheme: dark` on the root
/// with a dark preference; the `Canvas` system colour of Chromium's dark scheme).
pub const DARK_CANVAS_BACKGROUND: Rgba = Rgba::new(0x12, 0x12, 0x12, 255);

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
    /// Calls to the shaper's `resincore_text::shape`.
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
    /// The document's URL: `url()` values in linked style sheets are resolved against the
    /// sheet's URL (its `href` against this) when it is given.
    pub base_url: Option<&'a str>,
    /// The user's colour scheme (`prefers-color-scheme`; default light). Applied before the
    /// first style pass ([`Page::set_color_scheme`] changes it later).
    pub color_scheme: resincore_css::ColorScheme,
}

impl Default for LoadOptions<'_> {
    fn default() -> Self {
        LoadOptions {
            loader: &NoResources,
            fonts: embedded_fonts(),
            limits: LayoutLimits::default(),
            base_url: None,
            color_scheme: resincore_css::ColorScheme::Light,
        }
    }
}

/// A loaded page: document, computed styles, box tree (with all shaped text) and the
/// fragment tree of the current width. Owns no window and no I/O.
///
/// Phase-3 interaction state lives in one field per work package (design §20.1), each with
/// its own `impl Page` block in its module, so packages do not edit this file.
pub struct Page {
    pub(crate) doc: Document,
    pub(crate) engine: StyleEngine,
    pub(crate) styles: Styles,
    pub(crate) state: Option<LayoutState>,
    pub(crate) tree: LayoutTree,
    pub(crate) fonts: Arc<FontSet>,
    pub(crate) limits: LayoutLimits,
    pub(crate) raster: Rasterizer,
    pub(crate) viewport: Viewport,
    pub(crate) viewport_dependent: bool,
    pub(crate) stats: PageStats,
    /// Hit testing, focus, selection, find and forms (WP-IX).
    pub(crate) interact: crate::interact::InteractState,
    /// Images: requests, decoded bitmaps, intrinsic sizes (WP-IM).
    pub(crate) images: crate::images::ImageState,
    /// `@font-face` web fonts: requests and the page's font byte budget.
    pub(crate) webfonts: crate::webfonts::WebFontState,
    /// Platform fallback fonts asked of the browser.
    pub(crate) sysfonts: crate::sysfonts::SystemFontState,
    /// Root scroll offset and lifecycle, as the host sets them (WP-BR).
    pub(crate) host: crate::host::HostState,
    /// Shaping and line-break results kept across box-tree builds (WP-L4).
    pub(crate) shapes: ShapeCache,
    /// Incremental layout is on (WP-L4; [`Page::set_incremental_layout`]).
    pub(crate) reuse: bool,
    /// CSS animations and transitions (css-animations design).
    pub(crate) anim: crate::anim::PageAnim,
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
        let doc = resincore_html::parse_str(html, &ParseOptions::default()).document;
        Page::from_document(doc, viewport)
    }

    /// Decode `bytes` (HTML encoding sniffing; `charset` is the transport label, e.g. from a
    /// `Content-Type` header) and lay the document out for `viewport`.
    pub fn load_bytes(bytes: &[u8], charset: Option<&str>, viewport: Viewport) -> Page {
        let out = resincore_html::parse_bytes(
            &ByteInput {
                bytes,
                override_label: None,
                transport_label: charset.map(str::as_bytes),
                host: None,
                locale: None,
            },
            &ParseOptions::default(),
        );
        let mut page = Page::from_document(out.document, viewport);
        // Forms submit in the document's encoding (WP-IX).
        page.set_document_encoding(out.encoding);
        page
    }

    /// Lay out a parsed document with the default [`LoadOptions`].
    pub fn from_document(doc: Document, viewport: Viewport) -> Page {
        Page::from_document_with(doc, viewport, &LoadOptions::default())
    }

    /// Lay out a parsed document.
    pub fn from_document_with(doc: Document, viewport: Viewport, opts: &LoadOptions<'_>) -> Page {
        let viewport = Viewport::new(viewport.width, viewport.height);
        let css_viewport = resincore_css::Viewport::from_px(viewport.width, viewport.height);
        let mut engine = StyleEngine::new(css_viewport);
        engine.set_color_scheme(opts.color_scheme);
        // Presentational attributes and the form-control UA rules (phase-3 design §6.1).
        engine.set_options(resincore_css::StyleOptions {
            presentational_hints: true,
            form_controls: true,
        });
        let mut texts = sheets::collect_sheets(&doc, opts.loader);
        if let Some(base) = opts
            .base_url
            .and_then(|u| resincore_url::Url::parse(u).ok())
        {
            for t in &mut texts {
                if let Some(sheet_url) = t.href.as_deref().and_then(|h| base.join(h).ok()) {
                    t.css = sheets::absolutize_urls(&t.css, &sheet_url);
                }
            }
        }
        let viewport_dependent = texts.iter().any(|t| depends_on_viewport(&t.css));
        let limits = CssLimits::default();
        let mut webfonts = crate::webfonts::WebFontState::default();
        for t in &texts {
            let (sheet, _errors) = parse_stylesheet(&t.css, Origin::Author, &limits);
            webfonts.add_faces(t.href.as_deref(), sheet.font_faces());
            engine.add_sheet(sheet);
        }
        let styles = engine.style_document(&doc);
        let fonts = opts.fonts.clone();
        let shapes = ShapeCache::new();
        let (state, tree, shape) =
            build_layout(&doc, &styles, &fonts, viewport, &opts.limits, &shapes);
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
            interact: Default::default(),
            images: Default::default(),
            webfonts,
            sysfonts: Default::default(),
            host: Default::default(),
            shapes,
            reuse: true,
            anim: Default::default(),
        };
        page.update_stats(shape);
        page
    }

    pub(crate) fn update_stats(&mut self, shape: (u64, u64)) {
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
            self.engine.set_viewport(resincore_css::Viewport::from_px(
                viewport.width,
                viewport.height,
            ));
            // Keep hover / focus / checked state (WP-IX).
            let styles = self
                .engine
                .style_document_with_state(&self.doc, Some(&self.interact.css_state));
            self.set_base_styles(styles);
            self.viewport = viewport;
            self.rebuild_layout();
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
        // New fragments: interaction indexes are stale (WP-IX).
        self.interact.epoch = self.interact.epoch.wrapping_add(1);
        self.stats.fragments = self.tree.tree().fragments.len();
    }

    /// Build the box tree again after the document or its styles changed (`self.styles` is
    /// current) and lay it out for `self.viewport`. Incremental (phase-3 design §6.2, WP-L4):
    /// text shaped before is not shaped again, and unchanged subtrees whose inputs did not
    /// change keep their geometry. The result equals a fresh build.
    pub(crate) fn rebuild_layout(&mut self) {
        let viewport = self.viewport;
        let width = viewport.width as i32 * PX;
        let reuse = self.reuse;
        let updated = match self.state.as_mut().filter(|_| reuse) {
            Some(state) => {
                let css = CssStyles::new(&self.styles);
                let shaper = TextShaper::new(&self.fonts)
                    .with_families(css.families())
                    .with_cache(&self.shapes);
                let breaker = self.shapes.breaker();
                let input = LayoutInput {
                    doc: &self.doc,
                    styles: &css,
                    fonts: &shaper,
                    breaks: &breaker,
                    viewport_width: width,
                    viewport_height: viewport.height as i32 * PX,
                };
                // Images and controls at once: the layout `sync_replaced` would reach.
                let src = crate::replaced::PageReplaced {
                    doc: &self.doc,
                    images: &self.images,
                    controls: crate::interact::ControlSource::new(&self.doc, &self.styles),
                };
                match state.update(&input, &src) {
                    Ok(()) => {
                        let mut tree = state.layout_at(width);
                        fill_disc_markers(&mut tree, &self.fonts);
                        Some((tree, (shaper.shape_calls(), shaper.truncated_runs())))
                    }
                    Err(_) => None,
                }
            }
            None => None,
        };
        let shape = match updated {
            Some((tree, shape)) => {
                self.shapes.sweep();
                self.tree = LayoutTree::new(tree);
                shape
            }
            None => {
                // No state, over a limit, or incremental layout off: the full path (it falls
                // back to an empty page).
                let fresh;
                let cache = if reuse {
                    &self.shapes
                } else {
                    fresh = ShapeCache::new();
                    &fresh
                };
                let (mut state, mut tree, shape) = build_layout(
                    &self.doc,
                    &self.styles,
                    &self.fonts,
                    viewport,
                    &self.limits,
                    cache,
                );
                if let Some(st) = state.as_mut() {
                    st.set_incremental(reuse);
                    // A restyle of a laid-out page: element scroll offsets and image sizes
                    // carry over, as on the incremental path.
                    if let Some(old) = self.state.as_ref() {
                        st.copy_scroll_offsets(old);
                        let src = crate::replaced::PageReplaced {
                            doc: &self.doc,
                            images: &self.images,
                            controls: crate::interact::ControlSource::new(&self.doc, &self.styles),
                        };
                        st.set_replaced(&src);
                        let mut t = st.layout_at(width);
                        fill_disc_markers(&mut t, &self.fonts);
                        tree = LayoutTree::new(t);
                    }
                }
                self.state = state;
                self.tree = tree;
                shape
            }
        };
        // New fragments: interaction indexes are stale (WP-IX).
        self.interact.epoch = self.interact.epoch.wrapping_add(1);
        self.update_stats(shape);
    }

    /// Turn incremental layout (phase-3 design §6.2, WP-L4) on (the default) or off. Off,
    /// every restyle builds the box tree and shapes all text again and every layout is a full
    /// one; the fragments are the same either way. For comparisons and measurements.
    pub fn set_incremental_layout(&mut self, on: bool) {
        self.reuse = on;
        if let Some(st) = self.state.as_mut() {
            st.set_incremental(on);
        }
        if !on {
            self.shapes.clear();
        }
    }

    /// Counters of the last layout's geometry reuse (WP-L4): boxes laid out, subtrees reused.
    pub fn incremental_stats(&self) -> resincore_layout::IncrementalStats {
        self.state
            .as_ref()
            .map(LayoutState::incremental_stats)
            .unwrap_or_default()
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

    /// Height of the whole document in px (at least the viewport height), rounded to the
    /// nearest pixel like Chrome's snapped `scrollHeight`: a page 8881.27 px tall scrolls and
    /// captures 8881 px, not 8882.
    pub fn content_height(&self) -> u32 {
        let h = i64::from(self.tree.tree().content_height.max(0));
        u32::try_from((h + i64::from(PX) / 2) / i64::from(PX)).unwrap_or(u32::MAX)
    }

    /// The colour scheme the page is drawn in: the root element's `color-scheme` resolved
    /// against the user's preference ([`Page::set_color_scheme`]).
    pub fn used_color_scheme(&self) -> resincore_css::ColorScheme {
        let pref = self.engine.color_scheme();
        self.doc
            .get(self.doc.root())
            .and_then(|d| d.children().find(|n| n.is_element()))
            .and_then(|root| self.styles.get(root.id()))
            .map_or(resincore_css::ColorScheme::Light, |s| {
                s.color_scheme.used(pref)
            })
    }

    /// The canvas colour where nothing paints: [`CANVAS_BACKGROUND`], or
    /// [`DARK_CANVAS_BACKGROUND`] when the page is drawn dark.
    fn default_canvas(&self) -> Rgba {
        match self.used_color_scheme() {
            resincore_css::ColorScheme::Dark => DARK_CANVAS_BACKGROUND,
            resincore_css::ColorScheme::Light => CANVAS_BACKGROUND,
        }
    }

    /// The colour of the canvas: the background of the root element, else of `<body>`, else
    /// the default canvas colour (CSS 2.1 §14.2; dark for a page drawn in the dark scheme).
    pub fn canvas_background(&self) -> Rgba {
        let canvas = self.default_canvas();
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
        let Some((html, body)) = self.root_and_body() else {
            return canvas;
        };
        if let Some(c) = bg(html) {
            return over(c, canvas);
        }
        body.and_then(bg).map_or(canvas, |c| over(c, canvas))
    }

    /// The fragments of the root element and of `<body>` (the root's first box child).
    fn root_and_body(&self) -> Option<(u32, Option<u32>)> {
        let t = self.tree.tree();
        let root = t.fragments.get(t.root as usize)?;
        if root.children.is_empty() {
            return None;
        }
        let html = root.children.start;
        let body = t
            .fragments
            .get(html as usize)
            .map(|h| h.children.clone())
            .unwrap_or(0..0)
            .find(|&i| {
                t.fragments
                    .get(i as usize)
                    .is_some_and(|f| matches!(f.kind, FragmentKind::Box { .. }))
            });
        Some((html, body))
    }

    /// The background that propagates to the canvas (CSS Backgrounds 3 §2.11.2): the root
    /// element's when it has one, else `<body>`'s. Its layers cover the whole canvas: the
    /// viewport and the document, whichever is larger.
    fn canvas_layers(&self) -> Option<CanvasBackground> {
        let t = self.tree.tree();
        let (html, body) = self.root_and_body()?;
        let has_background = |i: u32| -> bool {
            let Some(FragmentKind::Box { style, .. }) =
                t.fragments.get(i as usize).map(|f| &f.kind)
            else {
                return false;
            };
            let color = t.style(*style).is_some_and(|s| s.background_color.a > 0);
            let images = t
                .decor(*style)
                .is_some_and(|d| d.images.iter().any(Option::is_some));
            color || images
        };
        let from = if has_background(html) {
            html
        } else {
            body.filter(|&b| has_background(b))?
        };
        let right = match t.fragments.get(html as usize).map(|f| &f.kind) {
            Some(FragmentKind::Box { border_box, .. }) => {
                border_box.x.saturating_add(border_box.width)
            }
            _ => 0,
        };
        let px = |v: u32| i32::try_from(i64::from(v) * i64::from(PX)).unwrap_or(i32::MAX);
        let width = px(self.viewport.width).max(right);
        let height = px(self.viewport.height).max(t.content_height);
        Some(CanvasBackground {
            root: html,
            from,
            area: resincore_paint::Rect::new(0, 0, width.max(0), height.max(0)),
        })
    }

    /// The display list of the page scrolled to `scroll_y` px, with document row `scroll_y`
    /// at canvas row `top`.
    pub fn display_list(&self, scroll_y: i32, top: i32) -> DisplayList {
        let shift = (i64::from(scroll_y) - i64::from(top)) * i64::from(PX);
        let shift = shift.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let px = |v: u32| i32::try_from(i64::from(v) * i64::from(PX)).unwrap_or(i32::MAX);
        let params = PaintParams {
            shift,
            scroll_y: scroll_y.clamp(0, i32::MAX / PX) * PX,
            viewport: Some((px(self.viewport.width), px(self.viewport.height))),
            canvas: self.canvas_layers(),
        };
        // Paint order, scroll containers, fixed / sticky boxes and images (WP-L1).
        let images = crate::replaced::FragmentImages {
            tree: self.tree.tree(),
            images: &self.images,
        };
        let list = build_display_list_params(
            &self.tree,
            &self.tree,
            &images,
            &params,
            &PaintLimits::default(),
        );
        // Selection, find highlights, form control contents and the caret (WP-IX).
        self.decorate_display_list(list, shift)
    }

    /// Paint the page into `canvas`: document row `scroll_y` lands on canvas row
    /// `viewport.y`, document column 0 on canvas column 0, and only pixels inside `viewport`
    /// change. The area is cleared to [`Page::canvas_background`] first.
    pub fn paint(&mut self, scroll_y: i32, viewport: PxRect, canvas: &mut Canvas) {
        self.paint_region(scroll_y, viewport, viewport, canvas);
    }

    /// Paint a whole strip `canvas` of the page scrolled to `scroll_y` px, with document row
    /// `scroll_y` at canvas row `top` (negative or past the strip when the viewport starts
    /// elsewhere): fixed boxes land where the viewport shows them, whichever rows the strip
    /// holds.
    pub fn paint_strip(&mut self, scroll_y: i32, top: i32, canvas: &mut Canvas) {
        let area = PxRect::new(0, 0, canvas.width, canvas.height);
        self.sync_replaced();
        self.sync_inline_svgs();
        self.prepare_interaction();
        canvas.fill_rect_px(
            0,
            0,
            area.width.min(i32::MAX as u32) as i32,
            area.height.min(i32::MAX as u32) as i32,
            self.canvas_background(),
        );
        let list = self.display_list(scroll_y, top);
        self.raster.raster_with_images(
            &list,
            &FontGlyphs(&self.fonts),
            &self.images,
            canvas,
            area.to_units(),
        );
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
        // An image that arrived may resize its box (WP-L1).
        self.sync_replaced();
        self.sync_inline_svgs();
        self.prepare_interaction();
        canvas.fill_rect_px(
            area.x,
            area.y,
            area.width.min(i32::MAX as u32) as i32,
            area.height.min(i32::MAX as u32) as i32,
            self.canvas_background(),
        );
        let list = self.display_list(scroll_y, viewport.y);
        self.raster.raster_with_images(
            &list,
            &FontGlyphs(&self.fonts),
            &self.images,
            canvas,
            area.to_units(),
        );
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
        // Fixed and sticky boxes do not move with the page: repaint (WP-L1).
        if dy.abs() >= vh || !rows_ok || self.has_viewport_anchored() {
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

/// `c` composited over the opaque colour `under`.
fn over(c: Rgba, under: Rgba) -> Rgba {
    if c.a == 255 {
        return c;
    }
    let a = u32::from(c.a);
    let mix = |v: u8, u: u8| ((u32::from(v) * a + u32::from(u) * (255 - a) + 127) / 255) as u8;
    Rgba::new(mix(c.r, under.r), mix(c.g, under.g), mix(c.b, under.b), 255)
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
pub(crate) fn build_layout(
    doc: &Document,
    styles: &Styles,
    fonts: &FontSet,
    viewport: Viewport,
    limits: &LayoutLimits,
    cache: &ShapeCache,
) -> (Option<LayoutState>, LayoutTree, (u64, u64)) {
    let css = CssStyles::new(styles);
    let shaper = TextShaper::new(fonts)
        .with_families(css.families())
        .with_cache(cache);
    let breaker = cache.breaker();
    let width = viewport.width as i32 * PX;
    let input = LayoutInput {
        doc,
        styles: &css,
        fonts: &shaper,
        breaks: &breaker,
        viewport_width: width,
        viewport_height: viewport.height as i32 * PX,
    };
    // Over the box limit: lay out an empty document instead (a few boxes; with the default
    // limits it cannot fail, and if it ever did the page is a blank tree).
    let empty;
    // Form controls get their natural size (WP-IX) and inline `<svg>` elements theirs;
    // images join at paint (WP-L1).
    let no_images = crate::images::ImageState::default();
    let replaced = crate::replaced::PageReplaced {
        doc,
        images: &no_images,
        controls: crate::interact::ControlSource::new(doc, styles),
    };
    let state = match LayoutState::new_with_replaced(&input, &replaced, limits) {
        Ok(s) => Some(s),
        Err(_) => {
            empty = resincore_html::parse_str("", &ParseOptions::default()).document;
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
    cache.sweep();
    let counters = (shaper.shape_calls(), shaper.truncated_runs());
    (state, LayoutTree::new(tree), counters)
}

/// A tree with only the initial containing block.
fn blank_tree(width: i32, height: i32) -> FragmentTree {
    FragmentTree {
        fragments: vec![resincore_layout::Fragment {
            kind: FragmentKind::Box {
                style: resincore_layout::StyleId::ANONYMOUS,
                border_box: resincore_layout::Rect::new(0, 0, width, height),
                border: resincore_layout::Edges::ZERO,
            },
            children: 1..1,
            clip: None,
            node: None,
            paint: resincore_layout::FragmentPaint::default(),
        }],
        root: 0,
        content_height: height,
        truncated: true,
        styles: Vec::new(),
        decor: Vec::new(),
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
    let mut cache: Option<(i32, resincore_layout::GlyphRun)> = None;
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
                let mut r = resincore_layout::GlyphRun::default();
                shaper.shape(BULLET, resincore_layout::FontId(font_id.0), size, &mut r);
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
        *mfont = resincore_layout::FontId(font_id.0);
        *run = std::sync::Arc::new(shaped);
    }
}
