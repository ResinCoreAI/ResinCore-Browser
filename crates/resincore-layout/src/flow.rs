//! The geometry pass: an explicit frame stack (no recursion over box depth) that lays out block
//! formatting contexts, floats, margin collapsing, clearance and positioned boxes, producing an
//! intermediate fragment arena with parent-relative positions. [`emit`](Engine::emit) then
//! turns it into the flat [`FragmentTree`] with absolute coordinates, breadth-first.
//!
//! Margin collapsing: before a child block is laid out, its collapsed top margin (its own top
//! margin joined with the top margins of first descendants it adjoins, CSS 2.1 §8.3.1) is
//! computed by walking down the box tree, so the child's position — and its block formatting
//! context offset, which float placement needs — is known before its content is laid out.

use resincore_dom::NodeId;

use crate::LayoutLimits;
use crate::boxtree::{BoxKind, ItemKind, NONE, Placement, State};
use crate::fragment::{Decoration, Fragment, FragmentKind, FragmentTree};
use crate::geom::{Edges, MAX_COORD, Margin, Point, Rect, add, clamp, sub};
use crate::measure::{clamp_height, clamp_width, content_from_spec, edges, intrinsic};
use crate::style::{
    Clear, Display, DisplayInside, LayoutStyle, ListStyleType, Position, StyleId, Visibility,
};
use crate::text::{FontId, GlyphRun};

use std::collections::HashMap;
use std::sync::Arc;

/// Most steps of one collapsed-top-margin walk (pathological inputs only).
const MARGIN_WALK_STEPS: usize = 4096;

// ------------------------------------------------------------------ intermediate fragments

#[derive(Clone, Debug)]
pub(crate) enum IKind {
    Box {
        style: u32,
    },
    Text {
        run: Arc<GlyphRun>,
        font: FontId,
        size: i32,
        color: crate::style::Rgba,
        deco: Decoration,
    },
    Marker {
        kind: ListStyleType,
        run: Arc<GlyphRun>,
        font: FontId,
        size: i32,
        color: crate::style::Rgba,
        /// Glyph origin relative to the marker rect origin.
        origin: Point,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct IFrag {
    pub kind: IKind,
    /// Border-box (or text origin / marker rect) position relative to the parent's border box.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub parent: u32,
    pub first: u32,
    pub last: u32,
    pub next: u32,
    pub clip: bool,
    pub rel: (i32, i32),
    pub node: Option<NodeId>,
    pub border: Edges,
    /// Lowest painted extent below `y` (for the document height).
    pub bottom: i32,
    /// Box that generated the fragment ([`NONE`] for text, markers and the viewport); paint
    /// order, scrolling and sticky data are derived from it (WP-L1).
    pub bx: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PlacedFloat {
    pub left: bool,
    pub rect: Rect,
}

/// Floats of one block formatting context.
///
/// Floats are pushed in placement order, and a float's top is never above an earlier float's
/// top (CSS 2.1 §9.5.1 rule 5), so `floats` is sorted by top. `max_bottoms[i]` is the lowest
/// bottom among `floats[..=i]` (non-decreasing). A query for `[y, y + h)` only scans the
/// floats between the first whose prefix bottom is below `y` and the first whose top is at
/// or below `y + h`: logarithmic search plus the floats near `y` on ordinary pages.
#[derive(Clone, Debug, Default)]
pub(crate) struct Bfc {
    pub floats: Vec<PlacedFloat>,
    max_bottoms: Vec<i32>,
    clear_left: Option<i32>,
    clear_right: Option<i32>,
    pub last_top: i32,
    pub max_bottom: i32,
}

impl Bfc {
    /// Index range of the floats that can overlap `[y, y + h)`.
    fn candidates(&self, y: i32, h: i32) -> core::ops::Range<usize> {
        let lo = self.max_bottoms.partition_point(|&b| b <= y);
        let end = add(y, h);
        let hi = self.floats.partition_point(|f| f.rect.y < end);
        lo..hi.max(lo)
    }

    /// Free horizontal band `[left, right)` for a box spanning `[y, y + h)` inside
    /// `[cb_left, cb_right)`.
    pub(crate) fn band(&self, y: i32, h: i32, cb_left: i32, cb_right: i32) -> (i32, i32) {
        let h = h.max(1);
        let mut l = cb_left;
        let mut r = cb_right;
        let range = self.candidates(y, h);
        for f in self.floats.get(range).unwrap_or(&[]) {
            if f.rect.height <= 0 || f.rect.y >= add(y, h) || f.rect.bottom() <= y {
                continue;
            }
            if f.left {
                l = l.max(f.rect.right());
            } else {
                r = r.min(f.rect.x);
            }
        }
        (l, r)
    }

    /// Smallest float bottom below `y` among floats overlapping `[y, y + h)`.
    pub(crate) fn next_bottom(&self, y: i32, h: i32) -> Option<i32> {
        let h = h.max(1);
        let range = self.candidates(y, h);
        self.floats
            .get(range)
            .unwrap_or(&[])
            .iter()
            .filter(|f| f.rect.height > 0 && f.rect.y < add(y, h) && f.rect.bottom() > y)
            .map(|f| f.rect.bottom())
            .min()
    }

    /// Bottom of the lowest float cleared by `clear`.
    pub(crate) fn clear_bottom(&self, clear: Clear) -> Option<i32> {
        match clear {
            Clear::None => None,
            Clear::Left => self.clear_left,
            Clear::Right => self.clear_right,
            Clear::Both => match (self.clear_left, self.clear_right) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
        }
    }

    /// Number of floats placed so far.
    pub(crate) fn float_count(&self) -> usize {
        self.floats.len()
    }

    /// Forget the floats (the context is finished).
    pub(crate) fn clear_floats(&mut self) {
        self.floats = Vec::new();
        self.max_bottoms = Vec::new();
    }

    /// Place a float of margin box `w` × `h` at or below `min_y` (CSS 2.1 §9.5.1).
    pub(crate) fn place(
        &mut self,
        left: bool,
        w: i32,
        h: i32,
        min_y: i32,
        cb_left: i32,
        cb_right: i32,
    ) -> (i32, i32) {
        let mut y = min_y.max(self.last_top);
        let mut guard = 0usize;
        let x = loop {
            let (l, r) = self.band(y, h, cb_left, cb_right);
            let fits = sub(r, l) >= w || (l <= cb_left && r >= cb_right);
            if fits || guard > self.floats.len() {
                break if left { l } else { sub(r, w) };
            }
            match self.next_bottom(y, h) {
                Some(b) if b > y => y = b,
                _ => break if left { l } else { sub(r, w) },
            }
            guard += 1;
        };
        let rect = Rect::new(x, y, w.max(0), h.max(0));
        self.floats.push(PlacedFloat { left, rect });
        let bottom = rect.bottom();
        let prev = self.max_bottoms.last().copied().unwrap_or(i32::MIN);
        self.max_bottoms.push(prev.max(bottom));
        let side = if left {
            &mut self.clear_left
        } else {
            &mut self.clear_right
        };
        *side = Some(side.map_or(bottom, |b| b.max(bottom)));
        self.last_top = y;
        self.max_bottom = self.max_bottom.max(add(y, h.max(0)));
        (x, y)
    }

    /// Place a float again exactly where a previous layout of the same content put it
    /// (incremental layout, WP-L4): the same bookkeeping as [`Bfc::place`].
    pub(crate) fn replay(&mut self, f: PlacedFloat) {
        let rect = f.rect;
        self.floats.push(f);
        let bottom = rect.bottom();
        let prev = self.max_bottoms.last().copied().unwrap_or(i32::MIN);
        self.max_bottoms.push(prev.max(bottom));
        let side = if f.left {
            &mut self.clear_left
        } else {
            &mut self.clear_right
        };
        *side = Some(side.map_or(bottom, |b| b.max(bottom)));
        self.last_top = rect.y;
        self.max_bottom = self.max_bottom.max(add(rect.y, rect.height.max(0)));
    }
}

// ------------------------------------------------------------------ frames

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Start,
    Blocks,
    InlinePre,
    Lines,
    Finish,
    Abs,
    Done,
    /// A flex container lays out its items (`flex`, WP-L2).
    Flex,
    /// A grid container lays out its items (`grid`, modern-css design §4).
    Grid,
    /// A table waiting for its cells and captions (`table::step`, WP-L3).
    Table,
    /// An anonymous table cell around a run of sibling boxes (`table::step_anon`, WP-L3).
    TableAnon,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Waiting {
    None,
    Block {
        y: i32,
        ct: bool,
        m_top: Margin,
    },
    Indep,
    Abs {
        entry: usize,
    },
    /// A flex item of the container in this frame (`flex`, WP-L2).
    Flex,
    /// A grid item of the container in this frame (`grid`).
    Grid,
}

#[derive(Clone, Debug)]
pub(crate) struct Frame {
    pub bx: u32,
    pub frag: u32,
    pub bfc: u32,
    pub own_bfc: bool,
    /// Content-box origin in the coordinates of BFC `bfc`.
    pub bfc_x: i32,
    pub bfc_y: i32,
    pub border_top_bfc: i32,
    pub cb_w: i32,
    pub cb_h: Option<i32>,
    pub w: i32,
    pub spec_h: Option<i32>,
    pub margin: Edges,
    pub border: Edges,
    pub padding: Edges,
    pub cursor: i32,
    pub pending: Margin,
    pub has_content: bool,
    pub top_adj: bool,
    pub next_child: u32,
    pub next_item: usize,
    pub phase: Phase,
    pub waiting: Waiting,
    pub first_baseline: Option<i32>,
    pub last_baseline: Option<i32>,
    pub content_h: i32,
    pub escaped_bottom: Margin,
    pub abs_next: usize,
}

/// Size of an independently laid out box (float, inline-block, image, positioned box).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Indep {
    pub frag: u32,
    pub margin: Edges,
    /// Margin-box size.
    pub w: i32,
    pub h: i32,
    /// Baseline from the margin-box top (CSS 2.1 §10.8.1 for inline-block).
    pub baseline: i32,
    /// First line box's baseline from the margin-box top (table cells, WP-L3).
    pub first_baseline: Option<i32>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AbsEntry {
    pub bx: u32,
    pub cb: u32,
    pub static_frag: u32,
    pub sx: i32,
    pub sy: i32,
    pub done: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingMarker {
    pub bx: u32,
    pub frag: u32,
    pub bfc: u32,
    pub border_top_bfc: i32,
}

pub(crate) struct Engine<'s> {
    pub st: &'s State,
    pub cache: &'s mut Vec<Option<(i32, i32)>>,
    pub limits: LayoutLimits,
    pub vw: i32,
    pub vh: i32,
    pub frags: Vec<IFrag>,
    pub bfcs: Vec<Bfc>,
    pub frames: Vec<Frame>,
    pub indep: Vec<Indep>,
    pub abs: Vec<AbsEntry>,
    pub markers: Vec<PendingMarker>,
    pub truncated: bool,
    pub scratch: crate::inline::Scratch,
    /// Memo of [`Engine::collapsed_top`]: box → (cb width, bfc, floats placed, result).
    pub top_memo: HashMap<u32, (i32, u32, u32, Margin)>,
    /// Scratch chain of one collapsed-top walk.
    pub top_walk: Vec<(u32, i32, Margin)>,
    /// Indices into `abs` per containing-block box, in queue order.
    pub abs_by_cb: HashMap<u32, Vec<u32>>,
    /// State of the flex containers being laid out (WP-L2).
    pub flex: crate::flex::FlexData,
    /// State of the grid containers being laid out (modern-css design §4).
    pub grid: crate::grid::GridData,
    /// Tables being laid out, innermost last (WP-L3).
    pub tables: Vec<crate::table::Run>,
    /// Multi-column containers being laid out, innermost last (layout-m5 design §3).
    pub multicol: Vec<crate::multicol::Run>,
    /// Line boxes laid out while a multi-column container is open: (block fragment, top,
    /// bottom) in the block's border-box coordinates.
    pub lines: Vec<(u32, i32, i32)>,
    /// Positioned, overflow, replaced and stacking data of this pass (WP-L1).
    pub ext: crate::positioned::Ext<'s>,
    /// Geometry reuse of the previous pass (WP-L4).
    pub inc: crate::incremental::Pass<'s>,
    /// Frame steps run so far (bounded by [`max_steps`]; a reused subtree counts the steps
    /// its layout took).
    pub steps: u64,
}

/// Most frame steps of one pass over `st`; past it the pass stops and is truncated.
pub(crate) fn max_steps(st: &State) -> u64 {
    (st.boxes.len() as u64 + 16) * 64
}

/// Run the geometry pass at viewport `vw` × `vh`. `inc` is the previous pass, whose
/// geometry is reused for unchanged subtrees with unchanged inputs (WP-L4); the second
/// result is what the next pass reuses.
pub(crate) fn run<'s>(
    st: &'s State,
    cache: &'s mut Vec<Option<(i32, i32)>>,
    limits: &LayoutLimits,
    vw: i32,
    vh: i32,
    scroll: &'s HashMap<NodeId, (i32, i32)>,
    inc: crate::incremental::Input<'s>,
) -> (FragmentTree, crate::incremental::Output) {
    let vw = vw.clamp(0, MAX_COORD);
    let vh = vh.clamp(0, MAX_COORD);
    if cache.len() != st.boxes.len() {
        cache.clear();
        cache.resize(st.boxes.len(), None);
    }
    let mut e = Engine {
        st,
        cache,
        limits: *limits,
        vw,
        vh,
        frags: Vec::new(),
        bfcs: Vec::new(),
        frames: Vec::new(),
        indep: vec![Indep::default(); st.boxes.len()],
        abs: Vec::new(),
        markers: Vec::new(),
        truncated: st.truncated,
        scratch: Default::default(),
        top_memo: HashMap::new(),
        top_walk: Vec::new(),
        abs_by_cb: HashMap::new(),
        flex: Default::default(),
        grid: Default::default(),
        tables: Vec::new(),
        multicol: Vec::new(),
        lines: Vec::new(),
        ext: crate::positioned::Ext::new(scroll),
        inc: crate::incremental::Pass::new(inc, st, vw, vh),
        steps: 0,
    };
    if st.boxes.is_empty() {
        return (
            FragmentTree::empty(vw, vh),
            crate::incremental::Output::default(),
        );
    }
    let root = e.new_frag(IKind::Box { style: 0 }, None);
    e.frames.push(Frame {
        bx: 0,
        frag: root,
        bfc: 0,
        own_bfc: true,
        bfc_x: 0,
        bfc_y: 0,
        border_top_bfc: 0,
        cb_w: vw,
        cb_h: Some(vh),
        w: vw,
        spec_h: Some(vh),
        margin: Edges::ZERO,
        border: Edges::ZERO,
        padding: Edges::ZERO,
        cursor: 0,
        pending: Margin::default(),
        has_content: false,
        top_adj: false,
        next_child: NONE,
        next_item: 0,
        phase: Phase::Start,
        waiting: Waiting::None,
        first_baseline: None,
        last_baseline: None,
        content_h: 0,
        escaped_bottom: Margin::default(),
        abs_next: 0,
    });
    e.run_frames();
    let tree = e.emit();
    let out = crate::incremental::finish(e);
    (tree, out)
}

impl Engine<'_> {
    pub(crate) fn new_frag(&mut self, kind: IKind, node: Option<NodeId>) -> u32 {
        let id = self.frags.len() as u32;
        self.frags.push(IFrag {
            kind,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            parent: NONE,
            first: NONE,
            last: NONE,
            next: NONE,
            clip: false,
            rel: (0, 0),
            node,
            border: Edges::ZERO,
            bottom: 0,
            bx: NONE,
        });
        id
    }

    /// Append detached fragment `child` to `parent`'s children.
    pub(crate) fn attach(&mut self, parent: u32, child: u32) {
        if parent == NONE || child == NONE || parent == child {
            return;
        }
        let Some(c) = self.frags.get(child as usize) else {
            return;
        };
        if c.parent != NONE {
            return;
        }
        let last = self.frags[parent as usize].last;
        if last == NONE {
            self.frags[parent as usize].first = child;
        } else {
            self.frags[last as usize].next = child;
        }
        self.frags[parent as usize].last = child;
        self.frags[child as usize].parent = parent;
    }

    fn run_frames(&mut self) {
        let max_steps = max_steps(self.st);
        while let Some(fi) = self.frames.len().checked_sub(1) {
            self.steps += 1;
            if self.steps > max_steps {
                self.truncated = true;
                break;
            }
            match self.frames[fi].phase {
                Phase::Start => self.start_frame(fi),
                Phase::Blocks => self.step_blocks(fi),
                Phase::InlinePre => self.step_inline_pre(fi),
                Phase::Lines => {
                    self.layout_lines(fi);
                    self.frames[fi].phase = Phase::Finish;
                }
                Phase::Finish => self.finish_size(fi),
                Phase::Abs => self.step_abs(fi),
                Phase::Done => self.pop_frame(),
                Phase::Flex => crate::flex::step(self, fi),
                Phase::Grid => crate::grid::step(self, fi),
                Phase::Table => crate::table::step(self, fi),
                Phase::TableAnon => crate::table::step_anon(self, fi),
            }
        }
    }

    fn start_frame(&mut self, fi: usize) {
        // Reuse the previous layout of an unchanged subtree (WP-L4).
        if crate::incremental::on_start(self, fi) {
            return;
        }
        let st = self.st;
        let bx = self.frames[fi].bx;
        let Some(b) = st.bx(bx) else {
            self.frames[fi].phase = Phase::Done;
            return;
        };
        if self.frames[fi].own_bfc {
            self.frames[fi].bfc = self.bfcs.len() as u32;
            self.bfcs.push(Bfc::default());
        }
        if b.marker != NONE {
            let f = &self.frames[fi];
            self.markers.push(PendingMarker {
                bx,
                frag: f.frag,
                bfc: f.bfc,
                border_top_bfc: f.border_top_bfc,
            });
        }
        // Route by inner display type (WP-L0): flex containers to `flex`, tables to `table`.
        // Their stubs return `false`, so the contents fall back to block/inline flow.
        match route(st.style_at(b.style)) {
            Route::Flex => {
                note_dispatch(DISPATCH_FLEX);
                if crate::flex::layout(self, fi) {
                    return;
                }
            }
            Route::Grid => {
                if crate::grid::layout(self, fi) {
                    return;
                }
            }
            Route::Table => {
                note_dispatch(DISPATCH_TABLE);
                if crate::table::layout(self, fi) {
                    return;
                }
            }
            Route::Flow => crate::multicol::start(self, fi),
        }
        let f = &mut self.frames[fi];
        if b.ifc != NONE {
            f.phase = Phase::InlinePre;
            f.next_item = 0;
        } else {
            f.phase = Phase::Blocks;
            f.next_child = b.first_child;
        }
    }

    fn step_blocks(&mut self, fi: usize) {
        let st = self.st;
        let c = self.frames[fi].next_child;
        if c == NONE {
            self.frames[fi].phase = Phase::Finish;
            return;
        }
        self.frames[fi].next_child = st.bx(c).map_or(NONE, |b| b.next_sibling);
        self.push_flow_child(fi, c);
    }

    fn step_inline_pre(&mut self, fi: usize) {
        let st = self.st;
        let Some(ifc) = st
            .bx(self.frames[fi].bx)
            .and_then(|b| st.ifcs.get(b.ifc as usize))
        else {
            self.frames[fi].phase = Phase::Lines;
            return;
        };
        while self.frames[fi].next_item < ifc.items.len() {
            let it = ifc.items[self.frames[fi].next_item];
            self.frames[fi].next_item += 1;
            if let ItemKind::Atomic(x) | ItemKind::Float(x) = it.kind {
                let cb_w = self.frames[fi].w;
                let cb_h = self.frames[fi].spec_h;
                self.frames[fi].waiting = Waiting::Indep;
                self.push_indep(x, cb_w, cb_h, None);
                return;
            }
        }
        self.frames[fi].phase = Phase::Lines;
    }

    // -------------------------------------------------------------- horizontal sizing

    /// Content width of an in-flow block (CSS 2.1 §10.3.3) and its used margins.
    fn flow_width(&mut self, bx: u32, cb_w: i32, avail: i32) -> (i32, Edges, Edges, Edges) {
        let st = self.st;
        let s = st.style(bx);
        let mut e = edges(s, cb_w);
        let pb = add(e.padding.horizontal(), e.border.horizontal());
        let replaced = st.bx(bx).is_some_and(|b| b.kind == BoxKind::Replaced);
        let spec = s.width.resolve(cb_w).map(|v| content_from_spec(s, v, pb));
        let w = match spec {
            Some(w) => clamp_width(s, w, Some(cb_w), pb),
            // CSS 2.1 §10.4: `min-width` / `max-width` apply to the natural width too; the
            // height then follows the ratio from the used width (`spec_height`).
            None if replaced => {
                let w = self.replaced_width(bx, sub(avail, add(pb, e.margin.horizontal())));
                clamp_width(st.style(bx), w, Some(cb_w), pb)
            }
            // `width: fit-content` (CSS Sizing 3 §3.2; min-/max-content are lengths already,
            // `measure::resolve_size_keywords`).
            // A table-internal box outside a table is laid out as a block (no anonymous table
            // is generated, `table` module docs), but at the shrink-to-fit width the
            // anonymous table around it would get (CSS 2.1 §17.2.1, §17.4).
            None if s.size_keywords.width == Some(crate::style::SizeKeyword::FitContent)
                || orphan_table_part(s) =>
            {
                let fit = self.shrink_to_fit(bx, sub(avail, add(pb, e.margin.horizontal())));
                clamp_width(st.style(bx), fit, Some(cb_w), pb)
            }
            None => {
                let ml = if e.auto_left { 0 } else { e.margin.left };
                let mr = if e.auto_right { 0 } else { e.margin.right };
                e.margin.left = ml;
                e.margin.right = mr;
                let w = sub(sub(avail, add(ml, mr)), pb).max(0);
                let c = clamp_width(s, w, Some(cb_w), pb);
                if c == w {
                    return (w, e.margin, e.border, e.padding);
                }
                c
            }
        };
        // Width known: resolve auto margins (centering) against the available width.
        let free = sub(avail, add(w, pb));
        match (e.auto_left, e.auto_right) {
            (true, true) => {
                let half = (free / 2).max(0);
                e.margin.left = half;
                e.margin.right = sub(free, half);
            }
            (true, false) => e.margin.left = sub(free, e.margin.right).max(0),
            (false, true) => e.margin.right = sub(free, e.margin.left),
            (false, false) => e.margin.right = sub(free, e.margin.left),
        }
        (w, e.margin, e.border, e.padding)
    }

    fn replaced_width(&mut self, bx: u32, avail: i32) -> i32 {
        let st = self.st;
        // Natural size, attributes, ratio (WP-L1).
        if let Some(w) = crate::replaced::used_width(st, bx, avail) {
            return w;
        }
        let attr = st.bx(bx).and_then(|b| b.attr_size.0);
        match attr {
            Some(a) => a,
            None => {
                let (lo, hi) = intrinsic(st, self.cache, bx);
                hi.min(avail.max(lo)).max(0)
            }
        }
    }

    /// Shrink-to-fit content width (CSS 2.1 §10.3.5).
    fn shrink_to_fit(&mut self, bx: u32, avail: i32) -> i32 {
        let st = self.st;
        if st.bx(bx).is_some_and(|b| b.kind == BoxKind::Replaced) {
            return self.replaced_width(bx, avail);
        }
        let (lo, hi) = intrinsic(st, self.cache, bx);
        hi.min(avail.max(lo)).max(0)
    }

    /// Definite content height of `bx` whose content width is `w`.
    fn spec_height(&self, bx: u32, w: i32, cb_h: Option<i32>, pb_v: i32) -> Option<i32> {
        let st = self.st;
        let s = st.style(bx);
        let attr = match st.bx(bx) {
            Some(b) if b.kind == BoxKind::Replaced && s.height.is_auto() => {
                crate::replaced::used_height(st, bx, w)
            }
            _ => None,
        };
        s.height
            .resolve_opt(cb_h)
            .map(|v| content_from_spec(s, v, pb_v))
            .or(attr)
            .or_else(|| ratio_height(st, bx, w, pb_v))
            .map(|h| clamp_height(s, h, cb_h, pb_v))
    }

    // -------------------------------------------------------------- margin collapsing

    fn top_adjoins(&self, bx: u32, cb_w: i32) -> bool {
        let st = self.st;
        let Some(b) = st.bx(bx) else { return false };
        if !matches!(b.kind, BoxKind::Block | BoxKind::Anon)
            || b.placement != Placement::InFlow
            || b.bfc_root
            || b.ifc != NONE
        {
            return false;
        }
        let s = st.style_at(b.style);
        s.used_border()[0] == 0 && s.padding[0].resolve_or_zero(cb_w) == 0
    }

    /// `clear` on `bx` would move it below floats that exist now.
    fn clear_applies(&self, bx: u32, bfc: u32) -> bool {
        let c = self.st.style(bx).clear;
        c != Clear::None
            && self
                .bfcs
                .get(bfc as usize)
                .is_some_and(|b| b.clear_bottom(c).is_some())
    }

    /// The top margin of `bx` collapsed with the top margins of the first descendants it
    /// adjoins (and the margins of empty boxes in between).
    ///
    /// Memoized per pass: the result of every box on the walk is stored with the inputs it
    /// depends on (containing-block width, formatting context, number of floats placed in it,
    /// which decides whether `clear` applies), so a chain of `n` nested boxes costs `O(n)`
    /// in total instead of `O(n²)`.
    fn collapsed_top(&mut self, bx: u32, cb_w: i32, bfc: u32) -> Margin {
        let st = self.st;
        let nf = self.bfcs.get(bfc as usize).map_or(0, |b| b.float_count()) as u32;
        let mut chain = std::mem::take(&mut self.top_walk);
        chain.clear();
        let mut tail = Margin::default();
        let mut cur = bx;
        let mut cur_cb = cb_w;
        let mut steps = 0usize;
        loop {
            if let Some(&(w, b, n, m)) = self.top_memo.get(&cur) {
                if w == cur_cb && b == bfc && n == nf {
                    tail = m;
                    break;
                }
            }
            let mut own = Margin::of(st.style(cur).margin[0].resolve_or_zero(cur_cb));
            let cur_w = self.walk_width(cur, cur_cb);
            let mut next = NONE;
            if self.top_adjoins(cur, cur_w) {
                let mut k = st.bx(cur).map_or(NONE, |b| b.first_child);
                loop {
                    steps += 1;
                    if k == NONE || steps > MARGIN_WALK_STEPS || self.clear_applies(k, bfc) {
                        break;
                    }
                    if st.bx(k).is_some_and(|b| b.collapse_through) {
                        let ks = st.style(k);
                        own.adjoin(ks.margin[0].resolve_or_zero(cur_w));
                        own.adjoin(ks.margin[2].resolve_or_zero(cur_w));
                        k = st.bx(k).map_or(NONE, |b| b.next_sibling);
                        continue;
                    }
                    next = k;
                    break;
                }
            }
            chain.push((cur, cur_cb, own));
            if next == NONE {
                break;
            }
            cur = next;
            cur_cb = cur_w;
        }
        let mut acc = tail;
        for &(b, w, own) in chain.iter().rev() {
            acc = acc.join(own);
            self.top_memo.insert(b, (w, bfc, nf, acc));
        }
        self.top_walk = chain;
        acc
    }

    fn walk_width(&self, bx: u32, cb_w: i32) -> i32 {
        let s = self.st.style(bx);
        let e = edges(s, cb_w);
        let pb = add(e.padding.horizontal(), e.border.horizontal());
        match s.width.resolve(cb_w) {
            Some(v) => clamp_width(s, content_from_spec(s, v, pb), Some(cb_w), pb),
            None => clamp_width(
                s,
                sub(sub(cb_w, e.margin.horizontal()), pb).max(0),
                Some(cb_w),
                pb,
            ),
        }
    }

    // -------------------------------------------------------------- pushing children

    pub(crate) fn push_flow_child(&mut self, fi: usize, c: u32) {
        let st = self.st;
        let Some(cb) = st.bx(c) else { return };
        let s = *st.style_at(cb.style);
        let p = self.frames[fi].clone();
        let cb_w = p.w;
        let m_top = self.collapsed_top(c, cb_w, p.bfc);
        let absorbed = p.top_adj && !p.has_content;
        let clears = self.clear_applies(c, p.bfc);
        let mut ct = cb.collapse_through;
        let mut y = if absorbed && !clears {
            0
        } else if absorbed {
            m_top.resolve()
        } else {
            add(p.cursor, p.pending.join(m_top).resolve())
        };
        let mut cleared = false;
        if clears {
            if let Some(fb) = self
                .bfcs
                .get(p.bfc as usize)
                .and_then(|b| b.clear_bottom(s.clear))
            {
                let fy = sub(fb, p.bfc_y);
                if fy > y {
                    y = fy;
                    cleared = true;
                }
            }
            ct = false;
            cleared = cleared || clears;
        }
        let (mut w, mut margin, border, padding) = self.flow_width(c, cb_w, cb_w);
        let mut x_off = 0;
        // A block formatting context root must not overlap floats (CSS 2.1 §9.5).
        if cb.bfc_root && cb.placement == Placement::InFlow {
            let nfloats = self.bfcs.get(p.bfc as usize).map_or(0, |b| b.float_count());
            let mut guard = 0usize;
            if nfloats > 0 {
                while let Some(bfc) = self.bfcs.get(p.bfc as usize) {
                    let (l, r) = bfc.band(add(p.bfc_y, y), 1, p.bfc_x, add(p.bfc_x, cb_w));
                    let next = bfc.next_bottom(add(p.bfc_y, y), 1);
                    let avail = sub(r, l);
                    let (w2, m2, _, _) = self.flow_width(c, cb_w, avail);
                    let outer = add(
                        add(w2, add(m2.left, m2.right.max(0))),
                        add(padding.horizontal(), border.horizontal()),
                    );
                    if outer <= avail || guard > nfloats || avail >= cb_w {
                        w = w2;
                        margin = m2;
                        x_off = sub(l, p.bfc_x);
                        break;
                    }
                    match next {
                        Some(b) => {
                            y = sub(b, p.bfc_y);
                            cleared = true;
                            ct = false;
                        }
                        None => break,
                    }
                    guard += 1;
                }
            }
        }
        let pb_v = add(padding.vertical(), border.vertical());
        let frag = self.new_frag(IKind::Box { style: cb.style }, cb.node);
        self.frags[frag as usize].bx = c;
        self.attach(p.frag, frag);
        let cx = add(p.border.left, p.padding.left);
        let cy = add(p.border.top, p.padding.top);
        {
            let f = &mut self.frags[frag as usize];
            f.x = add(add(cx, x_off), margin.left);
            f.y = add(cy, y);
            f.w = add(w, add(padding.horizontal(), border.horizontal()));
            f.border = border;
            f.clip = s.clips();
        }
        let spec_h = self.spec_height(c, w, p.spec_h, pb_v);
        let own = cb.bfc_root;
        let (bfc_x, bfc_y, border_top_bfc) = if own {
            (0, 0, -add(border.top, padding.top))
        } else {
            (
                add(
                    add(add(p.bfc_x, x_off), margin.left),
                    add(border.left, padding.left),
                ),
                add(add(p.bfc_y, y), add(border.top, padding.top)),
                add(p.bfc_y, y),
            )
        };
        let top_adj = !own && border.top == 0 && padding.top == 0 && cb.ifc == NONE;
        self.frames[fi].waiting = Waiting::Block {
            y,
            ct,
            m_top: if cleared { Margin::default() } else { m_top },
        };
        if cleared {
            // Clearance separates the margins above from this box (CSS 2.1 §9.5.2).
            self.frames[fi].pending = Margin::default();
            self.frames[fi].cursor = y;
            self.frames[fi].has_content = true;
        }
        self.frames.push(Frame {
            bx: c,
            frag,
            bfc: p.bfc,
            own_bfc: own,
            bfc_x,
            bfc_y,
            border_top_bfc,
            cb_w,
            cb_h: p.spec_h,
            w,
            spec_h,
            margin,
            border,
            padding,
            cursor: 0,
            pending: Margin::default(),
            has_content: false,
            top_adj,
            next_child: NONE,
            next_item: 0,
            phase: Phase::Start,
            waiting: Waiting::None,
            first_baseline: None,
            last_baseline: None,
            content_h: 0,
            escaped_bottom: Margin::default(),
            abs_next: 0,
        });
    }

    /// Push an independently laid out box (float, atomic inline, positioned box). `abs_w`
    /// is a width already resolved by the absolute-positioning equations.
    fn push_indep(&mut self, bx: u32, cb_w: i32, cb_h: Option<i32>, abs: Option<(i32, Edges)>) {
        let st = self.st;
        let Some(b) = st.bx(bx) else { return };
        let s = *st.style_at(b.style);
        let mut e = edges(&s, cb_w);
        let pb = add(e.padding.horizontal(), e.border.horizontal());
        let w = match abs {
            Some((w, m)) => {
                e.margin = m;
                w
            }
            None => {
                let w = match s.width.resolve(cb_w) {
                    Some(v) => content_from_spec(&s, v, pb),
                    None => {
                        let avail = sub(sub(cb_w, e.margin.horizontal()), pb);
                        self.shrink_to_fit(bx, avail)
                    }
                };
                clamp_width(&s, w, Some(cb_w), pb)
            }
        };
        let pb_v = add(e.padding.vertical(), e.border.vertical());
        let spec_h = match abs {
            Some(_) => self.abs_spec_height(bx, w, cb_h, pb_v),
            None => self.spec_height(bx, w, cb_h, pb_v),
        };
        let frag = self.new_frag(IKind::Box { style: b.style }, b.node);
        {
            let f = &mut self.frags[frag as usize];
            f.bx = bx;
            f.w = add(w, pb);
            f.border = e.border;
            f.clip = s.clips();
        }
        self.frames.push(Frame {
            bx,
            frag,
            bfc: 0,
            own_bfc: true,
            bfc_x: 0,
            bfc_y: 0,
            border_top_bfc: -add(e.border.top, e.padding.top),
            cb_w,
            cb_h,
            w,
            spec_h,
            margin: e.margin,
            border: e.border,
            padding: e.padding,
            cursor: 0,
            pending: Margin::default(),
            has_content: false,
            top_adj: false,
            next_child: NONE,
            next_item: 0,
            phase: Phase::Start,
            waiting: Waiting::None,
            first_baseline: None,
            last_baseline: None,
            content_h: 0,
            escaped_bottom: Margin::default(),
            abs_next: 0,
        });
    }

    /// Definite height of an absolutely positioned box: `height`, or stretched between `top`
    /// and `bottom` (CSS 2.1 §10.6.4).
    fn abs_spec_height(&self, bx: u32, w: i32, cb_h: Option<i32>, pb_v: i32) -> Option<i32> {
        let st = self.st;
        let s = st.style(bx);
        if let Some(h) = self.spec_height(bx, w, cb_h, pb_v) {
            return Some(h);
        }
        let cbh = cb_h?;
        let t = s.inset[0].resolve(cbh)?;
        let b = s.inset[2].resolve(cbh)?;
        let e = edges(s, cbh);
        let h = sub(
            sub(sub(cbh, t), b),
            add(add(e.margin.top, e.margin.bottom), pb_v),
        );
        Some(clamp_height(s, h.max(0), cb_h, pb_v))
    }

    // -------------------------------------------------------------- finishing

    fn finish_size(&mut self, fi: usize) {
        let st = self.st;
        let bx = self.frames[fi].bx;
        let Some(b) = st.bx(bx) else {
            self.frames[fi].phase = Phase::Done;
            return;
        };
        let s = *st.style_at(b.style);
        let f = &self.frames[fi];
        let block_mode = b.ifc == NONE;
        let bottom_adj = block_mode
            && !b.bfc_root
            && b.kind != BoxKind::Viewport
            && f.border.bottom == 0
            && f.padding.bottom == 0
            && f.spec_h.is_none();
        let mb = f.margin.bottom;
        let (mut content_h, escaped) = if block_mode {
            if bottom_adj {
                (f.cursor, f.pending.join(Margin::of(mb)))
            } else {
                (add(f.cursor, f.pending.resolve()), Margin::of(mb))
            }
        } else {
            (f.cursor, Margin::of(mb))
        };
        if b.bfc_root && f.spec_h.is_none() {
            if let Some(bfc) = self.bfcs.get(f.bfc as usize) {
                content_h = content_h.max(bfc.max_bottom);
            }
        }
        // A multi-column container cuts its single column into columns (layout-m5 §3).
        if !self.multicol.is_empty() {
            content_h = crate::multicol::finish(self, fi, content_h);
        }
        let f = &self.frames[fi];
        // The content height of a button's anonymous content box, floats included (it is
        // an independent formatting context).
        let button_content = b.button.then(|| {
            let floats = self.bfcs.get(f.bfc as usize).map_or(0, |c| c.max_bottom);
            content_h.max(floats).max(0)
        });
        let pb_v = add(f.padding.vertical(), f.border.vertical());
        if let Some(h) = f.spec_h {
            // `min-height` / `max-height` given as an intrinsic size keyword: in the block
            // axis each of them is the content height (CSS Sizing 3 §3.2).
            let measured = content_h.max(0);
            let k = s.size_keywords;
            content_h = h;
            // A height from `aspect-ratio` grows to fit the content (the automatic minimum
            // size of CSS Sizing 4 §5.2) unless the box clips or has a `min-height`.
            if !s.clips()
                && s.min_height.is_auto()
                && k.min_height.is_none()
                && ratio_height(st, bx, f.w, pb_v).is_some()
            {
                content_h = content_h.max(clamp_height(&s, measured, f.cb_h, pb_v));
            }
            if k.max_height.is_some() {
                content_h = content_h.min(measured);
            }
            if k.min_height.is_some() {
                content_h = content_h.max(measured);
            }
        } else {
            let measured = content_h.max(0);
            content_h = clamp_height(&s, measured, f.cb_h, pb_v);
            // An intrinsic size keyword in `min-height` is the content height, which wins
            // over a smaller `max-height` (CSS Sizing 3 §3.2).
            if s.size_keywords.min_height.is_some() {
                content_h = content_h.max(measured);
            }
        }
        if b.kind == BoxKind::Viewport {
            content_h = self.vh;
        }
        // HTML §15.5.3: the anonymous button content box is centred in the block direction
        // when the button is taller than its content. Chrome centres with auto margins, so
        // content taller than the button stays at the top (safe centring).
        if let Some(natural) = button_content {
            let dy = (content_h - natural) / 2;
            if dy > 0 {
                let frag = self.frames[fi].frag;
                crate::table::shift_children(self, frag, dy);
                let f = &mut self.frames[fi];
                f.first_baseline = f.first_baseline.map(|v| add(v, dy));
                f.last_baseline = f.last_baseline.map(|v| add(v, dy));
            }
        }
        let f = &self.frames[fi];
        let frag = f.frag;
        let pb_h = add(f.padding.horizontal(), f.border.horizontal());
        let w = add(f.w, pb_h);
        let h = add(content_h, pb_v);
        // Positioned boxes go to `positioned` first (WP-L1): sticky boxes get their offset at
        // paint time.
        let (cb_w, cb_h) = (f.cb_w, f.cb_h);
        let rel = if s.is_positioned() {
            note_dispatch(DISPATCH_OFFSET);
            match crate::positioned::offset(self, fi) {
                Some(o) => o,
                None if s.position == Position::Relative => relative_offset(&s, cb_w, cb_h),
                None => (0, 0),
            }
        } else {
            (0, 0)
        };
        let rel = crate::positioned::add_inline_rel(st, bx, rel, cb_w, cb_h);
        let rel = if s.transformed {
            let (dx, dy) = s.translation.resolve(w, h);
            (add(rel.0, dx), add(rel.1, dy))
        } else {
            rel
        };
        {
            let fr = &mut self.frags[frag as usize];
            fr.w = w;
            fr.h = h;
            fr.bottom = h;
            fr.rel = rel;
        }
        let f = &mut self.frames[fi];
        f.content_h = content_h;
        f.escaped_bottom = escaped;
        // An unplaced marker (no line box) sits at the top of the content box.
        if let Some(i) = self.markers.iter().rposition(|m| m.bx == bx) {
            let pm = self.markers.remove(i);
            let f = &self.frames[fi];
            let ascent = st
                .markers
                .get(st.bx(bx).map_or(NONE, |b| b.marker) as usize)
                .map_or(0, |m| m.metrics.ascent);
            let baseline = add(add(f.border.top, f.padding.top), ascent);
            self.place_marker(pm, baseline);
        }
        crate::replaced::finish(self, fi);
        self.frames[fi].phase = Phase::Abs;
        self.frames[fi].abs_next = 0;
    }

    fn step_abs(&mut self, fi: usize) {
        let bx = self.frames[fi].bx;
        let mut i = self.frames[fi].abs_next;
        while let Some(&ei) = self.abs_by_cb.get(&bx).and_then(|v| v.get(i)) {
            let ei = ei as usize;
            i += 1;
            let Some(a) = self.abs.get(ei).copied() else {
                continue;
            };
            if a.done || a.cb != bx {
                continue;
            }
            self.frames[fi].abs_next = i;
            self.abs[ei].done = true;
            note_dispatch(DISPATCH_OUT_OF_FLOW);
            if crate::positioned::layout_out_of_flow(self, fi, ei) {
                return;
            }
            let (_, _, cw, ch) = self.abs_cb(a.bx, fi);
            let (w, m) = self.abs_width(a.bx, cw, ei, fi);
            self.frames[fi].waiting = Waiting::Abs { entry: ei };
            self.push_indep(a.bx, cw, Some(ch), Some((w, m)));
            return;
        }
        self.frames[fi].abs_next = i;
        self.frames[fi].phase = Phase::Done;
        self.abs_by_cb.remove(&bx);
    }

    /// Padding-box size of frame `fi` (the containing block of its positioned descendants).
    fn padding_box(&self, fi: usize) -> (i32, i32) {
        let f = &self.frames[fi];
        if f.bx == 0 {
            return (self.vw, self.vh);
        }
        (
            add(f.w, f.padding.horizontal()),
            add(f.content_h, f.padding.vertical()),
        )
    }

    /// The containing block of absolutely positioned box `bx` laid out by frame `fi`:
    /// (x, y, width, height) relative to the frame's padding box. That is the padding box
    /// itself, unless the containing block is a positioned inline box inside the frame
    /// (CSS 2.1 §10.1 item 4): then the box around the padding boxes of its first and last
    /// fragments.
    pub(crate) fn abs_cb(&self, bx: u32, fi: usize) -> (i32, i32, i32, i32) {
        let (pw, ph) = self.padding_box(fi);
        let inline = self.st.bx(bx).map_or(NONE, |b| b.cb_inline);
        if inline == NONE {
            return (0, 0, pw, ph);
        }
        match self.inline_cb_rect(inline, fi) {
            Some(r) => r,
            None => (0, 0, pw, ph),
        }
    }

    /// The containing block formed by inline box `inline` among the fragments of frame `fi`
    /// (see [`Engine::abs_cb`]).
    fn inline_cb_rect(&self, inline: u32, fi: usize) -> Option<(i32, i32, i32, i32)> {
        let f = &self.frames[fi];
        let root = self.frags.get(f.frag as usize)?;
        // Pre-order walk of the frame's fragments with their offsets from its border box.
        let mut stack: Vec<(u32, i32, i32)> = vec![(root.first, 0, 0)];
        let mut first: Option<(i32, i32, i32, i32)> = None;
        let mut last: Option<(i32, i32, i32, i32)> = None;
        let mut steps = 0usize;
        while let Some((id, ox, oy)) = stack.pop() {
            steps += 1;
            if steps > 1_000_000 {
                break;
            }
            let Some(fr) = self.frags.get(id as usize) else {
                continue;
            };
            stack.push((fr.next, ox, oy));
            let (x, y) = (add(ox, fr.x), add(oy, fr.y));
            if fr.bx == inline && matches!(fr.kind, IKind::Box { .. }) {
                // Padding box of this fragment.
                let r = (
                    add(x, fr.border.left),
                    add(y, fr.border.top),
                    sub(fr.w, fr.border.left + fr.border.right).max(0),
                    sub(fr.h, fr.border.top + fr.border.bottom).max(0),
                );
                if first.is_none() {
                    first = Some(r);
                }
                last = Some(r);
            }
            stack.push((fr.first, x, y));
        }
        let (a, b) = (first?, last?);
        let x0 = a.0.min(b.0);
        let x1 = add(a.0, a.2).max(add(b.0, b.2));
        let y0 = a.1.min(b.1);
        let y1 = add(a.1, a.3).max(add(b.1, b.3));
        Some((
            sub(x0, f.border.left),
            sub(y0, f.border.top),
            sub(x1, x0),
            sub(y1, y0),
        ))
    }

    /// Static position of abs entry `entry` relative to frame `fi`'s padding box.
    fn static_pos(&self, entry: usize, fi: usize) -> (i32, i32) {
        let Some(a) = self.abs.get(entry) else {
            return (0, 0);
        };
        let target = self.frames[fi].frag;
        let (mut x, mut y) = (a.sx, a.sy);
        let mut f = a.static_frag;
        let mut steps = 0usize;
        while f != target && f != NONE && steps < 100_000 {
            let fr = &self.frags[f as usize];
            x = add(x, fr.x);
            y = add(y, fr.y);
            f = fr.parent;
            steps += 1;
        }
        if f != target {
            return (0, 0);
        }
        let fr = &self.frames[fi];
        (sub(x, fr.border.left), sub(y, fr.border.top))
    }

    /// Used width and margins of an absolutely positioned box (CSS 2.1 §10.3.7).
    fn abs_width(&mut self, bx: u32, cb_w: i32, entry: usize, fi: usize) -> (i32, Edges) {
        let st = self.st;
        let s = *st.style(bx);
        let e = edges(&s, cb_w);
        let pb = add(e.padding.horizontal(), e.border.horizontal());
        let l = s.inset[3].resolve(cb_w);
        let r = s.inset[1].resolve(cb_w);
        let mut m = e.margin;
        let mut ml = if e.auto_left { 0 } else { m.left };
        let mut mr = if e.auto_right { 0 } else { m.right };
        let spec = s.width.resolve(cb_w).map(|v| content_from_spec(&s, v, pb));
        let w = match (spec, l, r) {
            (Some(w), Some(l), Some(r)) => {
                let w = clamp_width(&s, w, Some(cb_w), pb);
                let free = sub(sub(sub(cb_w, l), r), add(w, pb));
                match (e.auto_left, e.auto_right) {
                    (true, true) => {
                        if free >= 0 {
                            ml = free / 2;
                            mr = sub(free, ml);
                        } else {
                            ml = 0;
                            mr = free;
                        }
                    }
                    (true, false) => ml = sub(free, mr),
                    (false, true) => mr = sub(free, ml),
                    (false, false) => {}
                }
                w
            }
            (Some(w), _, _) => clamp_width(&s, w, Some(cb_w), pb),
            (None, Some(l), Some(r)) => {
                let w = sub(sub(sub(sub(cb_w, l), r), add(ml, mr)), pb).max(0);
                clamp_width(&s, w, Some(cb_w), pb)
            }
            (None, l, r) => {
                let left = match l {
                    Some(v) => v,
                    None if r.is_none() => sub(self.static_pos(entry, fi).0, self.abs_cb(bx, fi).0),
                    None => 0,
                };
                let avail = sub(sub(sub(sub(cb_w, left), r.unwrap_or(0)), add(ml, mr)), pb);
                let w = self.shrink_to_fit(bx, avail);
                clamp_width(&s, w, Some(cb_w), pb)
            }
        };
        m.left = ml;
        m.right = mr;
        (w, m)
    }

    fn pop_frame(&mut self) {
        // Record the finished frame for the next pass (WP-L4).
        crate::incremental::on_pop(self);
        let Some(f) = self.frames.pop() else { return };
        let st = self.st;
        let s = *st.style(f.bx);
        let fr_w = add(f.w, add(f.padding.horizontal(), f.border.horizontal()));
        let fr_h = add(f.content_h, add(f.padding.vertical(), f.border.vertical()));
        let content_top = add(f.border.top, f.padding.top);
        let Some(pi) = self.frames.len().checked_sub(1) else {
            return;
        };
        let waiting = self.frames[pi].waiting;
        self.frames[pi].waiting = Waiting::None;
        match waiting {
            Waiting::Block { y, ct, m_top } => {
                let p = &mut self.frames[pi];
                if ct {
                    if !(p.top_adj && !p.has_content) {
                        p.pending = p.pending.join(m_top).join(Margin::of(f.margin.bottom));
                    }
                } else {
                    p.cursor = add(y, fr_h);
                    p.pending = f.escaped_bottom;
                    p.has_content = true;
                }
                if let Some(b) = f.first_baseline {
                    if p.first_baseline.is_none() {
                        p.first_baseline = Some(add(add(y, content_top), b));
                    }
                }
                if let Some(b) = f.last_baseline {
                    p.last_baseline = Some(add(add(y, content_top), b));
                }
            }
            Waiting::Indep => {
                let mh = add(fr_h, add(f.margin.top, f.margin.bottom));
                let mw = add(fr_w, add(f.margin.left, f.margin.right));
                // Inline-block baseline: last line box, unless it clips; replaced elements:
                // bottom margin edge (CSS 2.1 §10.8.1).
                let replaced = st.bx(f.bx).is_some_and(|b| b.kind == BoxKind::Replaced);
                let baseline = match f.last_baseline {
                    Some(b) if !s.clips() && !replaced => add(add(f.margin.top, content_top), b),
                    _ => mh,
                };
                let first_baseline = f
                    .first_baseline
                    .map(|b| add(add(f.margin.top, content_top), b));
                if let Some(slot) = self.indep.get_mut(f.bx as usize) {
                    *slot = Indep {
                        frag: f.frag,
                        margin: f.margin,
                        w: mw.max(0),
                        h: mh.max(0),
                        baseline,
                        first_baseline,
                    };
                }
            }
            Waiting::Abs { entry } => self.place_abs(pi, entry, &f, fr_h),
            Waiting::Flex => crate::flex::item_done(self, pi, &f),
            Waiting::Grid => crate::grid::item_done(self, pi, &f),
            Waiting::None => {}
        }
        if f.own_bfc {
            // Floats of a finished context are no longer consulted.
            if let Some(b) = self.bfcs.get_mut(f.bfc as usize) {
                b.clear_floats();
            }
        }
    }

    fn place_abs(&mut self, pi: usize, entry: usize, f: &Frame, fr_h: i32) {
        let st = self.st;
        let s = *st.style(f.bx);
        let (cx, cy, pw, ph) = self.abs_cb(f.bx, pi);
        let p = &self.frames[pi];
        let (bl, bt) = (add(p.border.left, cx), add(p.border.top, cy));
        let fr_w = add(f.w, add(f.padding.horizontal(), f.border.horizontal()));
        let l = s.inset[3].resolve(pw);
        let r = s.inset[1].resolve(pw);
        let t = s.inset[0].resolve(ph);
        let b = s.inset[2].resolve(ph);
        let (sx, sy) = self.static_pos(entry, pi);
        // Static positions are relative to the frame's padding box.
        let (sx, sy) = (sub(sx, cx), sub(sy, cy));
        let x = match (l, r) {
            (Some(l), _) => add(l, f.margin.left),
            (None, Some(r)) => sub(sub(pw, r), add(fr_w, f.margin.right)),
            (None, None) => add(sx, f.margin.left),
        };
        let mut mt = f.margin.top;
        let mut mb = f.margin.bottom;
        let e = edges(&s, pw);
        if let (Some(t), Some(b), false) = (t, b, s.height.is_auto() && f.spec_h.is_none()) {
            let free = sub(sub(sub(ph, t), b), fr_h);
            match (s.margin[0].is_auto(), s.margin[2].is_auto()) {
                (true, true) => {
                    mt = (free / 2).max(0);
                    mb = sub(free, mt);
                }
                (true, false) => mt = sub(free, e.margin.bottom),
                (false, true) => mb = sub(free, e.margin.top),
                _ => {}
            }
        }
        let _ = mb;
        let y = match (t, b) {
            (Some(t), _) => add(t, mt),
            (None, Some(b)) => sub(sub(ph, b), add(fr_h, f.margin.bottom)),
            (None, None) => add(sy, mt),
        };
        let pf = p.frag;
        if let Some(fr) = self.frags.get_mut(f.frag as usize) {
            fr.x = add(bl, x);
            fr.y = add(bt, y);
        }
        self.attach(pf, f.frag);
    }

    /// Position marker `pm` with its baseline at `baseline` (li border-box coordinates).
    pub(crate) fn place_marker(&mut self, pm: PendingMarker, baseline: i32) {
        let st = self.st;
        let Some(b) = st.bx(pm.bx) else { return };
        let Some(m) = st.markers.get(b.marker as usize) else {
            return;
        };
        let s = st.style_at(b.style);
        if s.visibility != Visibility::Visible {
            return;
        }
        let size = s.font.size;
        let (rect, origin) = match m.kind {
            ListStyleType::Disc => {
                let d = (size * 5 / 16).max(1);
                let x = -add(d, size / 2);
                let y = sub(sub(baseline, size / 4), d / 2);
                (Rect::new(x, y, d, d), Point::default())
            }
            _ => {
                let w = m.run.width().max(0);
                let a = m.metrics.ascent;
                let rect = Rect::new(-w, sub(baseline, a), w, add(a, m.metrics.descent));
                (rect, Point { x: 0, y: a })
            }
        };
        let frag = self.new_frag(
            IKind::Marker {
                kind: m.kind,
                run: m.run.clone(),
                font: m.font,
                size,
                color: s.color,
                origin,
            },
            b.node,
        );
        {
            let f = &mut self.frags[frag as usize];
            f.x = rect.x;
            f.y = rect.y;
            f.w = rect.width;
            f.h = rect.height;
            f.bottom = rect.height;
        }
        self.attach(pm.frag, frag);
    }

    /// Resolve pending markers of BFC `bfc` against a line whose baseline is at `baseline_bfc`.
    pub(crate) fn resolve_markers(&mut self, bfc: u32, baseline_bfc: i32) {
        let mut i = 0;
        while i < self.markers.len() {
            if self.markers[i].bfc == bfc {
                let pm = self.markers.remove(i);
                self.place_marker(pm, sub(baseline_bfc, pm.border_top_bfc));
            } else {
                i += 1;
            }
        }
    }

    /// Place float `bx` (already sized) for a line at content-y `line_y` of frame `fi`.
    pub(crate) fn place_float(&mut self, fi: usize, bx: u32, line_y: i32) {
        let st = self.st;
        let Some(ind) = self.indep.get(bx as usize).copied() else {
            return;
        };
        let left = st
            .bx(bx)
            .is_some_and(|b| b.placement == Placement::FloatLeft);
        let s = st.style(bx);
        let f = &self.frames[fi];
        let (bfc_x, bfc_y, w, bfc_i, frag) = (f.bfc_x, f.bfc_y, f.w, f.bfc, f.frag);
        let (cx, cy) = (
            add(f.border.left, f.padding.left),
            add(f.border.top, f.padding.top),
        );
        let Some(bfc) = self.bfcs.get_mut(bfc_i as usize) else {
            return;
        };
        let mut min_y = add(bfc_y, line_y);
        if let Some(c) = bfc.clear_bottom(s.clear) {
            min_y = min_y.max(c);
        }
        let (x, y) = bfc.place(left, ind.w, ind.h, min_y, bfc_x, add(bfc_x, w));
        if let Some(fr) = self.frags.get_mut(ind.frag as usize) {
            fr.x = add(add(sub(x, bfc_x), cx), ind.margin.left);
            fr.y = add(add(sub(y, bfc_y), cy), ind.margin.top);
        }
        self.attach(frag, ind.frag);
    }

    // -------------------------------------------------------------- emission

    fn emit(&mut self) -> FragmentTree {
        let st = self.st;
        let max = self.limits.max_fragments.max(1) as usize;
        let mut out: Vec<Fragment> = Vec::new();
        let mut ids: Vec<u32> = Vec::new();
        let mut origin: Vec<(i32, i32)> = Vec::new();
        let mut content_h = self.vh;
        let mut used_styles: Vec<u32> = Vec::new();
        if self.frags.is_empty() {
            return FragmentTree::empty(self.vw, self.vh);
        }
        out.push(self.make_fragment(0, 0, 0, &mut used_styles));
        ids.push(0);
        origin.push((0, 0));
        let mut i = 0usize;
        while i < out.len() {
            let fid = ids[i];
            let (ox, oy) = origin[i];
            let start = out.len() as u32;
            // A replaced box showing its content does not show its alt text (WP-L1).
            let mut c = if crate::replaced::hides_children(self, fid) {
                NONE
            } else {
                self.frags[fid as usize].first
            };
            let mut n = 0usize;
            while c != NONE && n <= self.frags.len() {
                if out.len() >= max {
                    self.truncated = true;
                    break;
                }
                let cf = &self.frags[c as usize];
                let ax = add(add(ox, cf.x), cf.rel.0);
                let ay = add(add(oy, cf.y), cf.rel.1);
                content_h = content_h.max(add(ay, cf.bottom));
                out.push(self.make_fragment(c, ax, ay, &mut used_styles));
                ids.push(c);
                let child_origin = match cf.kind {
                    IKind::Box { .. } | IKind::Marker { .. } => (ax, ay),
                    IKind::Text { .. } => (ax, ay),
                };
                origin.push(child_origin);
                c = cf.next;
                n += 1;
            }
            out[i].children = start..out.len() as u32;
            i += 1;
        }
        crate::stacking::annotate(self, &mut out, &ids, &origin, &mut content_h);
        used_styles.sort_unstable();
        used_styles.dedup();
        let styles = used_styles
            .iter()
            .filter_map(|&s| {
                let id = *st.style_ids.get(s as usize)?;
                (id != StyleId::ANONYMOUS).then(|| (id, *st.style_at(s)))
            })
            .collect::<Vec<_>>();
        let mut styles = styles;
        styles.sort_by_key(|s| s.0);
        styles.dedup_by_key(|s| s.0);
        let mut decor: Vec<_> = used_styles
            .iter()
            .filter_map(|&s| {
                let id = *st.style_ids.get(s as usize)?;
                let d = st.decors.get(&s)?;
                (id != StyleId::ANONYMOUS).then(|| (id, d.clone()))
            })
            .collect();
        decor.sort_by_key(|s| s.0);
        decor.dedup_by_key(|s| s.0);
        FragmentTree {
            fragments: out,
            root: 0,
            content_height: content_h,
            truncated: self.truncated,
            styles,
            decor,
        }
    }

    fn make_fragment(&self, fid: u32, ax: i32, ay: i32, used: &mut Vec<u32>) -> Fragment {
        let st = self.st;
        let f = &self.frags[fid as usize];
        let kind = match &f.kind {
            IKind::Box { style } => {
                let id = st
                    .style_ids
                    .get(*style as usize)
                    .copied()
                    .unwrap_or(StyleId::ANONYMOUS);
                if id != StyleId::ANONYMOUS {
                    used.push(*style);
                }
                FragmentKind::Box {
                    style: id,
                    border_box: Rect::new(ax, ay, f.w.max(0), f.h.max(0)),
                    border: f.border,
                }
            }
            IKind::Text {
                run,
                font,
                size,
                color,
                deco,
            } => FragmentKind::Text {
                run: run.clone(),
                font: *font,
                size_px: *size as f32 / 64.0,
                origin: Point { x: ax, y: ay },
                color: *color,
                decoration: *deco,
            },
            IKind::Marker {
                kind,
                run,
                font,
                size,
                color,
                origin,
            } => FragmentKind::Marker {
                marker: *kind,
                rect: Rect::new(ax, ay, f.w.max(0), f.h.max(0)),
                color: *color,
                run: run.clone(),
                font: *font,
                size_px: *size as f32 / 64.0,
                origin: Point {
                    x: add(ax, origin.x),
                    y: add(ay, origin.y),
                },
            },
        };
        let clip = crate::overflow::clip_rect(self, f, ax, ay);
        Fragment {
            kind,
            children: 0..0,
            clip,
            node: f.node,
            paint: crate::FragmentPaint::default(),
        }
    }
}

// ------------------------------------------------------------------ dispatch (WP-L0)

/// Which layout module lays out the contents of a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// Block and inline flow (this module and `inline`).
    Flow,
    /// A flex container (`flex`, WP-L2).
    Flex,
    /// A grid container (`grid`, modern-css design §4).
    Grid,
    /// A table (`table`, WP-L3).
    Table,
}

/// The module for the contents of a box with style `s` (by `display_inside`; internal table
/// boxes are laid out by `table` as part of their table, so they route to `Flow` here).
pub(crate) fn route(s: &LayoutStyle) -> Route {
    if s.display == Display::None {
        return Route::Flow;
    }
    match s.display_inside {
        DisplayInside::Flex => Route::Flex,
        DisplayInside::Grid => Route::Grid,
        DisplayInside::Table => Route::Table,
        _ => Route::Flow,
    }
}

const DISPATCH_FLEX: usize = 0;
const DISPATCH_TABLE: usize = 1;
const DISPATCH_OFFSET: usize = 2;
const DISPATCH_OUT_OF_FLOW: usize = 3;

#[cfg(test)]
thread_local! {
    /// Calls into the routed modules, by `DISPATCH_*` slot (tests check that they happen).
    static DISPATCH: core::cell::Cell<[u32; 4]> = const { core::cell::Cell::new([0; 4]) };
}

#[inline]
fn note_dispatch(_slot: usize) {
    #[cfg(test)]
    DISPATCH.with(|d| {
        let mut v = d.get();
        if let Some(c) = v.get_mut(_slot) {
            *c += 1;
        }
        d.set(v);
    });
}

/// Whether a block-level box with this style is a table-internal box (row group, row, cell,
/// caption) — one that reaches block layout only outside a table.
fn orphan_table_part(s: &LayoutStyle) -> bool {
    use crate::style::DisplayInside as D;
    matches!(
        s.display_inside,
        D::TableRowGroup
            | D::TableHeaderGroup
            | D::TableFooterGroup
            | D::TableRow
            | D::TableCell
            | D::TableCaption
    )
}

/// Content height of non-replaced box `bx` with content width `w` from its `aspect-ratio`, when
/// its `height` is `auto` (CSS Sizing 4 §5.1); `None` without a ratio. Percentage padding
/// counts as 0 for a `border-box` ratio.
pub(crate) fn ratio_height(st: &State, bx: u32, w: i32, pb_v: i32) -> Option<i32> {
    let b = st.bx(bx)?;
    let s = st.style_at(b.style);
    if b.kind == BoxKind::Replaced || !s.height.is_auto() || s.size_keywords.height.is_some() {
        return None;
    }
    let r = crate::measure::box_ratio(s)?;
    let e = edges(s, 0);
    let pb_h = add(e.padding.horizontal(), e.border.horizontal());
    Some(crate::measure::ratio_convert(s, r, w, true, pb_h, pb_v))
}

/// Offset of a relatively positioned box (CSS 2.1 §9.4.3).
pub(crate) fn relative_offset(s: &LayoutStyle, cb_w: i32, cb_h: Option<i32>) -> (i32, i32) {
    let x = match (s.inset[3].resolve(cb_w), s.inset[1].resolve(cb_w)) {
        (Some(l), _) => l,
        (None, Some(r)) => -r,
        _ => 0,
    };
    let y = match (s.inset[0].resolve_opt(cb_h), s.inset[2].resolve_opt(cb_h)) {
        (Some(t), _) => t,
        (None, Some(b)) => -b,
        _ => 0,
    };
    (clamp(i64::from(x)), clamp(i64::from(y)))
}

#[cfg(test)]
mod dispatch_tests {
    use super::{DISPATCH, DISPATCH_FLEX, DISPATCH_OFFSET, DISPATCH_OUT_OF_FLOW, DISPATCH_TABLE};
    use crate::adapters::CssStyles;
    use crate::fixtures::{MonoShaper, SimpleBreaker};
    use crate::{FragmentKind, LayoutInput, LayoutLimits, PX, Rect, layout};

    /// Lay out `html` with the real cascade; returns the box rects in fragment order and the
    /// dispatch counters of this layout.
    fn lay(html: &str) -> (Vec<Rect>, [u32; 4]) {
        let doc =
            resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
        let mut engine =
            resincore_css::StyleEngine::new(resincore_css::Viewport::from_px(800, 600));
        let styles = engine.style_document(&doc);
        let css = CssStyles::new(&styles);
        let shaper = MonoShaper::default();
        let input = LayoutInput {
            doc: &doc,
            styles: &css,
            fonts: &shaper,
            breaks: &SimpleBreaker,
            viewport_width: 800 * PX,
            viewport_height: 600 * PX,
        };
        DISPATCH.with(|d| d.set([0; 4]));
        let tree = layout(&input, &LayoutLimits::default()).expect("layout");
        let calls = DISPATCH.with(|d| d.get());
        let rects = tree
            .fragments
            .iter()
            .filter_map(|f| match f.kind {
                FragmentKind::Box { border_box, .. } => Some(border_box),
                _ => None,
            })
            .collect();
        (rects, calls)
    }

    #[test]
    fn flex_and_table_route_to_their_modules() {
        let flex = r#"<body style="margin:0"><div style="display:flex;width:300px"><span>one</span><span>two</span></div><p style="display:inline-flex">x</p>"#;
        let block = r#"<body style="margin:0"><div style="display:block;width:300px"><span style="display:block">one</span><span style="display:block">two</span></div><p style="display:inline-block">x</p>"#;
        let (a, calls) = lay(flex);
        assert_eq!(
            calls[DISPATCH_FLEX], 2,
            "flex::layout called per flex container"
        );
        assert_eq!(calls[DISPATCH_TABLE], 0);
        let (b, _) = lay(block);
        // WP-L2: the flex items sit side by side, where block layout stacks them.
        // MonoShaper: 8 px per character, so "two" is 24 px wide and starts after "one".
        let two = Rect::new(24 * PX, 0, 24 * PX, 16 * PX);
        assert!(a.contains(&two), "second item beside the first: {a:?}");
        assert!(!b.contains(&two), "block layout stacks them");

        let table = r#"<body style="margin:0"><table><tr><td>a</td><td>b</td></tr></table><span style="display:inline-table">t</span>"#;
        let (_, calls) = lay(table);
        assert_eq!(calls[DISPATCH_TABLE], 2, "table::layout called per table");
        assert_eq!(calls[DISPATCH_FLEX], 0);
    }

    #[test]
    fn positioned_boxes_route_to_their_stubs_and_keep_phase_2_offsets() {
        let html = r#"<body style="margin:0"><div style="position:relative;top:7px;left:3px">r</div><div style="position:sticky;top:5px">s</div><div style="position:relative"><div style="position:absolute;left:10px;top:20px;width:5px;height:5px"></div></div><div style="position:fixed;right:0;bottom:0;width:4px;height:4px"></div>"#;
        let (rects, calls) = lay(html);
        // relative, sticky, relative container, absolute, fixed.
        assert_eq!(calls[DISPATCH_OFFSET], 5);
        assert_eq!(calls[DISPATCH_OUT_OF_FLOW], 2);
        // Phase-2 geometry: the relative box moved by (3, 7); the absolute and fixed boxes are
        // placed by the phase-2 equations.
        assert!(rects.iter().any(|r| r.x == 3 * PX && r.y == 7 * PX));
        assert!(
            rects
                .iter()
                .any(|r| r.x == 10 * PX && r.width == 5 * PX && r.height == 5 * PX)
        );
        assert!(
            rects
                .iter()
                .any(|r| r.x == 796 * PX && r.y == 596 * PX && r.width == 4 * PX)
        );
    }
}
