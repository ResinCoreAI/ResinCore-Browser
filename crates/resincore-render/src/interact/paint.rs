//! Interaction drawing in the display list (design §8, §9.1): selection and find highlights
//! as `SelectionHighlight` items right before the `Glyphs` item of the text they cover (so
//! they sit under the text, in the same clip), the contents of `<input>` controls (value,
//! selection, IME preedit underline, check marks) with existing items inside a clip of the
//! control's content box, and the caret of the focused control.
//!
//! With no selection, no find, no focused control and no control contents, the list is
//! returned unchanged.

use std::collections::HashMap;

use resincore_gfx::DisplayList;
use resincore_layout::adapters::TextShaper;
use resincore_layout::{FontId, FragmentKind, GlyphRun, Length, PX, Shaper};
use resincore_paint::{GlyphInstance, Item, Rect, Rgba};

use super::forms::{Kind, default_label};
use super::hit::{cluster_bounds, offset_at_x, stops, stops_with, x_at_offset};
use crate::page::{Page, PxRect};

/// Selection highlight.
const SELECTION: Rgba = Rgba::new(179, 215, 255, 255);
/// Find matches.
const FIND: Rgba = Rgba::new(255, 238, 120, 255);
/// The current find match.
const FIND_CURRENT: Rgba = Rgba::new(255, 160, 60, 255);
/// Check mark of checkboxes and radios.
const CHECK: Rgba = Rgba::new(40, 40, 40, 255);

/// Shaped single-line text of an `<input>` control.
pub(crate) struct ControlText {
    /// Content box, document space.
    pub content: resincore_layout::Rect,
    /// Baseline y.
    pub baseline: i32,
    pub ascent: i32,
    pub descent: i32,
    pub color: Rgba,
    /// `(font, size 1/64 px, glyph run, x of the run start)` per font span.
    pub runs: Vec<(FontId, i32, GlyphRun, i32)>,
    /// Caret stops: (displayed byte offset, x).
    pub stops: Vec<(u32, i32)>,
}

fn rgba(c: resincore_layout::Rgba) -> Rgba {
    Rgba::new(c.r, c.g, c.b, c.a)
}

fn px_len(l: Length) -> i32 {
    match l {
        Length::Px(v) => v.max(0),
        _ => 0,
    }
}

impl Page {
    /// The displayed text of control `node` and the displayed offset of its caret.
    fn control_display(&self, node: resincore_dom::NodeId) -> Option<(String, usize, Kind)> {
        let c = self.interact.forms.get(node)?;
        Some(match c.kind {
            Kind::Text | Kind::Number => {
                let (s, caret) = c.edit.display();
                (s, caret, c.kind)
            }
            Kind::Password => {
                let (s, caret) = c.edit.display();
                let mut b = Vec::new();
                resincore_text::grapheme_boundaries(&s, &mut b);
                let before = b.iter().filter(|&&x| (x as usize) <= caret).count();
                let dot = '\u{2022}';
                (
                    std::iter::repeat_n(dot, b.len()).collect(),
                    before * dot.len_utf8(),
                    c.kind,
                )
            }
            Kind::Submit | Kind::Reset | Kind::Button
                if self
                    .doc
                    .get(node)
                    .is_some_and(|n| n.is_html(resincore_common::atoms::INPUT)) =>
            {
                let label = self
                    .doc
                    .get(node)
                    .and_then(|n| n.attr(resincore_common::atoms::VALUE))
                    .map(str::to_owned)
                    .unwrap_or_else(|| default_label(c.kind).to_owned());
                (label, 0, c.kind)
            }
            _ => return None,
        })
    }

    /// Layout of the text of `<input>` control `node`.
    pub(crate) fn control_text(&self, node: resincore_dom::NodeId) -> Option<ControlText> {
        let (text, _, kind) = self.control_display(node)?;
        let tree = self.tree.tree();
        let &bi = self.interact.layout.boxes.get(&node)?;
        let f = tree.fragments.get(bi as usize)?;
        let FragmentKind::Box {
            style,
            border_box,
            border,
        } = &f.kind
        else {
            return None;
        };
        let st = tree.style(*style)?;
        let pad = st.padding.map(px_len);
        let x = border_box
            .x
            .saturating_add(border.left)
            .saturating_add(pad[3]);
        let y = border_box
            .y
            .saturating_add(border.top)
            .saturating_add(pad[0]);
        let w = border_box
            .width
            .saturating_sub(border.left + border.right + pad[1] + pad[3])
            .max(0);
        let h = border_box
            .height
            .saturating_sub(border.top + border.bottom + pad[0] + pad[2])
            .max(0);
        let content = resincore_layout::Rect::new(x, y, w, h);
        let shaper = TextShaper::new(&self.fonts);
        let size = st.font.size;
        let primary = shaper.primary_font(&st.font);
        let m = shaper.metrics(primary, size);
        let baseline = y
            .saturating_add((h - (m.ascent + m.descent)) / 2)
            .saturating_add(m.ascent);
        let mut spans = Vec::new();
        shaper.split_fonts(&text, &st.font, &mut spans);
        let mut runs = Vec::new();
        let mut pen = if matches!(kind, Kind::Submit | Kind::Reset | Kind::Button) {
            // Button labels are centred.
            let mut total = 0i64;
            let mut start = 0usize;
            for &(end, font) in &spans {
                let mut r = GlyphRun::default();
                shaper.shape(
                    text.get(start..end as usize).unwrap_or(""),
                    font,
                    size,
                    &mut r,
                );
                total += i64::from(r.width());
                start = end as usize;
            }
            x.saturating_add(((i64::from(w) - total) / 2).max(0) as i32)
        } else {
            x
        };
        let mut start = 0usize;
        let mut st_out = vec![(0u32, pen)];
        for &(end, font) in &spans {
            let piece = text.get(start..end as usize).unwrap_or("");
            let mut r = GlyphRun::default();
            shaper.shape(piece, font, size, &mut r);
            let run_x = pen;
            let mut gx = i64::from(pen);
            for (i, &c) in r.clusters.iter().enumerate() {
                let at = start as u32 + c;
                if st_out.last().is_none_or(|l| l.0 < at) {
                    st_out.push((at, gx as i32));
                }
                gx += i64::from(r.advances.get(i).copied().unwrap_or(0));
            }
            pen = gx.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            runs.push((font, size, r, run_x));
            start = end as usize;
        }
        if st_out.last().is_none_or(|l| (l.0 as usize) < text.len()) {
            st_out.push((text.len() as u32, pen));
        }
        // Keep only grapheme boundaries as caret stops.
        let mut g = Vec::new();
        resincore_text::grapheme_boundaries(&text, &mut g);
        st_out.retain(|s| s.0 == 0 || g.binary_search(&s.0).is_ok());
        Some(ControlText {
            content,
            baseline,
            ascent: m.ascent,
            descent: m.descent,
            color: rgba(st.color),
            runs,
            stops: st_out,
        })
    }

    /// Value offset of the point `x` inside `<input>` control `node` (for clicks).
    pub(crate) fn control_offset_at(&self, node: resincore_dom::NodeId, x: i32) -> Option<u32> {
        let ct = self.control_text(node)?;
        let d = offset_at_x(&ct.stops, x)?;
        let c = self.interact.forms.get(node)?;
        if c.kind == Kind::Password {
            // Displayed bullets map to value graphemes one to one.
            let n = d as usize / '\u{2022}'.len_utf8();
            let mut b = Vec::new();
            resincore_text::grapheme_boundaries(c.edit.value(), &mut b);
            return Some(if n == 0 {
                0
            } else {
                b.get(n - 1).copied().unwrap_or(0)
            });
        }
        Some(d.min(c.edit.value().len() as u32))
    }

    /// Caret rectangle of the focused text control, document space (1/64 px).
    fn caret_rect_doc(&self) -> Option<Rect> {
        let f = self.interact.focus?;
        let c = self.interact.forms.get(f)?;
        if !c.kind.is_text() {
            return None;
        }
        if c.kind == Kind::Textarea {
            // The value is the text child; find the line holding the caret.
            let idx = &self.interact.layout;
            let child = self
                .doc
                .get(f)?
                .children()
                .find(|n| n.kind() == resincore_dom::NodeKind::Text)
                .map(|n| n.id());
            let caret = c.edit.caret;
            if let Some(list) = child.and_then(|t| idx.by_node.get(&t)) {
                let data = child
                    .and_then(|t| self.doc.get(t))
                    .and_then(|n| n.text())
                    .unwrap_or("");
                let mut best = None;
                for &k in list {
                    let Some(t) = idx.text(k) else { continue };
                    if t.start <= caret || best.is_none() {
                        best = Some(t);
                    }
                }
                if let Some(t) = best {
                    let st = stops(self, t, data);
                    let x = x_at_offset(&st, caret).unwrap_or(t.x);
                    return Some(Rect::new(x, t.top, PX, (t.bottom - t.top).max(PX)));
                }
            }
            let &bi = idx.boxes.get(&f)?;
            if let Some(FragmentKind::Box {
                border_box, border, ..
            }) = self.tree.tree().fragments.get(bi as usize).map(|f| &f.kind)
            {
                return Some(Rect::new(
                    border_box.x + border.left + 2 * PX,
                    border_box.y + border.top + 2 * PX,
                    PX,
                    16 * PX,
                ));
            }
            return None;
        }
        let ct = self.control_text(f)?;
        let (_, caret, _) = self.control_display(f)?;
        let x = x_at_offset(&ct.stops, caret as u32).unwrap_or(ct.content.x);
        Some(Rect::new(
            x,
            ct.baseline - ct.ascent,
            PX,
            (ct.ascent + ct.descent).max(PX),
        ))
    }

    /// Caret of the focused control in viewport CSS px (for the IME window).
    pub(crate) fn ime_caret_rect(&self) -> Option<PxRect> {
        let r = self.caret_rect_doc()?;
        let y = r.y / PX - self.interact.scroll_y;
        Some(PxRect::new(
            r.x / PX,
            y,
            1,
            ((r.height + PX - 1) / PX).max(1) as u32,
        ))
    }

    /// Highlight rectangles per text fragment (document space) for the page selection, the
    /// focused textarea's selection and find matches.
    fn highlight_rects(&self) -> HashMap<u32, Vec<(Rect, Rgba)>> {
        let mut out: HashMap<u32, Vec<(Rect, Rgba)>> = HashMap::new();
        let idx = &self.interact.layout;
        // Cluster bounds per node and caret stops per fragment are computed once, and a
        // range only visits the fragments that can overlap it, so many matches in one long
        // text node stay linear.
        let mut bounds: HashMap<resincore_dom::NodeId, Vec<u32>> = HashMap::new();
        let mut stop_cache: HashMap<u32, Vec<(u32, i32)>> = HashMap::new();
        let mut in_order: HashMap<resincore_dom::NodeId, bool> = HashMap::new();
        let mut add = |page: &Page, node: resincore_dom::NodeId, s: u32, e: u32, color: Rgba| {
            let Some(list) = idx.by_node.get(&node) else {
                return;
            };
            let data = page.doc.get(node).and_then(|n| n.text()).unwrap_or("");
            let starts = |k: &u32| idx.text(*k).map_or(0, |t| t.start);
            let sorted = *in_order
                .entry(node)
                .or_insert_with(|| list.windows(2).all(|w| starts(&w[0]) <= starts(&w[1])));
            let (from, to) = if sorted {
                let a = list.partition_point(|k| starts(k) <= s).saturating_sub(1);
                let b = list.partition_point(|k| starts(k) < e);
                (a, b.max(a))
            } else {
                (0, list.len())
            };
            for &k in list.get(from..to).unwrap_or(&[]) {
                let Some(t) = idx.text(k) else { continue };
                let b = bounds.entry(node).or_insert_with(|| cluster_bounds(data));
                let st = stop_cache
                    .entry(k)
                    .or_insert_with(|| stops_with(page, t, data, b));
                let (Some(first), Some(last)) = (st.first(), st.last()) else {
                    continue;
                };
                let (fs, fe) = (first.0, last.0);
                let (a, b) = (s.max(fs), e.min(fe));
                if a >= b {
                    continue;
                }
                let x0 = x_at_offset(st, a).unwrap_or(t.x);
                let x1 = x_at_offset(st, b).unwrap_or(t.x + t.width);
                if x1 <= x0 {
                    continue;
                }
                out.entry(t.frag)
                    .or_default()
                    .push((Rect::new(x0, t.top, x1 - x0, t.bottom - t.top), color));
            }
        };
        // Find matches first, the selection on top.
        let f = &self.interact.find;
        for (i, &(a, b)) in f.matches.iter().enumerate() {
            let color = if Some(i) == f.current {
                FIND_CURRENT
            } else {
                FIND
            };
            if a.0 == b.0 {
                add(self, a.0, a.1, b.1, color);
            } else {
                // A match across text nodes: highlight each part.
                add(self, a.0, a.1, u32::MAX, color);
                add(self, b.0, 0, b.1, color);
            }
        }
        if let Some(range) = self.selection_range() {
            let mut seen = std::collections::HashSet::new();
            for t in &idx.texts {
                if !seen.insert(t.node) {
                    continue;
                }
                let len = self
                    .doc
                    .get(t.node)
                    .and_then(|n| n.text())
                    .map_or(0, str::len) as u32;
                if let Some((s, e)) = self.selected_in_node(range, t.node, len) {
                    add(self, t.node, s, e, SELECTION);
                }
            }
        }
        if let Some(f) = self.interact.focus {
            if let Some(c) = self
                .interact
                .forms
                .get(f)
                .filter(|c| c.kind == Kind::Textarea)
            {
                let (s, e) = c.edit.selection();
                let child = self
                    .doc
                    .get(f)
                    .and_then(|n| {
                        n.children()
                            .find(|n| n.kind() == resincore_dom::NodeKind::Text)
                    })
                    .map(|n| n.id());
                if let (Some(t), true) = (child, e > s) {
                    add(self, t, s as u32, e as u32, SELECTION);
                }
            }
        }
        out
    }

    /// Items drawing the contents of `<input>` control `node`, display-list space.
    fn control_items(
        &self,
        node: resincore_dom::NodeId,
        shift: i32,
        list: &mut DisplayList,
    ) -> Vec<Item> {
        let mut items = Vec::new();
        let Some(c) = self.interact.forms.get(node) else {
            return items;
        };
        let sh = |r: Rect| Rect::new(r.x, r.y.saturating_sub(shift), r.width, r.height);
        if matches!(c.kind, Kind::Checkbox | Kind::Radio) {
            if !c.checked {
                return items;
            }
            let tree = self.tree.tree();
            let Some(&bi) = self.interact.layout.boxes.get(&node) else {
                return items;
            };
            if let Some(FragmentKind::Box { border_box: b, .. }) =
                tree.fragments.get(bi as usize).map(|f| &f.kind)
            {
                let inset = (b.width.min(b.height) / 4).max(PX);
                let r = Rect::new(
                    b.x + inset,
                    b.y + inset,
                    (b.width - 2 * inset).max(0),
                    (b.height - 2 * inset).max(0),
                );
                items.push(Item::FillRect {
                    rect: sh(r),
                    color: CHECK,
                });
            }
            return items;
        }
        let Some(ct) = self.control_text(node) else {
            return items;
        };
        if ct.content.width <= 0 || ct.content.height <= 0 {
            return items;
        }
        let content = Rect::new(
            ct.content.x,
            ct.content.y,
            ct.content.width,
            ct.content.height,
        );
        items.push(Item::PushClip { rect: sh(content) });
        let focused = self.interact.focus == Some(node);
        if focused && c.kind.is_text() {
            let (s, e) = c.edit.selection();
            if e > s && c.edit.composition.is_none() {
                let (ds, de) = if c.kind == Kind::Password {
                    let mut b = Vec::new();
                    resincore_text::grapheme_boundaries(c.edit.value(), &mut b);
                    let n = |o: usize| b.iter().filter(|&&x| (x as usize) <= o).count() * 3;
                    (n(s), n(e))
                } else {
                    (s, e)
                };
                let x0 = x_at_offset(&ct.stops, ds as u32).unwrap_or(ct.content.x);
                let x1 = x_at_offset(&ct.stops, de as u32).unwrap_or(x0);
                if x1 > x0 {
                    items.push(Item::SelectionHighlight {
                        rect: sh(Rect::new(
                            x0,
                            ct.baseline - ct.ascent,
                            x1 - x0,
                            ct.ascent + ct.descent,
                        )),
                        color: SELECTION,
                    });
                }
            }
        }
        for (font, size, run, x0) in &ct.runs {
            let start = list.glyphs.len() as u32;
            let mut pen = i64::from(*x0);
            for (i, &g) in run.glyphs.iter().enumerate() {
                let (dx, dy) = run.offsets.get(i).copied().unwrap_or((0, 0));
                list.glyphs.push(GlyphInstance {
                    glyph: g,
                    x: (pen + i64::from(dx)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                    y: ct.baseline.saturating_sub(shift).saturating_sub(dy),
                });
                pen += i64::from(run.advances.get(i).copied().unwrap_or(0));
            }
            let end = list.glyphs.len() as u32;
            if end > start {
                items.push(Item::Glyphs {
                    font: resincore_paint::FontId(font.0),
                    size_px: *size as f32 / PX as f32,
                    color: ct.color,
                    range: start..end,
                });
            }
        }
        if focused {
            if let Some((p, _)) = &c.edit.composition {
                // Underline the preedit.
                let caret = (c.edit.caret as usize).min(c.edit.value().len());
                let x0 = x_at_offset(&ct.stops, caret as u32).unwrap_or(ct.content.x);
                let x1 = x_at_offset(&ct.stops, (caret + p.len()) as u32).unwrap_or(x0);
                if x1 > x0 && c.kind != Kind::Password {
                    items.push(Item::FillRect {
                        rect: sh(Rect::new(x0, ct.baseline + PX, x1 - x0, PX)),
                        color: ct.color,
                    });
                }
            }
        }
        items.push(Item::PopClip);
        items
    }

    /// Bring control state and the layout index up to date before painting (the paint entry
    /// points call this; [`Page::display_list`] alone cannot, and draws no interaction state
    /// while the index is stale, e.g. right after a resize).
    pub(crate) fn prepare_interaction(&mut self) {
        self.ensure_controls();
        let s = &self.interact;
        let needed = !s.forms.controls.is_empty()
            || s.selection.anchor.is_some()
            || !s.find.matches.is_empty()
            || s.focus.is_some();
        if needed && !self.indexes_fresh() {
            self.refresh_indexes();
        }
    }

    /// Add interaction drawing to `list` (built with scroll shift `shift`, 1/64 px).
    pub(crate) fn decorate_display_list(&self, mut list: DisplayList, shift: i32) -> DisplayList {
        if !self.indexes_fresh() {
            return list;
        }
        let highlights = self.highlight_rects();
        let controls: Vec<resincore_dom::NodeId> = self
            .interact
            .forms
            .controls
            .iter()
            .filter(|c| {
                self.doc
                    .get(c.node)
                    .is_some_and(|n| n.is_html(resincore_common::atoms::INPUT))
                    && !matches!(c.kind, Kind::Hidden | Kind::Unsupported)
            })
            .map(|c| c.node)
            .collect();
        let caret = self.caret_rect_doc();
        if highlights.is_empty() && controls.is_empty() && caret.is_none() {
            return list;
        }
        let tree = self.tree.tree();
        // Key of each text fragment's Glyphs item: its first glyph as paint places it.
        let mut by_key: HashMap<(u16, i32, i32), u32> = HashMap::new();
        for t in &self.interact.layout.texts {
            let Some(FragmentKind::Text { run, origin, .. }) =
                tree.fragments.get(t.frag as usize).map(|f| &f.kind)
            else {
                continue;
            };
            let (Some(&g), (dx, dy)) = (
                run.glyphs.first(),
                run.offsets.first().copied().unwrap_or((0, 0)),
            ) else {
                continue;
            };
            let x = origin.x.saturating_add(dx);
            let y = (i64::from(origin.y) - i64::from(shift) - i64::from(dy))
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            by_key.insert((g, x, y), t.frag);
        }
        let sh = |r: Rect| Rect::new(r.x, r.y.saturating_sub(shift), r.width, r.height);
        // Control contents go right after the control's own box drawing (its background or
        // border item); otherwise before the first text painted after the control.
        let mut after_item: HashMap<usize, Vec<Item>> = HashMap::new();
        let mut before_rank: Vec<(u32, Vec<Item>)> = Vec::new();
        let items_snapshot: Vec<Item> = list.items.clone();
        for node in &controls {
            let mut extra = self.control_items(*node, shift, &mut list);
            if self.interact.focus == Some(*node) {
                if let Some(c) = caret {
                    if let Some(color) = self.control_text(*node).map(|t| t.color) {
                        extra.push(Item::Caret { rect: sh(c), color });
                    }
                }
            }
            if extra.is_empty() {
                continue;
            }
            let Some(&bi) = self.interact.layout.boxes.get(node) else {
                continue;
            };
            let bb = match tree.fragments.get(bi as usize).map(|f| &f.kind) {
                Some(FragmentKind::Box { border_box, .. }) => sh(Rect::new(
                    border_box.x,
                    border_box.y,
                    border_box.width,
                    border_box.height,
                )),
                _ => continue,
            };
            let pos = items_snapshot.iter().rposition(|it| match it {
                Item::FillRect { rect, .. } | Item::Border { rect, .. } => *rect == bb,
                _ => false,
            });
            match pos {
                Some(p) => after_item.entry(p).or_default().extend(extra),
                None => {
                    let rank = self
                        .interact
                        .layout
                        .order
                        .get(bi as usize)
                        .copied()
                        .unwrap_or(0);
                    before_rank.push((rank, extra));
                }
            }
        }
        // The caret of a focused textarea follows its text.
        let textarea_caret = self.interact.focus.and_then(|f| {
            let c = self.interact.forms.get(f)?;
            (c.kind == Kind::Textarea).then_some(f)
        });
        let mut tail: Vec<Item> = Vec::new();
        if let (Some(f), Some(c)) = (textarea_caret, caret) {
            let color = self.styles.get(f).map_or(Rgba::new(0, 0, 0, 255), |s| {
                Rgba::new(s.color.r, s.color.g, s.color.b, s.color.a)
            });
            let item = Item::Caret { rect: sh(c), color };
            let bi = self.interact.layout.boxes.get(&f).copied();
            let rank = bi
                .and_then(|b| self.interact.layout.order.get(b as usize).copied())
                .unwrap_or(u32::MAX);
            before_rank.push((rank.saturating_add(1_000_000), vec![item]));
        }
        before_rank.sort_by_key(|b| b.0);
        let ranks = &self.interact.layout.order;
        let mut out = Vec::with_capacity(items_snapshot.len() + 16);
        let mut pending = before_rank.into_iter().peekable();
        for (i, it) in items_snapshot.into_iter().enumerate() {
            if let Item::Glyphs { range, .. } = &it {
                let key = list
                    .glyphs
                    .get(range.start as usize)
                    .map(|g| (g.glyph, g.x, g.y));
                let frag = key.and_then(|k| by_key.get(&k)).copied();
                if let Some(f) = frag {
                    let rank = ranks.get(f as usize).copied().unwrap_or(0);
                    while pending.peek().is_some_and(|p| p.0 < rank) {
                        if let Some((_, items)) = pending.next() {
                            out.extend(items);
                        }
                    }
                    if let Some(hl) = highlights.get(&f) {
                        for (r, color) in hl {
                            out.push(Item::SelectionHighlight {
                                rect: sh(*r),
                                color: *color,
                            });
                        }
                    }
                }
            }
            out.push(it);
            if let Some(extra) = after_item.remove(&i) {
                out.extend(extra);
            }
        }
        for (_, items) in pending {
            tail.extend(items);
        }
        out.extend(tail);
        list.items = out;
        list
    }
}
