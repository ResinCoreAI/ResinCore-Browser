//! Block and inline layout producing a flat fragment tree (phase-2 design §7).
//!
//! # Pipeline
//!
//! 1. **Box tree** ([`LayoutState::new`]): one iterative walk over the DOM builds boxes with
//!    CSS 2.1 anonymous boxes, `display: none`, white-space processing, list markers, and one
//!    inline formatting context per block container with inline content. Text is shaped and
//!    its break opportunities found here, once.
//! 2. **Geometry** ([`LayoutState::layout_at`], [`relayout_width`]): an explicit frame stack
//!    (no recursion over box depth) lays out block formatting contexts, margin collapsing,
//!    floats and clearance, line boxes, and relative/absolute positioning; then a breadth-first
//!    pass emits the [`FragmentTree`]. Only this stage depends on the width, so
//!    [`relayout_width`] reuses all shaping and segmentation.
//!
//! # Adapters
//!
//! Layout depends on `resincore-css` and `resincore-text` only through three traits. The real
//! implementations are in [`adapters`]:
//!
//! | Trait | Real implementation |
//! |---|---|
//! | [`StyleSource`] | [`adapters::CssStyles`] over `resincore_css::Styles`: the layout [`StyleId`] is the css group index; every group is converted once (`line-height: <number>` resolved to px per group, `display` outside the phase-2 set → `Block`, `font-family` lists interned into [`FontQuery::family`]) |
//! | [`Shaper`] | [`adapters::TextShaper`] over `resincore_text::FontSet` + `shape_with_stats`: per-character font fallback, metrics from `Font::metrics` at `size / 64` px, long runs shaped in pieces cut at break opportunities, Thai clusters coarsened to Thai Character Clusters, glyph offsets returned **y up** |
//! | [`LineBreaker`] | [`adapters::TextBreaker`]: `resincore_text::line_breaks` over the whole paragraph |
//!
//! The test implementations are in [`fixtures`].
//!
//! # Known approximations (phase 2)
//!
//! - `vertical-align` is always `baseline`; tables are laid out as nested blocks.
//! - Preserved tabs advance a fixed 8 spaces (no tab stops).
//! - An absolutely positioned box whose nearest positioned ancestor is an inline box uses
//!   the nearest block container instead (CSS 2.1 §10.1 item 4 wants the inline's box).
//! - The walk that collapses a box's top margin with its first descendants stops after
//!   4,096 boxes (deeper margins are ignored; pathological inputs only).
//! - Shaping runs longer than 256 KiB are shaped in pieces cut after a space.
//!
//! # Known approximations (phase 3, positioning and replaced elements)
//!
//! - Replaced elements are sized from a [`ReplacedSource`] (natural size, attributes, CSS);
//!   without one, `<img>` falls back to its `width`/`height` attributes or its alt text.
//! - Intrinsic size keywords (`fit-content`, `min-content`, `max-content`) are not supported.
//! - A sticky box's offset is computed at paint time from its scrollport and containing block;
//!   hit testing does not yet apply it (nor scroll container offsets).
//!
//! # Limits and safety
//!
//! No `unsafe`, no panics on any input, no recursion over input depth; every structure is
//! bounded by [`LayoutLimits`]. Adapter output is sanitized before use.

pub mod adapters;
mod boxtree;
pub mod fixtures;
mod flex;
mod flow;
mod fragment;
mod geom;
mod grid;
mod incremental;
mod inline;
mod measure;
mod multicol;
mod overflow;
mod positioned;
mod replaced;
mod stacking;
mod style;
mod table;
mod text;

use resincore_dom::Document;

pub use fragment::{
    Decoration, Fragment, FragmentKind, FragmentPaint, FragmentTree, NO_FRAGMENT, PaintLayer,
    ScrollInfo, StickyInfo,
};
pub use geom::{Edges, MAX_COORD, PX, Point, Rect};
pub use grid::spec::{
    GridAreas, GridLine, GridSpec, RepeatCount, TrackBreadth, TrackEntry, TrackSize,
};
pub use incremental::IncrementalStats;
pub use replaced::{NoReplaced, ReplacedContent, ReplacedSource};
pub use style::{
    AlignContent, AlignItems, AspectRatio, BorderCollapse, BorderStyle, BoxSizing, CaptionSide,
    Clear, ColumnFill, DecorationLines, Display, DisplayInside, EmptyCells, FLEX_FACTOR_SCALE,
    FlexBasis, FlexDirection, FlexWrap, Float, FontQuery, JustifyContent, LayoutStyle, Length,
    LineBreakStrictness, LineHeight, ListStyleType, Overflow, OverflowAxis, OverflowWrap, Position,
    Rgba, SizeKeyword, SizeKeywords, StyleId, StyleSource, TableLayout, TextAlign, TextTransform,
    TextWrapStyle, Translation, VerticalAlign, Visibility, WhiteSpace, WordBreak,
};
pub use text::{
    BreakKind, FontId, FontMetrics, GlyphRun, LineBreakOptions, LineBreaker, MAX_GLYPHS_PER_RUN,
    Shaper, sanitize_breaks, sanitize_run, sanitize_spans,
};

/// Input of [`layout`] (phase-2 design §7, with the adapters of the crate docs in place of
/// `&Styles` / `&FontSet`).
#[derive(Clone, Copy)]
pub struct LayoutInput<'a> {
    /// The document.
    pub doc: &'a Document,
    /// Computed styles.
    pub styles: &'a dyn StyleSource,
    /// Fonts and shaping.
    pub fonts: &'a dyn Shaper,
    /// Break opportunities (addition: `line_breaks` is a free function in `resincore-text`).
    pub breaks: &'a dyn LineBreaker,
    /// Viewport width in 1/64 px.
    pub viewport_width: i32,
    /// Viewport height in 1/64 px (addition: the initial containing block's height, for
    /// percentage heights and `position: absolute/fixed` against the viewport).
    pub viewport_height: i32,
}

/// Limits of one layout (phase-2 design §13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutLimits {
    /// Boxes in the box tree; more is [`LayoutError::TooManyBoxes`]. Default 4,000,000.
    pub max_boxes: u32,
    /// Depth of the box tree; deeper elements get no box and their content is laid out flat
    /// in the deepest box. Default 1,024.
    pub max_depth: u32,
    /// Fragments in the output; the rest is dropped and the tree marked truncated.
    /// Default 16,000,000.
    pub max_fragments: u32,
    /// Bytes of paragraph text over all inline formatting contexts; the rest is dropped and
    /// the tree marked truncated. Default 256 MiB.
    pub max_text_bytes: usize,
}

impl Default for LayoutLimits {
    fn default() -> Self {
        Self {
            max_boxes: 4_000_000,
            max_depth: 1_024,
            max_fragments: 16_000_000,
            max_text_bytes: 256 << 20,
        }
    }
}

/// Why layout failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutError {
    /// The box tree would exceed [`LayoutLimits::max_boxes`].
    TooManyBoxes,
}

impl core::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LayoutError::TooManyBoxes => f.write_str("layout box limit exceeded"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// The box tree with all shaped text and break opportunities (owned: it borrows neither the
/// document nor the adapters), plus the cached intrinsic widths. Lay it out again at another
/// width with [`relayout_width`].
#[derive(Clone, Debug)]
pub struct LayoutState {
    st: boxtree::State,
    intrinsic: Vec<Option<(i32, i32)>>,
    limits: LayoutLimits,
    viewport_width: i32,
    viewport_height: i32,
    /// Scroll offsets of scroll containers by element (WP-L1); clamped at each layout.
    scroll: std::collections::HashMap<resincore_dom::NodeId, (i32, i32)>,
    /// The previous geometry pass and the dirty-box bookkeeping (WP-L4).
    inc: incremental::Incr,
    /// Boxes whose `min-content` / `max-content` sizes were resolved, and the style made for
    /// each (`measure::resolve_size_keywords`).
    keyword_styles: std::collections::HashMap<u32, u32>,
}

impl LayoutState {
    /// Build the box tree and prepare text (addition: §7 has no constructor for the state).
    /// Replaced elements get their size from attributes and CSS only ([`NoReplaced`]).
    pub fn new(input: &LayoutInput<'_>, limits: &LayoutLimits) -> Result<LayoutState, LayoutError> {
        LayoutState::new_with_replaced(input, &NoReplaced, limits)
    }

    /// Like [`LayoutState::new`], with the natural sizes of replaced elements from `replaced`
    /// (phase-3 design §6.3). `<img>` is always replaced; any other element without children
    /// that `replaced` answers for (form controls) becomes a replaced box too.
    pub fn new_with_replaced(
        input: &LayoutInput<'_>,
        replaced: &dyn ReplacedSource,
        limits: &LayoutLimits,
    ) -> Result<LayoutState, LayoutError> {
        let st = boxtree::build(
            input.doc,
            input.styles,
            input.fonts,
            input.breaks,
            replaced,
            limits,
            None,
        )?;
        let n = st.boxes.len();
        let mut state = LayoutState {
            st,
            intrinsic: vec![None; n],
            limits: *limits,
            viewport_width: input.viewport_width.clamp(0, MAX_COORD),
            viewport_height: input.viewport_height.clamp(0, MAX_COORD),
            scroll: std::collections::HashMap::new(),
            inc: incremental::Incr::default(),
            keyword_styles: std::collections::HashMap::new(),
        };
        state.resolve_size_keywords();
        Ok(state)
    }

    /// Build the box tree again after the document or its styles changed, keeping what the
    /// next layout can reuse (phase-3 design §6.2, WP-L4): boxes equal to their previous
    /// version keep their intrinsic widths, and the geometry of every unchanged subtree whose
    /// inputs did not change is copied instead of computed. The result of the next
    /// [`LayoutState::layout_at`] equals that of a new state built from the same input.
    ///
    /// Paragraphs whose text, items and styles equal those of the paragraph with the same
    /// index in the previous tree take its shaped glyphs and break opportunities as they are
    /// (WP-BN), so `input.fonts` and `input.breaks` must shape and break like the ones the
    /// previous tree was built with (the same fonts). Other paragraphs are shaped again,
    /// through the caches of `input.fonts` / `input.breaks` if they have them
    /// ([`adapters::ShapeCache`]). The viewport height is taken from `input`; the width is
    /// the one of the next layout.
    pub fn update(
        &mut self,
        input: &LayoutInput<'_>,
        replaced: &dyn ReplacedSource,
    ) -> Result<(), LayoutError> {
        let new = boxtree::build(
            input.doc,
            input.styles,
            input.fonts,
            input.breaks,
            replaced,
            &self.limits,
            Some(&self.st),
        )?;
        let old = std::mem::replace(&mut self.st, new);
        self.inc.rebuilt(&old, &mut self.st, &mut self.intrinsic);
        // The new tree has its own style indices: resolve the size keywords afresh.
        self.keyword_styles.clear();
        self.resolve_size_keywords();
        self.viewport_height = input.viewport_height.clamp(0, MAX_COORD);
        Ok(())
    }

    /// Counters of the last layout: boxes laid out, subtrees reused (WP-L4).
    pub fn incremental_stats(&self) -> IncrementalStats {
        self.inc.stats()
    }

    /// Turn geometry reuse on (the default) or off; off, every layout is a full one.
    pub fn set_incremental(&mut self, on: bool) {
        self.inc.set_enabled(on);
    }

    /// Ask `replaced` again for the content of every replaced box (an image arrived or
    /// failed). Returns `true` when an answer changed: the next layout then uses it, and boxes
    /// whose size comes from attributes or CSS keep their geometry.
    pub fn set_replaced(&mut self, replaced: &dyn ReplacedSource) -> bool {
        let before = self.st.replaced.clone();
        let changed = replaced::refresh(&mut self.st, replaced);
        if changed {
            // Only the changed boxes and their ancestors are laid out again (WP-L4); the
            // intrinsic size keywords are resolved again from the updated widths (WP-L2b).
            self.inc
                .replaced_changed(&mut self.st, &before, &mut self.intrinsic);
            self.resolve_size_keywords();
        }
        changed
    }

    /// Intrinsic size keywords of `width` / `min-width` / `max-width` as lengths (they depend
    /// on intrinsic widths only, which change when replaced content does).
    fn resolve_size_keywords(&mut self) {
        measure::resolve_size_keywords(&mut self.st, &mut self.intrinsic, &mut self.keyword_styles);
    }

    /// Set the scroll offset (1/64 px) of the scroll container generated by `node`; the next
    /// layout clamps it to the container's range and reports it in
    /// [`FragmentPaint::scroll`]. Offsets of at most 65,536 elements are kept.
    pub fn set_scroll_offset(&mut self, node: resincore_dom::NodeId, x: i32, y: i32) {
        let v = (x.clamp(0, MAX_COORD), y.clamp(0, MAX_COORD));
        if v == (0, 0) {
            self.scroll.remove(&node);
        } else if self.scroll.len() < 65_536 || self.scroll.contains_key(&node) {
            self.scroll.insert(node, v);
        }
    }

    /// Take the scroll offsets of `from` (a state of the same document built before this
    /// one), replacing this state's.
    pub fn copy_scroll_offsets(&mut self, from: &LayoutState) {
        self.scroll.clone_from(&from.scroll);
    }

    /// The scroll offset last set for `node` (unclamped), `(0, 0)` if none.
    pub fn scroll_offset(&self, node: resincore_dom::NodeId) -> (i32, i32) {
        self.scroll.get(&node).copied().unwrap_or((0, 0))
    }

    /// Lay out at viewport width `width` (1/64 px), keeping the viewport height.
    /// Boxes that did not change since the previous layout and whose inputs are the same
    /// reuse its geometry (WP-L4); the result equals a full layout.
    pub fn layout_at(&mut self, width: i32) -> FragmentTree {
        self.viewport_width = width.clamp(0, MAX_COORD);
        let _ = self.inc.tree(&self.st);
        let (tree, out) = flow::run(
            &self.st,
            &mut self.intrinsic,
            &self.limits,
            self.viewport_width,
            self.viewport_height,
            &self.scroll,
            self.inc.input(),
        );
        self.inc.finish(out, &mut self.st);
        tree
    }

    /// Change the viewport height used by the next layout (addition).
    pub fn set_viewport_height(&mut self, height: i32) {
        self.viewport_height = height.clamp(0, MAX_COORD);
    }

    /// The width of the last layout.
    pub fn viewport_width(&self) -> i32 {
        self.viewport_width
    }

    /// Number of boxes in the box tree (the initial containing block included).
    pub fn box_count(&self) -> usize {
        self.st.boxes.len()
    }

    /// Text was dropped while building (a limit was hit).
    pub fn truncated(&self) -> bool {
        self.st.truncated
    }
}

/// Lay out a document (phase-2 design §7).
pub fn layout(input: &LayoutInput<'_>, limits: &LayoutLimits) -> Result<FragmentTree, LayoutError> {
    let mut state = LayoutState::new(input, limits)?;
    Ok(state.layout_at(input.viewport_width))
}

/// [`layout`] with the natural sizes of replaced elements from `replaced` (phase-3 design
/// §6.3; addition: [`LayoutInput`] keeps its phase-2 fields so existing callers compile).
pub fn layout_with_replaced(
    input: &LayoutInput<'_>,
    replaced: &dyn ReplacedSource,
    limits: &LayoutLimits,
) -> Result<FragmentTree, LayoutError> {
    let mut state = LayoutState::new_with_replaced(input, replaced, limits)?;
    Ok(state.layout_at(input.viewport_width))
}

/// Lay out again at `new_width` (1/64 px) without reshaping or re-segmenting text.
pub fn relayout_width(tree: &mut LayoutState, new_width: i32) -> FragmentTree {
    tree.layout_at(new_width)
}
