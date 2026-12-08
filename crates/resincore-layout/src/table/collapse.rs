//! The collapsing border model (CSS 2.1 §17.6.2): one border per grid edge, chosen among the
//! borders of the cells, rows, row groups, columns, column groups and the table that meet
//! there (§17.6.2.1).
//!
//! Ranking: a `hidden` border wins over everything and leaves the edge without a border;
//! otherwise wider wins (a `none` border has width 0); then `solid` over the other drawn
//! styles over `none`; then cell over row over row group over column over column group over
//! table; then the one further left / further up.
//!
//! Each edge of width `w` is split at a whole pixel: `start(w)` lies before the grid line
//! (left of a vertical line, above a horizontal one) and `w - start(w)` after it. A cell's
//! layout border on a side is the largest part it gets along that side; the table's layout
//! border is the outer parts, so the whole collapsed border lies inside the table box.

use crate::boxtree::{NONE, State};
use crate::geom::PX;
use crate::style::BorderStyle;

use super::model::Model;

/// Most grid slots (rows × columns) a collapsed table resolves; larger tables use the
/// separated model with zero spacing.
pub(crate) const MAX_SLOTS: u64 = 1 << 20;

/// The winning border of one edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Edge {
    pub width: i32,
    /// Style index of the box whose border won ([`NONE`] when no border).
    pub style: u32,
    /// Side of that box's border (0 top, 1 right, 2 bottom, 3 left).
    pub side: u8,
    /// Drawn as solid.
    pub solid: bool,
    rank: u8,
    prio: u8,
}

const NO_EDGE: Edge = Edge {
    width: 0,
    style: NONE,
    side: 0,
    solid: false,
    rank: 0,
    prio: 0,
};

/// Part of an edge of width `w` before its grid line.
pub(crate) fn start(w: i32) -> i32 {
    (w / PX / 2) * PX
}

/// Part of an edge of width `w` after its grid line.
pub(crate) fn end(w: i32) -> i32 {
    w - start(w)
}

/// Resolved edges of a grid.
#[derive(Clone, Debug, Default)]
pub(crate) struct Borders {
    pub nrows: u32,
    pub ncols: u32,
    /// Vertical edges: row `r`, line `c` at `r * (ncols + 1) + c`.
    pub vertical: Vec<Edge>,
    /// Horizontal edges: line `r`, column `c` at `r * ncols + c`.
    pub horizontal: Vec<Edge>,
}

impl Borders {
    pub(crate) fn v(&self, r: u32, c: u32) -> Edge {
        if r >= self.nrows || c > self.ncols {
            return NO_EDGE;
        }
        let i = r as usize * (self.ncols as usize + 1) + c as usize;
        self.vertical.get(i).copied().unwrap_or(NO_EDGE)
    }

    pub(crate) fn h(&self, r: u32, c: u32) -> Edge {
        if r > self.nrows || c >= self.ncols {
            return NO_EDGE;
        }
        let i = r as usize * self.ncols as usize + c as usize;
        self.horizontal.get(i).copied().unwrap_or(NO_EDGE)
    }
}

const P_TABLE: u8 = 0;
const P_COLGROUP: u8 = 1;
const P_COL: u8 = 2;
const P_GROUP: u8 = 3;
const P_ROW: u8 = 4;
const P_CELL: u8 = 5;

fn candidate(st: &State, bx: u32, side: u8, prio: u8) -> Edge {
    let Some(b) = st.bx(bx) else { return NO_EDGE };
    let s = st.style_at(b.style);
    let i = side as usize & 3;
    let style = s.border_style[i];
    let width = s.used_border()[i];
    let rank = match style {
        BorderStyle::None | BorderStyle::Hidden => 0,
        BorderStyle::Other => 1,
        BorderStyle::Solid => 2,
    };
    if rank == 0 || width == 0 {
        return Edge { prio, ..NO_EDGE };
    }
    Edge {
        width,
        style: b.style,
        side,
        solid: style == BorderStyle::Solid,
        rank,
        prio,
    }
}

/// `true` when `a` beats the current winner `b` (ties keep `b`, which came first: the one
/// further left / up).
fn beats(a: &Edge, b: &Edge) -> bool {
    (a.width, a.rank, a.prio) > (b.width, b.rank, b.prio)
}

struct Pick<'a> {
    st: &'a State,
    best: Edge,
    /// A `hidden` border was offered: the edge has no border.
    hidden: bool,
}

impl<'a> Pick<'a> {
    fn new(st: &'a State) -> Self {
        Pick {
            st,
            best: NO_EDGE,
            hidden: false,
        }
    }

    fn result(&self) -> Edge {
        if self.hidden { NO_EDGE } else { self.best }
    }

    fn offer(&mut self, bx: u32, side: u8, prio: u8) {
        if bx == NONE {
            return;
        }
        if let Some(b) = self.st.bx(bx) {
            if self.st.style_at(b.style).border_style[side as usize & 3] == BorderStyle::Hidden {
                self.hidden = true;
                return;
            }
        }
        let e = candidate(self.st, bx, side, prio);
        if e.width > 0 && beats(&e, &self.best) {
            self.best = e;
        }
    }
}

/// Resolve every edge of `m` (`None` when the grid is larger than [`MAX_SLOTS`]).
pub(crate) fn resolve(st: &State, m: &Model, table: u32) -> Option<Borders> {
    let nrows = m.rows.len() as u32;
    let ncols = m.ncols;
    let slots = u64::from(nrows) * u64::from(ncols);
    if slots > MAX_SLOTS {
        return None;
    }
    // Slot → cell index.
    let mut grid = vec![NONE; slots as usize];
    for (i, c) in m.cells.iter().enumerate() {
        for r in c.row..c.row.saturating_add(c.rowspan).min(nrows) {
            for k in c.col..c.col.saturating_add(c.colspan).min(ncols) {
                if let Some(s) = grid.get_mut(r as usize * ncols as usize + k as usize) {
                    if *s == NONE {
                        *s = i as u32;
                    }
                }
            }
        }
    }
    let slot = |r: u32, c: u32| -> u32 {
        if r >= nrows || c >= ncols {
            return NONE;
        }
        grid.get(r as usize * ncols as usize + c as usize)
            .copied()
            .unwrap_or(NONE)
    };
    let cell_bx = |i: u32| -> u32 {
        m.cells
            .get(i as usize)
            .filter(|c| c.kind == super::model::CellKind::Cell)
            .map_or(NONE, |c| c.bx)
    };
    let row_bx = |r: u32| m.rows.get(r as usize).map_or(NONE, |x| x.bx);
    let group_of = |r: u32| m.rows.get(r as usize).map_or(NONE, |x| x.group);
    let group_bx = |g: u32| m.groups.get(g as usize).map_or(NONE, |x| x.bx);
    let col_bx = |c: u32| m.columns.get(c as usize).map_or(NONE, |x| x.bx);
    let colgroup_bx = |c: u32| m.columns.get(c as usize).map_or(NONE, |x| x.group);

    let mut vertical = Vec::with_capacity((nrows as usize) * (ncols as usize + 1));
    for r in 0..nrows {
        for c in 0..=ncols {
            let left = if c == 0 { NONE } else { slot(r, c - 1) };
            let right = slot(r, c);
            let mut p = Pick::new(st);
            if left != NONE && left == right {
                vertical.push(NO_EDGE);
                continue;
            }
            // Left / up candidates first: they win ties.
            if left != NONE {
                p.offer(cell_bx(left), 1, P_CELL);
            }
            if right != NONE {
                p.offer(cell_bx(right), 3, P_CELL);
            }
            let outer_left = c == 0;
            let outer_right = c == ncols;
            if outer_left || outer_right {
                let side = if outer_left { 3 } else { 1 };
                let k = if outer_left { 0 } else { ncols - 1 };
                p.offer(row_bx(r), side, P_ROW);
                p.offer(group_bx(group_of(r)), side, P_GROUP);
                p.offer(col_bx(k), side, P_COL);
                p.offer(colgroup_bx(k), side, P_COLGROUP);
                p.offer(table, side, P_TABLE);
            } else {
                if col_bx(c - 1) != col_bx(c) {
                    p.offer(col_bx(c - 1), 1, P_COL);
                    p.offer(col_bx(c), 3, P_COL);
                }
                if colgroup_bx(c - 1) != colgroup_bx(c) {
                    p.offer(colgroup_bx(c - 1), 1, P_COLGROUP);
                    p.offer(colgroup_bx(c), 3, P_COLGROUP);
                }
            }
            vertical.push(p.result());
        }
    }
    let mut horizontal = Vec::with_capacity((nrows as usize + 1) * ncols as usize);
    for r in 0..=nrows {
        for c in 0..ncols {
            let above = if r == 0 { NONE } else { slot(r - 1, c) };
            let below = slot(r, c);
            let mut p = Pick::new(st);
            if above != NONE && above == below {
                horizontal.push(NO_EDGE);
                continue;
            }
            if above != NONE {
                p.offer(cell_bx(above), 2, P_CELL);
            }
            if below != NONE {
                p.offer(cell_bx(below), 0, P_CELL);
            }
            if r > 0 {
                p.offer(row_bx(r - 1), 2, P_ROW);
            }
            if r < nrows {
                p.offer(row_bx(r), 0, P_ROW);
            }
            let ga = if r == 0 { NONE } else { group_of(r - 1) };
            let gb = if r == nrows { NONE } else { group_of(r) };
            if ga != gb {
                if ga != NONE {
                    p.offer(group_bx(ga), 2, P_GROUP);
                }
                if gb != NONE {
                    p.offer(group_bx(gb), 0, P_GROUP);
                }
            }
            if r == 0 || r == nrows {
                let side = if r == 0 { 0 } else { 2 };
                p.offer(col_bx(c), side, P_COL);
                p.offer(colgroup_bx(c), side, P_COLGROUP);
                p.offer(table, side, P_TABLE);
            }
            horizontal.push(p.result());
        }
    }
    Some(Borders {
        nrows,
        ncols,
        vertical,
        horizontal,
    })
}
