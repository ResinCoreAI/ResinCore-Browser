//! The output: a flat [`FragmentTree`] (phase-2 design §7).
//!
//! - Fragments live in one `Vec`; the children of a fragment are the contiguous index range
//!   `children` (emitted breadth-first), so the tree is walked with loops, never pointers.
//! - Coordinates are absolute document coordinates in 1/64 px (origin = top-left of the
//!   initial containing block), with relative positioning already applied.
//! - Children are in paint order for phase 2: in-flow blocks, floats and line content in
//!   document order, then the list marker, then absolutely positioned boxes (attached to their
//!   containing block, so an `overflow: hidden` ancestor of the containing block clips them).

use core::ops::Range;

use patina_dom::NodeId;

use crate::geom::{Edges, Point, Rect};
use crate::style::{LayoutStyle, ListStyleType, Rgba, StyleId};
use crate::text::{FontId, GlyphRun};

/// Text decoration of one text fragment, positions relative to the fragment's baseline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Decoration {
    /// Draw an underline.
    pub underline: bool,
    /// Draw a line-through.
    pub line_through: bool,
    /// Line color (the `text-decoration-color` of the decorating box).
    pub color: Rgba,
    /// Line thickness (1/64 px, at least 1/64).
    pub thickness: i32,
    /// Top of the underline, below the baseline (positive = down).
    pub underline_offset: i32,
    /// Top of the line-through, relative to the baseline (negative = up).
    pub line_through_offset: i32,
}

/// What a fragment is.
#[derive(Clone, Debug, PartialEq)]
pub enum FragmentKind {
    /// A box: block, anonymous block (`style` = [`StyleId::ANONYMOUS`]), float, inline-block,
    /// image, positioned box, or one line's piece of an inline box.
    Box {
        /// Style group (look up colors and border styles with it).
        style: StyleId,
        /// Border box.
        border_box: Rect,
        /// Used border widths (addition): 0 where the style is `none`, and 0 on the left/right
        /// of an inline box piece that continues on another line.
        border: Edges,
    },
    /// Glyphs of one text piece on one line.
    Text {
        /// Glyphs with final advances (justification included) and offsets.
        run: GlyphRun,
        /// Font of every glyph.
        font: FontId,
        /// Font size in px (addition: paint's `Glyphs` item needs it).
        size_px: f32,
        /// Baseline start of the first glyph.
        origin: Point,
        /// Text color.
        color: Rgba,
        /// Decoration lines.
        decoration: Decoration,
    },
    /// A list marker (outside position).
    Marker {
        /// Marker type.
        marker: ListStyleType,
        /// Marker box; for `Disc`, the bullet to fill as a circle.
        rect: Rect,
        /// Marker color.
        color: Rgba,
        /// Glyphs of the marker text (`"3. "`, `"๓. "`); empty for `Disc`.
        run: GlyphRun,
        /// Font of the glyphs.
        font: FontId,
        /// Font size in px.
        size_px: f32,
        /// Baseline start of the glyphs.
        origin: Point,
    },
}

/// One fragment.
#[derive(Clone, Debug, PartialEq)]
pub struct Fragment {
    /// What it is.
    pub kind: FragmentKind,
    /// Index range of the children in [`FragmentTree::fragments`].
    pub children: Range<u32>,
    /// Clip applied to the children (the padding box of an `overflow: hidden` box). Not
    /// intersected with ancestor clips: paint nests them.
    pub clip: Option<Rect>,
    /// DOM node that generated the fragment (addition, for tests and hit testing); `None` for
    /// anonymous boxes and the initial containing block. For text from a DOM text node it is
    /// that text node, and the run's clusters are offsets into its data.
    pub node: Option<NodeId>,
}

/// The result of layout.
#[derive(Clone, Debug, PartialEq)]
pub struct FragmentTree {
    /// Every fragment; children ranges index into this.
    pub fragments: Vec<Fragment>,
    /// Index of the root fragment: the initial containing block (an anonymous box of the
    /// viewport size whose child is the root element's box).
    pub root: u32,
    /// Height of the scrollable document: the bottom of the lowest fragment, at least the
    /// viewport height.
    pub content_height: i32,
    /// A limit was hit; the tree is incomplete (addition).
    pub truncated: bool,
    /// Styles of every [`StyleId`] used by a box fragment, sorted by id (addition: lets paint
    /// read colors without `patina-css`).
    pub styles: Vec<(StyleId, LayoutStyle)>,
}

impl FragmentTree {
    /// An empty tree with a root of `width` × `height`.
    pub(crate) fn empty(width: i32, height: i32) -> FragmentTree {
        FragmentTree {
            fragments: vec![Fragment {
                kind: FragmentKind::Box {
                    style: StyleId::ANONYMOUS,
                    border_box: Rect::new(0, 0, width, height),
                    border: Edges::ZERO,
                },
                children: 1..1,
                clip: None,
                node: None,
            }],
            root: 0,
            content_height: height,
            truncated: false,
            styles: Vec::new(),
        }
    }

    /// The style of group `id` (addition); `None` for [`StyleId::ANONYMOUS`].
    pub fn style(&self, id: StyleId) -> Option<&LayoutStyle> {
        self.styles
            .binary_search_by_key(&id, |s| s.0)
            .ok()
            .and_then(|i| self.styles.get(i))
            .map(|s| &s.1)
    }

    /// The children of fragment `index` (empty for a bad index).
    pub fn children(&self, index: u32) -> &[Fragment] {
        let Some(f) = self.fragments.get(index as usize) else {
            return &[];
        };
        self.fragments
            .get(f.children.start as usize..f.children.end as usize)
            .unwrap_or(&[])
    }

    /// Check the structure: every child range is in bounds, starts after its parent, and the
    /// ranges of all fragments partition `1..len` (each fragment except the root has exactly
    /// one parent). Returns a description of the first violation.
    pub fn validate(&self) -> Result<(), String> {
        let n = self.fragments.len();
        if n == 0 {
            return Err("no fragments".into());
        }
        if self.root != 0 {
            return Err("root is not fragment 0".into());
        }
        let mut next = 1usize;
        for (i, f) in self.fragments.iter().enumerate() {
            let (s, e) = (f.children.start as usize, f.children.end as usize);
            if s > e || e > n {
                return Err(format!("fragment {i}: children {s}..{e} out of bounds"));
            }
            if s == e {
                continue;
            }
            if s <= i {
                return Err(format!("fragment {i}: children {s}..{e} not after parent"));
            }
            if s != next {
                return Err(format!("fragment {i}: children start {s}, expected {next}"));
            }
            next = e;
        }
        if next != n {
            return Err(format!("fragments {next}..{n} have no parent"));
        }
        Ok(())
    }
}
