//! Column widths: the automatic table layout (CSS 2.1 §17.5.2.2, with the width distribution
//! of the CSS Tables 3 draft: interpolation between the min-content, percentage, specified and
//! max-content guesses) and the fixed table layout (CSS 2.1 §17.5.2.1).
//!
//! All sums are `i64`; every result is clamped to the coordinate range. Widths here are
//! border-box widths of cells and columns, without border spacing.

use crate::geom::{MAX_COORD, clamp};
use crate::style::Length;

/// 100% in the 1/64-percent units of [`Length::Percent`].
pub(crate) const HUNDRED: i32 = 6400;

/// How a cell or column asks for its width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Spec {
    #[default]
    Auto,
    /// A border-box width.
    Px(i32),
    /// A percentage (1/64 %).
    Pct(i32),
}

impl Spec {
    /// From a `width` value; `pb` turns a content width into a border-box width.
    pub(crate) fn from_width(w: Length, border_box: bool, pb: i32) -> Spec {
        match w {
            Length::Px(v) if border_box => Spec::Px(v.max(pb).max(0)),
            Length::Px(v) => Spec::Px(clamp(i64::from(v.max(0)) + i64::from(pb))),
            Length::Percent(p) if p > 0 => Spec::Pct(p.min(HUNDRED)),
            _ => Spec::Auto,
        }
    }
}

/// Width constraints of one column.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Col {
    pub min: i32,
    pub max: i32,
    /// Percentage (1/64 %), 0 for none.
    pub pct: i32,
    /// Has a specified length (cell or column element).
    pub fixed: bool,
}

/// What one cell contributes (border-box widths).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CellWidths {
    pub col: u32,
    pub span: u32,
    pub min: i32,
    pub max: i32,
    pub spec: Spec,
}

/// Column constraints from the cells (in grid order) and the column elements (`col_specs`,
/// one per column that has one). `hsp` is the horizontal border spacing.
pub(crate) fn constraints(
    ncols: u32,
    cells: &[CellWidths],
    col_specs: &[Spec],
    hsp: i32,
) -> Vec<Col> {
    let n = ncols as usize;
    let mut cols = vec![Col::default(); n];
    let mut spec_px = vec![0i32; n];
    for (i, s) in col_specs.iter().enumerate().take(n) {
        match *s {
            Spec::Px(v) => {
                cols[i].fixed = true;
                spec_px[i] = spec_px[i].max(v);
            }
            Spec::Pct(p) => cols[i].pct = cols[i].pct.max(p),
            Spec::Auto => {}
        }
    }
    for c in cells.iter().filter(|c| c.span == 1) {
        let Some(col) = cols.get_mut(c.col as usize) else {
            continue;
        };
        col.min = col.min.max(c.min);
        col.max = col.max.max(c.max);
        match c.spec {
            Spec::Px(v) => {
                col.fixed = true;
                spec_px[c.col as usize] = spec_px[c.col as usize].max(v);
            }
            Spec::Pct(p) => col.pct = col.pct.max(p),
            Spec::Auto => {}
        }
    }
    for (col, &sp) in cols.iter_mut().zip(&spec_px) {
        if col.fixed {
            // A specified width is the preferred width, never below the content minimum.
            col.max = sp.max(col.min);
        }
        col.max = col.max.max(col.min);
    }
    // Spanning cells, narrowest span first.
    let mut spanning: Vec<&CellWidths> = cells.iter().filter(|c| c.span > 1).collect();
    spanning.sort_by_key(|c| c.span);
    for c in spanning {
        let a = c.col as usize;
        let b = (a + c.span as usize).min(n);
        if a >= b {
            continue;
        }
        let gaps = i64::from(hsp) * (b - a - 1) as i64;
        let cell_min = i64::from(c.min) - gaps;
        let cell_max = i64::from(c.max.max(c.min)) - gaps;
        let Some(span) = cols.get_mut(a..b) else {
            continue;
        };
        let weights: Vec<i64> = span.iter().map(|x| i64::from(x.max)).collect();
        let have_min: i64 = span.iter().map(|x| i64::from(x.min)).sum();
        if cell_min > have_min {
            let add = spread(cell_min - have_min, &weights);
            for (x, d) in span.iter_mut().zip(add) {
                x.min = clamp(i64::from(x.min) + d);
                x.max = x.max.max(x.min);
            }
        }
        let have_max: i64 = span.iter().map(|x| i64::from(x.max)).sum();
        if cell_max > have_max {
            let add = spread(cell_max - have_max, &weights);
            for (x, d) in span.iter_mut().zip(add) {
                x.max = clamp(i64::from(x.max) + d);
            }
        }
        if let Spec::Pct(p) = c.spec {
            let have: i64 = span.iter().map(|x| i64::from(x.pct)).sum();
            let free: Vec<i64> = span
                .iter()
                .map(|x| {
                    if x.pct == 0 {
                        i64::from(x.max).max(1)
                    } else {
                        0
                    }
                })
                .collect();
            if i64::from(p) > have && free.iter().any(|&w| w > 0) {
                let add = spread(i64::from(p) - have, &free);
                for (x, d) in span.iter_mut().zip(add) {
                    if d > 0 {
                        x.pct = (i64::from(x.pct) + d).min(i64::from(HUNDRED)) as i32;
                    }
                }
            }
        }
    }
    cols
}

/// Split `total` over items in proportion to `weights` (equally when all are zero); the
/// parts add up to `total` exactly.
pub(crate) fn spread(total: i64, weights: &[i64]) -> Vec<i64> {
    let n = weights.len();
    if n == 0 {
        return Vec::new();
    }
    let sum: i64 = weights.iter().map(|&w| w.max(0)).sum();
    let mut out: Vec<i64> = if sum > 0 {
        weights
            .iter()
            .map(|&w| (i128::from(total) * i128::from(w.max(0)) / i128::from(sum)) as i64)
            .collect()
    } else {
        vec![total / n as i64; n]
    };
    let rem = total - out.iter().sum::<i64>();
    // The remainder goes to the last item that takes part.
    let last = if sum > 0 {
        weights.iter().rposition(|&w| w > 0).unwrap_or(n - 1)
    } else {
        n - 1
    };
    if let Some(x) = out.get_mut(last) {
        *x += rem;
    }
    out
}

/// Percentages actually used: in column order, capped so they add up to at most 100%.
fn used_pcts(cols: &[Col]) -> Vec<i32> {
    let mut left = HUNDRED;
    cols.iter()
        .map(|c| {
            let p = c.pct.min(left).max(0);
            left -= p;
            p
        })
        .collect()
}

/// `(min, max)` of the columns together (no spacing), the max stretched so that percentage
/// columns get their share (CSS 2.1 §17.5.2.2 and browsers).
pub(crate) fn table_range(cols: &[Col]) -> (i32, i32) {
    let min: i64 = cols.iter().map(|c| i64::from(c.min)).sum();
    let mut max: i64 = cols.iter().map(|c| i64::from(c.max)).sum();
    let pcts = used_pcts(cols);
    let total_pct: i64 = pcts.iter().map(|&p| i64::from(p)).sum();
    if total_pct > 0 {
        let mut want: i64 = 0;
        let mut rest: i64 = 0;
        for (c, &p) in cols.iter().zip(&pcts) {
            if p > 0 {
                want = want.max(i64::from(c.max) * i64::from(HUNDRED) / i64::from(p));
            } else {
                rest += i64::from(c.max);
            }
        }
        if total_pct < i64::from(HUNDRED) {
            want = want.max(rest * i64::from(HUNDRED) / (i64::from(HUNDRED) - total_pct));
        } else if rest > 0 {
            want = i64::from(MAX_COORD / 4);
        }
        max = max.max(want);
    }
    (clamp(min), clamp(max.max(min)))
}

/// Widths of the columns for `avail` (the table's grid width minus spacing), automatic
/// layout.
pub(crate) fn distribute(cols: &[Col], avail: i32) -> Vec<i32> {
    let n = cols.len();
    if n == 0 {
        return Vec::new();
    }
    let avail = i64::from(avail.max(0));
    let pcts = used_pcts(cols);
    let pct_w = |i: usize| -> i64 {
        let c = cols[i];
        (avail * i64::from(pcts[i]) / i64::from(HUNDRED)).max(i64::from(c.min))
    };
    let g0: Vec<i64> = cols.iter().map(|c| i64::from(c.min)).collect();
    let g1: Vec<i64> = (0..n)
        .map(|i| if pcts[i] > 0 { pct_w(i) } else { g0[i] })
        .collect();
    let g2: Vec<i64> = (0..n)
        .map(|i| {
            if pcts[i] > 0 {
                g1[i]
            } else if cols[i].fixed {
                i64::from(cols[i].max)
            } else {
                g0[i]
            }
        })
        .collect();
    let g3: Vec<i64> = (0..n)
        .map(|i| {
            if pcts[i] > 0 {
                g1[i]
            } else {
                i64::from(cols[i].max)
            }
        })
        .collect();
    let sum = |g: &[i64]| -> i64 { g.iter().sum() };
    let guesses = [&g0, &g1, &g2, &g3];
    let out: Vec<i64> = if avail <= sum(&g0) {
        g0.clone()
    } else if let Some(i) = (0..3).find(|&i| avail <= sum(guesses[i + 1])) {
        interpolate(guesses[i], guesses[i + 1], avail)
    } else {
        let mut w = g3.clone();
        let excess = avail - sum(&g3);
        let auto: Vec<bool> = (0..n).map(|i| pcts[i] == 0 && !cols[i].fixed).collect();
        let weights: Vec<i64> = if auto.iter().zip(cols).any(|(&a, c)| a && c.max > 0) {
            (0..n)
                .map(|i| if auto[i] { i64::from(cols[i].max) } else { 0 })
                .collect()
        } else if auto.iter().any(|&a| a) {
            (0..n).map(|i| i64::from(auto[i])).collect()
        } else if cols.iter().any(|c| c.fixed && c.max > 0) {
            (0..n)
                .map(|i| {
                    if cols[i].fixed && pcts[i] == 0 {
                        i64::from(cols[i].max)
                    } else {
                        0
                    }
                })
                .collect()
        } else if pcts.iter().any(|&p| p > 0) {
            pcts.iter().map(|&p| i64::from(p)).collect()
        } else {
            vec![1; n]
        };
        let weights = if weights.iter().all(|&x| x <= 0) {
            vec![1; n]
        } else {
            weights
        };
        for (x, d) in w.iter_mut().zip(spread(excess, &weights)) {
            *x += d;
        }
        w
    };
    out.into_iter().map(clamp).collect()
}

/// Linear interpolation between guesses `a` and `b` so that the widths add up to `target`.
fn interpolate(a: &[i64], b: &[i64], target: i64) -> Vec<i64> {
    let sa: i64 = a.iter().sum();
    let sb: i64 = b.iter().sum();
    let span = sb - sa;
    if span <= 0 {
        return b.to_vec();
    }
    let diffs: Vec<i64> = a.iter().zip(b).map(|(x, y)| y - x).collect();
    let add = spread(target - sa, &diffs);
    a.iter().zip(add).map(|(x, d)| x + d).collect()
}

/// Widths of the columns in the fixed table layout: column elements first, then the cells
/// of the first row; the remaining columns share what is left equally (CSS 2.1 §17.5.2.1).
/// Returns the widths; their sum may exceed `avail` (the table then grows).
pub(crate) fn fixed(
    ncols: u32,
    col_specs: &[Spec],
    first_row: &[CellWidths],
    avail: i32,
) -> Vec<i32> {
    let n = ncols as usize;
    let mut w: Vec<Option<i64>> = vec![None; n];
    let avail64 = i64::from(avail.max(0));
    let resolve = |s: Spec| -> Option<i64> {
        match s {
            Spec::Px(v) => Some(i64::from(v.max(0))),
            Spec::Pct(p) => Some(avail64 * i64::from(p) / i64::from(HUNDRED)),
            Spec::Auto => None,
        }
    };
    for (i, &s) in col_specs.iter().enumerate().take(n) {
        w[i] = resolve(s);
    }
    for c in first_row {
        let a = c.col as usize;
        let b = (a + c.span as usize).min(n);
        if a >= b || w[a..b].iter().any(Option::is_some) {
            continue;
        }
        if let Some(total) = resolve(c.spec) {
            let parts = spread(total, &vec![0; b - a]);
            for (slot, p) in w[a..b].iter_mut().zip(parts) {
                *slot = Some(p.max(0));
            }
        }
    }
    let assigned: i64 = w.iter().flatten().sum();
    let autos = w.iter().filter(|x| x.is_none()).count();
    let mut out: Vec<i64> = w.iter().map(|x| x.unwrap_or(0)).collect();
    if autos > 0 {
        let free = (avail64 - assigned).max(0);
        let weights: Vec<i64> = w.iter().map(|x| i64::from(x.is_none())).collect();
        for (o, d) in out.iter_mut().zip(spread(free, &weights)) {
            *o += d;
        }
    } else if assigned < avail64 && n > 0 {
        let weights: Vec<i64> = out.clone();
        for (o, d) in out.iter_mut().zip(spread(avail64 - assigned, &weights)) {
            *o += d;
        }
    }
    out.into_iter().map(clamp).collect()
}
