//! Fragment tree to display list, in CSS 2.1 Appendix E paint order (phase-3 design §6, WP-L1).
//!
//! The builder never recurses and touches each fragment a bounded number of times:
//!
//! 1. A depth-first walk from the root gives every reachable fragment one parent (the first
//!    fragment the walk reached it from) and a preorder; malformed trees (shared children,
//!    cycles, ranges out of bounds) become a tree this way.
//! 2. In preorder, each fragment gets its translation (the scroll shift, plus the stick of a
//!    sticky box, minus the root scroll for a fixed one) and its nearest clipping ancestor.
//! 3. Positioned boxes and stacking contexts are sorted into their stacking context by
//!    (`z-index`, tree order).
//! 4. A task stack paints each stacking context: its own background, contexts with negative
//!    `z-index`, in-flow block backgrounds, floats, inline content, then positioned boxes and
//!    contexts with `z-index` 0 / `auto` and positive `z-index`. Floats, atomic inlines and
//!    `z-index: auto` positioned boxes are painted atomically as if they made a context, but
//!    their positioned descendants belong to the enclosing real context.
//!
//! Clips are pushed lazily: before an item is emitted for fragment `f`, the open clips are
//! made equal to the chain of `f`'s clipping ancestors (`PushClip`, or `PushScroll` for a
//! scroll container). A group with opacity (`PushStackingContext`) closes the clips that are
//! open and the group's content pushes its own.

use core::ops::Range;

use crate::fragment::{
    BoxStyle, DecorationMetrics, FragmentKindView, FragmentSource, FragmentView, ImageKeys,
    LayerView, NO_FRAGMENT, NoImageKeys, StyleSource, TextView,
};
use crate::list::{DisplayList, GlyphInstance, Item, MAX_GLYPH_SIZE_PX, PaintLimits, Warp};
use crate::types::{Rect, Rgba};
use resincore_css::decor::{BgBox, Gradient};

/// Most fragments the builder tracks. Fragments with a higher index are skipped.
pub const MAX_FRAGMENTS: usize = 1 << 26;

const NONE: u32 = u32::MAX;

/// Where the document lands on the canvas (all 1/64 px).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PaintParams {
    /// Subtracted from every document y: the root scroll offset minus the canvas row where
    /// the viewport starts.
    pub shift: i32,
    /// The root scroll offset. Fixed boxes do not move with it; sticky boxes in the viewport
    /// stick to the area it shows.
    pub scroll_y: i32,
    /// Viewport width and height. `None`: sticky boxes in the viewport stay in place.
    pub viewport: Option<(i32, i32)>,
    /// The background of the root element or `<body>` that propagates to the canvas.
    pub canvas: Option<CanvasBackground>,
}

/// A background that propagates to the canvas (CSS Backgrounds 3 §2.11.2): the root
/// element's, or `<body>`'s when the root has none. Its layers cover the whole canvas,
/// placed as if they were the root element's; the box it came from paints no background.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CanvasBackground {
    /// The root element's fragment (its boxes are the positioning areas).
    pub root: u32,
    /// The fragment whose background propagates (the root element or `<body>`).
    pub from: u32,
    /// The canvas area to cover, document coordinates (1/64 px).
    pub area: Rect,
}

/// Builds the display list for `tree` with the default [`PaintLimits`] (phase-2 design §8.1).
///
/// The list covers the whole document; every y coordinate is shifted up by `scroll_y`
/// (1/64 px), so `(0, 0)` is the top-left of the visible area. The rasterizer culls what is
/// outside the area it repaints. Fixed boxes are drawn as if the viewport started at document
/// row 0 and sticky boxes do not stick (use [`build_display_list_params`] for those).
pub fn build_display_list<T, S>(tree: &T, styles: &S, scroll_y: i32) -> DisplayList
where
    T: FragmentSource + ?Sized,
    S: StyleSource + ?Sized,
{
    build_display_list_with(tree, styles, scroll_y, &PaintLimits::default())
}

/// [`build_display_list`] with explicit limits.
///
/// Malformed trees (child ranges out of bounds, shared children, cycles) never panic or loop:
/// each fragment is painted at most once, under the parent a depth-first walk from the root
/// first reaches it from, and the walk stops after `4 * max_items` child steps. When a limit
/// is reached the list is cut short but stays valid (every clip and group is closed), so
/// [`DisplayList::validate_with`] accepts the result for the same limits.
pub fn build_display_list_with<T, S>(
    tree: &T,
    styles: &S,
    scroll_y: i32,
    limits: &PaintLimits,
) -> DisplayList
where
    T: FragmentSource + ?Sized,
    S: StyleSource + ?Sized,
{
    let params = PaintParams {
        shift: scroll_y,
        scroll_y: 0,
        viewport: None,
        canvas: None,
    };
    build_display_list_params(tree, styles, &NoImageKeys, &params, limits)
}

/// The display list of `tree` placed by `params`, with `Item::Image` for replaced fragments
/// whose key `images` knows. Same guarantees as [`build_display_list_with`].
pub fn build_display_list_params<T, S, I>(
    tree: &T,
    styles: &S,
    images: &I,
    params: &PaintParams,
    limits: &PaintLimits,
) -> DisplayList
where
    T: FragmentSource + ?Sized,
    S: StyleSource + ?Sized,
    I: ImageKeys + ?Sized,
{
    let Some(shape) = Shape::new(tree, params, limits) else {
        return DisplayList::new();
    };
    let mut b = Builder {
        tree,
        styles,
        images,
        shape: &shape,
        list: DisplayList::new(),
        limits: *limits,
        open: Vec::new(),
        base: 0,
        bases: Vec::new(),
        groups: 0,
        full: false,
        tmp: Vec::new(),
        painted: vec![0u64; shape.parent.len().div_ceil(64)],
        canvas: params.canvas,
        layer_items: Vec::new(),
    };
    b.run();
    b.close_all();
    b.list
}

/// Paint phases of one (pseudo) stacking context.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Blocks,
    Floats,
    Inlines,
}

enum Task {
    /// Paint a stacking context whole.
    Context(u32),
    /// Paint a float, atomic inline or `z-index: auto` positioned box atomically.
    Pseudo(u32),
    /// Walk the descendants of `root` for one phase, from `next` on.
    Walk { root: u32, phase: Phase, next: u32 },
    /// Paint the members `range` of the sorted member list.
    Members(Range<usize>),
    /// Close the innermost opacity group.
    CloseGroup,
}

/// Tree shape and per-fragment geometry, computed once.
struct Shape {
    root: u32,
    parent: Vec<u32>,
    first_child: Vec<u32>,
    next_sibling: Vec<u32>,
    /// Translation (x, y) added to every coordinate of the fragment.
    trans: Vec<(i32, i32)>,
    /// Nearest ancestor with a clip, or `NONE`.
    clip_parent: Vec<u32>,
    /// Clipping ancestors of the fragment (= the length of its clip chain).
    clip_depth: Vec<u32>,
    /// Positioned boxes and stacking contexts: (context, z, order, fragment), sorted.
    members: Vec<(u32, i32, u32, u32)>,
}

fn bit(set: &[u64], i: u32) -> bool {
    set.get(i as usize / 64)
        .is_some_and(|w| w & (1u64 << (i % 64)) != 0)
}

fn set_bit(set: &mut [u64], i: u32) {
    if let Some(w) = set.get_mut(i as usize / 64) {
        *w |= 1u64 << (i % 64);
    }
}

fn get(v: &[u32], i: u32) -> u32 {
    v.get(i as usize).copied().unwrap_or(NONE)
}

/// Index in [`box_areas`] of a `background-origin` / `-clip` box.
fn box_index(b: BgBox) -> usize {
    match b {
        BgBox::Border => 0,
        BgBox::Padding => 1,
        BgBox::Content => 2,
    }
}

/// The border box `rect` (radii `radii`) of a box with style `st`, its padding box and its
/// content box, each with its corner radii (the outer radii reduced by the insets).
fn box_areas(st: &BoxStyle, rect: Rect, radii: [i32; 8]) -> [(Rect, [i32; 8]); 3] {
    let inset = |r: &Rect, rr: &[i32; 8], w: [i32; 4]| -> (Rect, [i32; 8]) {
        let w = w.map(|v| v.max(0));
        let b = Rect {
            x: r.x.saturating_add(w[3]),
            y: r.y.saturating_add(w[0]),
            width: r.width.saturating_sub(w[1].saturating_add(w[3])).max(0),
            height: r.height.saturating_sub(w[0].saturating_add(w[2])).max(0),
        };
        let rr = [
            rr[0].saturating_sub(w[3]).max(0),
            rr[1].saturating_sub(w[0]).max(0),
            rr[2].saturating_sub(w[1]).max(0),
            rr[3].saturating_sub(w[0]).max(0),
            rr[4].saturating_sub(w[1]).max(0),
            rr[5].saturating_sub(w[2]).max(0),
            rr[6].saturating_sub(w[3]).max(0),
            rr[7].saturating_sub(w[2]).max(0),
        ];
        (b, rr)
    };
    let (pad, pad_radii) = inset(&rect, &radii, st.border_widths);
    let content = inset(&pad, &pad_radii, st.padding);
    [(rect, radii), (pad, pad_radii), content]
}

fn translate(r: &Rect, t: (i32, i32)) -> Rect {
    Rect {
        x: r.x.saturating_add(t.0),
        y: r.y.saturating_add(t.1),
        width: r.width,
        height: r.height,
    }
}

/// `r` with each edge moved to the nearest whole pixel (halves round up), as browsers snap
/// box backgrounds, borders and images to device pixels: two boxes that share an edge then
/// leave no antialiased seam, and a box edge falls where a clip at the same place does (the
/// rasterizer rounds clips the same way).
fn snap(r: &Rect) -> Rect {
    let px = |v: i64| (v + 32).div_euclid(64) * 64;
    let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    let (x0, y0) = (px(i64::from(r.x)), px(i64::from(r.y)));
    let (x1, y1) = (px(r.right()), px(r.bottom()));
    Rect {
        x: c(x0) as i32,
        y: c(y0) as i32,
        width: c((x1 - x0).max(0)) as i32,
        height: c((y1 - y0).max(0)) as i32,
    }
}

/// How far a sticky box with border box `b` moves along one axis: `lo`/`hi` are the insets
/// at the start and end, `port` the scrollport and `limit` the area it must stay in, as
/// `(start, end)` pairs. The start inset wins when both apply.
fn stick(
    b: (i64, i64),
    port: (i64, i64),
    limit: (i64, i64),
    lo: Option<i32>,
    hi: Option<i32>,
) -> i64 {
    let mut d = 0i64;
    if let Some(h) = hi {
        let want = port.1 - i64::from(h) - b.1;
        if want < 0 {
            d = want.max((limit.0 - b.0).min(0));
        }
    }
    if let Some(l) = lo {
        let want = port.0 + i64::from(l) - b.0;
        if want > 0 {
            d = want.min((limit.1 - b.1).max(0));
        }
    }
    d
}

impl Shape {
    fn new<T: FragmentSource + ?Sized>(
        tree: &T,
        params: &PaintParams,
        limits: &PaintLimits,
    ) -> Option<Shape> {
        let len = tree.len().min(MAX_FRAGMENTS);
        let root = tree.root();
        if root as usize >= len {
            return None;
        }
        let mut parent = vec![NONE; len];
        let mut first_child = vec![NONE; len];
        let mut next_sibling = vec![NONE; len];
        let mut last_child = vec![NONE; len];
        let mut visited = vec![0u64; len.div_ceil(64)];
        let mut pre: Vec<u32> = Vec::new();
        let mut steps_left = limits.max_items.saturating_mul(4);

        // 1. Depth-first walk: parents, children lists and preorder.
        let children = |i: u32| -> Range<u32> {
            tree.fragment(i).map_or(0..0, |f| {
                let end = f.children.end.min(len as u32);
                f.children.start.min(end)..end
            })
        };
        set_bit(&mut visited, root);
        pre.push(root);
        let mut stack: Vec<(u32, Range<u32>)> = vec![(root, children(root))];
        while let Some((p, range)) = stack.last_mut() {
            let p = *p;
            let next = if steps_left > 0 { range.next() } else { None };
            let Some(c) = next else {
                stack.pop();
                continue;
            };
            steps_left -= 1;
            if bit(&visited, c) {
                continue;
            }
            set_bit(&mut visited, c);
            pre.push(c);
            if let Some(slot) = parent.get_mut(c as usize) {
                *slot = p;
            }
            match last_child.get(p as usize).copied() {
                Some(NONE) | None => {
                    if let Some(s) = first_child.get_mut(p as usize) {
                        *s = c;
                    }
                }
                Some(prev) => {
                    if let Some(s) = next_sibling.get_mut(prev as usize) {
                        *s = c;
                    }
                }
            }
            if let Some(s) = last_child.get_mut(p as usize) {
                *s = c;
            }
            stack.push((c, children(c)));
        }
        drop(last_child);

        // 2. Translation, clip chains and members, parents first.
        let mut trans = vec![(0i32, 0i32); len];
        let mut clip_parent = vec![NONE; len];
        let mut clip_depth = vec![0u32; len];
        let mut has_clip = vec![0u64; len.div_ceil(64)];
        let mut members = Vec::new();
        let root_t = (0, params.shift.saturating_neg());
        for &n in &pre {
            let Some(view) = tree.fragment(n) else {
                continue;
            };
            let p = get(&parent, n);
            let (mut t, cp, cd) = if p == NONE {
                (root_t, NONE, 0)
            } else {
                let pt = trans.get(p as usize).copied().unwrap_or(root_t);
                if bit(&has_clip, p) {
                    (pt, p, get(&clip_depth, p).saturating_add(1))
                } else {
                    (pt, get(&clip_parent, p), get(&clip_depth, p))
                }
            };
            let paint = &view.paint;
            if paint.fixed {
                t = (0, params.scroll_y.saturating_sub(params.shift));
            }
            if let (Some(s), FragmentKindView::Box { border_box, .. }) = (&paint.sticky, &view.kind)
            {
                if let Some(port) = Self::scrollport(tree, params, s.scroller) {
                    let b = border_box;
                    let dy = stick(
                        (i64::from(b.y), b.bottom()),
                        (i64::from(port.y), port.bottom()),
                        (i64::from(s.limit.y), s.limit.bottom()),
                        s.insets[0],
                        s.insets[2],
                    );
                    let dx = stick(
                        (i64::from(b.x), b.right()),
                        (i64::from(port.x), port.right()),
                        (i64::from(s.limit.x), s.limit.right()),
                        s.insets[3],
                        s.insets[1],
                    );
                    let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                    t = (clamp(i64::from(t.0) + dx), clamp(i64::from(t.1) + dy));
                }
            }
            if let Some(s) = trans.get_mut(n as usize) {
                *s = t;
            }
            if let Some(s) = clip_parent.get_mut(n as usize) {
                *s = cp;
            }
            if let Some(s) = clip_depth.get_mut(n as usize) {
                *s = cd;
            }
            if view.clip.is_some() {
                set_bit(&mut has_clip, n);
            }
            let is_box = matches!(view.kind, FragmentKindView::Box { .. });
            if n != root
                && is_box
                && matches!(paint.layer, LayerView::Positioned | LayerView::Context)
            {
                let z = if paint.layer == LayerView::Context {
                    paint.z
                } else {
                    0
                };
                members.push((paint.context, z, paint.order, n));
            }
        }
        // A member whose context is not a painted stacking context belongs to the root.
        for m in &mut members {
            let c = m.0;
            let ok = c != NONE
                && bit(&visited, c)
                && (c == root
                    || tree
                        .fragment(c)
                        .is_some_and(|v| v.paint.layer == LayerView::Context));
            if !ok {
                m.0 = root;
            }
        }
        members.sort_unstable();
        Some(Shape {
            root,
            parent,
            first_child,
            next_sibling,
            trans,
            clip_parent,
            clip_depth,
            members,
        })
    }

    /// The area of the document a sticky box in `scroller` sticks to.
    fn scrollport<T: FragmentSource + ?Sized>(
        tree: &T,
        params: &PaintParams,
        scroller: u32,
    ) -> Option<Rect> {
        if scroller == NO_FRAGMENT {
            let (w, h) = params.viewport?;
            return Some(Rect::new(0, params.scroll_y, w.max(0), h.max(0)));
        }
        let v = tree.fragment(scroller)?;
        let clip = v.clip?;
        let off = v.paint.scroll?;
        Some(Rect::new(
            clip.x.saturating_add(off[0].max(0)),
            clip.y.saturating_add(off[1].max(0)),
            clip.width.max(0),
            clip.height.max(0),
        ))
    }

    /// The translation of fragment `f` (see [`Shape::trans`]).
    fn trans_of(&self, f: u32) -> (i32, i32) {
        self.trans.get(f as usize).copied().unwrap_or((0, 0))
    }

    /// The members of context `c`: those with negative `z-index`, then the rest.
    fn members_of(&self, c: u32) -> (Range<usize>, Range<usize>) {
        let lo = self.members.partition_point(|m| m.0 < c);
        let hi = self.members.partition_point(|m| m.0 <= c);
        let mid = lo + self.members[lo..hi].partition_point(|m| m.1 < 0);
        (lo..mid, mid..hi)
    }

    /// Next fragment after `n` in a preorder walk of `root`'s subtree (`skip`: not into `n`).
    fn advance(&self, mut n: u32, skip: bool, root: u32) -> u32 {
        if !skip {
            let c = get(&self.first_child, n);
            if c != NONE {
                return c;
            }
        }
        loop {
            if n == root || n == NONE {
                return NONE;
            }
            let s = get(&self.next_sibling, n);
            if s != NONE {
                return s;
            }
            n = get(&self.parent, n);
        }
    }
}

/// An open clip, scroll container or group.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    Clip(u32),
    Scroll(u32),
    Group,
}

struct Builder<'a, T: ?Sized, S: ?Sized, I: ?Sized> {
    tree: &'a T,
    styles: &'a S,
    images: &'a I,
    shape: &'a Shape,
    list: DisplayList,
    limits: PaintLimits,
    /// Open clips and groups; room for each one's closing item is always reserved.
    open: Vec<Open>,
    /// Index in `open` where the innermost group's clips start.
    base: usize,
    bases: Vec<usize>,
    groups: usize,
    /// Set once an item did not fit; no more items are added.
    full: bool,
    tmp: Vec<u32>,
    painted: Vec<u64>,
    /// The background that propagates to the canvas.
    canvas: Option<CanvasBackground>,
    /// Scratch for the items of one background layer.
    layer_items: Vec<Item>,
}

impl<T, S, I> Builder<'_, T, S, I>
where
    T: FragmentSource + ?Sized,
    S: StyleSource + ?Sized,
    I: ImageKeys + ?Sized,
{
    fn run(&mut self) {
        self.paint_canvas();
        let mut tasks = vec![Task::Context(self.shape.root)];
        while let Some(task) = tasks.pop() {
            if self.full {
                break;
            }
            match task {
                Task::Context(f) => self.context(f, &mut tasks),
                Task::Pseudo(f) => {
                    if self.claim(f) {
                        if let Some(v) = self.tree.fragment(f) {
                            self.paint_box(f, &v);
                        }
                        self.push_phases(f, &mut tasks);
                    }
                }
                Task::Walk { root, phase, next } => self.walk(root, phase, next, &mut tasks),
                Task::Members(range) => {
                    let Some(&(_, _, _, m)) = self.shape.members.get(range.start) else {
                        continue;
                    };
                    if range.start + 1 < range.end {
                        tasks.push(Task::Members(range.start + 1..range.end));
                    }
                    let layer = self.tree.fragment(m).map(|v| v.paint.layer);
                    tasks.push(if layer == Some(LayerView::Context) {
                        Task::Context(m)
                    } else {
                        Task::Pseudo(m)
                    });
                }
                Task::CloseGroup => self.close_group(),
            }
        }
    }

    /// Mark `f` painted; false if it already was.
    fn claim(&mut self, f: u32) -> bool {
        if bit(&self.painted, f) {
            return false;
        }
        set_bit(&mut self.painted, f);
        true
    }

    fn push_phases(&self, f: u32, tasks: &mut Vec<Task>) {
        let first = get(&self.shape.first_child, f);
        tasks.push(Task::Walk {
            root: f,
            phase: Phase::Inlines,
            next: f,
        });
        tasks.push(Task::Walk {
            root: f,
            phase: Phase::Floats,
            next: first,
        });
        tasks.push(Task::Walk {
            root: f,
            phase: Phase::Blocks,
            next: first,
        });
    }

    fn context(&mut self, f: u32, tasks: &mut Vec<Task>) {
        if !self.claim(f) {
            return;
        }
        let Some(v) = self.tree.fragment(f) else {
            return;
        };
        let opacity = v.paint.opacity;
        if opacity == 0 {
            return;
        }
        // A 3D transform: the context is drawn flat into a layer that the rasterizer warps.
        let group = match self.warp_of(f, &v) {
            Some(None) => return,
            Some(Some(mut w)) => {
                w.opacity = opacity;
                Some(Item::PushTransform { warp: Box::new(w) })
            }
            None => (opacity < 255).then_some(Item::PushStackingContext { opacity }),
        };
        if let Some(item) = group {
            if self.groups >= self.limits.max_clip_depth {
                return;
            }
            self.pop_to(self.base);
            if !self.room(2) {
                return;
            }
            self.list.items.push(item);
            self.open.push(Open::Group);
            self.bases.push(self.base);
            self.base = self.open.len();
            self.groups += 1;
            tasks.push(Task::CloseGroup);
        }
        let (neg, rest) = self.shape.members_of(f);
        if !rest.is_empty() {
            tasks.push(Task::Members(rest));
        }
        self.push_phases(f, tasks);
        if !neg.is_empty() {
            tasks.push(Task::Members(neg));
        }
        self.paint_box(f, &v);
    }

    /// The 3D placement of stacking context `f` (CSS Transforms 2): `None` when it has no 3D
    /// transform or the transform leaves it where layout put it (`translate3d(0, -4px, 0)`),
    /// `Some(None)` when nothing of it shows (its back faces the viewer with
    /// `backface-visibility: hidden`, or the matrix is not usable), else the warp from its
    /// flat painting (where layout already moved it by the 2D translation) to the screen.
    fn warp_of(&self, f: u32, v: &FragmentView<'_>) -> Option<Option<Warp>> {
        use resincore_css::transform::{
            Mat4, mat4_back_facing, mat4_flatten, mat4_mul, mat4_translate,
        };
        let FragmentKindView::Box { style, border_box } = &v.kind else {
            return None;
        };
        let st = self.styles.box_style(*style)?;
        let space = st.decor.as_ref()?.space.clone()?;
        let (w, h) = (border_box.width, border_box.height);
        let m = space.matrix(w, h)?;
        let r = translate(border_box, self.shape.trans_of(f));
        let px = |v: i64| v as f64 / 64.0;
        // Layout moved the box by the 2D translation: undo it, then place the box in 3D.
        let (tx, ty) = (space.flat.tx.resolve(w, h), space.flat.ty.resolve(w, h));
        let (bx, by) = (px(i64::from(r.x) - tx), px(i64::from(r.y) - ty));
        let about = |m: &Mat4, x: f64, y: f64| {
            mat4_mul(
                &mat4_mul(&mat4_translate(x, y, 0.0), m),
                &mat4_translate(-x, -y, 0.0),
            )
        };
        let mut full = mat4_mul(&about(&m, bx, by), &mat4_translate(-px(tx), -px(ty), 0.0));
        if let Some(p) = self.perspective_of(f) {
            full = mat4_mul(&p, &full);
        }
        if !full.iter().all(|v| v.is_finite()) {
            return Some(None);
        }
        if space.backface_hidden && mat4_back_facing(&full) {
            return Some(None);
        }
        let hm = mat4_flatten(&full);
        // Only a 2D translation of zero is left: layout already placed the box.
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        if hm[8] > 0.0
            && hm
                .iter()
                .zip(identity)
                .all(|(a, b)| (a / hm[8] - b).abs() < 1e-9)
        {
            return None;
        }
        // The flat painting may overflow the border box (shadows, overflowing children).
        let margin = (i64::from(w.max(h)) / 2 + 256 * 64).min(i64::from(i32::MAX / 4));
        let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let bounds = Rect {
            x: c(i64::from(r.x) - margin),
            y: c(i64::from(r.y) - margin),
            width: c(i64::from(r.width) + 2 * margin),
            height: c(i64::from(r.height) + 2 * margin),
        };
        Some(Some(Warp {
            matrix: hm,
            bounds,
            opacity: 255,
        }))
    }

    /// The `perspective` that `f`'s parent box gives it, in display-list px, or `None`.
    fn perspective_of(&self, f: u32) -> Option<resincore_css::transform::Mat4> {
        use resincore_css::transform::{mat4_mul, mat4_translate};
        // The nearest ancestor box with a style (skipping anonymous boxes).
        let mut p = get(&self.shape.parent, f);
        for _ in 0..8 {
            if p == NONE {
                return None;
            }
            let v = self.tree.fragment(p)?;
            if let FragmentKindView::Box { style, border_box } = &v.kind {
                if let Some(st) = self.styles.box_style(*style) {
                    let space = st.decor.as_ref()?.space.clone()?;
                    let pm = space.perspective_matrix(border_box.width, border_box.height)?;
                    let r = translate(border_box, self.shape.trans_of(p));
                    let (x, y) = (f64::from(r.x) / 64.0, f64::from(r.y) / 64.0);
                    let m = mat4_mul(&mat4_translate(x, y, 0.0), &pm);
                    return Some(mat4_mul(&m, &mat4_translate(-x, -y, 0.0)));
                }
            }
            p = get(&self.shape.parent, p);
        }
        None
    }

    fn close_group(&mut self) {
        self.pop_to(self.base);
        if self.open.last() == Some(&Open::Group) {
            self.open.pop();
            self.list.items.push(Item::PopStackingContext);
            self.base = self.bases.pop().unwrap_or(0);
            self.groups = self.groups.saturating_sub(1);
        }
    }

    fn walk(&mut self, root: u32, phase: Phase, mut n: u32, tasks: &mut Vec<Task>) {
        while n != NONE && !self.full {
            let Some(v) = self.tree.fragment(n) else {
                n = self.shape.advance(n, true, root);
                continue;
            };
            if n == root {
                // The root's own inline-level content: its replaced image.
                if phase == Phase::Inlines {
                    self.paint_image(n, &v);
                }
                n = self.shape.advance(n, false, root);
                continue;
            }
            let mut skip = false;
            let mut atomic = false;
            match &v.kind {
                FragmentKindView::Text(t) | FragmentKindView::Marker(t) => {
                    if phase == Phase::Inlines {
                        self.paint_text(n, t);
                    }
                }
                FragmentKindView::Box { .. } => match v.paint.layer {
                    LayerView::Positioned | LayerView::Context => skip = true,
                    LayerView::Float => {
                        skip = true;
                        atomic = phase == Phase::Floats;
                    }
                    LayerView::Atomic => {
                        skip = true;
                        atomic = phase == Phase::Inlines;
                    }
                    LayerView::Block => match phase {
                        Phase::Blocks => self.paint_box(n, &v),
                        Phase::Inlines => self.paint_image(n, &v),
                        Phase::Floats => {}
                    },
                    LayerView::Inline => {
                        if phase == Phase::Inlines {
                            self.paint_box(n, &v);
                        }
                    }
                },
            }
            let next = self.shape.advance(n, skip, root);
            if atomic {
                if next != NONE {
                    tasks.push(Task::Walk { root, phase, next });
                }
                tasks.push(Task::Pseudo(n));
                return;
            }
            n = next;
        }
    }

    /// True if `n` more items fit while keeping room for every open clip's and group's
    /// closing item.
    fn room(&mut self, n: usize) -> bool {
        let ok = self.list.items.len() + self.open.len() + n <= self.limits.max_items;
        if !ok {
            self.full = true;
        }
        ok
    }

    fn pop_to(&mut self, len: usize) {
        while self.open.len() > len {
            match self.open.pop() {
                Some(Open::Clip(_)) => self.list.items.push(Item::PopClip),
                Some(Open::Scroll(_)) => self.list.items.push(Item::PopScroll),
                Some(Open::Group) => self.list.items.push(Item::PopStackingContext),
                None => break,
            }
        }
    }

    fn close_all(&mut self) {
        self.pop_to(0);
    }

    /// Open exactly the clips of `f`'s clipping ancestors. False if they cannot all be pushed
    /// (clip depth or item limit): then `f` must not be painted.
    fn clip_to(&mut self, f: u32) -> bool {
        let shape = self.shape;
        let target = get(&shape.clip_parent, f);
        let depth = get(&shape.clip_depth, f) as usize;
        if depth > self.limits.max_clip_depth {
            return false;
        }
        // Walk up from the innermost clip until an ancestor that is already open.
        self.tmp.clear();
        let mut n = target;
        let mut matched = 0usize;
        while n != NONE {
            let k = get(&shape.clip_depth, n) as usize + 1;
            let at = self.base + k - 1;
            if let Some(o) = self.open.get(at) {
                if matches!(o, Open::Clip(c) | Open::Scroll(c) if *c == n) {
                    matched = k;
                    break;
                }
            }
            self.tmp.push(n);
            n = get(&shape.clip_parent, n);
        }
        self.pop_to(self.base + matched);
        while let Some(c) = self.tmp.pop() {
            if self.open.len() - self.base >= self.limits.max_clip_depth || !self.room(2) {
                return false;
            }
            let Some(v) = self.tree.fragment(c) else {
                return false;
            };
            let Some(clip) = v.clip else {
                return false;
            };
            let t = shape.trans.get(c as usize).copied().unwrap_or((0, 0));
            // A clip with negative size is an empty clip.
            let rect = Rect {
                width: clip.width.max(0),
                height: clip.height.max(0),
                ..translate(&clip, t)
            };
            match v.paint.scroll {
                Some(off) => {
                    self.list.items.push(Item::PushScroll {
                        clip: rect,
                        offset: [off[0].max(0), off[1].max(0)],
                    });
                    self.open.push(Open::Scroll(c));
                }
                None => {
                    self.list.items.push(Item::PushClip { rect });
                    self.open.push(Open::Clip(c));
                }
            }
        }
        true
    }

    fn push(&mut self, item: Item, bounds: Rect) {
        if self.room(1) {
            self.list.items.push(item);
            self.list.bounds = self.list.bounds.union(&bounds);
        }
    }

    fn trans(&self, f: u32) -> (i32, i32) {
        self.shape.trans.get(f as usize).copied().unwrap_or((0, 0))
    }

    fn style(&self, v: &FragmentView<'_>) -> Option<(BoxStyle, Rect)> {
        match &v.kind {
            FragmentKindView::Box { style, border_box } => {
                Some((self.styles.box_style(*style)?, *border_box))
            }
            _ => None,
        }
    }

    fn paint_box(&mut self, f: u32, v: &FragmentView<'_>) {
        let Some((st, border_box)) = self.style(v) else {
            return;
        };
        if !st.visible || border_box.is_empty() {
            return;
        }
        let mut widths = [0i32; 4];
        let mut colors = [Rgba::TRANSPARENT; 4];
        for side in 0..4 {
            if st.border_solid[side] && st.border_widths[side] > 0 && st.border_colors[side].a != 0
            {
                widths[side] = st.border_widths[side];
                colors[side] = st.border_colors[side];
            }
        }
        let border = widths.iter().any(|w| *w > 0);
        let decor = st.decor.as_deref();
        // A background that propagates to the canvas is painted there (`paint_canvas`).
        let canvas = self.canvas.is_some_and(|c| c.from == f);
        let background = if canvas {
            Rgba::TRANSPARENT
        } else {
            st.background
        };
        if background.a == 0 && !border && decor.is_none() {
            return;
        }
        if !self.clip_to(f) {
            return;
        }
        let rect = snap(&translate(&border_box, self.trans(f)));
        let radii = decor.map_or([0; 8], |d| crate::decor::radii(d, rect.width, rect.height));
        let rounded = radii.iter().any(|r| *r > 0);
        // The border, padding and content boxes (backgrounds are placed in and clipped to
        // one of them; inset shadows are in the padding box).
        let boxes = box_areas(&st, rect, radii);
        let (pad, pad_radii) = boxes[1];
        // Outer shadows below everything, the first one on top.
        if let Some(d) = decor {
            for s in d.shadows.iter().rev().filter(|s| !s.inset) {
                let item = crate::decor::shadow(s, &rect, &radii, &pad, &pad_radii);
                let reach = s.blur.max(0).saturating_add(s.spread.max(0));
                let b = crate::decor::grow(&rect, reach).union(&translate(
                    &crate::decor::grow(&rect, reach),
                    (s.offset[0], s.offset[1]),
                ));
                self.push(item, b);
            }
        }
        if background.a != 0 {
            // Clipped like the bottom layer (CSS Backgrounds 3 §3.10).
            let clip = decor.map_or(BgBox::Border, |d| d.color_clip);
            let (area, area_radii) = boxes[box_index(clip)];
            let item = if area_radii.iter().any(|r| *r > 0) {
                Item::FillRounded {
                    rect: area,
                    radii: area_radii,
                    color: background,
                }
            } else {
                Item::FillRect {
                    rect: area,
                    color: background,
                }
            };
            self.push(item, area);
        }
        if let Some(d) = decor {
            if !canvas {
                self.paint_layers(f, d, &boxes, None);
            }
            for s in d.shadows.iter().rev().filter(|s| s.inset) {
                let item = crate::decor::shadow(s, &rect, &radii, &pad, &pad_radii);
                self.push(item, rect);
            }
        }
        if border {
            let item = if rounded {
                Item::RoundedBorder {
                    rect,
                    radii,
                    widths,
                    colors,
                }
            } else {
                Item::Border {
                    rect,
                    widths,
                    colors,
                }
            };
            self.push(item, rect);
        }
    }

    /// The background layers of `d` (fragment `f`), the bottom one first, each placed in its
    /// `background-origin` box and clipped to its `background-clip` box among `boxes`
    /// (border, padding and content box with their radii), or to `canvas` (the canvas area a
    /// root background covers).
    fn paint_layers(
        &mut self,
        f: u32,
        d: &resincore_css::decor::BoxDecor,
        boxes: &[(Rect, [i32; 8]); 3],
        canvas: Option<Rect>,
    ) {
        let mut items = std::mem::take(&mut self.layer_items);
        for (layer, g) in d.images.iter().enumerate().rev() {
            let Some(g) = g else { continue };
            let place = g.place();
            let origin = boxes[box_index(place.origin)].0;
            let (clip, radii) = match canvas {
                Some(c) => (c, [0; 8]),
                None => boxes[box_index(place.clip)],
            };
            if let Gradient::Image(bg) = g {
                self.paint_background_image(f, layer, bg, &origin, &clip);
                continue;
            }
            items.clear();
            crate::decor::gradient_layer(g, &origin, &clip, &radii, &mut items);
            if !self.room(items.len()) {
                break;
            }
            for item in items.drain(..) {
                self.push(item, clip);
            }
        }
        self.layer_items = items;
    }

    /// The background that propagates to the canvas (CSS Backgrounds 3 §2.11.2): its layers
    /// over the whole canvas, placed in the root element's boxes. Its color is the canvas
    /// color, which the page fills before drawing the list.
    fn paint_canvas(&mut self) {
        let Some(c) = self.canvas else { return };
        let Some(from) = self.tree.fragment(c.from) else {
            return;
        };
        let Some((st, _)) = self.style(&from) else {
            return;
        };
        let Some(d) = st.decor.clone() else { return };
        if d.images.iter().all(Option::is_none) {
            return;
        }
        let Some(root) = self.tree.fragment(c.root) else {
            return;
        };
        let Some((root_style, root_box)) = self.style(&root) else {
            return;
        };
        let t = self.trans(c.root);
        let rect = snap(&translate(&root_box, t));
        let boxes = box_areas(&root_style, rect, [0; 8]);
        let area = translate(&c.area, t);
        if area.is_empty() {
            return;
        }
        self.paint_layers(c.from, &d, &boxes, Some(area));
    }

    /// A `url()` background layer: its tiles inside the painting area `area` (square
    /// corners), positioned in the positioning area `pad`.
    fn paint_background_image(
        &mut self,
        f: u32,
        layer: usize,
        bg: &resincore_css::decor::BgImage,
        pad: &Rect,
        area: &Rect,
    ) {
        let Some((image, natural)) = self.images.background(f, layer) else {
            return;
        };
        let tiles = crate::decor::background_tiles(bg, natural, pad, area);
        if tiles.is_empty() || self.open.len() >= self.limits.max_clip_depth {
            return;
        }
        if !self.room(tiles.len() + 2) {
            return;
        }
        self.push(Item::PushClip { rect: *area }, *area);
        for dest in tiles {
            self.push(Item::Image { image, dest }, *area);
        }
        self.push(Item::PopClip, *area);
    }

    fn paint_image(&mut self, f: u32, v: &FragmentView<'_>) {
        let Some(dest) = v.paint.image else {
            return;
        };
        if dest.is_empty() || !self.style(v).is_some_and(|(st, _)| st.visible) {
            return;
        }
        let Some(image) = self.images.image_key(f) else {
            return;
        };
        if !self.clip_to(f) {
            return;
        }
        let dest = snap(&translate(&dest, self.trans(f)));
        self.push(Item::Image { image, dest }, dest);
    }

    fn paint_text(&mut self, f: u32, t: &TextView<'_>) {
        if t.color.a == 0
            || t.glyphs.is_empty()
            || !(t.size_px.is_finite() && t.size_px > 0.0 && t.size_px <= MAX_GLYPH_SIZE_PX)
        {
            return;
        }
        let room = self
            .limits
            .max_glyphs
            .saturating_sub(self.list.glyphs.len());
        let n = t.glyphs.len().min(room);
        if n == 0 || !self.clip_to(f) || !self.room(1) {
            return;
        }
        let (tx, ty) = self.trans(f);
        let size_64 = (t.size_px * 64.0).round() as i32;
        let base_y = i64::from(t.origin.y) + i64::from(ty);
        let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let start = self.list.glyphs.len() as u32;
        let x0 = i64::from(t.origin.x) + i64::from(tx);
        let mut pen = x0;
        for (i, &glyph) in t.glyphs.iter().take(n).enumerate() {
            let (dx, dy) = t.offsets.get(i).copied().unwrap_or((0, 0));
            self.list.glyphs.push(GlyphInstance {
                glyph,
                x: clamp(pen + i64::from(dx)),
                y: clamp(base_y - i64::from(dy)),
            });
            pen += i64::from(t.advances.get(i).copied().unwrap_or(0));
        }
        let end = self.list.glyphs.len() as u32;
        let s = i64::from(size_64);
        let ink = Rect::from_edges(
            x0.min(pen) - s / 2,
            base_y - s,
            x0.max(pen) + s / 2,
            base_y + s / 2,
        );
        self.push(
            Item::Glyphs {
                font: t.font,
                size_px: t.size_px,
                color: t.color,
                range: start..end,
            },
            ink,
        );

        let d = t.decoration;
        if (d.underline || d.line_through) && pen > x0 {
            let m = d
                .metrics
                .unwrap_or_else(|| DecorationMetrics::from_size(size_64));
            let color = d.color.unwrap_or(t.color);
            let mut line = |offset: i32, thickness: i32| {
                let top = base_y + i64::from(offset);
                let rect = Rect::from_edges(x0, top, pen, top + i64::from(thickness.max(1)));
                self.push(Item::FillRect { rect, color }, rect);
            };
            if d.underline {
                line(m.underline_offset, m.underline_thickness);
            }
            if d.line_through {
                line(m.strikeout_offset, m.strikeout_thickness);
            }
        }
    }
}
