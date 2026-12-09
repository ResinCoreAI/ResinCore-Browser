//! What paint reads from layout and style: a small view of the fragment tree of phase-2 design
//! §7 and of the computed styles of §4.
//!
//! `resincore-layout` and `resincore-css` are written in parallel with this crate, so paint does not
//! name their types. The integration step implements [`FragmentSource`] for
//! `resincore_layout::FragmentTree` and [`StyleSource`] for `resincore_css::Styles` (both traits are
//! local to this crate, so the impls can live here once those crates land). The mapping is
//! one field to one field; see the docs of each type for the conventions WP-L must follow.

use core::ops::Range;

use crate::types::{FontId, Point, Rect, Rgba, StyleId};

/// A flat fragment tree: fragments in a `Vec`, children as index ranges (§7).
pub trait FragmentSource {
    /// Index of the root fragment.
    fn root(&self) -> u32;
    /// Number of fragments (`FragmentTree::fragments.len()`).
    fn len(&self) -> usize;
    /// True when the tree has no fragments.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The fragment at `index`, or `None` if the index is out of range.
    fn fragment(&self, index: u32) -> Option<FragmentView<'_>>;
}

/// One fragment, borrowed from the tree.
#[derive(Clone, Debug)]
pub struct FragmentView<'a> {
    /// What the fragment draws.
    pub kind: FragmentKindView<'a>,
    /// Children in tree order. The display-list builder derives the CSS 2.1 Appendix E paint
    /// order from each fragment's [`PaintView`] (layer, z, stacking context, tree order); with
    /// [`PaintView::default`] everywhere that is plain index order after this fragment's own
    /// background and border.
    pub children: Range<u32>,
    /// Clip for the children only (from `overflow: hidden`), in document coordinates. The
    /// fragment's own background and border are not clipped by it.
    pub clip: Option<Rect>,
    /// Paint order, scrolling and positioning facts (phase 3, WP-L1). Fixtures use
    /// [`PaintView::default`]: every box is an in-flow block.
    pub paint: PaintView,
}

/// How a fragment takes part in the CSS 2.1 Appendix E paint order (mirrors
/// `resincore_layout::PaintLayer`). Text and marker fragments are always inline content.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LayerView {
    /// In-flow, non-positioned block-level box.
    #[default]
    Block,
    /// A piece of a non-positioned inline box.
    Inline,
    /// Non-positioned atomic inline, painted atomically in the inline phase.
    Atomic,
    /// Non-positioned float, painted atomically in the float phase.
    Float,
    /// Positioned box with `z-index: auto`, painted atomically in tree order in the
    /// `z-index: 0` layer of [`PaintView::context`].
    Positioned,
    /// A stacking context, painted whole at [`PaintView::z`] in [`PaintView::context`].
    Context,
}

/// "No fragment" in [`PaintView`] links.
pub const NO_FRAGMENT: u32 = u32::MAX;

/// Sticky constraints (CSS Positioned Layout 3 §3.4), document coordinates, 1/64 px.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StickyView {
    /// `top`, `right`, `bottom`, `left`; `None` = `auto`.
    pub insets: [Option<i32>; 4],
    /// Area the border box must stay in.
    pub limit: Rect,
    /// The scroll container it sticks in ([`NO_FRAGMENT`] = the viewport).
    pub scroller: u32,
}

/// Paint facts of one fragment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PaintView {
    /// Paint layer.
    pub layer: LayerView,
    /// `z-index` of a stacking context.
    pub z: i32,
    /// Group opacity of a stacking context (255 = opaque).
    pub opacity: u8,
    /// Tree order; ties within a layer keep it.
    pub order: u32,
    /// Stacking context of a positioned box or stacking context ([`NO_FRAGMENT`] = the root).
    pub context: u32,
    /// `position: fixed`: does not move with the root scroll offset.
    pub fixed: bool,
    /// Scroll container offset (x, y), 1/64 px: the children are drawn inside a
    /// `PushScroll` of [`FragmentView::clip`].
    pub scroll: Option<[i32; 2]>,
    /// Sticky constraints.
    pub sticky: Option<StickyView>,
    /// Content box of a replaced element with an image (document coordinates).
    pub image: Option<Rect>,
}

impl Default for PaintView {
    fn default() -> Self {
        PaintView {
            layer: LayerView::Block,
            z: 0,
            opacity: 255,
            order: 0,
            context: NO_FRAGMENT,
            fixed: false,
            scroll: None,
            sticky: None,
            image: None,
        }
    }
}

/// Image keys of replaced fragments (phase-3 design §7): the page issues them.
pub trait ImageKeys {
    /// The `Item::Image` key of fragment `fragment` (one with [`PaintView::image`]), or `None`
    /// to draw nothing.
    fn image_key(&self, fragment: u32) -> Option<u32>;

    /// The `Item::Image` key and natural size (CSS px) of the `url()` image of background
    /// layer `layer` (index into `BoxDecor::images`, top first) of fragment `fragment`, once
    /// it can be drawn.
    fn background(&self, fragment: u32, layer: usize) -> Option<(u32, (u32, u32))> {
        let _ = (fragment, layer);
        None
    }
}

/// No images.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoImageKeys;

impl ImageKeys for NoImageKeys {
    fn image_key(&self, _fragment: u32) -> Option<u32> {
        None
    }
}

/// The drawable part of a fragment.
#[derive(Clone, Debug)]
pub enum FragmentKindView<'a> {
    /// A box: background and border come from its computed style.
    Box {
        /// Computed style of the box.
        style: StyleId,
        /// Border box in document coordinates, 1/64 px.
        border_box: Rect,
    },
    /// A shaped text run.
    Text(TextView<'a>),
    /// A list marker. Markers are text: layout shapes the bullet (`•`, U+2022, for `disc`) or
    /// the counter string (`decimal`, `thai`) into a glyph run.
    Marker(TextView<'a>),
}

/// A shaped run positioned in the document. Field names follow `resincore_text::GlyphRun`.
#[derive(Clone, Copy, Debug)]
pub struct TextView<'a> {
    /// Glyph ids.
    pub glyphs: &'a [u16],
    /// Advance of each glyph, 1/64 px. Missing entries count as 0.
    pub advances: &'a [i32],
    /// Mark-positioning offset of each glyph, 1/64 px, **y up** (the GPOS convention): the
    /// glyph is drawn at `(pen_x + dx, baseline_y - dy)`. Missing entries count as `(0, 0)`.
    pub offsets: &'a [(i32, i32)],
    /// Font of every glyph.
    pub font: FontId,
    /// Font size in px (§7 has no size on `FragmentKind::Text`; layout must supply it).
    pub size_px: f32,
    /// Left end of the run's baseline in document coordinates, 1/64 px.
    pub origin: Point,
    /// Text colour. Layout gives hidden text (`visibility: hidden`) alpha 0 or omits it.
    pub color: Rgba,
    /// Text decoration lines and their geometry.
    pub decoration: Decoration,
}

/// Text decoration of a run (`text-decoration-line`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Decoration {
    /// Draw an underline.
    pub underline: bool,
    /// Draw a line-through.
    pub line_through: bool,
    /// Line colour (`text-decoration-color` of the decorating box); `None` draws the lines in
    /// the run's colour. Additive (phase 3, WP-FT).
    pub color: Option<Rgba>,
    /// Optional geometry from the font (`post` and `OS/2` tables). When `None`, paint uses
    /// size-based defaults (see [`DecorationMetrics::from_size`]).
    pub metrics: Option<DecorationMetrics>,
}

/// Where decoration lines go, relative to the baseline, 1/64 px, **y down**.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct DecorationMetrics {
    /// Top of the underline below the baseline (positive = below).
    pub underline_offset: i32,
    /// Underline thickness.
    pub underline_thickness: i32,
    /// Top of the line-through relative to the baseline (negative = above).
    pub strikeout_offset: i32,
    /// Line-through thickness.
    pub strikeout_thickness: i32,
}

impl DecorationMetrics {
    /// Defaults for a font of `size_64` (1/64 px) when the font gives no metrics: thickness
    /// `max(1 px, size / 14)`, underline `size / 10` below the baseline, line-through centred
    /// `0.3 em` above it.
    pub fn from_size(size_64: i32) -> Self {
        let s = size_64.max(0);
        let thick = (s / 14).max(64);
        Self {
            underline_offset: s / 10,
            underline_thickness: thick,
            strikeout_offset: -(s * 3 / 10) - thick / 2,
            strikeout_thickness: thick,
        }
    }
}

/// The paint-relevant part of a computed style.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct BoxStyle {
    /// `background-color` (transparent paints nothing).
    pub background: Rgba,
    /// Used border widths, 1/64 px: top, right, bottom, left. Layout's border box already
    /// includes them; paint only needs them to draw.
    pub border_widths: [i32; 4],
    /// `border-*-color`: top, right, bottom, left.
    pub border_colors: [Rgba; 4],
    /// `border-*-style` is `solid` (true) or anything else (false: not drawn in phase 2).
    pub border_solid: [bool; 4],
    /// Padding, 1/64 px: top, right, bottom, left (where the content box of
    /// `background-origin` / `-clip: content-box` is). Percentages, which need the containing
    /// block, count as 0.
    pub padding: [i32; 4],
    /// `visibility: visible`. A hidden box paints no background or border; its children are
    /// still visited.
    pub visible: bool,
    /// Background images, box shadows and corner radii (modern-css design §5).
    pub decor: Option<std::sync::Arc<resincore_css::decor::BoxDecor>>,
}

/// Computed styles, looked up by id.
pub trait StyleSource {
    /// The paint-relevant style for `style`, or `None` (paints nothing) if unknown.
    fn box_style(&self, style: StyleId) -> Option<BoxStyle>;
}
