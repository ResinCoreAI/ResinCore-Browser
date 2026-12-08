//! An owned fragment tree and style table that follow phase-2 design §7, for tests, fuzzing
//! and tools until `resincore-layout` lands.
//!
//! ```
//! use resincore_paint::fixture::{FixtureBuilder, FixtureStyles, FixtureText};
//! use resincore_paint::{build_display_list, BoxStyle, FontId, Point, Rect, Rgba};
//!
//! let mut styles = FixtureStyles::default();
//! let white = styles.add(BoxStyle { background: Rgba::WHITE, visible: true, ..BoxStyle::default() });
//! let mut b = FixtureBuilder::new();
//! let root = b.add_box(None, white, Rect::from_px(0, 0, 100, 50), None);
//! let mut t = FixtureText::new(FontId(0), 16.0, Point::new(64 * 4, 64 * 20), Rgba::BLACK);
//! t.push(3, 64 * 9, (0, 0));
//! b.add_text(Some(root), t);
//! let tree = b.build(root);
//! let list = build_display_list(&tree, &styles, 0);
//! assert!(list.validate().is_ok());
//! assert_eq!(list.items.len(), 2);
//! ```

use core::ops::Range;
use std::collections::VecDeque;

use crate::fragment::{
    BoxStyle, Decoration, FragmentKindView, FragmentSource, FragmentView, StyleSource, TextView,
};
use crate::types::{FontId, Point, Rect, Rgba, StyleId};

/// An owned glyph run with its position (the data of `FragmentKind::Text` in §7).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FixtureText {
    /// Glyph ids.
    pub glyphs: Vec<u16>,
    /// Advances, 1/64 px.
    pub advances: Vec<i32>,
    /// Offsets, 1/64 px, y up.
    pub offsets: Vec<(i32, i32)>,
    /// Font.
    pub font: FontId,
    /// Size in px.
    pub size_px: f32,
    /// Baseline start, 1/64 px.
    pub origin: Point,
    /// Colour.
    pub color: Rgba,
    /// Decoration.
    pub decoration: Decoration,
}

impl FixtureText {
    /// An empty run.
    pub fn new(font: FontId, size_px: f32, origin: Point, color: Rgba) -> Self {
        Self {
            font,
            size_px,
            origin,
            color,
            ..Self::default()
        }
    }

    /// Appends one glyph.
    pub fn push(&mut self, glyph: u16, advance: i32, offset: (i32, i32)) {
        self.glyphs.push(glyph);
        self.advances.push(advance);
        self.offsets.push(offset);
    }

    fn view(&self) -> TextView<'_> {
        TextView {
            glyphs: &self.glyphs,
            advances: &self.advances,
            offsets: &self.offsets,
            font: self.font,
            size_px: self.size_px,
            origin: self.origin,
            color: self.color,
            decoration: self.decoration,
        }
    }
}

/// What a fixture fragment draws.
#[derive(Clone, Debug, PartialEq)]
pub enum FixtureKind {
    /// A box.
    Box {
        /// Style id (index into [`FixtureStyles`]).
        style: StyleId,
        /// Border box, 1/64 px.
        border_box: Rect,
    },
    /// A text run.
    Text(FixtureText),
    /// A list marker run.
    Marker(FixtureText),
}

/// One fragment of a [`FixtureTree`].
#[derive(Clone, Debug, PartialEq)]
pub struct FixtureFragment {
    /// What it draws.
    pub kind: FixtureKind,
    /// Children index range.
    pub children: Range<u32>,
    /// Clip for the children.
    pub clip: Option<Rect>,
}

/// A flat fragment tree shaped like `resincore_layout::FragmentTree` (§7). Fields are public so
/// tests and fuzzers can build malformed trees directly.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FixtureTree {
    /// All fragments.
    pub fragments: Vec<FixtureFragment>,
    /// Root index.
    pub root: u32,
}

impl FragmentSource for FixtureTree {
    fn root(&self) -> u32 {
        self.root
    }

    fn len(&self) -> usize {
        self.fragments.len()
    }

    fn fragment(&self, index: u32) -> Option<FragmentView<'_>> {
        let f = self.fragments.get(index as usize)?;
        let kind = match &f.kind {
            FixtureKind::Box { style, border_box } => FragmentKindView::Box {
                style: *style,
                border_box: *border_box,
            },
            FixtureKind::Text(t) => FragmentKindView::Text(t.view()),
            FixtureKind::Marker(t) => FragmentKindView::Marker(t.view()),
        };
        Some(FragmentView {
            kind,
            children: f.children.clone(),
            clip: f.clip,
            paint: crate::fragment::PaintView::default(),
        })
    }
}

/// A style table indexed by `StyleId.0`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FixtureStyles {
    /// Styles; `StyleId(i)` is `styles[i]`.
    pub styles: Vec<BoxStyle>,
}

impl FixtureStyles {
    /// Adds a style and returns its id.
    pub fn add(&mut self, style: BoxStyle) -> StyleId {
        self.styles.push(style);
        StyleId(self.styles.len() as u32 - 1)
    }
}

impl StyleSource for FixtureStyles {
    fn box_style(&self, style: StyleId) -> Option<BoxStyle> {
        self.styles.get(style.0 as usize).cloned()
    }
}

struct SpecNode {
    kind: FixtureKind,
    clip: Option<Rect>,
    children: Vec<usize>,
}

/// Builds a well-formed [`FixtureTree`] from parent links. Children keep the order in which
/// they were added; [`FixtureBuilder::build`] lays them out breadth first so that every
/// fragment's children are contiguous, as §7 requires.
#[derive(Default)]
pub struct FixtureBuilder {
    nodes: Vec<SpecNode>,
}

/// Handle to a node added to a [`FixtureBuilder`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NodeHandle(usize);

impl FixtureBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    fn add(
        &mut self,
        parent: Option<NodeHandle>,
        kind: FixtureKind,
        clip: Option<Rect>,
    ) -> NodeHandle {
        let id = self.nodes.len();
        self.nodes.push(SpecNode {
            kind,
            clip,
            children: Vec::new(),
        });
        if let Some(p) = parent.and_then(|p| self.nodes.get_mut(p.0)) {
            p.children.push(id);
        }
        NodeHandle(id)
    }

    /// Adds a box under `parent` (or a free node when `None`). `clip` clips its children.
    pub fn add_box(
        &mut self,
        parent: Option<NodeHandle>,
        style: StyleId,
        border_box: Rect,
        clip: Option<Rect>,
    ) -> NodeHandle {
        self.add(parent, FixtureKind::Box { style, border_box }, clip)
    }

    /// Adds a text run under `parent`.
    pub fn add_text(&mut self, parent: Option<NodeHandle>, text: FixtureText) -> NodeHandle {
        self.add(parent, FixtureKind::Text(text), None)
    }

    /// Adds a list marker run under `parent`.
    pub fn add_marker(&mut self, parent: Option<NodeHandle>, text: FixtureText) -> NodeHandle {
        self.add(parent, FixtureKind::Marker(text), None)
    }

    /// Flattens the subtree under `root`, breadth first, without recursion. Nodes not reachable
    /// from `root` are dropped; a node reachable twice is kept once (first parent wins).
    pub fn build(self, root: NodeHandle) -> FixtureTree {
        let mut nodes: Vec<Option<SpecNode>> = self.nodes.into_iter().map(Some).collect();
        let mut tree = FixtureTree::default();
        let Some(first) = nodes.get_mut(root.0).and_then(Option::take) else {
            return tree;
        };
        let mut queue: VecDeque<SpecNode> = VecDeque::new();
        tree.fragments.push(FixtureFragment {
            kind: first.kind.clone(),
            children: 0..0,
            clip: first.clip,
        });
        queue.push_back(first);
        let mut index = 0usize;
        while let Some(node) = queue.pop_front() {
            let start = tree.fragments.len() as u32;
            for c in &node.children {
                if let Some(child) = nodes.get_mut(*c).and_then(Option::take) {
                    tree.fragments.push(FixtureFragment {
                        kind: child.kind.clone(),
                        children: 0..0,
                        clip: child.clip,
                    });
                    queue.push_back(child);
                }
            }
            let end = tree.fragments.len() as u32;
            if let Some(f) = tree.fragments.get_mut(index) {
                f.children = start..end;
            }
            index += 1;
        }
        tree
    }
}
