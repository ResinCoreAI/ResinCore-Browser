//! Tables, CSS 2.1 §17 (phase-3 design §6.1, WP-L3).
//!
//! # How a table is laid out
//!
//! `flow::Engine::start_frame` routes every box whose inner display is `table` here
//! ([`layout`]). The frame of the table box becomes the *table wrapper* (CSS 2.1 §17.4): it
//! keeps the table's margins and holds the captions and an inner fragment, the table box
//! proper, which carries the table's border and background.
//!
//! 1. [`model::build`] reads the table's children (fixed depth, no recursion) into a grid,
//!    generating the missing anonymous row groups, rows and cells (§17.2.1).
//! 2. In the collapsing border model [`collapse::resolve`] picks one border per grid edge.
//! 3. [`columns`] computes the column constraints from the cells' intrinsic widths (already
//!    in the intrinsic cache, filled bottom-up by `measure::intrinsic`, which calls
//!    [`content_widths`] for nested tables), the table width and the column widths: automatic
//!    layout, or the fixed layout when `table-layout: fixed` and `width` is not `auto`.
//! 4. The frame switches to `Phase::Table`; [`step`] pushes one frame per cell, caption and
//!    "phantom" (an anonymous box holding only absolutely positioned boxes), each at its
//!    final width, and the flow engine lays their contents out. No recursion: a table inside
//!    a cell is just another frame on the same stack, with its own [`Run`] on
//!    `Engine::tables`.
//! 5. When every cell is done, [`finish`] computes row heights (baseline alignment, row and
//!    cell `height`, `rowspan` and the table's own `height`), aligns cell contents
//!    vertically, builds the row group / row / cell fragments and the collapsed border
//!    segments, places the captions and hands the frame back to `Phase::Finish`.
//!
//! # Painting
//!
//! Row groups and rows get fragments without a style (geometry and hit testing only):
//! browsers paint a row's background behind each of its cells, not in the border spacing, so
//! every cell gets "layer" fragments for the backgrounds of its column group, column, row
//! group and row (in that order) under its own fragment. Collapsed borders are painted by
//! segment fragments that use the style of the box whose border won, with only the winning
//! side set; cells and the table then paint no border of their own.
//!
//! # Known gaps
//!
//! - `visibility: collapse` removes rows and columns from the grid, but cells spanning into a
//!   collapsed track are only clipped, not re-laid out at the smaller size.
//! - `border-style: hidden` is `none` in layout's style, so it does not win conflicts.
//! - Percentage heights inside cells resolve against the cell's own fixed `height`; in a
//!   cell whose height comes from the row they resolve as `auto`.
//! - In the collapsing model, cell backgrounds at the table edge are not inset by the widest
//!   border on that edge of the column or row.
//! - Table-internal boxes outside a table (an orphan `display: table-cell`) are laid out as
//!   blocks: no anonymous table is generated around them. They take the shrink-to-fit width
//!   the anonymous table would have (`flow`, WP-L2b), but get no table layout.
//! - Only `solid` borders are drawn (paint limit), so the `inset`/`outset` borders of the
//!   HTML `border` attribute are not visible.

mod collapse;
mod columns;
mod model;

use resincore_common::atoms;
use resincore_dom::{Namespace, NodeRef};

use crate::boxtree::{NONE, State};
use crate::flow::{Bfc, Engine, Frame, IKind, Phase, Waiting, relative_offset};
use crate::geom::{Edges, MAX_COORD, Margin, add, clamp, sub};
use crate::measure::{clamp_width, content_from_spec, edges, intrinsic};
use crate::style::{
    BorderCollapse, BoxSizing, DisplayInside, EmptyCells, Float, LayoutStyle, Length, Position,
    TableLayout, TextAlign, VerticalAlign, Visibility,
};

use columns::{CellWidths, Col, Spec};
use model::{CellKind, Model};

/// Tables, cells and captions establish block formatting contexts (CSS 2.1 §9.4.1).
pub(crate) fn is_bfc_root(s: &LayoutStyle) -> bool {
    matches!(
        s.display_inside,
        DisplayInside::Table | DisplayInside::TableCell | DisplayInside::TableCaption
    )
}

/// HTML "rules for parsing non-negative integers" (saturating).
fn non_negative(s: &str) -> Option<u32> {
    let t = s.trim_start_matches([' ', '\t', '\n', '\u{c}', '\r']);
    let t = t.strip_prefix('+').unwrap_or(t);
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let mut v: u32 = 0;
    for b in t.bytes().take(digits) {
        v = v.saturating_mul(10).saturating_add(u32::from(b - b'0'));
    }
    Some(v)
}

/// `(colspan, rowspan)` of a `td`/`th` (HTML §4.9.11: colspan 1..=1000, rowspan 0..=65534),
/// `(span, 1)` of a `col`/`colgroup` (1..=1000), `(1, 1)` for anything else.
pub(crate) fn spans(node: NodeRef<'_>) -> (u16, u16) {
    if node.namespace() != Namespace::Html {
        return (1, 1);
    }
    let name = node.name();
    let positive = |a| {
        node.attr(a)
            .and_then(non_negative)
            .filter(|&v| v > 0)
            .unwrap_or(1)
            .min(model::MAX_COLS) as u16
    };
    if name == atoms::TD || name == atoms::TH {
        let rows = node
            .attr(atoms::ROWSPAN)
            .and_then(non_negative)
            .unwrap_or(1)
            .min(model::MAX_ROWSPAN) as u16;
        (positive(atoms::COLSPAN), rows)
    } else if name == atoms::COL || name == atoms::COLGROUP {
        (positive(atoms::SPAN), 1)
    } else {
        (1, 1)
    }
}

/// [`legacy_align`]: no aligning ancestor.
pub(crate) const ALIGN_NONE: u8 = 0;
/// [`legacy_align`]: centred by `<center>` or `align=center|middle`.
pub(crate) const ALIGN_CENTER: u8 = 1;
/// [`legacy_align`]: pushed right by `align=right`.
pub(crate) const ALIGN_RIGHT: u8 = 2;

/// HTML's "align descendants" (HTML rendering §15.3.3) for a `<table>`: the nearest ancestor
/// that is `<center>`, or a `div`, `td`, `th`, `tr` or row group with an `align` attribute,
/// decides. The walk stops at an enclosing `<table>` and after 256 ancestors, and a table
/// with its own `align` attribute is left alone. [`finish`] applies it only while the
/// table's inherited `text-align` agrees, so it is off without presentational hints and CSS
/// can still override it.
pub(crate) fn legacy_align(node: NodeRef<'_>) -> u8 {
    if !node.is_html(atoms::TABLE) || node.attr(atoms::ALIGN).is_some() {
        return ALIGN_NONE;
    }
    let mut cur = node.parent();
    for _ in 0..256 {
        let Some(n) = cur else { break };
        if n.namespace() == Namespace::Html {
            let name = n.name();
            if name == atoms::TABLE {
                break;
            }
            if name == atoms::CENTER {
                return ALIGN_CENTER;
            }
            let aligner = [
                atoms::DIV,
                atoms::TD,
                atoms::TH,
                atoms::TR,
                atoms::THEAD,
                atoms::TBODY,
                atoms::TFOOT,
            ]
            .contains(&name);
            if let Some(a) = n.attr(atoms::ALIGN).filter(|_| aligner) {
                let a = a.trim();
                if a.eq_ignore_ascii_case("center") || a.eq_ignore_ascii_case("middle") {
                    return ALIGN_CENTER;
                }
                if a.eq_ignore_ascii_case("right") {
                    return ALIGN_RIGHT;
                }
                if a.eq_ignore_ascii_case("left") {
                    return ALIGN_NONE;
                }
            }
        }
        cur = n.parent();
    }
    ALIGN_NONE
}

// ------------------------------------------------------------------ preparation

/// Everything that depends on the grid and the styles but not on the available width.
#[derive(Clone, Debug, Default)]
struct Prep {
    model: Model,
    borders: Option<collapse::Borders>,
    hsp: i32,
    vsp: i32,
    /// Layout borders and paddings per cell (zero for anonymous cells).
    cell_border: Vec<Edges>,
    cell_padding: Vec<Edges>,
    widths: Vec<CellWidths>,
    col_specs: Vec<Spec>,
    cols: Vec<Col>,
    table_border: Edges,
    table_padding: Edges,
    fixed: bool,
}

impl Prep {
    fn collapsed(&self) -> bool {
        self.borders.is_some()
    }

    /// Total horizontal spacing of the grid.
    fn h_spacing(&self) -> i32 {
        if self.model.ncols == 0 {
            0
        } else {
            clamp(i64::from(self.hsp) * (i64::from(self.model.ncols) + 1))
        }
    }

    fn layout_pb_h(&self) -> i32 {
        add(
            self.table_border.horizontal(),
            self.table_padding.horizontal(),
        )
    }

    fn layout_pb_v(&self) -> i32 {
        add(self.table_border.vertical(), self.table_padding.vertical())
    }

    /// Column widths together (no spacing): `(min, max)`.
    fn range(&self) -> (i32, i32) {
        if self.fixed {
            let w = columns::fixed(self.model.ncols, &self.col_specs, &self.first_row(), 0);
            let s = clamp(w.iter().map(|&x| i64::from(x)).sum());
            (s, s)
        } else {
            columns::table_range(&self.cols)
        }
    }

    fn first_row(&self) -> Vec<CellWidths> {
        self.model
            .cells
            .iter()
            .zip(&self.widths)
            .filter(|(c, _)| c.row == 0)
            .map(|(_, w)| *w)
            .collect()
    }
}

fn cached(cache: &[Option<(i32, i32)>], bx: u32) -> (i32, i32) {
    cache.get(bx as usize).copied().flatten().unwrap_or((0, 0))
}

fn prepare(st: &State, cache: &mut [Option<(i32, i32)>], table: u32, pad_base: i32) -> Prep {
    let s = *st.style(table);
    let model = model::build(st, table);
    let borders = if s.border_collapse == BorderCollapse::Collapse {
        collapse::resolve(st, &model, table)
    } else {
        None
    };
    let collapsing = s.border_collapse == BorderCollapse::Collapse;
    let (hsp, vsp) = if collapsing {
        (0, 0)
    } else {
        (s.border_spacing[0], s.border_spacing[1])
    };
    let te = edges(&s, pad_base);
    let (table_border, table_padding) = match &borders {
        Some(b) => (outer_borders(b, &s), Edges::ZERO),
        None if collapsing => (Edges::ZERO, Edges::ZERO),
        None => (te.border, te.padding),
    };
    let n = model.cells.len();
    let mut cell_border = Vec::with_capacity(n);
    let mut cell_padding = Vec::with_capacity(n);
    let mut widths = Vec::with_capacity(n);
    for c in &model.cells {
        let cs = *st.style(c.bx);
        let (border, padding, lo, hi, spec) = match c.kind {
            CellKind::Cell => {
                let e = edges(&cs, pad_base);
                let border = match &borders {
                    Some(b) => cell_borders(b, c),
                    None if collapsing => Edges::ZERO,
                    None => e.border,
                };
                let pb = add(e.padding.horizontal(), border.horizontal());
                let (mut lo, mut hi) = cached(cache, c.bx);
                // A length `max-width` caps both contributions, as in browsers (the
                // `max-width: 0` cell idiom).
                if let Length::Px(mw) = cs.max_width {
                    let mw = if cs.box_sizing == BoxSizing::BorderBox {
                        sub(mw, pb)
                    } else {
                        mw
                    }
                    .max(0);
                    lo = lo.min(mw);
                    hi = hi.min(mw);
                }
                let spec = Spec::from_width(cs.width, cs.box_sizing == BoxSizing::BorderBox, pb);
                (border, e.padding, add(lo, pb), add(hi, pb), spec)
            }
            CellKind::Anon => {
                // Blocks stacked in one anonymous cell: the widest of each.
                let (mut lo, mut hi) = (0, 0);
                for b in model::siblings(st, c.bx, c.last) {
                    let (l, h) = crate::measure::outer(st, cache, b);
                    lo = lo.max(l);
                    hi = hi.max(h);
                }
                (Edges::ZERO, Edges::ZERO, lo, hi, Spec::Auto)
            }
            CellKind::Inline => {
                let (lo, hi) = st
                    .bx(c.bx)
                    .and_then(|b| st.ifcs.get(b.ifc as usize))
                    .map_or((0, 0), |ifc| crate::measure::ifc_intrinsic(st, cache, ifc));
                (Edges::ZERO, Edges::ZERO, lo, hi, Spec::Auto)
            }
        };
        cell_border.push(border);
        cell_padding.push(padding);
        widths.push(CellWidths {
            col: c.col,
            span: c.colspan,
            min: lo.max(0),
            max: hi.max(lo).max(0),
            spec,
        });
    }
    let col_specs: Vec<Spec> = model
        .columns
        .iter()
        .map(|col| {
            let w = |bx: u32| st.bx(bx).map(|b| st.style_at(b.style).width);
            let width = match w(col.bx) {
                Some(Length::Auto) | None => w(col.group).unwrap_or(Length::Auto),
                Some(l) => l,
            };
            Spec::from_width(width, true, 0)
        })
        .collect();
    let cols = columns::constraints(model.ncols, &widths, &col_specs, hsp);
    let fixed = s.table_layout == TableLayout::Fixed && !s.width.is_auto();
    Prep {
        model,
        borders,
        hsp,
        vsp,
        cell_border,
        cell_padding,
        widths,
        col_specs,
        cols,
        table_border,
        table_padding,
        fixed,
    }
}

/// The table's layout border in the collapsing model: the outer parts of its edge borders
/// (its own border halves when the grid is empty).
fn outer_borders(b: &collapse::Borders, s: &LayoutStyle) -> Edges {
    if b.nrows == 0 || b.ncols == 0 {
        let w = s.used_border();
        return Edges {
            top: collapse::start(w[0]),
            right: collapse::end(w[1]),
            bottom: collapse::end(w[2]),
            left: collapse::start(w[3]),
        };
    }
    let mut e = Edges::ZERO;
    for r in 0..b.nrows {
        e.left = e.left.max(collapse::start(b.v(r, 0).width));
        e.right = e.right.max(collapse::end(b.v(r, b.ncols).width));
    }
    for c in 0..b.ncols {
        e.top = e.top.max(collapse::start(b.h(0, c).width));
        e.bottom = e.bottom.max(collapse::end(b.h(b.nrows, c).width));
    }
    e
}

/// A cell's layout border in the collapsing model: the largest part of each side's edges.
fn cell_borders(b: &collapse::Borders, c: &model::Cell) -> Edges {
    let mut e = Edges::ZERO;
    let rows = c.row..c.row.saturating_add(c.rowspan).min(b.nrows);
    let cols = c.col..c.col.saturating_add(c.colspan).min(b.ncols);
    for r in rows.clone() {
        e.left = e.left.max(collapse::end(b.v(r, c.col).width));
        e.right = e.right.max(collapse::start(b.v(r, cols.end).width));
    }
    for k in cols {
        e.top = e.top.max(collapse::end(b.h(c.row, k).width));
        e.bottom = e.bottom.max(collapse::start(b.h(rows.end, k).width));
    }
    e
}

/// Content-box `(min-content, max-content)` widths of table box `b` for the intrinsic cache
/// (`measure::compute_content`; every descendant is already cached). `measure::outer` adds
/// the style's padding and border, so the layout's (collapsed borders, no padding) are
/// swapped in here.
pub(crate) fn content_widths(st: &State, cache: &mut [Option<(i32, i32)>], b: u32) -> (i32, i32) {
    let s = *st.style(b);
    let p = prepare(st, cache, b, 0);
    let (cmin, cmax) = p.range();
    let extra = add(p.h_spacing(), p.layout_pb_h());
    let mut min = add(cmin, extra);
    let max = add(cmax, extra);
    for &cap in &p.model.captions {
        min = min.max(crate::measure::outer(st, cache, cap).0);
    }
    let e = edges(&s, 0);
    let style_pb = add(e.padding.horizontal(), e.border.horizontal());
    let min = sub(min, style_pb).max(0);
    (min, sub(max, style_pb).max(min))
}

// ------------------------------------------------------------------ layout

/// A table being laid out (one per table frame on the stack, innermost last).
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// The wrapper fragment (the table frame's).
    frag: u32,
    prep: Prep,
    col_x: Vec<i32>,
    col_w: Vec<i32>,
    /// Columns with `visibility: collapse` (width 0, no spacing).
    col_collapsed: Vec<bool>,
    /// Table border-box width.
    width: i32,
    /// The fragment created for each cell / caption / phantom pushed so far.
    cell_frag: Vec<u32>,
    caption_frag: Vec<u32>,
    phantom_frag: Vec<u32>,
    next: usize,
}

/// Lay out the table in frame `fi` (see the module docs). Always takes the frame over.
pub(crate) fn layout(e: &mut Engine<'_>, fi: usize) -> bool {
    let st = e.st;
    let Some(f) = e.frames.get(fi).cloned() else {
        return false;
    };
    let s = *st.style(f.bx);
    // Fill the intrinsic cache for every descendant (no-op when already cached).
    let _ = intrinsic(st, e.cache, f.bx);
    let prep = prepare(st, e.cache, f.bx, f.cb_w);
    let style_e = edges(&s, f.cb_w);
    let style_pb = add(style_e.padding.horizontal(), style_e.border.horizontal());
    let layout_pb = prep.layout_pb_h();
    let spacing = prep.h_spacing();
    let (cmin, cmax) = prep.range();
    let mut min_bb = add(add(cmin, spacing), layout_pb);
    let max_bb = add(add(cmax, spacing), layout_pb);
    for &cap in &prep.model.captions {
        min_bb = min_bb.max(crate::measure::outer(st, e.cache, cap).0);
    }
    let border_box = s.box_sizing == BoxSizing::BorderBox;
    let to_bb = |v: i32| if border_box { v } else { add(v, layout_pb) };
    // A flex item takes the width flex layout gave it, already clamped (WP-L2).
    let flex_item = crate::flex::is_sized_item(e, f.bx) || crate::grid::is_sized_item(e, f.bx);
    let mut used = match s.width.resolve(f.cb_w) {
        _ if flex_item => add(f.w, style_pb),
        Some(v) => to_bb(v),
        None => {
            let avail = add(f.w, style_pb);
            avail.min(max_bb)
        }
    };
    if let Some(mx) = s.max_width.resolve_opt(Some(f.cb_w)).filter(|_| !flex_item) {
        used = used.min(to_bb(mx));
    }
    if let Some(mn) = s.min_width.resolve_opt(Some(f.cb_w)).filter(|_| !flex_item) {
        used = used.max(to_bb(mn));
    }
    used = used.max(min_bb).clamp(0, MAX_COORD);
    let avail_cols = sub(sub(used, layout_pb), spacing).max(0);
    let col_w = if prep.fixed {
        columns::fixed(
            prep.model.ncols,
            &prep.col_specs,
            &prep.first_row(),
            avail_cols,
        )
    } else {
        columns::distribute(&prep.cols, avail_cols)
    };
    let mut col_w = col_w;
    let cols_sum = clamp(col_w.iter().map(|&x| i64::from(x)).sum());
    used = used.max(add(add(cols_sum, spacing), layout_pb));
    // `visibility: collapse` columns (CSS Tables 3 §3.6): laid out as usual, then removed
    // with their spacing; the table gets narrower by as much.
    let col_collapsed: Vec<bool> = (0..col_w.len())
        .map(|c| {
            prep.model
                .columns
                .get(c)
                .is_some_and(|col| collapsed_part(st, col.bx) || collapsed_part(st, col.group))
        })
        .collect();
    for (w, &gone) in col_w.iter_mut().zip(&col_collapsed) {
        if gone {
            used = sub(used, add(*w, prep.hsp));
            *w = 0;
        }
    }
    used = used.max(layout_pb);
    let mut col_x = Vec::with_capacity(col_w.len());
    let mut x = prep.hsp;
    for (&w, &gone) in col_w.iter().zip(&col_collapsed) {
        col_x.push(x);
        if !gone {
            x = add(add(x, w), prep.hsp);
        }
    }
    let run = Run {
        frag: f.frag,
        prep,
        col_x,
        col_w,
        col_collapsed,
        width: used,
        cell_frag: Vec::new(),
        caption_frag: Vec::new(),
        phantom_frag: Vec::new(),
        next: 0,
    };
    e.tables.push(run);
    if let Some(fr) = e.frames.get_mut(fi) {
        fr.phase = Phase::Table;
    }
    true
}

/// Resume the table in frame `fi`: push the next cell, caption or phantom, or finish.
pub(crate) fn step(e: &mut Engine<'_>, fi: usize) {
    let Some(mut run) = e.tables.pop() else {
        set_phase(e, fi, Phase::Finish);
        return;
    };
    if e.frames.get(fi).is_none_or(|f| f.frag != run.frag) {
        // Not this frame's table (cannot happen with a well-formed stack): leave it alone.
        e.tables.push(run);
        set_phase(e, fi, Phase::Finish);
        return;
    }
    let ncells = run.prep.model.cells.len();
    let ncaps = run.prep.model.captions.len();
    let nph = run.prep.model.phantoms.len();
    let i = run.next;
    if i < ncells {
        let frag = push_cell(e, fi, &run, i);
        run.cell_frag.push(frag);
    } else if i < ncells + ncaps {
        let cap = run.prep.model.captions[i - ncells];
        let frag = push_block(e, fi, cap, run.width, true);
        run.caption_frag.push(frag);
    } else if i < ncells + ncaps + nph {
        let ph = run.prep.model.phantoms[i - ncells - ncaps];
        let w = sub(run.width, run.prep.layout_pb_h()).max(0);
        let frag = push_block(e, fi, ph, w, false);
        run.phantom_frag.push(frag);
    } else {
        finish(e, fi, &run);
        set_phase(e, fi, Phase::Finish);
        return;
    }
    run.next += 1;
    e.tables.push(run);
}

fn set_phase(e: &mut Engine<'_>, fi: usize, phase: Phase) {
    if let Some(f) = e.frames.get_mut(fi) {
        f.phase = phase;
    }
}

/// A frame for box `bx` of content width `w`, laid out independently (its own formatting
/// context, no margin collapsing with the table).
#[allow(clippy::too_many_arguments)]
fn frame(
    bx: u32,
    frag: u32,
    cb_w: i32,
    w: i32,
    margin: Edges,
    border: Edges,
    padding: Edges,
    phase: Phase,
) -> Frame {
    Frame {
        bx,
        frag,
        bfc: 0,
        own_bfc: true,
        bfc_x: 0,
        bfc_y: 0,
        border_top_bfc: -add(border.top, padding.top),
        cb_w,
        cb_h: None,
        w: w.max(0),
        spec_h: None,
        margin,
        border,
        padding,
        cursor: 0,
        pending: Margin::default(),
        has_content: false,
        top_adj: false,
        next_child: NONE,
        next_item: 0,
        phase,
        waiting: Waiting::None,
        first_baseline: None,
        last_baseline: None,
        content_h: 0,
        escaped_bottom: Margin::default(),
        abs_next: 0,
    }
}

fn cell_box_width(run: &Run, col: u32, span: u32) -> i32 {
    let a = (col as usize).min(run.col_w.len());
    let b = (col as usize)
        .saturating_add(span as usize)
        .min(run.col_w.len());
    let w: i64 = run
        .col_w
        .get(a..b)
        .unwrap_or(&[])
        .iter()
        .map(|&x| i64::from(x))
        .sum();
    let visible = (a..b)
        .filter(|&c| !run.col_collapsed.get(c).copied().unwrap_or(false))
        .count();
    let gaps = i64::from(run.prep.hsp) * visible.saturating_sub(1) as i64;
    clamp(w + gaps)
}

/// `visibility: collapse` on a row, row group or column box.
fn collapsed_part(st: &State, bx: u32) -> bool {
    st.bx(bx)
        .is_some_and(|b| st.style_at(b.style).visibility == Visibility::Collapse)
}

/// The columns `col..col + span` of a cell: (all collapsed, some collapsed).
fn collapsed_cols(run: &Run, col: u32, span: u32) -> (bool, bool) {
    let a = (col as usize).min(run.col_collapsed.len());
    let b = (col as usize)
        .saturating_add(span as usize)
        .min(run.col_collapsed.len());
    let flags = run.col_collapsed.get(a..b).unwrap_or(&[]);
    (
        !flags.is_empty() && flags.iter().all(|&g| g),
        flags.iter().any(|&g| g),
    )
}

fn grid_width(run: &Run) -> i32 {
    sub(run.width, run.prep.layout_pb_h()).max(0)
}

/// Content height of a cell whose `height` is a length.
fn fixed_content_height(s: &LayoutStyle, pb_v: i32) -> Option<i32> {
    match s.height {
        Length::Px(v) if s.box_sizing == BoxSizing::BorderBox => Some(sub(v, pb_v).max(0)),
        Length::Px(v) => Some(v.max(0)),
        _ => None,
    }
}

/// Lay out an anonymous cell (`Phase::TableAnon`): the sibling boxes from `next_child`
/// through the one kept in `next_item` as block children of a new formatting context, then
/// its height (contents and floats; no `height` of its own).
pub(crate) fn step_anon(e: &mut Engine<'_>, fi: usize) {
    let st = e.st;
    let Some(f) = e.frames.get(fi) else { return };
    let c = f.next_child;
    if c == NONE {
        let mut h = add(f.cursor, f.pending.resolve());
        if let Some(b) = e.bfcs.get(f.bfc as usize) {
            h = h.max(b.max_bottom);
        }
        let h = h.max(0);
        let (frag, w) = (f.frag, f.w);
        if let Some(fr) = e.frags.get_mut(frag as usize) {
            fr.w = w;
            fr.h = h;
            fr.bottom = h;
        }
        if let Some(f) = e.frames.get_mut(fi) {
            f.content_h = h;
            f.phase = Phase::Done;
        }
        return;
    }
    let last = u32::try_from(f.next_item).unwrap_or(NONE);
    let next = if c == last {
        NONE
    } else {
        st.bx(c).map_or(NONE, |b| b.next_sibling)
    };
    if let Some(f) = e.frames.get_mut(fi) {
        f.next_child = next;
    }
    e.push_flow_child(fi, c);
}

/// Lowest extent of the children of fragment `frag` (relative to its border box).
fn children_bottom(e: &Engine<'_>, frag: u32) -> i32 {
    let mut c = e.frags.get(frag as usize).map_or(NONE, |f| f.first);
    let mut n = 0usize;
    let mut bottom = 0;
    while c != NONE && n <= e.frags.len() {
        let Some(f) = e.frags.get(c as usize) else {
            break;
        };
        bottom = bottom.max(add(f.y, f.bottom.max(f.h)));
        c = f.next;
        n += 1;
    }
    bottom
}

/// Push the frame of cell `i`; returns its fragment.
fn push_cell(e: &mut Engine<'_>, fi: usize, run: &Run, i: usize) -> u32 {
    let st = e.st;
    let Some(&c) = run.prep.model.cells.get(i) else {
        return NONE;
    };
    let Some(b) = st.bx(c.bx) else { return NONE };
    let s = *st.style_at(b.style);
    let w_bb = cell_box_width(run, c.col, c.colspan);
    let gw = grid_width(run);
    let collapsed = run.prep.collapsed();
    let f = match c.kind {
        CellKind::Cell => {
            let border = run.prep.cell_border.get(i).copied().unwrap_or_default();
            let padding = run.prep.cell_padding.get(i).copied().unwrap_or_default();
            let w = sub(sub(w_bb, border.horizontal()), padding.horizontal());
            let frag = e.new_frag(IKind::Box { style: b.style }, b.node);
            if let Some(fr) = e.frags.get_mut(frag as usize) {
                fr.border = if collapsed { Edges::ZERO } else { border };
                fr.clip = s.clips();
                fr.w = w_bb;
            }
            let mut f = frame(
                c.bx,
                frag,
                gw,
                w,
                Edges::ZERO,
                border,
                padding,
                Phase::Start,
            );
            // A fixed `height` makes percentages inside the cell definite (browsers
            // resolve them against it); `finish` measures the content that overflows it.
            f.spec_h = fixed_content_height(&s, add(border.vertical(), padding.vertical()));
            f
        }
        CellKind::Anon => {
            let frag = e.new_frag(IKind::Box { style: 0 }, None);
            let mut f = frame(
                c.bx,
                frag,
                gw,
                w_bb,
                Edges::ZERO,
                Edges::ZERO,
                Edges::ZERO,
                Phase::TableAnon,
            );
            f.bfc = e.bfcs.len() as u32;
            e.bfcs.push(Bfc::default());
            f.next_child = c.bx;
            // `next_item` is unused by block layout; `step_anon` keeps the run's end there.
            f.next_item = c.last as usize;
            f
        }
        CellKind::Inline => {
            let frag = e.new_frag(IKind::Box { style: 0 }, None);
            let mut f = frame(
                c.bx,
                frag,
                gw,
                w_bb,
                Edges::ZERO,
                Edges::ZERO,
                Edges::ZERO,
                Phase::InlinePre,
            );
            f.bfc = e.bfcs.len() as u32;
            e.bfcs.push(Bfc::default());
            f
        }
    };
    let frag = f.frag;
    if let Some(p) = e.frames.get_mut(fi) {
        p.waiting = Waiting::Indep;
    }
    e.frames.push(f);
    frag
}

/// The frame of a block laid out at border-box width `w_bb` minus its margins (or at its own
/// `width`); `fill` = take the whole width when `width` is `auto`.
fn wrapped(e: &mut Engine<'_>, bx: u32, cb_w: i32, w_bb: i32, fill: bool) -> Frame {
    let st = e.st;
    let Some(b) = st.bx(bx) else {
        return frame(
            bx,
            NONE,
            cb_w,
            0,
            Edges::ZERO,
            Edges::ZERO,
            Edges::ZERO,
            Phase::Done,
        );
    };
    let s = *st.style_at(b.style);
    let mut ed = edges(&s, cb_w);
    let pb = add(ed.padding.horizontal(), ed.border.horizontal());
    let w = match s.width.resolve(cb_w) {
        Some(v) => content_from_spec(&s, v, pb),
        None if fill => sub(sub(w_bb, ed.margin.horizontal()), pb).max(0),
        None => sub(sub(w_bb, ed.margin.horizontal()), pb).max(0),
    };
    let w = clamp_width(&s, w, Some(cb_w), pb);
    // Auto margins center a narrower box.
    let free = sub(w_bb, add(add(w, pb), ed.margin.horizontal()));
    if free > 0 {
        match (ed.auto_left, ed.auto_right) {
            (true, true) => ed.margin.left = add(ed.margin.left, free / 2),
            (true, false) => ed.margin.left = add(ed.margin.left, free),
            _ => {}
        }
    }
    let frag = e.new_frag(IKind::Box { style: b.style }, b.node);
    if let Some(fr) = e.frags.get_mut(frag as usize) {
        fr.border = ed.border;
        fr.clip = s.clips();
        fr.w = add(w, pb);
    }
    let mut f = frame(
        bx,
        frag,
        cb_w,
        w,
        ed.margin,
        ed.border,
        ed.padding,
        Phase::Start,
    );
    let pb_v = add(ed.padding.vertical(), ed.border.vertical());
    f.spec_h =
        fixed_content_height(&s, pb_v).map(|h| crate::measure::clamp_height(&s, h, None, pb_v));
    f
}

/// Push the frame of a caption (`caption`) or phantom box `bx`; returns its fragment.
fn push_block(e: &mut Engine<'_>, fi: usize, bx: u32, w_bb: i32, caption: bool) -> u32 {
    let f = wrapped(e, bx, w_bb, w_bb, caption);
    let frag = f.frag;
    if frag == NONE {
        return NONE;
    }
    if let Some(p) = e.frames.get_mut(fi) {
        p.waiting = Waiting::Indep;
    }
    e.frames.push(f);
    frag
}

// ------------------------------------------------------------------ finishing

/// Result of one laid-out cell.
#[derive(Clone, Copy, Default)]
struct Done {
    frag: u32,
    /// Natural margin-box height.
    h: i32,
    /// Baseline from the border-box top (`None`: an empty cell, not aligned).
    baseline: Option<i32>,
    /// Height it needs in the row (natural or its own `height`).
    need: i32,
}

fn baseline_aligned(va: VerticalAlign) -> bool {
    !matches!(
        va,
        VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
    )
}

fn cell_va(st: &State, c: &model::Cell) -> VerticalAlign {
    match c.kind {
        CellKind::Cell => st.style(c.bx).vertical_align,
        _ => VerticalAlign::Baseline,
    }
}

fn is_empty_cell(st: &State, bx: u32) -> bool {
    st.bx(bx).is_some_and(|b| b.first_child == NONE) && !model::has_inline_content(st, bx)
}

/// Shift every child fragment of `frag` down by `dy`.
fn shift_children(e: &mut Engine<'_>, frag: u32, dy: i32) {
    if dy == 0 {
        return;
    }
    let mut c = e.frags.get(frag as usize).map_or(NONE, |f| f.first);
    let mut n = 0usize;
    let limit = e.frags.len();
    while c != NONE && n <= limit {
        let Some(f) = e.frags.get_mut(c as usize) else {
            break;
        };
        f.y = add(f.y, dy);
        c = f.next;
        n += 1;
    }
}

fn new_box_frag(
    e: &mut Engine<'_>,
    style: u32,
    node_bx: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> u32 {
    let node = e.st.bx(node_bx).and_then(|b| b.node);
    let frag = e.new_frag(IKind::Box { style }, node);
    if let Some(f) = e.frags.get_mut(frag as usize) {
        f.x = x;
        f.y = y;
        f.w = w.max(0);
        f.h = h.max(0);
        f.bottom = h.max(0);
    }
    frag
}

fn set_rect(e: &mut Engine<'_>, frag: u32, x: i32, y: i32, w: i32, h: i32) {
    if let Some(f) = e.frags.get_mut(frag as usize) {
        f.x = x;
        f.y = y;
        f.w = w.max(0);
        f.h = h.max(0);
        f.bottom = f.bottom.max(h.max(0));
    }
}

/// Style index and relative offset of a table part (row group or row), `None` if anonymous.
fn part_rel(st: &State, bx: u32, cb_w: i32) -> (i32, i32) {
    let Some(b) = st.bx(bx) else { return (0, 0) };
    let s = st.style_at(b.style);
    if s.position == Position::Relative {
        relative_offset(s, cb_w, None)
    } else {
        (0, 0)
    }
}

/// A background layer of box `bx` under a cell, when it has a visible background.
fn layer(e: &mut Engine<'_>, bx: u32, parent: u32, rect: (i32, i32, i32, i32)) {
    let st = e.st;
    let Some(b) = st.bx(bx) else { return };
    let s = st.style_at(b.style);
    if s.background_color.a == 0 || s.visibility != Visibility::Visible {
        return;
    }
    let frag = e.new_frag(IKind::Box { style: b.style }, None);
    if let Some(f) = e.frags.get_mut(frag as usize) {
        f.x = rect.0;
        f.y = rect.1;
        f.w = rect.2.max(0);
        f.h = rect.3.max(0);
        f.bottom = rect.3.max(0);
        f.border = Edges::ZERO;
    }
    e.attach(parent, frag);
}

fn finish(e: &mut Engine<'_>, fi: usize, run: &Run) {
    let st = e.st;
    let Some(f) = e.frames.get(fi).cloned() else {
        return;
    };
    let s = *st.style(f.bx);
    let p = &run.prep;
    let m = &p.model;
    let nrows = m.rows.len();
    let vsp = p.vsp;

    // Cell results.
    let mut done: Vec<Done> = Vec::with_capacity(m.cells.len());
    for (i, c) in m.cells.iter().enumerate() {
        let frag = run.cell_frag.get(i).copied().unwrap_or(NONE);
        let ind = e.indep.get(c.bx as usize).copied().unwrap_or_default();
        let ok = frag != NONE && ind.frag == frag;
        let border = p.cell_border.get(i).copied().unwrap_or_default();
        let padding = p.cell_padding.get(i).copied().unwrap_or_default();
        let has_children = e.frags.get(frag as usize).is_some_and(|f| f.first != NONE);
        let mut h = if ok { ind.h } else { 0 };
        if ok && c.kind == CellKind::Cell {
            let pb_v = add(border.vertical(), padding.vertical());
            if fixed_content_height(st.style(c.bx), pb_v).is_some() {
                // Laid out at its own height: the natural height is where the content ends.
                let content = sub(children_bottom(e, frag), add(border.top, padding.top));
                h = add(content.max(0), pb_v);
            }
        }
        // Baseline: the first line box; else the bottom of the content box; a cell with
        // no content at all takes no part in baseline alignment (as in browsers).
        let baseline = match (ok, ind.first_baseline) {
            (true, Some(b)) => Some(b),
            _ if has_children => Some(sub(sub(h, border.bottom), padding.bottom).max(0)),
            _ => None,
        };
        let spec = match c.kind {
            CellKind::Cell => {
                let cs = st.style(c.bx);
                let pb_v = add(border.vertical(), padding.vertical());
                match cs.height {
                    Length::Px(v) if cs.box_sizing == BoxSizing::BorderBox => v.max(pb_v),
                    Length::Px(v) => add(v.max(0), pb_v),
                    _ => 0,
                }
            }
            _ => 0,
        };
        done.push(Done {
            frag,
            h,
            baseline,
            need: h.max(spec),
        });
    }

    // Row heights: own `height`, then single-row cells with baseline alignment.
    let mut row_h: Vec<i32> = m
        .rows
        .iter()
        .map(|r| match st.bx(r.bx).map(|b| st.style_at(b.style).height) {
            Some(Length::Px(v)) => v.max(0),
            _ => 0,
        })
        .collect();
    let mut row_base: Vec<Option<i32>> = vec![None; nrows];
    for (c, d) in m.cells.iter().zip(&done) {
        if let (1, true, Some(b)) = (c.rowspan, baseline_aligned(cell_va(st, c)), d.baseline) {
            if let Some(rb) = row_base.get_mut(c.row as usize) {
                *rb = Some(rb.map_or(b, |v| v.max(b)));
            }
        }
    }
    for (c, d) in m.cells.iter().zip(&done) {
        if c.rowspan != 1 {
            continue;
        }
        let r = c.row as usize;
        let need = match (
            baseline_aligned(cell_va(st, c)),
            row_base.get(r).copied().flatten(),
            d.baseline,
        ) {
            (true, Some(rb), Some(b)) => add(sub(rb, b), d.need),
            _ => d.need,
        };
        if let Some(h) = row_h.get_mut(r) {
            *h = (*h).max(need);
        }
    }
    // Cells spanning rows: extra height goes to the spanned rows in proportion to them.
    let mut spanning: Vec<usize> = (0..m.cells.len())
        .filter(|&i| m.cells[i].rowspan > 1)
        .collect();
    spanning.sort_by_key(|&i| m.cells[i].rowspan);
    for i in spanning {
        let c = m.cells[i];
        let a = (c.row as usize).min(nrows);
        let b = (c.row as usize + c.rowspan as usize).min(nrows);
        let Some(rows) = row_h.get_mut(a..b) else {
            continue;
        };
        let have: i64 = rows.iter().map(|&h| i64::from(h)).sum::<i64>()
            + i64::from(vsp) * (b - a).saturating_sub(1) as i64;
        let need = i64::from(done[i].need);
        if need > have {
            let weights: Vec<i64> = rows.iter().map(|&h| i64::from(h)).collect();
            for (h, d) in rows.iter_mut().zip(columns::spread(need - have, &weights)) {
                *h = clamp(i64::from(*h) + d);
            }
        }
    }
    // The table's own height (a minimum): extra height goes to the rows.
    let row_sum = |row_h: &[i32]| -> i32 {
        if row_h.is_empty() {
            0
        } else {
            clamp(
                row_h.iter().map(|&h| i64::from(h)).sum::<i64>()
                    + i64::from(vsp) * (row_h.len() as i64 + 1),
            )
        }
    };
    let mut grid_h = row_sum(&row_h);
    let pb_v = p.layout_pb_v();
    let to_content = |v: i32| {
        if s.box_sizing == BoxSizing::BorderBox {
            sub(v, pb_v).max(0)
        } else {
            v.max(0)
        }
    };
    // A flex item laid out at a definite height (flexed or stretched) takes it (WP-L2). The
    // flex item is the table wrapper box: its captions take their part of that height.
    let captions_h = m
        .captions
        .iter()
        .zip(&run.caption_frag)
        .map(|(&bx, &frag)| match e.indep.get(bx as usize) {
            Some(ind) if ind.frag == frag && frag != NONE => ind.h,
            _ => 0,
        })
        .fold(0, add);
    // A height that is the table's own `height` or `flex-basis` (flex took it as the item's
    // size unchanged) is the table box's alone.
    let own_h = s.height.resolve_opt(f.cb_h).map(to_content);
    let basis_h = match s.flex_basis {
        crate::style::FlexBasis::Length(l) => l.resolve_opt(f.cb_h).map(to_content),
        _ => None,
    };
    let flex_h = f
        .spec_h
        .filter(|_| crate::flex::is_sized_item(e, f.bx))
        .map(|h| {
            if Some(h) == own_h || Some(h) == basis_h {
                h
            } else {
                sub(h, captions_h).max(0)
            }
        });
    let spec_h = match flex_h {
        Some(h) => h,
        None => s
            .height
            .resolve_opt(f.cb_h)
            .map(to_content)
            .unwrap_or(0)
            .max(s.min_height.resolve_opt(f.cb_h).map_or(0, to_content)),
    };
    if spec_h > grid_h {
        if nrows > 0 {
            let weights: Vec<i64> = row_h.iter().map(|&h| i64::from(h)).collect();
            for (h, d) in row_h
                .iter_mut()
                .zip(columns::spread(i64::from(spec_h - grid_h), &weights))
            {
                *h = clamp(i64::from(*h) + d);
            }
        }
        grid_h = spec_h;
    }
    // `visibility: collapse` rows (CSS Tables 3 §3.6): sized as usual, then removed with
    // their spacing; the table gets shorter by as much. A collapsed row sits at the bottom
    // of the row above it, so cells spanning into it end there.
    let row_collapsed: Vec<bool> = m
        .rows
        .iter()
        .map(|r| {
            collapsed_part(st, r.bx)
                || m.groups
                    .get(r.group as usize)
                    .is_some_and(|g| collapsed_part(st, g.bx))
        })
        .collect();
    for (h, &gone) in row_h.iter_mut().zip(&row_collapsed) {
        if gone {
            grid_h = sub(grid_h, add(*h, vsp)).max(0);
            *h = 0;
        }
    }
    let mut row_y = Vec::with_capacity(nrows);
    let mut y = vsp;
    let mut last_bottom = vsp;
    for (&h, &gone) in row_h.iter().zip(&row_collapsed) {
        if gone {
            row_y.push(last_bottom);
        } else {
            row_y.push(y);
            last_bottom = add(y, h);
            y = add(last_bottom, vsp);
        }
    }

    // The table box proper.
    let width = run.width;
    let table_h = add(grid_h, pb_v);
    let inner = new_box_frag(
        e,
        st.bx(f.bx).map_or(0, |b| b.style),
        f.bx,
        0,
        0,
        width,
        table_h,
    );
    if let Some(fr) = e.frags.get_mut(inner as usize) {
        fr.border = if p.collapsed() {
            Edges::ZERO
        } else {
            p.table_border
        };
    }
    let bl = add(p.table_border.left, p.table_padding.left);
    let bt = add(p.table_border.top, p.table_padding.top);
    let ncols = run.col_w.len();
    let x0 = run.col_x.first().copied().unwrap_or(0);
    let x1 = match (run.col_x.last(), run.col_w.last()) {
        (Some(&x), Some(&w)) => add(x, w),
        _ => x0,
    };
    let grid_w = grid_width(run);
    let row_bottom = |r: usize| -> i32 {
        add(
            row_y.get(r).copied().unwrap_or(0),
            row_h.get(r).copied().unwrap_or(0),
        )
    };
    let hide_empty = s.empty_cells == EmptyCells::Hide && !p.collapsed();
    let mut prev_bottom = vsp;
    // Positioned rows and row groups with absolutely positioned descendants: (box, fragment,
    // width, height).
    let mut abs_parts: Vec<(u32, u32, i32, i32)> = Vec::new();
    for g in &m.groups {
        let (gy0, gy1) = if g.end_row > g.first_row {
            (
                row_y.get(g.first_row as usize).copied().unwrap_or(0),
                row_bottom(g.end_row as usize - 1),
            )
        } else {
            (prev_bottom, prev_bottom)
        };
        prev_bottom = gy1;
        let gf = new_box_frag(
            e,
            0,
            g.bx,
            add(bl, x0),
            add(bt, gy0),
            sub(x1, x0),
            sub(gy1, gy0),
        );
        let rel = part_rel(st, g.bx, grid_w);
        if let Some(fr) = e.frags.get_mut(gf as usize) {
            fr.rel = rel;
        }
        e.attach(inner, gf);
        if e.abs_by_cb.contains_key(&g.bx) {
            abs_parts.push((g.bx, gf, sub(x1, x0), sub(gy1, gy0)));
        }
        for r in g.first_row..g.end_row {
            let Some(row) = m.rows.get(r as usize) else {
                continue;
            };
            let ry = row_y.get(r as usize).copied().unwrap_or(0);
            let rh = row_h.get(r as usize).copied().unwrap_or(0);
            let rf = new_box_frag(e, 0, row.bx, 0, sub(ry, gy0), sub(x1, x0), rh);
            let rel = part_rel(st, row.bx, grid_w);
            if let Some(fr) = e.frags.get_mut(rf as usize) {
                fr.rel = rel;
            }
            e.attach(gf, rf);
            if e.abs_by_cb.contains_key(&row.bx) {
                abs_parts.push((row.bx, rf, sub(x1, x0), rh));
            }
            for ci in row.first_cell..row.end_cell {
                let ci = ci as usize;
                let (Some(c), Some(d)) = (m.cells.get(ci), done.get(ci).copied()) else {
                    continue;
                };
                if d.frag == NONE {
                    continue;
                }
                // Cells in collapsed columns are not rendered; cells spanning into a
                // collapsed column or row are clipped to what is left of them.
                let (all_cols, some_cols) = collapsed_cols(run, c.col, c.colspan);
                if all_cols {
                    continue;
                }
                let end_row = (c.row as usize)
                    .saturating_add(c.rowspan as usize)
                    .min(nrows);
                let some_rows = row_collapsed
                    .get((c.row as usize + 1).min(end_row)..end_row)
                    .is_some_and(|rs| rs.iter().any(|&g| g));
                if some_cols || some_rows {
                    if let Some(fr) = e.frags.get_mut(d.frag as usize) {
                        fr.clip = true;
                    }
                }
                let cx = sub(run.col_x.get(c.col as usize).copied().unwrap_or(0), x0);
                let w_bb = cell_box_width(run, c.col, c.colspan);
                let last = (c.row as usize + c.rowspan as usize).min(nrows).max(1) - 1;
                let cell_h = sub(row_bottom(last), ry).max(0);
                let empty = c.kind == CellKind::Cell && hide_empty && is_empty_cell(st, c.bx);
                if !empty {
                    let col = m.columns.get(c.col as usize).copied();
                    let rect = (cx, 0, w_bb, cell_h);
                    if let Some(col) = col {
                        layer(e, col.group, rf, rect);
                        layer(e, col.bx, rf, rect);
                    }
                    layer(e, g.bx, rf, rect);
                    layer(e, row.bx, rf, rect);
                }
                let va = cell_va(st, c);
                let dy = match va {
                    VerticalAlign::Top => 0,
                    VerticalAlign::Middle => sub(cell_h, d.h) / 2,
                    VerticalAlign::Bottom => sub(cell_h, d.h),
                    _ => match (row_base.get(c.row as usize).copied().flatten(), d.baseline) {
                        (Some(rb), Some(b)) if c.rowspan == 1 => sub(rb, b),
                        _ => 0,
                    },
                }
                .max(0);
                set_rect(e, d.frag, cx, 0, w_bb, cell_h);
                shift_children(e, d.frag, dy);
                if c.kind != CellKind::Cell {
                    if let Some(fr) = e.frags.get_mut(d.frag as usize) {
                        fr.rel = (0, 0);
                    }
                }
                if empty {
                    if let Some(fr) = e.frags.get_mut(d.frag as usize) {
                        fr.kind = IKind::Box { style: 0 };
                    }
                }
                e.attach(rf, d.frag);
            }
        }
    }
    let _ = ncols;
    // Phantoms sit at the grid's origin.
    for &pf in &run.phantom_frag {
        if let Some(fr) = e.frags.get_mut(pf as usize) {
            fr.x = add(fr.x, bl);
            fr.y = add(fr.y, bt);
        }
        e.attach(inner, pf);
    }
    if let Some(b) = &p.borders {
        let line_x: Vec<i32> = (0..=ncols)
            .map(|c| {
                if c < ncols {
                    add(bl, run.col_x[c])
                } else {
                    add(bl, x1)
                }
            })
            .collect();
        let line_y: Vec<i32> = (0..=nrows)
            .map(|r| {
                if r < nrows {
                    add(bt, row_y[r])
                } else {
                    add(bt, row_bottom(nrows.saturating_sub(1)))
                }
            })
            .collect();
        segments(e, inner, b, &line_x, &line_y, width);
    }

    // Captions around the table box: the frame becomes the wrapper.
    let cap_h = |e: &Engine<'_>, i: usize| -> (u32, i32, Edges) {
        let bx = m.captions.get(i).copied().unwrap_or(NONE);
        let frag = run.caption_frag.get(i).copied().unwrap_or(NONE);
        match e.indep.get(bx as usize) {
            Some(ind) if ind.frag == frag && frag != NONE => (frag, ind.h, ind.margin),
            _ => (NONE, 0, Edges::ZERO),
        }
    };
    let bottom_side = |i: usize| {
        m.captions
            .get(i)
            .is_some_and(|&c| st.style(c).caption_side == crate::style::CaptionSide::Bottom)
    };
    let mut cursor = 0;
    for i in 0..m.captions.len() {
        if bottom_side(i) {
            continue;
        }
        let (frag, h, margin) = cap_h(e, i);
        if frag == NONE {
            continue;
        }
        if let Some(fr) = e.frags.get_mut(frag as usize) {
            fr.x = margin.left;
            fr.y = add(cursor, margin.top);
        }
        e.attach(f.frag, frag);
        cursor = add(cursor, h);
    }
    let table_y = cursor;
    if let Some(fr) = e.frags.get_mut(inner as usize) {
        fr.y = table_y;
    }
    e.attach(f.frag, inner);
    cursor = add(cursor, table_h);
    for i in 0..m.captions.len() {
        if !bottom_side(i) {
            continue;
        }
        let (frag, h, margin) = cap_h(e, i);
        if frag == NONE {
            continue;
        }
        if let Some(fr) = e.frags.get_mut(frag as usize) {
            fr.x = margin.left;
            fr.y = add(cursor, margin.top);
        }
        e.attach(f.frag, frag);
        cursor = add(cursor, h);
    }
    let total_h = cursor;

    // Re-center a block-level table whose width changed (auto margins).
    let in_flow = fi
        .checked_sub(1)
        .and_then(|pi| e.frames.get(pi))
        .is_some_and(|pf| matches!(pf.waiting, Waiting::Block { .. }));
    let style_e = edges(&s, f.cb_w);
    let old_bb = add(
        f.w,
        add(style_e.padding.horizontal(), style_e.border.horizontal()),
    );
    let mut margin = f.margin;
    if in_flow {
        let total = add(add(f.margin.left, old_bb), f.margin.right);
        let free = sub(total, width);
        // HTML legacy alignment (`<center>`, `align`) of an over-constrained table.
        let legacy = match st.bx(f.bx).map_or(ALIGN_NONE, |b| b.legacy_align) {
            ALIGN_CENTER if s.text_align == TextAlign::Center => ALIGN_CENTER,
            ALIGN_RIGHT if s.text_align == TextAlign::Right => ALIGN_RIGHT,
            _ => ALIGN_NONE,
        };
        let legacy = if s.float == Float::None {
            legacy
        } else {
            ALIGN_NONE
        };
        let spare = sub(sub(free, f.margin.left), style_e.margin.right).max(0);
        margin.left = match (style_e.auto_left, style_e.auto_right) {
            (true, true) => (free / 2).max(0),
            (true, false) => sub(free, style_e.margin.right).max(0),
            (false, false) if legacy == ALIGN_CENTER => add(f.margin.left, spare / 2),
            (false, false) if legacy == ALIGN_RIGHT => add(f.margin.left, spare),
            _ => f.margin.left,
        };
        margin.right = sub(free, margin.left);
    }
    let dx = sub(margin.left, f.margin.left);
    if let Some(fr) = e.frags.get_mut(f.frag as usize) {
        fr.x = add(fr.x, dx);
        fr.border = Edges::ZERO;
        fr.kind = IKind::Box { style: 0 };
    }
    let first_baseline = row_y.first().map(|&ry| {
        let rb = row_base
            .first()
            .copied()
            .flatten()
            .unwrap_or_else(|| row_h.first().copied().unwrap_or(0));
        add(add(add(table_y, bt), ry), rb)
    });
    if let Some(fr) = e.frames.get_mut(fi) {
        fr.margin = margin;
        fr.w = width;
        fr.border = Edges::ZERO;
        fr.padding = Edges::ZERO;
        fr.spec_h = Some(total_h);
        fr.cursor = total_h;
        fr.pending = Margin::default();
        fr.first_baseline = first_baseline;
        fr.last_baseline = first_baseline;
    }
    // A positioned row or row group is the containing block of the absolutely positioned
    // boxes inside its cells but has no frame of its own: give it one that only runs
    // `Phase::Abs` over its padding box (the row's rectangle), above the table's frame.
    for (bx, frag, w, h) in abs_parts {
        let mut pf = frame(
            bx,
            frag,
            w,
            w,
            Edges::ZERO,
            Edges::ZERO,
            Edges::ZERO,
            Phase::Abs,
        );
        pf.own_bfc = false;
        pf.content_h = h.max(0);
        e.frames.push(pf);
    }
}

/// Collapsed border segments over the table box `inner` (verticals first, then horizontals
/// on top; runs of equal neighbouring segments are merged).
#[allow(clippy::needless_range_loop)]
fn segments(
    e: &mut Engine<'_>,
    inner: u32,
    b: &collapse::Borders,
    line_x: &[i32],
    line_y: &[i32],
    width: i32,
) {
    let nrows = b.nrows as usize;
    let ncols = b.ncols as usize;
    let key = |x: &collapse::Edge| (x.style, x.side, x.width);
    for c in 0..=ncols {
        let mut r = 0;
        while r < nrows {
            let edge = b.v(r as u32, c as u32);
            if edge.width == 0 || !edge.solid {
                r += 1;
                continue;
            }
            let mut end = r + 1;
            while end < nrows && key(&b.v(end as u32, c as u32)) == key(&edge) {
                end += 1;
            }
            let x = sub(line_x[c], collapse::start(edge.width));
            let y0 = line_y[r];
            let y1 = line_y[end];
            segment(e, inner, &edge, (x, y0, edge.width, sub(y1, y0)));
            r = end;
        }
    }
    for r in 0..=nrows {
        let mut c = 0;
        while c < ncols {
            let edge = b.h(r as u32, c as u32);
            if edge.width == 0 || !edge.solid {
                c += 1;
                continue;
            }
            let mut end = c + 1;
            while end < ncols && key(&b.h(r as u32, end as u32)) == key(&edge) {
                end += 1;
            }
            let x0 = if c == 0 { 0 } else { line_x[c] };
            let x1 = if end == ncols { width } else { line_x[end] };
            let y = sub(line_y[r], collapse::start(edge.width));
            segment(e, inner, &edge, (x0, y, sub(x1, x0), edge.width));
            c = end;
        }
    }
}

fn segment(e: &mut Engine<'_>, inner: u32, edge: &collapse::Edge, rect: (i32, i32, i32, i32)) {
    let frag = e.new_frag(IKind::Box { style: edge.style }, None);
    if let Some(f) = e.frags.get_mut(frag as usize) {
        f.x = rect.0;
        f.y = rect.1;
        f.w = rect.2.max(0);
        f.h = rect.3.max(0);
        f.bottom = f.h;
        f.border = match edge.side {
            0 => Edges {
                top: f.h,
                ..Edges::ZERO
            },
            1 => Edges {
                right: f.w,
                ..Edges::ZERO
            },
            2 => Edges {
                bottom: f.h,
                ..Edges::ZERO
            },
            _ => Edges {
                left: f.w,
                ..Edges::ZERO
            },
        };
    }
    e.attach(inner, frag);
}
