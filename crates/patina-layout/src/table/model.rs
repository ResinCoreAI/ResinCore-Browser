//! The table grid: anonymous table objects (CSS 2.1 §17.2.1) and slot assignment (HTML
//! "forming a table", with `rowspan` clipped to the end of its row group).
//!
//! The box tree keeps every element where the document put it; this module reads the
//! children of a table box (three fixed levels: table → row group → row → cell, never deeper)
//! and fills in the missing wrappers:
//!
//! - consecutive rows, cells and other boxes directly in the table form an anonymous row
//!   group; consecutive cells and other boxes in a row group form an anonymous row;
//! - consecutive boxes in a row that are not cells form one anonymous cell;
//! - inline content directly in a table, row group or row (no block children) becomes one
//!   anonymous cell;
//! - anonymous boxes holding only collapsible white space are dropped; one holding only
//!   absolutely positioned boxes is laid out without taking a slot (a "phantom");
//! - the first header group goes first and the first footer group last.
//!
//! Every loop is bounded: columns are capped at [`MAX_COLS`], slot skipping at
//! [`WORK_BUDGET`] steps per table (cells after that are dropped and the model is marked
//! truncated).

use crate::boxtree::{BoxKind, ItemKind, NONE, State};
use crate::style::{DisplayInside, Length};

/// Most columns of one table (HTML caps `colspan` at 1,000 too).
pub(crate) const MAX_COLS: u32 = 1000;
/// Largest `rowspan` kept (HTML: 65,534); 0 means "to the end of the row group".
pub(crate) const MAX_ROWSPAN: u32 = 65_534;
/// Slot-skipping steps per table before further cells are dropped.
const WORK_BUDGET: u64 = 1 << 24;

/// How a grid cell is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CellKind {
    /// A `display: table-cell` box.
    Cell,
    /// An anonymous cell around the sibling boxes `bx..=last` (none of them a cell).
    Anon,
    /// The inline content of a table part without block children (`bx` is that part).
    Inline,
}

/// One cell of the grid.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    pub bx: u32,
    /// Last box of an [`CellKind::Anon`] cell (`bx` for the other kinds).
    pub last: u32,
    pub kind: CellKind,
    pub row: u32,
    pub col: u32,
    pub colspan: u32,
    pub rowspan: u32,
}

/// One row (`bx` is [`NONE`] for an anonymous row).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    pub bx: u32,
    pub group: u32,
    /// Cells starting in this row: `cells[first_cell..end_cell]`.
    pub first_cell: u32,
    pub end_cell: u32,
}

/// One row group (`bx` is [`NONE`] for an anonymous one).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Group {
    pub bx: u32,
    pub first_row: u32,
    pub end_row: u32,
}

/// One column defined by a `table-column` (or a column group without columns).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Column {
    /// The column box, or [`NONE`] for a column of a group without column children.
    pub bx: u32,
    /// The column group box, or [`NONE`].
    pub group: u32,
}

/// The grid of one table.
#[derive(Clone, Debug, Default)]
pub(crate) struct Model {
    pub captions: Vec<u32>,
    pub columns: Vec<Column>,
    pub groups: Vec<Group>,
    pub rows: Vec<Row>,
    pub cells: Vec<Cell>,
    pub phantoms: Vec<u32>,
    pub ncols: u32,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Caption,
    ColGroup,
    Col,
    Head,
    Body,
    Foot,
    Row,
    Cell,
    Other,
    Phantom,
    Skip,
}

/// Inline content worth a cell: a line box, a float or an atomic inline.
pub(crate) fn has_inline_content(st: &State, bx: u32) -> bool {
    let Some(ifc) = st.bx(bx).and_then(|b| st.ifcs.get(b.ifc as usize)) else {
        return false;
    };
    ifc.has_lines
        || ifc
            .items
            .iter()
            .any(|it| matches!(it.kind, ItemKind::Float(_) | ItemKind::Atomic(_)))
}

fn has_abs_items(st: &State, bx: u32) -> bool {
    st.bx(bx)
        .and_then(|b| st.ifcs.get(b.ifc as usize))
        .is_some_and(|ifc| {
            ifc.items
                .iter()
                .any(|it| matches!(it.kind, ItemKind::Abs(_)))
        })
}

fn kind(st: &State, bx: u32) -> Kind {
    let Some(b) = st.bx(bx) else {
        return Kind::Skip;
    };
    if b.kind == BoxKind::Anon {
        return if has_inline_content(st, bx) {
            Kind::Other
        } else if has_abs_items(st, bx) {
            Kind::Phantom
        } else {
            Kind::Skip
        };
    }
    match st.style_at(b.style).display_inside {
        DisplayInside::TableCaption => Kind::Caption,
        DisplayInside::TableColumnGroup => Kind::ColGroup,
        DisplayInside::TableColumn => Kind::Col,
        DisplayInside::TableHeaderGroup => Kind::Head,
        DisplayInside::TableRowGroup => Kind::Body,
        DisplayInside::TableFooterGroup => Kind::Foot,
        DisplayInside::TableRow => Kind::Row,
        DisplayInside::TableCell => Kind::Cell,
        _ => {
            // An empty block without margins (an empty `<form>` the parser left in a
            // table) would only add an empty column.
            let s = st.style_at(b.style);
            let empty = b.first_child == NONE
                && st
                    .ifcs
                    .get(b.ifc as usize)
                    .is_none_or(|f| f.items.is_empty())
                && b.collapse_through
                && s.margin.iter().all(|m| matches!(m, Length::Px(0)));
            if empty { Kind::Skip } else { Kind::Other }
        }
    }
}

/// Children of `bx` in order (bounded by the box count).
fn children(st: &State, bx: u32) -> impl Iterator<Item = u32> + '_ {
    let first = st.bx(bx).map_or(NONE, |b| b.first_child);
    siblings(st, first, NONE)
}

/// Siblings from `first` through `last` (or to the end when `last` is [`NONE`]).
pub(crate) fn siblings(st: &State, first: u32, last: u32) -> impl Iterator<Item = u32> + '_ {
    let mut c = first;
    let mut n = 0usize;
    let limit = st.boxes.len();
    core::iter::from_fn(move || {
        if c == NONE || n > limit {
            return None;
        }
        let cur = c;
        c = if cur == last {
            NONE
        } else {
            st.bx(cur).map_or(NONE, |b| b.next_sibling)
        };
        n += 1;
        Some(cur)
    })
}

/// Where the rows of a row group come from.
#[derive(Clone, Copy)]
enum GroupSrc {
    /// A row group box.
    Box(u32),
    /// Table children `first..=last` (an anonymous row group).
    Run(u32, u32),
    /// The table's own inline content.
    Inline(u32),
}

/// Where the cells of a row come from.
#[derive(Clone, Copy)]
enum RowSrc {
    Box(u32),
    Run(u32, u32),
    Inline(u32),
}

struct Builder<'a> {
    st: &'a State,
    m: Model,
    busy: Vec<u32>,
    work: u64,
}

/// Build the grid of table box `table`.
pub(crate) fn build(st: &State, table: u32) -> Model {
    let mut b = Builder {
        st,
        m: Model::default(),
        busy: Vec::new(),
        work: 0,
    };
    let mut srcs: Vec<GroupSrc> = Vec::new();
    let mut head: Option<usize> = None;
    let mut foot: Option<usize> = None;
    if st.bx(table).is_some_and(|t| t.first_child == NONE) {
        if has_inline_content(st, table) {
            srcs.push(GroupSrc::Inline(table));
        }
    } else {
        let mut run: Option<(u32, u32)> = None;
        for c in children(st, table) {
            let k = kind(st, c);
            match k {
                Kind::Row | Kind::Cell | Kind::Other => {
                    run = Some((run.map_or(c, |r| r.0), c));
                    continue;
                }
                Kind::Phantom => {
                    b.m.phantoms.push(c);
                    continue;
                }
                Kind::Skip => continue,
                _ => {}
            }
            if let Some((f, l)) = run.take() {
                srcs.push(GroupSrc::Run(f, l));
            }
            match k {
                Kind::Caption => b.m.captions.push(c),
                Kind::ColGroup => b.add_colgroup(c),
                Kind::Col => b.add_columns(c, NONE),
                Kind::Head | Kind::Body | Kind::Foot => {
                    if k == Kind::Head && head.is_none() {
                        head = Some(srcs.len());
                    }
                    if k == Kind::Foot && foot.is_none() {
                        foot = Some(srcs.len());
                    }
                    srcs.push(GroupSrc::Box(c));
                }
                _ => {}
            }
        }
        if let Some((f, l)) = run {
            srcs.push(GroupSrc::Run(f, l));
        }
    }
    // The first header group goes first, the first footer group last.
    let mut order: Vec<usize> = Vec::with_capacity(srcs.len());
    order.extend(head);
    order.extend((0..srcs.len()).filter(|&i| Some(i) != head && Some(i) != foot));
    order.extend(foot.filter(|&f| Some(f) != head));
    for i in order {
        if let Some(&src) = srcs.get(i) {
            b.add_group(src);
        }
    }
    // The grid has as many columns as the cells occupy: `<col>`s past them make none (as
    // in browsers).
    let ncols = b.m.ncols.min(MAX_COLS);
    b.m.ncols = ncols;
    b.m
}

impl Builder<'_> {
    fn add_colgroup(&mut self, g: u32) {
        let mut any = false;
        for c in children(self.st, g) {
            if kind(self.st, c) == Kind::Col {
                self.add_columns(c, g);
                any = true;
            }
        }
        if !any {
            let span = self.st.bx(g).map_or(1, |b| u32::from(b.span.0).max(1));
            for _ in 0..span {
                if self.m.columns.len() as u32 >= MAX_COLS {
                    break;
                }
                self.m.columns.push(Column { bx: NONE, group: g });
            }
        }
    }

    fn add_columns(&mut self, col: u32, group: u32) {
        let span = self.st.bx(col).map_or(1, |b| u32::from(b.span.0).max(1));
        for _ in 0..span {
            if self.m.columns.len() as u32 >= MAX_COLS {
                break;
            }
            self.m.columns.push(Column { bx: col, group });
        }
    }

    fn add_group(&mut self, src: GroupSrc) {
        let gi = self.m.groups.len() as u32;
        let first_row = self.m.rows.len() as u32;
        self.busy.clear();
        let gbx = match src {
            GroupSrc::Box(g) => g,
            _ => NONE,
        };
        self.m.groups.push(Group {
            bx: gbx,
            first_row,
            end_row: first_row,
        });
        match src {
            GroupSrc::Inline(t) => self.add_row(gi, RowSrc::Inline(t)),
            GroupSrc::Box(g) => {
                if self.st.bx(g).is_some_and(|b| b.first_child == NONE) {
                    if has_inline_content(self.st, g) {
                        self.add_row(gi, RowSrc::Inline(g));
                    }
                } else {
                    self.add_rows(gi, g, NONE, false);
                }
            }
            GroupSrc::Run(f, l) => self.add_rows(gi, f, l, true),
        }
        let end_row = self.m.rows.len() as u32;
        if let Some(g) = self.m.groups.get_mut(gi as usize) {
            g.end_row = end_row;
        }
        // Rows spanned past the end of the group are clipped (CSS 2.1 §17.2.1, browsers).
        let first_cell = self
            .m
            .rows
            .get(first_row as usize)
            .map_or(self.m.cells.len(), |r| r.first_cell as usize);
        for c in self.m.cells.get_mut(first_cell..).unwrap_or(&mut []) {
            let left = end_row.saturating_sub(c.row).max(1);
            c.rowspan = c.rowspan.clamp(1, left);
        }
    }

    /// Rows of group `gi`: the children of `parent` (`run == false`) or the siblings
    /// `parent..=last` (`run == true`).
    fn add_rows(&mut self, gi: u32, parent: u32, last: u32, run: bool) {
        let st = self.st;
        let items: Box<dyn Iterator<Item = u32>> = if run {
            Box::new(siblings(st, parent, last))
        } else {
            Box::new(children(st, parent))
        };
        let mut cells: Option<(u32, u32)> = None;
        for c in items {
            match kind(st, c) {
                Kind::Row => {
                    if let Some((f, l)) = cells.take() {
                        self.add_row(gi, RowSrc::Run(f, l));
                    }
                    self.add_row(gi, RowSrc::Box(c));
                }
                Kind::Phantom => {
                    if !run {
                        self.m.phantoms.push(c);
                    }
                }
                Kind::Skip | Kind::Col | Kind::ColGroup => {}
                _ => cells = Some((cells.map_or(c, |r| r.0), c)),
            }
        }
        if let Some((f, l)) = cells {
            self.add_row(gi, RowSrc::Run(f, l));
        }
    }

    fn add_row(&mut self, gi: u32, src: RowSrc) {
        let st = self.st;
        let r = self.m.rows.len() as u32;
        let first_cell = self.m.cells.len() as u32;
        let rbx = match src {
            RowSrc::Box(b) => b,
            _ => NONE,
        };
        let mut col = 0u32;
        match src {
            RowSrc::Inline(c) => self.place(r, &mut col, (c, c), CellKind::Inline, (1, 1)),
            RowSrc::Box(rb) if st.bx(rb).is_some_and(|b| b.first_child == NONE) => {
                if has_inline_content(st, rb) {
                    self.place(r, &mut col, (rb, rb), CellKind::Inline, (1, 1));
                }
            }
            RowSrc::Box(_) | RowSrc::Run(..) => {
                let items: Box<dyn Iterator<Item = u32>> = match src {
                    RowSrc::Run(f, l) => Box::new(siblings(st, f, l)),
                    _ => Box::new(children(st, rbx)),
                };
                let in_run = matches!(src, RowSrc::Run(..));
                // Consecutive non-cell boxes: one anonymous cell.
                let mut anon: Option<(u32, u32)> = None;
                for c in items {
                    match kind(st, c) {
                        Kind::Cell => {
                            if let Some((f, l)) = anon.take() {
                                self.place(r, &mut col, (f, l), CellKind::Anon, (1, 1));
                            }
                            let span = st.bx(c).map_or((1, 1), |b| b.span);
                            self.place(r, &mut col, (c, c), CellKind::Cell, span);
                        }
                        Kind::Phantom => {
                            if !in_run {
                                self.m.phantoms.push(c);
                            }
                        }
                        Kind::Skip | Kind::Col | Kind::ColGroup => {}
                        _ => anon = Some((anon.map_or(c, |a| a.0), c)),
                    }
                }
                if let Some((f, l)) = anon {
                    self.place(r, &mut col, (f, l), CellKind::Anon, (1, 1));
                }
            }
        }
        let end_cell = self.m.cells.len() as u32;
        self.m.rows.push(Row {
            bx: rbx,
            group: gi,
            first_cell,
            end_cell,
        });
    }

    fn place(&mut self, r: u32, col: &mut u32, bx: (u32, u32), kind: CellKind, span: (u16, u16)) {
        let (bx, last) = bx;
        if self.m.truncated {
            return;
        }
        while (*col as usize) < self.busy.len() && self.busy[*col as usize] > r {
            *col += 1;
            self.work += 1;
        }
        if *col >= MAX_COLS || self.work > WORK_BUDGET {
            self.m.truncated = true;
            return;
        }
        let colspan = u32::from(span.0).clamp(1, MAX_COLS - *col);
        let rowspan = match u32::from(span.1) {
            0 => u32::MAX,
            n => n.min(MAX_ROWSPAN),
        };
        self.m.cells.push(Cell {
            bx,
            last,
            kind,
            row: r,
            col: *col,
            colspan,
            rowspan,
        });
        let end = (*col + colspan) as usize;
        if self.busy.len() < end {
            self.busy.resize(end, 0);
        }
        for slot in self.busy.get_mut(*col as usize..end).unwrap_or(&mut []) {
            *slot = r.saturating_add(rowspan);
        }
        self.work += u64::from(colspan);
        *col += colspan;
        self.m.ncols = self.m.ncols.max(*col);
    }
}
