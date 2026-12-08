//! Grid properties as layout reads them (modern-css design §4): layout's own copies of the
//! `resincore-css` grid values, with lengths as layout [`Length`]s. A [`GridSpec`] is shared
//! by every box with the same style (`State::grids`).

use std::sync::Arc;

use crate::style::Length;

/// A track sizing function's breadth (CSS Grid 1 §7.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackBreadth {
    /// `<length-percentage>`.
    Length(Length),
    /// `<flex>` in 1/1024 fr.
    Fr(u32),
    /// `auto`.
    Auto,
    /// `min-content`.
    MinContent,
    /// `max-content`.
    MaxContent,
    /// `fit-content(<length-percentage>)` (max sizing function only).
    FitContent(Length),
}

/// `minmax(min, max)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackSize {
    /// Min track sizing function (never `Fr` or `FitContent`).
    pub min: TrackBreadth,
    /// Max track sizing function.
    pub max: TrackBreadth,
}

impl TrackSize {
    /// `auto`.
    pub const AUTO: TrackSize = TrackSize {
        min: TrackBreadth::Auto,
        max: TrackBreadth::Auto,
    };
}

/// How often a `repeat()` repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RepeatCount {
    /// A count.
    Count(u16),
    /// `auto-fill`.
    AutoFill,
    /// `auto-fit`.
    AutoFit,
}

/// One entry of a track list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TrackEntry {
    /// One track.
    Single(TrackSize),
    /// `repeat(count, tracks)`.
    Repeat(RepeatCount, Vec<TrackSize>),
    /// Names of the line at this position (`[a b]`).
    Names(Vec<Arc<str>>),
    /// `repeat()` with line names: the names of the `tracks.len() + 1` lines of one
    /// repetition.
    NamedRepeat(RepeatCount, Vec<TrackSize>, Vec<Vec<Arc<str>>>),
}

/// `grid-template-areas`: size and each area as 0-based `[row_start, row_end, col_start,
/// col_end)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct GridAreas {
    /// Rows.
    pub rows: u16,
    /// Columns.
    pub columns: u16,
    /// Named areas.
    pub areas: Vec<(Arc<str>, [u16; 4])>,
}

/// A placement line (CSS Grid 1 §8.3).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum GridLine {
    /// `auto`.
    #[default]
    Auto,
    /// A line number (never 0).
    Line(i32),
    /// `span n`.
    Span(u16),
    /// An area name, else the first line of that name.
    Area(Arc<str>),
    /// The nth line of a name (negative: from the end).
    Named(Arc<str>, i32),
    /// `span n name`.
    SpanNamed(Arc<str>, u16),
}

/// The grid properties of one style.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GridSpec {
    /// `grid-template-columns` (empty = `none`).
    pub columns: Vec<TrackEntry>,
    /// `grid-template-rows`.
    pub rows: Vec<TrackEntry>,
    /// `grid-template-areas`.
    pub areas: Option<GridAreas>,
    /// `grid-auto-columns`.
    pub auto_columns: Vec<TrackSize>,
    /// `grid-auto-rows`.
    pub auto_rows: Vec<TrackSize>,
    /// `grid-auto-flow: column`.
    pub flow_column: bool,
    /// `grid-auto-flow: dense`.
    pub dense: bool,
    /// `grid-row-start`, `grid-row-end`.
    pub row: [GridLine; 2],
    /// `grid-column-start`, `grid-column-end`.
    pub column: [GridLine; 2],
}

impl Default for GridSpec {
    fn default() -> Self {
        GridSpec {
            columns: Vec::new(),
            rows: Vec::new(),
            areas: None,
            auto_columns: vec![TrackSize::AUTO],
            auto_rows: vec![TrackSize::AUTO],
            flow_column: false,
            dense: false,
            row: [GridLine::Auto, GridLine::Auto],
            column: [GridLine::Auto, GridLine::Auto],
        }
    }
}
