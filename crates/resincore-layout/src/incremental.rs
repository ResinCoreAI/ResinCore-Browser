//! Incremental layout (phase-3 design §6.2, WP-L4): dirty bits on boxes and reuse of the
//! geometry of unchanged subtrees, with a result equal to a full layout bit for bit.
//!
//! # Box tree: rebuild and compare
//!
//! The box tree is numbered in document order, and that number reaches the output
//! (`FragmentPaint::order`); anonymous boxes, list numbering, white-space processing and style
//! interning all come from one forward walk. So after a DOM or style change the box tree is
//! built again ([`crate::LayoutState::update`]; the expensive part, shaping and line breaking,
//! comes from caches, see [`crate::adapters::ShapeCache`]) and compared with the previous one
//! ([`Incr::rebuilt`]): boxes are matched by DOM node (anonymous boxes by their offset from
//! the nearest preceding matched box), each pair is compared field by field (style values,
//! inline content with its shaped glyphs, replaced content, static flags), and the
//! [`DIRTY_*`](crate::boxtree::DIRTY_STYLE) bits are set on boxes that differ and, as
//! `DIRTY_DESCENDANT`, on all their ancestors. A box with no bit set has a subtree equal to
//! a subtree of the previous tree, at a constant index offset. Width changes and replaced-size
//! changes ([`crate::LayoutState::set_replaced`]) need no rebuild: they mark boxes directly.
//!
//! # Geometry: frames as memoized functions
//!
//! The geometry pass (`flow`) lays out every box in a frame of an explicit stack. A frame is
//! a function of its inputs (the fields of the frame when it starts: widths, edges, the
//! containing block's height, the parent's phase) and of the subtree's content. When a frame
//! starts ([`on_start`]) for a clean box whose previous layout had the same inputs, its
//! fragment subtree is copied from the previous pass, its final frame is restored, and its
//! side effects outside the subtree are replayed; `flow` then finishes the frame as usual.
//! What crosses a frame's boundary, and how it is handled:
//!
//! | Crosses the boundary | Handling |
//! |---|---|
//! | Floats of a shared block formatting context | No floats before and none placed: position-independent. Otherwise the key includes the position in the context and a hash of its floats, and placed floats are replayed |
//! | A list marker waiting for the first line of the context | Not recorded, not reused |
//! | Absolutely positioned boxes whose containing block is outside | Replayed into the containing block's queue |
//! | Sticky records, replaced content boxes | Replayed with the copied fragment ids |
//! | `position: sticky` on the root (reads the parent frame) | Not recorded, not reused |
//! | Parent frames written after the child pops (table cells shifted, flex items stretched) | The root fragment and the positions of its direct children are recorded when the frame pops |
//! | Flex second-layout budget (pass-global) | Charged; reused only when no budget check inside could have failed |
//! | Viewport height (sticky boxes without a definite containing block) | Key of the whole pass |
//!
//! `layout.incremental_boxes` counts frames that ran ([`IncrementalStats::boxes_laid_out`]).

use std::collections::HashMap;

use resincore_dom::NodeId;

use crate::boxtree::{
    DIRTY_CHILDREN, DIRTY_DESCENDANT, DIRTY_LAYOUT, DIRTY_STYLE, Ifc, ItemKind, NONE, State,
};
use crate::flow::{AbsEntry, Bfc, Engine, Frame, IFrag, IKind, Phase, PlacedFloat, Waiting};
use crate::geom::{Rect, add, sub};
use crate::positioned::StickyRec;

/// Most entries kept per box (a box laid out with several inputs in one pass: flex items).
const MAX_ENTRIES_PER_BOX: usize = 4;

/// Counters of the last layout pass ([`crate::LayoutState::incremental_stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IncrementalStats {
    /// Frames that ran: boxes whose geometry was computed in the last pass
    /// (`layout.incremental_boxes` after a single edit).
    pub boxes_laid_out: u64,
    /// Subtrees whose geometry was copied from the previous pass.
    pub subtrees_reused: u64,
    /// Boxes inside the reused subtrees (roots included).
    pub boxes_reused: u64,
    /// Boxes with a dirty bit when the pass started.
    pub boxes_dirty: u64,
    /// The box tree was rebuilt since the previous pass ([`crate::LayoutState::update`]).
    pub rebuilt: bool,
}

// ------------------------------------------------------------------ persistent state

/// Box-tree parents and subtree extents of one state.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tree {
    /// Box-tree parent of every box ([`NONE`] for the viewport).
    pub parent: Vec<u32>,
    /// One past the largest box index in each box's subtree.
    pub end: Vec<u32>,
    /// The subtree of the box is exactly the range `box..end`. Boxes are numbered in document
    /// order, so this holds except for an anonymous block that wraps inline boxes created
    /// before it (and for its ancestors' ranges, which still hold as a whole).
    pub contiguous: Vec<bool>,
    /// Every box reachable from a root, children before their parent.
    pub post: Vec<u32>,
}

impl Tree {
    pub(crate) fn of(st: &State) -> Tree {
        let parent = parents(st);
        let n = parent.len();
        // Children lists (compressed rows) for an iterative post-order walk.
        let mut first = vec![0u32; n + 1];
        for &p in &parent {
            if let Some(c) = first.get_mut(p as usize) {
                *c += 1;
            }
        }
        let mut acc = 0u32;
        for c in first.iter_mut() {
            let k = *c;
            *c = acc;
            acc += k;
        }
        let mut fill = first.clone();
        let mut kids = vec![0u32; acc as usize];
        for (i, &p) in parent.iter().enumerate() {
            if let Some(slot) = fill.get_mut(p as usize) {
                if let Some(k) = kids.get_mut(*slot as usize) {
                    *k = i as u32;
                }
                *slot += 1;
            }
        }
        let mut post = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        let mut stack: Vec<(u32, bool)> = Vec::new();
        for (r, &p) in parent.iter().enumerate() {
            if p != NONE {
                continue;
            }
            stack.push((r as u32, false));
            while let Some((v, done)) = stack.pop() {
                if done {
                    post.push(v);
                    continue;
                }
                if std::mem::replace(&mut seen[v as usize], true) {
                    continue;
                }
                stack.push((v, true));
                let (a, b) = (first[v as usize], first[v as usize + 1]);
                for &c in kids.get(a as usize..b as usize).unwrap_or(&[]) {
                    if !seen[c as usize] {
                        stack.push((c, false));
                    }
                }
            }
        }
        let mut lo: Vec<u32> = (0..n as u32).collect();
        let mut end: Vec<u32> = (1..=n as u32).collect();
        let mut size = vec![1u32; n];
        for &v in &post {
            let p = parent[v as usize];
            if p == NONE {
                continue;
            }
            let (l, e, s) = (lo[v as usize], end[v as usize], size[v as usize]);
            let p = p as usize;
            lo[p] = lo[p].min(l);
            end[p] = end[p].max(e);
            size[p] = size[p].saturating_add(s);
        }
        let contiguous = (0..n)
            .map(|i| seen[i] && lo[i] as usize == i && end[i] as usize - i == size[i] as usize)
            .collect();
        Tree {
            parent,
            end,
            contiguous,
            post,
        }
    }

    fn end_of(&self, bx: u32) -> u32 {
        self.end.get(bx as usize).copied().unwrap_or(bx)
    }

    /// `inner` lies in the subtree of `outer`.
    fn contains(&self, outer: u32, inner: u32) -> bool {
        inner >= outer && inner < self.end_of(outer)
    }
}

/// Box-tree parent of every box: block children through the child links, inline-level boxes
/// through the inline formatting context items (nested in the inline box open around them).
fn parents(st: &State) -> Vec<u32> {
    let n = st.boxes.len();
    let mut parent = vec![NONE; n];
    let mut open: Vec<u32> = Vec::new();
    for (i, b) in st.boxes.iter().enumerate() {
        let i = i as u32;
        let mut c = b.first_child;
        let mut guard = 0usize;
        while c != NONE && guard <= n {
            if let Some(slot) = parent.get_mut(c as usize) {
                if *slot == NONE && c != i {
                    *slot = i;
                }
            }
            c = st.bx(c).map_or(NONE, |x| x.next_sibling);
            guard += 1;
        }
        let Some(ifc) = st.ifcs.get(b.ifc as usize) else {
            continue;
        };
        open.clear();
        for it in &ifc.items {
            let here = open.last().copied().unwrap_or(i);
            let mut set = |x: u32| {
                if let Some(slot) = parent.get_mut(x as usize) {
                    if *slot == NONE && x != here && x != i {
                        *slot = here;
                    }
                }
            };
            match it.kind {
                ItemKind::Start { bx, .. } => {
                    set(bx);
                    open.push(bx);
                }
                ItemKind::End { bx, .. } => {
                    if let Some(k) = open.iter().rposition(|&o| o == bx) {
                        open.truncate(k);
                    }
                }
                ItemKind::Atomic(x) | ItemKind::Float(x) | ItemKind::Abs(x) => set(x),
                _ => {}
            }
        }
    }
    parent
}

/// Correspondence of a rebuilt box tree with the previous one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Remap {
    /// New box → previous box ([`NONE`]: no counterpart).
    src: Vec<u32>,
    /// Previous style index → new style index ([`NONE`]: unmapped).
    style: Vec<u32>,
}

/// One recorded frame: its inputs (the key) and its results.
#[derive(Clone, Debug)]
struct Entry {
    /// Next entry of the same box ([`NONE`] ends the chain).
    next: u32,
    /// The frame's fragment in its pass.
    root_id: u32,
    /// The frame when it started.
    start: Frame,
    /// Position of the root fragment when the frame started.
    x0: i32,
    y0: i32,
    /// Phase and waiting state of the parent frame.
    pctx: (Option<Phase>, u8),
    /// Floats in the shared formatting context when the frame started, and their hash.
    floats_n: u32,
    floats_hash: u64,
    /// The frame when it popped.
    end: Frame,
    /// The root fragment when the frame popped (a box fragment: no heap data).
    root: IFrag,
    /// Ranges into the pools of the pass.
    kids: (u32, u32),
    sticky: (u32, u32),
    abs: (u32, u32),
    floats: (u32, u32),
    /// Flex second-layout budget spent inside, and whether no budget check could fail.
    flex_spent: u64,
    budget_safe: bool,
    /// Frame steps the layout of the subtree took (start and pop included).
    steps: u64,
}

/// What one pass leaves for the next: its fragment arena and the recorded frames.
#[derive(Clone, Default)]
pub(crate) struct Prev {
    frags: Vec<IFrag>,
    replaced: HashMap<u32, (Rect, bool)>,
    entries: Vec<Entry>,
    /// First entry of each box ([`NONE`]: none).
    head: Vec<u32>,
    /// Direct children of recorded root fragments with their positions at pop time.
    kids: Vec<(u32, i32, i32)>,
    sticky: Vec<StickyRec>,
    abs: Vec<AbsEntry>,
    floats: Vec<PlacedFloat>,
    vh: i32,
}

/// Result of a pass for [`Incr::finish`].
#[derive(Default)]
pub(crate) struct Output {
    prev: Prev,
    stats: IncrementalStats,
    recorded: bool,
}

/// Incremental state of a [`crate::LayoutState`].
#[derive(Clone)]
pub(crate) struct Incr {
    prev: Option<Prev>,
    remap: Option<Remap>,
    tree: Option<Tree>,
    stats: IncrementalStats,
    rebuilt: bool,
    enabled: bool,
}

impl Default for Incr {
    fn default() -> Self {
        Incr {
            prev: None,
            remap: None,
            tree: None,
            stats: IncrementalStats::default(),
            rebuilt: false,
            enabled: true,
        }
    }
}

impl core::fmt::Debug for Incr {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Incr")
            .field("prev_fragments", &self.prev.as_ref().map(|p| p.frags.len()))
            .field("prev_entries", &self.prev.as_ref().map(|p| p.entries.len()))
            .field("remap", &self.remap.is_some())
            .field("stats", &self.stats)
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// What a pass gets from [`Incr::input`].
#[derive(Clone, Copy, Default)]
pub(crate) struct Input<'s> {
    prev: Option<&'s Prev>,
    remap: Option<&'s Remap>,
    tree: Option<&'s Tree>,
    record: bool,
    rebuilt: bool,
}

impl Incr {
    /// Turn reuse and recording on or off (off: every pass is a full layout).
    pub(crate) fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.forget();
        }
    }

    /// Drop the previous pass: the next layout is a full one.
    pub(crate) fn forget(&mut self) {
        self.prev = None;
        self.remap = None;
    }

    pub(crate) fn stats(&self) -> IncrementalStats {
        self.stats
    }

    /// The parents and extents of `st` (computed once per box tree).
    pub(crate) fn tree(&mut self, st: &State) -> &Tree {
        if self
            .tree
            .as_ref()
            .is_none_or(|t| t.parent.len() != st.boxes.len())
        {
            self.tree = Some(Tree::of(st));
        }
        self.tree.get_or_insert_with(Tree::default)
    }

    /// The input of the next pass over `st` (call [`Incr::tree`] first).
    pub(crate) fn input(&self) -> Input<'_> {
        Input {
            prev: self.prev.as_ref().filter(|_| self.enabled),
            remap: self.remap.as_ref(),
            tree: self.tree.as_ref(),
            record: self.enabled,
            rebuilt: self.rebuilt,
        }
    }

    /// Keep what the pass recorded; every box is clean again.
    pub(crate) fn finish(&mut self, out: Output, st: &mut State) {
        self.stats = out.stats;
        self.prev = out.recorded.then_some(out.prev);
        self.remap = None;
        self.rebuilt = false;
        st.clear_dirty();
    }

    /// Replaced content changed on some boxes of `st` (`before` is the previous content):
    /// mark them and their ancestors dirty and forget their intrinsic widths.
    pub(crate) fn replaced_changed(
        &mut self,
        st: &mut State,
        before: &HashMap<u32, crate::ReplacedContent>,
        intrinsic: &mut [Option<(i32, i32)>],
    ) {
        let mut changed: Vec<u32> = before
            .iter()
            .filter(|(k, v)| st.replaced.get(k) != Some(v))
            .map(|(k, _)| *k)
            .collect();
        changed.extend(
            st.replaced
                .iter()
                .filter(|(k, v)| before.get(k) != Some(v))
                .map(|(k, _)| *k),
        );
        changed.sort_unstable();
        changed.dedup();
        let tree = self.tree(st).parent.clone();
        for bx in changed {
            st.mark_dirty(bx, DIRTY_LAYOUT);
            if let Some(slot) = intrinsic.get_mut(bx as usize) {
                *slot = None;
            }
            let mut p = tree.get(bx as usize).copied().unwrap_or(NONE);
            let mut guard = 0usize;
            while p != NONE && guard <= tree.len() {
                st.mark_dirty(p, DIRTY_DESCENDANT);
                if let Some(slot) = intrinsic.get_mut(p as usize) {
                    *slot = None;
                }
                p = tree.get(p as usize).copied().unwrap_or(NONE);
                guard += 1;
            }
        }
    }

    /// The box tree was built again: `old` is the previous one, `new` the current one. Set
    /// the dirty bits of `new`, map its clean boxes to `old`, and carry over the intrinsic
    /// widths of clean subtrees (`intrinsic` is the cache of `old`; it is replaced).
    pub(crate) fn rebuilt(
        &mut self,
        old: &State,
        new: &mut State,
        intrinsic: &mut Vec<Option<(i32, i32)>>,
    ) {
        let old_tree = match self.tree.take() {
            Some(t) if t.parent.len() == old.boxes.len() => t,
            _ => Tree::of(old),
        };
        let new_tree = Tree::of(new);
        let remap = diff(old, &old_tree, new, &new_tree);
        let carried: Vec<Option<(i32, i32)>> = (0..new.boxes.len())
            .map(|nb| {
                let clean = new.boxes[nb].dirty == 0;
                let ob = remap.src.get(nb).copied().unwrap_or(NONE);
                if clean && ob != NONE {
                    intrinsic.get(ob as usize).copied().flatten()
                } else {
                    None
                }
            })
            .collect();
        *intrinsic = carried;
        self.tree = Some(new_tree);
        if self.remap.is_some() {
            // Two rebuilds without a layout in between: start over (no composition).
            self.prev = None;
            self.remap = None;
        } else {
            self.remap = Some(remap);
        }
        self.rebuilt = true;
    }
}

// ------------------------------------------------------------------ comparing box trees

/// Match the boxes of `new` with those of `old`, set the dirty bits of `new`, and return the
/// correspondence.
fn diff(old: &State, ot: &Tree, new: &mut State, nt: &Tree) -> Remap {
    let n = new.boxes.len();
    let on = old.boxes.len();
    // Candidates: by DOM node, anonymous boxes by offset from the last box with a node.
    let mut by_node: HashMap<NodeId, u32> = HashMap::new();
    for (i, b) in old.boxes.iter().enumerate() {
        if let Some(node) = b.node {
            by_node.entry(node).or_insert(i as u32);
        }
    }
    let mut src = vec![NONE; n];
    let mut anchor = 0usize;
    for nb in 0..n {
        let b = &new.boxes[nb];
        let cand = if nb == 0 {
            (on > 0).then_some(0)
        } else if let Some(node) = b.node {
            anchor = nb;
            by_node.get(&node).copied()
        } else {
            let a = src[anchor];
            (a != NONE)
                .then(|| a as usize + (nb - anchor))
                .filter(|&c| c < on && old.boxes[c].node.is_none())
                .map(|c| c as u32)
        };
        if let Some(c) = cand {
            if old.boxes.get(c as usize).is_some_and(|o| o.kind == b.kind) {
                src[nb] = c;
            }
        }
    }
    // Style correspondence (old index → new index); an old style seen with two new ones is
    // unusable.
    let mut style = vec![NONE; old.styles.len()];
    let mut conflict = vec![false; old.styles.len()];
    if let Some(s) = style.first_mut() {
        *s = 0;
    }
    for (nb, &ob) in src.iter().enumerate() {
        if ob == NONE {
            continue;
        }
        let so = old.boxes[ob as usize].style as usize;
        let sn = new.boxes[nb].style;
        if let Some(slot) = style.get_mut(so) {
            if *slot == NONE {
                *slot = sn;
            } else if *slot != sn {
                conflict[so] = true;
            }
        }
    }
    let style_ok = |so: u32, sn: u32| -> bool {
        style.get(so as usize) == Some(&sn) && !conflict.get(so as usize).copied().unwrap_or(true)
    };
    // Local equality of each pair.
    let mut ok = vec![false; n];
    let mut style_same = vec![false; n];
    for nb in 0..n {
        let ob = src[nb];
        if ob == NONE {
            continue;
        }
        let (a, b) = (&new.boxes[nb], &old.boxes[ob as usize]);
        let same_style = new.style_at(a.style) == old.style_at(b.style)
            && new.font_of(a.style) == old.font_of(b.style);
        style_same[nb] = same_style;
        ok[nb] = same_style
            && style_ok(b.style, a.style)
            && box_eq(old, new, &src, nb as u32, ob)
            && nt.contiguous.get(nb) == ot.contiguous.get(ob as usize)
            && nt.end_of(nb as u32) - nb as u32 == ot.end_of(ob) - ob;
    }
    // Clean subtrees, bottom-up (children have larger indices than their parents).
    let mut clean = ok.clone();
    // Boxes no root reaches are never clean.
    let mut reached = vec![false; n];
    for &i in &nt.post {
        if let Some(r) = reached.get_mut(i as usize) {
            *r = true;
        }
    }
    for (c, r) in clean.iter_mut().zip(&reached) {
        *c &= *r;
    }
    for &i in &nt.post {
        let i = i as usize;
        let p = nt.parent.get(i).copied().unwrap_or(NONE);
        if p == NONE || p as usize >= n {
            continue;
        }
        let (si, sp) = (src[i], src[p as usize]);
        let child_ok = clean[i]
            && si != NONE
            && sp != NONE
            && i64::from(si) - i as i64 == i64::from(sp) - i64::from(p)
            && rel(new.boxes[i].next_sibling, i as u32)
                == rel(old.boxes[si as usize].next_sibling, si);
        if !child_ok {
            clean[p as usize] = false;
        }
    }
    for nb in 0..n {
        let mut bits = 0u8;
        if src[nb] == NONE || !style_same[nb] {
            bits |= DIRTY_STYLE | DIRTY_LAYOUT;
        } else if !ok[nb] {
            bits |= DIRTY_LAYOUT;
        }
        if !clean[nb] {
            bits |= DIRTY_DESCENDANT;
            let ob = src[nb];
            if ob != NONE && nt.end_of(nb as u32) - nb as u32 != ot.end_of(ob) - ob {
                bits |= DIRTY_CHILDREN;
            }
        }
        new.boxes[nb].dirty |= bits;
    }
    Remap { src, style }
}

/// `x` relative to `base` ([`None`] for [`NONE`]).
fn rel(x: u32, base: u32) -> Option<i64> {
    (x != NONE).then(|| i64::from(x) - i64::from(base))
}

/// Box `nb` of `new` equals box `ob` of `old` (style values compared by the caller; box
/// references relative to the box itself; the next sibling compared by the parent).
fn box_eq(old: &State, new: &State, src: &[u32], nb: u32, ob: u32) -> bool {
    let (Some(a), Some(b)) = (new.bx(nb), old.bx(ob)) else {
        return false;
    };
    let mapped = |x: u32, y: u32| -> bool {
        if x == NONE || y == NONE {
            return x == y;
        }
        src.get(x as usize) == Some(&y)
    };
    if a.kind != b.kind
        || a.node != b.node
        || a.placement != b.placement
        || rel(a.first_child, nb) != rel(b.first_child, ob)
        || rel(a.last_child, nb) != rel(b.last_child, ob)
        || !mapped(a.cb, b.cb)
        || !mapped(a.cb_inline, b.cb_inline)
        || a.list_value != b.list_value
        || a.bfc_root != b.bfc_root
        || a.collapse_through != b.collapse_through
        || a.attr_size != b.attr_size
        || a.span != b.span
        || a.legacy_align != b.legacy_align
        || a.button != b.button
        || new.replaced.get(&nb) != old.replaced.get(&ob)
        || new.propagated.contains(&nb) != old.propagated.contains(&ob)
    {
        return false;
    }
    match (new.inline_rel.get(&nb), old.inline_rel.get(&ob)) {
        (None, None) => {}
        (Some(x), Some(y)) => {
            if x.len() != y.len() || x.iter().zip(y).any(|(&p, &q)| !mapped(p, q)) {
                return false;
            }
        }
        _ => return false,
    }
    match (a.marker == NONE, b.marker == NONE) {
        (true, true) => {}
        (false, false) => {
            let (Some(x), Some(y)) = (
                new.markers.get(a.marker as usize),
                old.markers.get(b.marker as usize),
            ) else {
                return false;
            };
            if x.kind != y.kind || x.run != y.run || x.font != y.font || x.metrics != y.metrics {
                return false;
            }
        }
        _ => return false,
    }
    match (a.ifc == NONE, b.ifc == NONE) {
        (true, true) => true,
        (false, false) => match (new.ifcs.get(a.ifc as usize), old.ifcs.get(b.ifc as usize)) {
            (Some(x), Some(y)) => ifc_eq(new, x, old, y, i64::from(nb) - i64::from(ob)),
            _ => false,
        },
        _ => false,
    }
}

/// Two inline formatting contexts are equal: text, items (box references at offset `d`,
/// text styles by value), break opportunities, shaped glyphs and DOM sources.
fn ifc_eq(new: &State, a: &Ifc, old: &State, b: &Ifc, d: i64) -> bool {
    if a.text != b.text
        || a.has_lines != b.has_lines
        || a.items.len() != b.items.len()
        || a.spans.len() != b.spans.len()
        || a.breaks != b.breaks
        || a.glyphs != b.glyphs
        || a.advances != b.advances
        || a.offsets != b.offsets
        || a.clusters != b.clusters
        || a.prefix != b.prefix
        || a.dom != b.dom
    {
        return false;
    }
    let same_box = |x: u32, y: u32| i64::from(x) - i64::from(y) == d;
    for (x, y) in a.items.iter().zip(&b.items) {
        if x.start != y.start || x.end != y.end || x.wrap != y.wrap || x.ws != y.ws {
            return false;
        }
        let same = match (x.kind, y.kind) {
            (
                ItemKind::Text {
                    style: s1,
                    deco: d1,
                    span_start: a1,
                    span_end: b1,
                },
                ItemKind::Text {
                    style: s2,
                    deco: d2,
                    span_start: a2,
                    span_end: b2,
                },
            ) => {
                d1 == d2
                    && a1 == a2
                    && b1 == b2
                    && new.style_at(s1) == old.style_at(s2)
                    && new.font_of(s1) == old.font_of(s2)
            }
            (ItemKind::Start { bx: p, cont: c1 }, ItemKind::Start { bx: q, cont: c2 })
            | (ItemKind::End { bx: p, cont: c1 }, ItemKind::End { bx: q, cont: c2 }) => {
                c1 == c2 && same_box(p, q)
            }
            (ItemKind::Atomic(p), ItemKind::Atomic(q))
            | (ItemKind::Float(p), ItemKind::Float(q))
            | (ItemKind::Abs(p), ItemKind::Abs(q)) => same_box(p, q),
            (ItemKind::Break, ItemKind::Break) => true,
            _ => false,
        };
        if !same {
            return false;
        }
    }
    // Shared spans (reused by `prepare_text`) are equal without looking.
    std::sync::Arc::ptr_eq(&a.spans, &b.spans)
        || a.spans.iter().zip(b.spans.iter()).all(|(x, y)| {
            x.start == y.start
                && x.end == y.end
                && x.font == y.font
                && x.metrics == y.metrics
                && x.g0 == y.g0
                && x.g1 == y.g1
                && x.p0 == y.p0
        })
}

// ------------------------------------------------------------------ the pass

/// A frame that started, waiting to be recorded when it pops.
struct Open {
    fi: usize,
    bx: u32,
    frag: u32,
    start: Frame,
    x0: i32,
    y0: i32,
    pctx: (Option<Phase>, u8),
    floats_n: u32,
    floats_hash: u64,
    abs0: usize,
    sticky0: usize,
    markers0: usize,
    frags0: usize,
    flex0: u64,
    steps0: u64,
    truncated: bool,
    storable: bool,
}

/// Per-pass incremental data, kept in `Engine::inc`.
pub(crate) struct Pass<'s> {
    input: Input<'s>,
    vh: i32,
    next: Prev,
    open: Vec<Open>,
    /// Previous fragment → (copy generation, new fragment).
    copy_map: Vec<(u32, u32)>,
    copy_gen: u32,
    /// Formatting context → (floats hashed, hash).
    float_memo: HashMap<u32, (usize, u64)>,
    stats: IncrementalStats,
}

impl<'s> Pass<'s> {
    pub(crate) fn new(input: Input<'s>, st: &State, _vw: i32, vh: i32) -> Pass<'s> {
        let n = st.boxes.len();
        let mut stats = IncrementalStats {
            rebuilt: input.rebuilt,
            ..IncrementalStats::default()
        };
        if input.prev.is_some() {
            stats.boxes_dirty = st.boxes.iter().filter(|b| b.dirty != 0).count() as u64;
        }
        Pass {
            input,
            vh,
            next: Prev {
                head: if input.record {
                    vec![NONE; n]
                } else {
                    Vec::new()
                },
                vh,
                ..Prev::default()
            },
            open: Vec::new(),
            copy_map: Vec::new(),
            copy_gen: 0,
            float_memo: HashMap::new(),
            stats,
        }
    }
}

/// Hand the pass's arena and records over (after emission).
pub(crate) fn finish(e: Engine<'_>) -> Output {
    let Engine {
        frags, ext, inc, ..
    } = e;
    let recorded = inc.input.record;
    let mut prev = inc.next;
    if recorded {
        prev.frags = frags;
        prev.replaced = ext.replaced;
    }
    Output {
        prev,
        stats: inc.stats,
        recorded,
    }
}

fn wait_tag(w: Waiting) -> u8 {
    match w {
        Waiting::None => 0,
        Waiting::Block { .. } => 1,
        Waiting::Indep => 2,
        Waiting::Abs { .. } => 3,
        Waiting::Flex => 4,
        Waiting::Grid => 5,
    }
}

/// FNV-1a over the floats `floats[from..]`, continuing `h`.
fn hash_floats(mut h: u64, floats: &[PlacedFloat]) -> u64 {
    let mut put = |v: i32| {
        for byte in v.to_le_bytes() {
            h ^= u64::from(byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for f in floats {
        put(i32::from(f.left));
        put(f.rect.x);
        put(f.rect.y);
        put(f.rect.width);
        put(f.rect.height);
    }
    h
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// Number and hash of the floats of formatting context `bfc`.
fn float_sig(e: &mut Engine<'_>, bfc: u32) -> (u32, u64) {
    let Some(b) = e.bfcs.get(bfc as usize) else {
        return (0, FNV_OFFSET);
    };
    let n = b.floats.len();
    let (done, h) = e
        .inc
        .float_memo
        .get(&bfc)
        .copied()
        .filter(|&(k, _)| k <= n)
        .unwrap_or((0, FNV_OFFSET));
    let h = hash_floats(h, b.floats.get(done..).unwrap_or(&[]));
    e.inc.float_memo.insert(bfc, (n, h));
    (n as u32, h)
}

/// The frame inputs that decide its layout are equal (`pos`: the position in a shared
/// formatting context counts too).
fn frame_key_eq(a: &Frame, b: &Frame, pos: bool) -> bool {
    a.own_bfc == b.own_bfc
        && a.cb_w == b.cb_w
        && a.cb_h == b.cb_h
        && a.w == b.w
        && a.spec_h == b.spec_h
        && a.margin == b.margin
        && a.border == b.border
        && a.padding == b.padding
        && a.cursor == b.cursor
        && a.pending == b.pending
        && a.has_content == b.has_content
        && a.top_adj == b.top_adj
        && a.next_child == NONE
        && b.next_child == NONE
        && a.next_item == b.next_item
        && a.phase == b.phase
        && wait_tag(a.waiting) == wait_tag(b.waiting)
        && a.first_baseline == b.first_baseline
        && a.last_baseline == b.last_baseline
        && a.content_h == b.content_h
        && a.escaped_bottom == b.escaped_bottom
        && a.abs_next == b.abs_next
        && (!pos
            || (a.bfc_x == b.bfc_x && a.bfc_y == b.bfc_y && a.border_top_bfc == b.border_top_bfc))
}

/// A frame starts (`flow::start_frame`): note it for recording and reuse the previous layout
/// of its box when it can. Returns `true` when the frame is finished (phase `Done`).
pub(crate) fn on_start(e: &mut Engine<'_>, fi: usize) -> bool {
    if !e.inc.input.record {
        return false;
    }
    let st = e.st;
    let Some(f) = e.frames.get(fi).cloned() else {
        return false;
    };
    let Some(b) = st.bx(f.bx) else { return false };
    let Some(root) = e.frags.get(f.frag as usize) else {
        return false;
    };
    let (x0, y0, has_kids) = (root.x, root.y, root.first != NONE);
    let pctx = match fi.checked_sub(1).and_then(|p| e.frames.get(p)) {
        Some(p) => (Some(p.phase), wait_tag(p.waiting)),
        None => (None, 0),
    };
    let shared = !f.own_bfc;
    // A subtree that is not one index range (an anonymous block around earlier inline
    // boxes) is copied only as part of an ancestor.
    let contiguous = e
        .inc
        .input
        .tree
        .and_then(|t| t.contiguous.get(f.bx as usize).copied())
        .unwrap_or(false);
    // Fragments inside a multi-column container move after their layout (`multicol`):
    // only the container's subtree as a whole is recorded.
    let mut storable = contiguous
        && !st.style(f.bx).sticky
        && f.next_child == NONE
        && !has_kids
        && e.multicol.is_empty();
    if shared && e.markers.iter().any(|m| m.bfc == f.bfc) {
        // A marker waits for the first line of this formatting context: placing it would
        // attach a fragment outside the subtree.
        storable = false;
    }
    let (floats_n, floats_hash) = if shared && storable {
        float_sig(e, f.bfc)
    } else {
        (0, FNV_OFFSET)
    };
    let open = Open {
        fi,
        bx: f.bx,
        frag: f.frag,
        start: f.clone(),
        x0,
        y0,
        pctx,
        floats_n,
        floats_hash,
        abs0: e.abs.len(),
        sticky0: e.ext.sticky.len(),
        markers0: e.markers.len(),
        frags0: e.frags.len(),
        flex0: crate::flex::budget_spent(e),
        steps0: e.steps,
        truncated: e.truncated,
        storable,
    };
    let reused = storable && b.dirty == 0 && try_reuse(e, fi, &f, &open);
    if reused {
        e.inc.stats.subtrees_reused += 1;
        let size = e
            .inc
            .input
            .tree
            .map_or(1, |t| u64::from(t.end_of(f.bx) - f.bx));
        e.inc.stats.boxes_reused += size;
    } else {
        e.inc.stats.boxes_laid_out += 1;
    }
    e.inc.open.push(open);
    reused
}

/// Find a recorded layout of the frame `f` (frame `fi`) with the same inputs and copy it.
fn try_reuse(e: &mut Engine<'_>, fi: usize, f: &Frame, open: &Open) -> bool {
    let input = e.inc.input;
    let (Some(prev), Some(tree)) = (input.prev, input.tree) else {
        return false;
    };
    if prev.vh != e.inc.vh {
        return false;
    }
    let nb = f.bx;
    let ob = match input.remap {
        Some(r) => r.src.get(nb as usize).copied().unwrap_or(NONE),
        None => nb,
    };
    if ob == NONE {
        return false;
    }
    let n = e.st.boxes.len() as u64;
    let spent_now = crate::flex::budget_spent(e);
    let max_steps = crate::flow::max_steps(e.st);
    let mut k = prev.head.get(ob as usize).copied().unwrap_or(NONE);
    let mut guard = 0usize;
    while k != NONE && guard < MAX_ENTRIES_PER_BOX * 2 {
        guard += 1;
        let Some(entry) = prev.entries.get(k as usize) else {
            return false;
        };
        k = entry.next;
        let pos = !f.own_bfc
            && (open.floats_n > 0 || entry.floats_n > 0 || entry.floats.0 < entry.floats.1);
        if entry.pctx != open.pctx
            || entry.x0 != open.x0
            || !frame_key_eq(&entry.start, f, pos)
            || (pos && (entry.floats_n, entry.floats_hash) != (open.floats_n, open.floats_hash))
            || !entry.budget_safe
            || spent_now.saturating_add(entry.flex_spent) > n.saturating_add(1024)
            // A full layout would run out of steps inside the subtree.
            || e.steps.saturating_add(entry.steps) > max_steps
        {
            continue;
        }
        let d = i64::from(nb) - i64::from(ob);
        if apply(e, fi, f, prev, tree, entry, d) {
            return true;
        }
    }
    false
}

/// Copy the subtree of `entry` under the frame's fragment, replay its side effects, record
/// the entries of its descendants for the next pass, and finish the frame.
fn apply(
    e: &mut Engine<'_>,
    fi: usize,
    f: &Frame,
    prev: &Prev,
    tree: &Tree,
    entry: &Entry,
    d: i64,
) -> bool {
    let nb = f.bx;
    let (lo, hi) = (nb, tree.end_of(nb));
    let style_map = e.inc.input.remap.map(|r| r.style.as_slice());
    if e.inc.copy_map.len() < prev.frags.len() {
        e.inc.copy_map.resize(prev.frags.len(), (0, NONE));
    }
    e.inc.copy_gen = e.inc.copy_gen.wrapping_add(1);
    let generation = e.inc.copy_gen;
    let base = e.frags.len();
    let Some(kids) = prev.kids.get(entry.kids.0 as usize..entry.kids.1 as usize) else {
        return false;
    };
    // Copy into the arena; on any inconsistency, undo.
    let mut new_kids: Vec<u32> = Vec::with_capacity(kids.len());
    let mut stack: Vec<(u32, u32)> = Vec::new();
    let mut ok = true;
    let limit = prev.frags.len();
    let mut copied = 0usize;
    for &(old, kx, ky) in kids {
        match clone_frag(e, prev, old, d, style_map, lo, hi, generation) {
            Some(nk) => {
                let fr = &mut e.frags[nk as usize];
                fr.x = kx;
                fr.y = ky;
                new_kids.push(nk);
                stack.push((old, nk));
            }
            None => {
                ok = false;
                break;
            }
        }
    }
    while ok {
        let Some((old, nw)) = stack.pop() else { break };
        let mut c = prev.frags.get(old as usize).map_or(NONE, |x| x.first);
        while c != NONE {
            copied += 1;
            if copied > limit {
                ok = false;
                break;
            }
            let Some(nc) = clone_frag(e, prev, c, d, style_map, lo, hi, generation) else {
                ok = false;
                break;
            };
            link(&mut e.frags, nw, nc);
            stack.push((c, nc));
            c = prev.frags.get(c as usize).map_or(NONE, |x| x.next);
        }
    }
    let root_kind = remap_kind(&entry.root.kind, style_map);
    let root_bx = remap_box(entry.root.bx, d, lo, hi);
    if !ok || root_kind.is_none() || root_bx.is_none() {
        e.frags.truncate(base);
        return false;
    }
    // Map of the previous pass's ids, the root included.
    let map = |cm: &[(u32, u32)], old: u32| -> u32 {
        if old == entry.root_id {
            return f.frag;
        }
        match cm.get(old as usize) {
            Some(&(g, nw)) if g == generation => nw,
            _ => NONE,
        }
    };
    // Root fragment and children.
    for &nk in &new_kids {
        link(&mut e.frags, f.frag, nk);
    }
    {
        let r = &entry.root;
        let Some(fr) = e.frags.get_mut(f.frag as usize) else {
            return false;
        };
        if let Some(k) = root_kind {
            fr.kind = k;
        }
        fr.w = r.w;
        fr.h = r.h;
        fr.bottom = r.bottom;
        fr.rel = r.rel;
        fr.clip = r.clip;
        fr.border = r.border;
        fr.bx = root_bx.unwrap_or(NONE);
        fr.x = add(fr.x, sub(r.x, entry.x0));
        fr.y = add(fr.y, sub(r.y, entry.y0));
    }
    // Replaced content boxes of the copied fragments.
    for (&old, &v) in &prev.replaced {
        let nw = map(&e.inc.copy_map, old);
        if nw != NONE {
            e.ext.replaced.insert(nw, v);
        }
    }
    // Sticky records.
    for rec in prev
        .sticky
        .get(entry.sticky.0 as usize..entry.sticky.1 as usize)
        .unwrap_or(&[])
    {
        let (fr, cb) = (
            map(&e.inc.copy_map, rec.frag),
            map(&e.inc.copy_map, rec.cb_frag),
        );
        if fr != NONE && cb != NONE {
            e.ext.sticky.push(StickyRec {
                frag: fr,
                cb_frag: cb,
                ..*rec
            });
        }
    }
    // Positioned boxes whose containing block is outside the subtree.
    let st = e.st;
    for a in prev
        .abs
        .get(entry.abs.0 as usize..entry.abs.1 as usize)
        .unwrap_or(&[])
    {
        let Some(bx) = remap_box(a.bx, d, lo, hi) else {
            continue;
        };
        let cb = st.bx(bx).map_or(0, |x| x.cb);
        e.abs.push(AbsEntry {
            bx,
            cb,
            static_frag: map(&e.inc.copy_map, a.static_frag),
            sx: a.sx,
            sy: a.sy,
            done: a.done,
        });
        let idx = (e.abs.len() - 1) as u32;
        e.abs_by_cb.entry(cb).or_default().push(idx);
    }
    // Floats placed in the shared formatting context.
    if !f.own_bfc {
        if let Some(bfc) = e.bfcs.get_mut(f.bfc as usize) {
            for pf in prev
                .floats
                .get(entry.floats.0 as usize..entry.floats.1 as usize)
                .unwrap_or(&[])
            {
                bfc.replay(*pf);
            }
        }
    }
    crate::flex::charge_budget(e, entry.flex_spent);
    // The steps the subtree's layout took, less the start step already counted.
    e.steps = e.steps.saturating_add(entry.steps.saturating_sub(1));
    // Entries of the descendants, for the next pass.
    let ob = (i64::from(nb) - d) as u32;
    let old_end = (i64::from(hi) - d) as u32;
    for obx in ob.saturating_add(1)..old_end {
        let mut k = prev.head.get(obx as usize).copied().unwrap_or(NONE);
        let mut guard = 0usize;
        while k != NONE && guard < MAX_ENTRIES_PER_BOX * 2 {
            guard += 1;
            let Some(en) = prev.entries.get(k as usize) else {
                break;
            };
            k = en.next;
            translate(e, prev, en, d, style_map, lo, hi, generation);
        }
    }
    // The frame is finished.
    let mut nf = entry.end.clone();
    nf.bx = nb;
    nf.frag = f.frag;
    nf.next_child = NONE;
    if nf.own_bfc {
        nf.bfc = e.bfcs.len() as u32;
        e.bfcs.push(Bfc::default());
    } else {
        nf.bfc = f.bfc;
    }
    nf.bfc_x = f.bfc_x;
    nf.bfc_y = f.bfc_y;
    nf.border_top_bfc = f.border_top_bfc;
    nf.phase = Phase::Done;
    nf.waiting = Waiting::None;
    if let Some(slot) = e.frames.get_mut(fi) {
        *slot = nf;
    }
    true
}

/// Append `child` to `parent`'s children.
fn link(frags: &mut [IFrag], parent: u32, child: u32) {
    let last = match frags.get(parent as usize) {
        Some(p) => p.last,
        None => return,
    };
    if last == NONE {
        frags[parent as usize].first = child;
    } else if let Some(l) = frags.get_mut(last as usize) {
        l.next = child;
    }
    frags[parent as usize].last = child;
    if let Some(c) = frags.get_mut(child as usize) {
        c.parent = parent;
    }
}

fn remap_kind(k: &IKind, style: Option<&[u32]>) -> Option<IKind> {
    match (k, style) {
        (IKind::Box { style: s }, Some(map)) => {
            let ns = map.get(*s as usize).copied().unwrap_or(NONE);
            (ns != NONE).then_some(IKind::Box { style: ns })
        }
        _ => Some(k.clone()),
    }
}

/// Box `bx` of the previous tree at offset `d`, which must fall in `lo..hi`.
fn remap_box(bx: u32, d: i64, lo: u32, hi: u32) -> Option<u32> {
    if bx == NONE {
        return Some(NONE);
    }
    let n = i64::from(bx) + d;
    (n >= i64::from(lo) && n < i64::from(hi)).then_some(n as u32)
}

/// Copy fragment `old` of the previous pass (no links) into the arena.
#[allow(clippy::too_many_arguments)]
fn clone_frag(
    e: &mut Engine<'_>,
    prev: &Prev,
    old: u32,
    d: i64,
    style: Option<&[u32]>,
    lo: u32,
    hi: u32,
    generation: u32,
) -> Option<u32> {
    let src = prev.frags.get(old as usize)?;
    let kind = remap_kind(&src.kind, style)?;
    let bx = remap_box(src.bx, d, lo, hi)?;
    let id = e.frags.len() as u32;
    e.frags.push(IFrag {
        kind,
        x: src.x,
        y: src.y,
        w: src.w,
        h: src.h,
        parent: NONE,
        first: NONE,
        last: NONE,
        next: NONE,
        clip: src.clip,
        rel: src.rel,
        node: src.node,
        border: src.border,
        bottom: src.bottom,
        bx,
    });
    if let Some(slot) = e.inc.copy_map.get_mut(old as usize) {
        *slot = (generation, id);
    }
    Some(id)
}

/// Record entry `en` of a descendant of a reused subtree for the next pass, with the ids of
/// the copy just made.
#[allow(clippy::too_many_arguments)]
fn translate(
    e: &mut Engine<'_>,
    prev: &Prev,
    en: &Entry,
    d: i64,
    style: Option<&[u32]>,
    lo: u32,
    hi: u32,
    generation: u32,
) {
    let cm = &e.inc.copy_map;
    let map = |old: u32| -> u32 {
        match cm.get(old as usize) {
            Some(&(g, nw)) if g == generation => nw,
            _ => NONE,
        }
    };
    let root_id = map(en.root_id);
    let Some(bx) = remap_box(en.start.bx, d, lo, hi) else {
        return;
    };
    if root_id == NONE || bx == NONE {
        return;
    }
    let Some(kind) = remap_kind(&en.root.kind, style) else {
        return;
    };
    let Some(root_bx) = remap_box(en.root.bx, d, lo, hi) else {
        return;
    };
    let mut kids: Vec<(u32, i32, i32)> = Vec::new();
    for &(k, x, y) in prev
        .kids
        .get(en.kids.0 as usize..en.kids.1 as usize)
        .unwrap_or(&[])
    {
        let nk = map(k);
        if nk == NONE {
            return;
        }
        kids.push((nk, x, y));
    }
    let mut sticky: Vec<StickyRec> = Vec::new();
    for rec in prev
        .sticky
        .get(en.sticky.0 as usize..en.sticky.1 as usize)
        .unwrap_or(&[])
    {
        let (fr, cb) = (
            if rec.frag == en.root_id {
                root_id
            } else {
                map(rec.frag)
            },
            if rec.cb_frag == en.root_id {
                root_id
            } else {
                map(rec.cb_frag)
            },
        );
        if fr == NONE {
            continue;
        }
        if cb == NONE {
            return;
        }
        sticky.push(StickyRec {
            frag: fr,
            cb_frag: cb,
            ..*rec
        });
    }
    let mut abs: Vec<AbsEntry> = Vec::new();
    for a in prev
        .abs
        .get(en.abs.0 as usize..en.abs.1 as usize)
        .unwrap_or(&[])
    {
        let Some(abx) = remap_box(a.bx, d, 0, u32::MAX) else {
            return;
        };
        abs.push(AbsEntry {
            bx: abx,
            static_frag: if a.static_frag == en.root_id {
                root_id
            } else {
                map(a.static_frag)
            },
            ..*a
        });
    }
    let floats: Vec<PlacedFloat> = prev
        .floats
        .get(en.floats.0 as usize..en.floats.1 as usize)
        .unwrap_or(&[])
        .to_vec();
    let mut root = en.root.clone();
    root.kind = kind;
    root.bx = root_bx;
    let mut start = en.start.clone();
    start.bx = bx;
    start.frag = root_id;
    let mut end = en.end.clone();
    end.bx = bx;
    end.frag = root_id;
    end.next_child = NONE;
    let next = &mut e.inc.next;
    let entry = Entry {
        next: NONE,
        root_id,
        start,
        x0: en.x0,
        y0: en.y0,
        pctx: en.pctx,
        floats_n: en.floats_n,
        floats_hash: en.floats_hash,
        end,
        root,
        kids: push_range(&mut next.kids, kids),
        sticky: push_range(&mut next.sticky, sticky),
        abs: push_range(&mut next.abs, abs),
        floats: push_range(&mut next.floats, floats),
        flex_spent: en.flex_spent,
        budget_safe: en.budget_safe,
        steps: en.steps,
    };
    insert(next, bx, entry);
}

fn push_range<T>(pool: &mut Vec<T>, items: Vec<T>) -> (u32, u32) {
    let a = pool.len() as u32;
    pool.extend(items);
    (a, pool.len() as u32)
}

/// Add `entry` for box `bx`, newest first, keeping at most [`MAX_ENTRIES_PER_BOX`].
fn insert(next: &mut Prev, bx: u32, mut entry: Entry) {
    let Some(head) = next.head.get(bx as usize).copied() else {
        return;
    };
    entry.next = head;
    let idx = next.entries.len() as u32;
    next.entries.push(entry);
    next.head[bx as usize] = idx;
    let mut k = idx;
    let mut count = 1usize;
    while let Some(en) = next.entries.get(k as usize) {
        let nx = en.next;
        if nx == NONE {
            break;
        }
        if count >= MAX_ENTRIES_PER_BOX {
            next.entries[k as usize].next = NONE;
            break;
        }
        k = nx;
        count += 1;
    }
}

/// A frame pops (`flow::pop_frame`, before the parent sees it): record it.
pub(crate) fn on_pop(e: &mut Engine<'_>) {
    let Some(fi) = e.frames.len().checked_sub(1) else {
        return;
    };
    if e.inc.open.last().is_none_or(|o| o.fi != fi) {
        return;
    }
    let Some(open) = e.inc.open.pop() else { return };
    let Some(f) = e.frames.get(fi) else { return };
    if !open.storable
        || f.bx != open.bx
        || f.frag != open.frag
        || e.truncated != open.truncated
        || e.markers.len() != open.markers0
    {
        return;
    }
    let Some(tree) = e.inc.input.tree else { return };
    let inside = |id: u32| id as usize >= open.frags0 || id == open.frag;
    let sticky = e.ext.sticky.get(open.sticky0..).unwrap_or(&[]);
    if sticky.iter().any(|r| !inside(r.frag) || !inside(r.cb_frag)) {
        return;
    }
    // Positioned boxes queued here whose containing block is outside: replayed on reuse.
    let mut abs: Vec<AbsEntry> = Vec::new();
    for a in e.abs.get(open.abs0..).unwrap_or(&[]) {
        if tree.contains(f.bx, a.cb) {
            continue;
        }
        if !tree.contains(f.bx, a.bx) || (a.static_frag != NONE && !inside(a.static_frag)) {
            return;
        }
        abs.push(*a);
    }
    let floats: Vec<PlacedFloat> = if f.own_bfc {
        Vec::new()
    } else {
        match e.bfcs.get(f.bfc as usize) {
            Some(b) if b.floats.len() >= open.floats_n as usize => b
                .floats
                .get(open.floats_n as usize..)
                .unwrap_or(&[])
                .to_vec(),
            _ => return,
        }
    };
    let Some(root) = e.frags.get(f.frag as usize).cloned() else {
        return;
    };
    if !matches!(root.kind, IKind::Box { .. }) {
        return;
    }
    let spent = crate::flex::budget_spent(e).saturating_sub(open.flex0);
    let n = e.st.boxes.len() as u64;
    let budget_safe = open.flex0.saturating_add(spent) <= n.saturating_add(1024);
    let end = f.clone();
    let sticky = sticky.to_vec();
    let next = &mut e.inc.next;
    let k0 = next.kids.len() as u32;
    let mut c = root.first;
    let mut guard = 0usize;
    while c != NONE && guard <= e.frags.len() {
        let Some(cf) = e.frags.get(c as usize) else {
            break;
        };
        next.kids.push((c, cf.x, cf.y));
        c = cf.next;
        guard += 1;
    }
    let kids = (k0, next.kids.len() as u32);
    let entry = Entry {
        next: NONE,
        root_id: f.frag,
        start: open.start,
        x0: open.x0,
        y0: open.y0,
        pctx: open.pctx,
        floats_n: open.floats_n,
        floats_hash: open.floats_hash,
        end,
        root,
        kids,
        sticky: push_range(&mut next.sticky, sticky),
        abs: push_range(&mut next.abs, abs),
        floats: push_range(&mut next.floats, floats),
        flex_spent: spent,
        budget_safe,
        steps: e.steps.saturating_sub(open.steps0),
    };
    insert(next, open.bx, entry);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_hash_extends_incrementally() {
        let f = |y: i32| PlacedFloat {
            left: y % 2 == 0,
            rect: Rect::new(1, y, 3, 4),
        };
        let all = [f(0), f(5), f(9)];
        let whole = hash_floats(FNV_OFFSET, &all);
        let part = hash_floats(hash_floats(FNV_OFFSET, &all[..1]), &all[1..]);
        assert_eq!(whole, part);
        assert_ne!(whole, hash_floats(FNV_OFFSET, &all[..2]));
    }
}
