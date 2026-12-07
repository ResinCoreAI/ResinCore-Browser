//! Indexes over the current layout and document for hit testing, selection and painting:
//!
//! - [`LayoutIndex`]: paint order and effective clip of every fragment, every text fragment
//!   that comes from a DOM text node (with its line extent), and a list of fragments per
//!   horizontal band of the document so a hit test only looks at the fragments of one band
//!   (design §8: cost proportional to the fragments near the point, not the page).
//! - [`DomOrder`]: the preorder rank of every node, to compare selection endpoints.
//!
//! Both are rebuilt when their key (layout identity / document version) changes.

use std::collections::HashMap;

use resincore_dom::{Document, NodeId, NodeKind};
use resincore_layout::adapters::TextShaper;
use resincore_layout::{FragmentKind, FragmentTree, PX, Rect, Shaper};
use resincore_text::FontSet;

/// Height of one band of the hit-test index, 1/64 px (256 CSS px).
const BAND: i32 = 256 * PX;
/// Most bands (a taller document shares the last band).
const MAX_BANDS: usize = 1 << 16;
/// Most fragments one fragment may span in bands before it is put in every band it covers
/// anyway; bounds the index to `fragments × MAX_SPAN` entries.
const MAX_SPAN: usize = 64;

/// A text fragment of the current layout that comes from a DOM text node.
#[derive(Clone, Debug)]
pub(crate) struct TextFrag {
    /// Fragment index.
    pub frag: u32,
    /// The DOM text node.
    pub node: NodeId,
    /// Left edge (baseline origin x), 1/64 px, document space.
    pub x: i32,
    /// Width of the glyph run.
    pub width: i32,
    /// Top and bottom of the line extent (ascent / descent of the font).
    pub top: i32,
    pub bottom: i32,
    /// First DOM offset (the first glyph's cluster).
    pub start: u32,
    /// Paint rank.
    pub order: u32,
}

impl TextFrag {
    /// The fragment's bounding box.
    pub fn rect(&self) -> Rect {
        Rect::new(
            self.x,
            self.top,
            self.width.max(0),
            self.bottom.saturating_sub(self.top).max(0),
        )
    }
}

/// Identity of a layout: the address and length of the fragment vector, the content height,
/// the viewport width and the interaction epoch (bumped by every restyle).
pub(crate) type LayoutKey = (usize, usize, i32, u32, u64);

/// Paint order, clips, text fragments and bands of one layout.
#[derive(Debug, Default)]
pub(crate) struct LayoutIndex {
    pub key: Option<LayoutKey>,
    /// Paint rank of each fragment (depth-first order of the tree).
    pub order: Vec<u32>,
    /// Parent of each fragment (`u32::MAX` for the root).
    pub parent: Vec<u32>,
    /// Effective clip of each fragment (intersection of the clips of its ancestors).
    pub clip: Vec<Option<Rect>>,
    /// Text fragments in paint order.
    pub texts: Vec<TextFrag>,
    /// Indices into `texts` per text node, in paint order.
    pub by_node: HashMap<NodeId, Vec<u32>>,
    /// Index into `texts` of each text fragment, by fragment index.
    pub frag_text: HashMap<u32, u32>,
    /// First box fragment of each element.
    pub boxes: HashMap<NodeId, u32>,
    /// Fragment indices per band.
    pub bands: Vec<Vec<u32>>,
}

/// `a ∩ b` (empty rectangles keep a zero size).
pub(crate) fn intersect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.x.saturating_add(a.width).min(b.x.saturating_add(b.width));
    let y1 =
        a.y.saturating_add(a.height)
            .min(b.y.saturating_add(b.height));
    Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

/// Whether point (`x`, `y`) is inside `r` (half-open).
pub(crate) fn contains(r: &Rect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && x < r.x.saturating_add(r.width) && y < r.y.saturating_add(r.height)
}

/// Bounding box of fragment `i` for hit testing.
pub(crate) fn frag_rect(tree: &FragmentTree, texts: &HashMap<u32, Rect>, i: u32) -> Option<Rect> {
    let f = tree.fragments.get(i as usize)?;
    match &f.kind {
        FragmentKind::Box { border_box, .. } => Some(*border_box),
        FragmentKind::Text { .. } => texts.get(&i).copied(),
        FragmentKind::Marker { .. } => None,
    }
}

impl LayoutIndex {
    /// Build the index of `tree`.
    pub fn build(tree: &FragmentTree, fonts: &FontSet, doc: &Document, key: LayoutKey) -> Self {
        let n = tree.fragments.len();
        let mut order = vec![u32::MAX; n];
        let mut parent = vec![u32::MAX; n];
        let mut clip: Vec<Option<Rect>> = vec![None; n];
        // Depth-first walk with an explicit stack; each fragment is visited once.
        let mut stack: Vec<u32> = vec![tree.root];
        let mut rank = 0u32;
        while let Some(i) = stack.pop() {
            let Some(slot) = order.get_mut(i as usize) else {
                continue;
            };
            if *slot != u32::MAX {
                continue;
            }
            *slot = rank;
            rank = rank.saturating_add(1);
            let Some(f) = tree.fragments.get(i as usize) else {
                continue;
            };
            let inherited = clip.get(i as usize).copied().flatten();
            let for_children = match (inherited, f.clip) {
                (Some(a), Some(b)) => Some(intersect(a, b)),
                (a, b) => a.or(b),
            };
            for c in f.children.clone().rev() {
                if let (Some(p), Some(cl)) = (parent.get_mut(c as usize), clip.get_mut(c as usize))
                {
                    if *p == u32::MAX && c != tree.root {
                        *p = i;
                        *cl = for_children;
                        stack.push(c);
                    }
                }
            }
        }

        let mut boxes: HashMap<NodeId, u32> = HashMap::new();
        for (i, f) in tree.fragments.iter().enumerate() {
            if let (FragmentKind::Box { .. }, Some(node)) = (&f.kind, f.node) {
                boxes.entry(node).or_insert(i as u32);
            }
        }
        let shaper = TextShaper::new(fonts);
        let mut texts = Vec::new();
        let mut text_rects: HashMap<u32, Rect> = HashMap::new();
        for (i, f) in tree.fragments.iter().enumerate() {
            let FragmentKind::Text {
                run,
                font,
                size_px,
                origin,
                ..
            } = &f.kind
            else {
                continue;
            };
            let Some(node) = f.node else {
                continue;
            };
            if doc.get(node).map(|n| n.kind()) != Some(NodeKind::Text) || run.is_empty() {
                continue;
            }
            let size = (size_px * PX as f32) as i32;
            let m = shaper.metrics(*font, size.max(0));
            let t = TextFrag {
                frag: i as u32,
                node,
                x: origin.x,
                width: run.width(),
                top: origin.y.saturating_sub(m.ascent.max(1)),
                bottom: origin.y.saturating_add(m.descent.max(0)),
                start: run.clusters.first().copied().unwrap_or(0),
                order: order.get(i).copied().unwrap_or(u32::MAX),
            };
            text_rects.insert(i as u32, t.rect());
            texts.push(t);
        }
        texts.sort_by_key(|t| t.order);
        let mut by_node: HashMap<NodeId, Vec<u32>> = HashMap::new();
        let mut frag_text: HashMap<u32, u32> = HashMap::new();
        for (k, t) in texts.iter().enumerate() {
            by_node.entry(t.node).or_default().push(k as u32);
            frag_text.insert(t.frag, k as u32);
        }

        let mut bands: Vec<Vec<u32>> = Vec::new();
        for i in 0..n as u32 {
            let Some(r) = frag_rect(tree, &text_rects, i) else {
                continue;
            };
            if r.height <= 0 || r.width <= 0 {
                continue;
            }
            let b0 = (r.y.max(0) / BAND) as usize;
            let b1 = (r.y.saturating_add(r.height).max(0) / BAND) as usize;
            let b1 = b1.min(b0.saturating_add(MAX_SPAN)).min(MAX_BANDS - 1);
            let b0 = b0.min(MAX_BANDS - 1);
            if bands.len() <= b1 {
                bands.resize_with(b1 + 1, Vec::new);
            }
            for b in b0..=b1 {
                if let Some(list) = bands.get_mut(b) {
                    list.push(i);
                }
            }
        }
        LayoutIndex {
            key: Some(key),
            order,
            parent,
            clip,
            texts,
            by_node,
            frag_text,
            boxes,
            bands,
        }
    }

    /// Fragments that may contain document y `y`.
    pub fn band(&self, y: i32) -> &[u32] {
        let b = ((y.max(0) / BAND) as usize).min(MAX_BANDS - 1);
        self.bands.get(b).map_or(&[], Vec::as_slice)
    }

    /// Text fragment `k`.
    pub fn text(&self, k: u32) -> Option<&TextFrag> {
        self.texts.get(k as usize)
    }

    /// Hit-test box of fragment `i`: the border box of a box, the line extent of a text
    /// fragment from a DOM text node; `None` for everything else.
    pub fn rect_of(&self, tree: &FragmentTree, i: u32) -> Option<Rect> {
        match &tree.fragments.get(i as usize)?.kind {
            FragmentKind::Box { border_box, .. } => Some(*border_box),
            FragmentKind::Text { .. } => {
                let k = *self.frag_text.get(&i)?;
                self.text(k).map(TextFrag::rect)
            }
            FragmentKind::Marker { .. } => None,
        }
    }
}

/// Preorder rank of every node of a document version.
#[derive(Debug, Default)]
pub(crate) struct DomOrder {
    pub version: Option<u64>,
    rank: Vec<u32>,
}

impl DomOrder {
    /// Rebuild for `doc` if its version changed.
    pub fn refresh(&mut self, doc: &Document) {
        if self.version == Some(doc.version()) {
            return;
        }
        self.version = Some(doc.version());
        self.rank.clear();
        self.rank.resize(doc.node_count() as usize + 1, u32::MAX);
        let mut r = 0u32;
        if let Some(root) = doc.get(doc.root()) {
            // `descendants` walks iteratively in tree order.
            for n in std::iter::once(root).chain(root.descendants()) {
                let i = n.id().index() as usize;
                if i >= self.rank.len() {
                    self.rank.resize(i + 1, u32::MAX);
                }
                if let Some(slot) = self.rank.get_mut(i) {
                    *slot = r;
                }
                r = r.saturating_add(1);
            }
        }
    }

    /// Preorder rank of `node` (`u32::MAX` if unknown).
    pub fn rank(&self, node: NodeId) -> u32 {
        self.rank
            .get(node.index() as usize)
            .copied()
            .unwrap_or(u32::MAX)
    }
}
