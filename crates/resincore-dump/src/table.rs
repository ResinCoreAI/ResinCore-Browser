//! Simple tables (phase-1 design §9.2, row "table").
//!
//! A table whose cells hold inline content only is collected as a grid of one-line cells;
//! if every row fits the line width, columns are padded to their widest cell and separated by
//! ` | `, and `thead` rows are followed by a `-` rule. A table that does not fit is printed one
//! cell per line with a blank line between rows. A table with a nested table, a block (or
//! `<br>`) in a cell, or content outside its cells is printed that way directly, without
//! collecting. `colspan` and `rowspan` are ignored: every cell is one cell.

use resincore_common::atoms;
use resincore_dom::{NodeKind, NodeRef};

use crate::roles::{Role, is_ascii_ws, role};
use crate::width::display_width;

/// Most cells of a table printed as a grid (more: one cell per line, without collecting).
pub(crate) const MAX_GRID_CELLS: usize = 65_536;
/// Most columns of a table printed as a grid.
pub(crate) const MAX_GRID_COLUMNS: usize = 256;

/// Whether `table` can be collected as a grid: no nested table, cells and caption with inline
/// content only, nothing but whitespace outside them, within the grid limits.
///
/// Walks the subtree with sibling and parent links (no recursion, no allocation) and stops at
/// the first reason to refuse, so nested tables are not scanned again and again.
pub(crate) fn can_grid(table: NodeRef<'_>, scripting: bool) -> bool {
    let mut cell: Option<NodeRef<'_>> = None;
    let mut row: Option<NodeRef<'_>> = None;
    let mut group: Option<NodeRef<'_>> = None;
    let mut cells = 0usize;
    let mut row_cells = 0usize;
    let mut cur = table.first_child();
    while let Some(n) = cur {
        let mut descend = false;
        match n.kind() {
            NodeKind::Text => {
                let ws = n.text().unwrap_or("").chars().all(is_ascii_ws);
                if cell.is_none() && !ws {
                    return false;
                }
            }
            NodeKind::Element => {
                let r = role(n, scripting);
                if matches!(r, Role::Hidden | Role::Title) {
                    // skipped with its subtree
                } else if cell.is_some() {
                    if r.is_block() || r == Role::LineBreak {
                        return false;
                    }
                    // The renderer does not print what is inside these.
                    descend = !matches!(
                        r,
                        Role::Placeholder(_) | Role::Select | Role::Image | Role::Input
                    );
                } else {
                    match r {
                        Role::RowGroup(_) if group.is_none() && row.is_none() => {
                            group = Some(n);
                            descend = true;
                        }
                        Role::Row if row.is_none() => {
                            row = Some(n);
                            row_cells = 0;
                            descend = true;
                        }
                        Role::Cell if row.is_some() => {
                            cells += 1;
                            row_cells += 1;
                            if cells > MAX_GRID_CELLS || row_cells > MAX_GRID_COLUMNS {
                                return false;
                            }
                            cell = Some(n);
                            descend = true;
                        }
                        Role::Caption if row.is_none() && group.is_none() => {
                            cell = Some(n);
                            descend = true;
                        }
                        _ if n.is_html(atoms::FORM) && n.first_child().is_none() => {}
                        _ => return false,
                    }
                }
            }
            _ => {}
        }
        if descend {
            if let Some(c) = n.first_child() {
                cur = Some(c);
                continue;
            }
        }
        // Leave `n` and every ancestor that has no next sibling.
        let mut m = n;
        cur = loop {
            if Some(m) == cell {
                cell = None;
            } else if Some(m) == row {
                row = None;
            } else if Some(m) == group {
                group = None;
            }
            if let Some(s) = m.next_sibling() {
                break Some(s);
            }
            match m.parent() {
                Some(p) if p != table => m = p,
                _ => break None,
            }
        };
    }
    true
}

/// One collected row.
#[derive(Debug, Default)]
pub(crate) struct GridRow {
    pub(crate) cells: Vec<String>,
    /// In `thead`.
    pub(crate) head: bool,
}

/// A table being collected.
#[derive(Debug, Default)]
pub(crate) struct Grid {
    pub(crate) caption: Option<String>,
    pub(crate) rows: Vec<GridRow>,
    /// Depth of open `thead` elements.
    pub(crate) in_head: u32,
    /// Bytes collected so far (bounded by the output limit).
    pub(crate) bytes: usize,
}

/// How a collected table is printed.
pub(crate) enum Layout {
    /// Lines of the grid, rules included.
    Grid(Vec<String>),
    /// Does not fit: rows of cells, one cell per line.
    Stacked(Vec<Vec<String>>),
}

impl Grid {
    /// Lay the rows out for `avail` columns (`None`: no limit). Rows whose cells are all empty
    /// are dropped.
    pub(crate) fn layout(self, avail: Option<usize>) -> Layout {
        let rows: Vec<GridRow> = self
            .rows
            .into_iter()
            .filter(|r| r.cells.iter().any(|c| !c.is_empty()))
            .collect();
        let columns = rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        let mut widths = vec![0usize; columns];
        for r in &rows {
            for (w, c) in widths.iter_mut().zip(&r.cells) {
                *w = (*w).max(display_width(c));
            }
        }
        let total = widths.iter().sum::<usize>() + 3 * columns.saturating_sub(1);
        if avail.is_some_and(|a| total > a) {
            return Layout::Stacked(rows.into_iter().map(|r| r.cells).collect());
        }
        let mut lines = Vec::with_capacity(rows.len() + 1);
        for (i, r) in rows.iter().enumerate() {
            let mut line = String::new();
            for (j, w) in widths.iter().enumerate() {
                if j > 0 {
                    line.push_str(" | ");
                }
                let c = r.cells.get(j).map_or("", String::as_str);
                line.push_str(c);
                line.extend(std::iter::repeat_n(' ', w.saturating_sub(display_width(c))));
            }
            lines.push(line.trim_end().to_owned());
            let next_is_head = rows.get(i + 1).is_some_and(|n| n.head);
            if r.head && !next_is_head {
                lines.push("-".repeat(total));
            }
        }
        Layout::Grid(lines)
    }
}
