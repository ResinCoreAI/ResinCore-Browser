//! Fragment tree to display list.

use core::ops::Range;

use crate::fragment::{
    BoxStyle, DecorationMetrics, FragmentKindView, FragmentSource, StyleSource, TextView,
};
use crate::list::{DisplayList, GlyphInstance, Item, MAX_GLYPH_SIZE_PX, PaintLimits};
use crate::types::{Rect, Rgba};

/// Most fragments the builder tracks (a bit set of this many bits, 8 MiB). Fragments with a
/// higher index are skipped.
pub const MAX_FRAGMENTS: usize = 1 << 26;

/// Builds the display list for `tree` with the default [`PaintLimits`] (phase-2 design §8.1).
///
/// The list covers the whole document; every y coordinate is shifted up by `scroll_y`
/// (1/64 px), so `(0, 0)` is the top-left of the visible area. The rasterizer culls what is
/// outside the area it repaints.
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
/// each fragment is painted at most once, the first time a depth-first walk from the root
/// reaches it, and the walk stops after `4 * max_items` child steps. When a limit is reached
/// the list is cut short but stays valid (every clip is closed), so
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
    let mut b = Builder {
        list: DisplayList::new(),
        limits: *limits,
        scroll_y,
        open_clips: 0,
        full: false,
    };
    let len = tree.len().min(MAX_FRAGMENTS);
    let mut visited = vec![0u64; len.div_ceil(64)];
    let mut steps_left = limits.max_items.saturating_mul(4);

    struct Frame {
        children: Range<u32>,
        clip_pushed: bool,
    }
    let mut stack: Vec<Frame> = Vec::new();

    // Visit one fragment: mark it, emit its own drawing and return the frame for its children.
    let visit = |b: &mut Builder, idx: u32, visited: &mut [u64]| -> Option<Frame> {
        let i = idx as usize;
        let word = visited.get_mut(i / 64)?;
        let bit = 1u64 << (i % 64);
        if *word & bit != 0 {
            return None;
        }
        *word |= bit;
        let frag = tree.fragment(idx)?;
        match &frag.kind {
            FragmentKindView::Box { style, border_box } => {
                if let Some(st) = styles.box_style(*style) {
                    b.paint_box(&st, border_box);
                }
            }
            FragmentKindView::Text(t) | FragmentKindView::Marker(t) => b.paint_text(t),
        }
        let end = frag.children.end.min(len as u32);
        let mut children = frag.children.start.min(end)..end;
        let mut clip_pushed = false;
        if let Some(clip) = frag.clip {
            if !children.is_empty() && b.room(2) && b.open_clips < b.limits.max_clip_depth {
                // A clip with negative size is an empty clip.
                let rect = Rect {
                    width: clip.width.max(0),
                    height: clip.height.max(0),
                    ..b.shift(&clip)
                };
                b.list.items.push(Item::PushClip { rect });
                b.open_clips += 1;
                clip_pushed = true;
            } else {
                // Clipped content never escapes its clip: if the clip cannot be pushed (clip
                // depth or item limit), the children are not painted.
                children = end..end;
            }
        }
        Some(Frame {
            children,
            clip_pushed,
        })
    };

    if let Some(frame) = visit(&mut b, tree.root(), &mut visited) {
        stack.push(frame);
    }
    while let Some(top) = stack.last_mut() {
        let next = if steps_left > 0 && !b.full {
            top.children.next()
        } else {
            None
        };
        match next {
            Some(child) => {
                steps_left -= 1;
                if let Some(frame) = visit(&mut b, child, &mut visited) {
                    stack.push(frame);
                }
            }
            None => {
                if let Some(done) = stack.pop() {
                    if done.clip_pushed {
                        b.list.items.push(Item::PopClip);
                        b.open_clips -= 1;
                    }
                }
            }
        }
    }
    b.list
}

struct Builder {
    list: DisplayList,
    limits: PaintLimits,
    scroll_y: i32,
    /// Clips pushed and not yet popped; room for their `PopClip` is always reserved.
    open_clips: usize,
    /// Set once an item did not fit; no more items are added.
    full: bool,
}

impl Builder {
    /// True if `n` more items fit while keeping room for every open clip's `PopClip`.
    fn room(&mut self, n: usize) -> bool {
        let ok = self.list.items.len() + self.open_clips + n <= self.limits.max_items;
        if !ok {
            self.full = true;
        }
        ok
    }

    fn shift(&self, r: &Rect) -> Rect {
        Rect {
            y: r.y.saturating_sub(self.scroll_y),
            ..*r
        }
    }

    fn push(&mut self, item: Item, bounds: Rect) {
        if self.room(1) {
            self.list.items.push(item);
            self.list.bounds = self.list.bounds.union(&bounds);
        }
    }

    fn paint_box(&mut self, st: &BoxStyle, border_box: &Rect) {
        if !st.visible || border_box.is_empty() {
            return;
        }
        let rect = self.shift(border_box);
        if st.background.a != 0 {
            self.push(
                Item::FillRect {
                    rect,
                    color: st.background,
                },
                rect,
            );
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
        if widths.iter().any(|w| *w > 0) {
            self.push(
                Item::Border {
                    rect,
                    widths,
                    colors,
                },
                rect,
            );
        }
    }

    fn paint_text(&mut self, t: &TextView<'_>) {
        if t.color.a == 0
            || t.glyphs.is_empty()
            || !(t.size_px.is_finite() && t.size_px > 0.0 && t.size_px <= MAX_GLYPH_SIZE_PX)
        {
            return;
        }
        let size_64 = (t.size_px * 64.0).round() as i32;
        let base_y = t.origin.y as i64 - self.scroll_y as i64;
        let clamp = |v: i64| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32;

        let room = self
            .limits
            .max_glyphs
            .saturating_sub(self.list.glyphs.len());
        let n = t.glyphs.len().min(room);
        if n == 0 || !self.room(1) {
            return;
        }
        let start = self.list.glyphs.len() as u32;
        let mut pen = t.origin.x as i64;
        for (i, &glyph) in t.glyphs.iter().take(n).enumerate() {
            let (dx, dy) = t.offsets.get(i).copied().unwrap_or((0, 0));
            self.list.glyphs.push(GlyphInstance {
                glyph,
                x: clamp(pen + dx as i64),
                y: clamp(base_y - dy as i64),
            });
            pen += t.advances.get(i).copied().unwrap_or(0) as i64;
        }
        let end = self.list.glyphs.len() as u32;
        let x0 = t.origin.x as i64;
        let s = size_64 as i64;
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
            let mut line = |offset: i32, thickness: i32| {
                let top = base_y + offset as i64;
                let rect = Rect::from_edges(x0, top, pen, top + thickness.max(1) as i64);
                self.push(
                    Item::FillRect {
                        rect,
                        color: t.color,
                    },
                    rect,
                );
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
