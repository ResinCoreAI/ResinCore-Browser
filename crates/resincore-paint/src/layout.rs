//! [`FragmentSource`] and [`StyleSource`] for `resincore_layout::FragmentTree`.
//!
//! [`LayoutTree`] owns a fragment tree and presents it to [`crate::build_display_list`]. The
//! mapping is field to field:
//!
//! - Box fragments read their background, border colours and border styles from
//!   `FragmentTree::styles`. Layout's used border widths travel per fragment (an inline box
//!   split over lines has no left/right border where it continues), so a box whose widths
//!   differ from its style's gets a synthetic [`StyleId`] that names the fragment
//!   (`FRAGMENT_STYLE | index`); [`StyleSource::box_style`] resolves it.
//! - Text fragments: glyph offsets are already y up (`resincore_layout::adapters::TextShaper`),
//!   decoration geometry comes from layout's `Decoration`.
//! - Markers: their glyph run. A `disc` marker from layout has an empty run (the bullet is a
//!   rectangle to fill as a circle); the integration crate shapes a bullet glyph into it.
//!
//! Decoration lines are drawn in layout's `Decoration::color`: the `text-decoration-color` of
//! the box that set `text-decoration` (one colour per run: the innermost decorating box wins).

use resincore_layout::{BorderStyle, FragmentKind, FragmentTree, Visibility};

use crate::fragment::{
    BoxStyle, Decoration, DecorationMetrics, FragmentKindView, FragmentSource, FragmentView,
    LayerView, PaintView, StickyView, StyleSource, TextView,
};
use crate::types::{FontId, Point, Rect, Rgba, StyleId};

/// High bit of a synthetic style id: the low bits are a fragment index.
pub const FRAGMENT_STYLE: u32 = 1 << 31;

/// A fragment tree that paint can read (see the module docs).
#[derive(Clone, Debug)]
pub struct LayoutTree {
    tree: FragmentTree,
}

impl LayoutTree {
    /// Wrap `tree`.
    pub fn new(tree: FragmentTree) -> LayoutTree {
        LayoutTree { tree }
    }

    /// The fragment tree.
    pub fn tree(&self) -> &FragmentTree {
        &self.tree
    }

    /// The fragment tree, for changes before painting (e.g. shaping disc markers).
    pub fn tree_mut(&mut self) -> &mut FragmentTree {
        &mut self.tree
    }

    /// Unwrap.
    pub fn into_tree(self) -> FragmentTree {
        self.tree
    }

    fn base_style(&self, id: resincore_layout::StyleId) -> Option<BoxStyle> {
        let s = self.tree.style(id)?;
        let c = |c: resincore_layout::Rgba| Rgba::new(c.r, c.g, c.b, c.a);
        Some(BoxStyle {
            background: c(s.background_color),
            border_widths: s.used_border(),
            border_colors: s.border_color.map(c),
            border_solid: s.border_style.map(|b| b == BorderStyle::Solid),
            padding: s.padding.map(|l| match l {
                resincore_layout::Length::Px(v) | resincore_layout::Length::Calc(v, 0) => v.max(0),
                _ => 0,
            }),
            visible: s.visibility == Visibility::Visible,
            decor: self.tree.decor(id).cloned(),
        })
    }
}

fn rect(r: &resincore_layout::Rect) -> Rect {
    Rect::new(r.x, r.y, r.width, r.height)
}

fn paint_view(p: &resincore_layout::FragmentPaint) -> PaintView {
    use resincore_layout::PaintLayer as L;
    PaintView {
        layer: match p.layer {
            L::Block => LayerView::Block,
            L::Inline => LayerView::Inline,
            L::Atomic => LayerView::Atomic,
            L::Float => LayerView::Float,
            L::Positioned => LayerView::Positioned,
            L::Context => LayerView::Context,
        },
        z: p.z,
        opacity: p.opacity,
        order: p.order,
        context: p.context,
        fixed: p.fixed,
        scroll: p.scroll.map(|s| [s.offset.0, s.offset.1]),
        sticky: p.sticky.map(|s| StickyView {
            insets: s.insets,
            limit: rect(&s.limit),
            scroller: s.scroller,
        }),
        image: p.replaced.as_ref().map(rect),
    }
}

fn point(p: &resincore_layout::Point) -> Point {
    Point::new(p.x, p.y)
}

fn color(c: &resincore_layout::Rgba) -> Rgba {
    Rgba::new(c.r, c.g, c.b, c.a)
}

impl FragmentSource for LayoutTree {
    fn root(&self) -> u32 {
        self.tree.root
    }

    fn len(&self) -> usize {
        self.tree.fragments.len()
    }

    fn fragment(&self, index: u32) -> Option<FragmentView<'_>> {
        let f = self.tree.fragments.get(index as usize)?;
        let kind = match &f.kind {
            FragmentKind::Box {
                style,
                border_box,
                border,
            } => {
                let widths = [border.top, border.right, border.bottom, border.left];
                let own = self
                    .tree
                    .style(*style)
                    .is_some_and(|s| s.used_border() == widths);
                let id = if own || index >= FRAGMENT_STYLE {
                    StyleId(style.0)
                } else {
                    StyleId(FRAGMENT_STYLE | index)
                };
                FragmentKindView::Box {
                    style: id,
                    border_box: rect(border_box),
                }
            }
            FragmentKind::Text {
                run,
                font,
                size_px,
                origin,
                color: c,
                decoration: d,
            } => FragmentKindView::Text(TextView {
                glyphs: &run.glyphs,
                advances: &run.advances,
                offsets: &run.offsets,
                font: FontId(font.0),
                size_px: *size_px,
                origin: point(origin),
                color: color(c),
                decoration: Decoration {
                    underline: d.underline,
                    line_through: d.line_through,
                    color: Some(color(&d.color)),
                    metrics: Some(DecorationMetrics {
                        underline_offset: d.underline_offset,
                        underline_thickness: d.thickness,
                        strikeout_offset: d.line_through_offset,
                        strikeout_thickness: d.thickness,
                    }),
                },
            }),
            FragmentKind::Marker {
                color: c,
                run,
                font,
                size_px,
                origin,
                ..
            } => FragmentKindView::Marker(TextView {
                glyphs: &run.glyphs,
                advances: &run.advances,
                offsets: &run.offsets,
                font: FontId(font.0),
                size_px: *size_px,
                origin: point(origin),
                color: color(c),
                decoration: Decoration::default(),
            }),
        };
        Some(FragmentView {
            kind,
            children: f.children.clone(),
            clip: f.clip.as_ref().map(rect),
            paint: paint_view(&f.paint),
        })
    }
}

impl StyleSource for LayoutTree {
    fn box_style(&self, style: StyleId) -> Option<BoxStyle> {
        if style.0 == resincore_layout::StyleId::ANONYMOUS.0 {
            return None;
        }
        if style.0 & FRAGMENT_STYLE == 0 {
            return self.base_style(resincore_layout::StyleId(style.0));
        }
        let f = self
            .tree
            .fragments
            .get((style.0 & !FRAGMENT_STYLE) as usize)?;
        let FragmentKind::Box {
            style: id, border, ..
        } = &f.kind
        else {
            return None;
        };
        let mut s = self.base_style(*id)?;
        s.border_widths = [border.top, border.right, border.bottom, border.left];
        Some(s)
    }
}
