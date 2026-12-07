//! CSS Grid properties (CSS Grid 1 §7, §8; modern-css design §4): track lists, named areas,
//! auto-placement flow and line-based placement.
//!
//! A grid value is kept in the sheet as its items ([`crate::sheet::Value::Tokens`]) and
//! parsed again when the value is computed, with lengths computed then (`em`, viewport
//! units, math functions). The parser here does both: [`parse_tracks`] and friends take a
//! length converter, and validation at parse time passes one that accepts every length.
//!
//! Not supported (the declaration is invalid and dropped): `subgrid`, `masonry`, the
//! `grid` shorthand, named lines in placement other than area names (`[a] 1fr [b]` names are
//! accepted in track lists and ignored), and `grid-template` with areas.

use std::sync::{Arc, OnceLock};

use crate::syntax::{BlockKind, Item, Token, next_sibling};
use crate::values::Length;

/// Most tracks a track list may produce (explicit or repeated); larger lists are invalid.
pub const MAX_TRACKS: u32 = 1000;
/// Largest line number accepted in placement (CSS Grid 1 §8.3 lets UAs clamp).
pub const MAX_LINE: i32 = 1000;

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

/// A track size: `minmax(min, max)`; a single breadth `b` is `minmax(b, b)` except that
/// `<flex>` alone is `minmax(auto, <flex>)` and `fit-content(x)` is `minmax(auto, fit-content(x))`.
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
    /// `<integer>` (1..=[`MAX_TRACKS`]).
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
    Repeat(RepeatCount, Arc<[TrackSize]>),
}

/// `grid-template-areas` (CSS Grid 1 §7.3): the implicit size and each named area as
/// 0-based `[row_start, row_end, col_start, col_end)` lines.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GridAreas {
    /// Rows (strings).
    pub rows: u16,
    /// Columns (cells per string).
    pub columns: u16,
    /// Named areas.
    pub areas: Arc<[(Arc<str>, [u16; 4])]>,
}

/// `grid-auto-flow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct GridAutoFlow {
    /// `column` (else `row`).
    pub column: bool,
    /// `dense`.
    pub dense: bool,
}

/// A grid placement value (`grid-row-start` and friends, CSS Grid 1 §8.3).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum GridLine {
    /// `auto`.
    #[default]
    Auto,
    /// `<integer>` (never 0, clamped to ±[`MAX_LINE`]).
    Line(i32),
    /// `span <integer>` (1..=[`MAX_LINE`]).
    Span(u16),
    /// `<custom-ident>`: an area name (`name-start` / `name-end` lines).
    Area(Arc<str>),
}

/// The empty track list (`none`), shared.
pub fn no_tracks() -> Arc<[TrackEntry]> {
    static EMPTY: OnceLock<Arc<[TrackEntry]>> = OnceLock::new();
    EMPTY.get_or_init(|| Arc::from(Vec::new())).clone()
}

/// `auto` as an implicit track list, shared.
pub fn auto_tracks() -> Arc<[TrackSize]> {
    static AUTO: OnceLock<Arc<[TrackSize]>> = OnceLock::new();
    AUTO.get_or_init(|| Arc::from(vec![TrackSize::AUTO]))
        .clone()
}

/// Converts the item at an index to a `<length-percentage>` (`None` if it is not one).
pub(crate) type LenFn<'a> = &'a dyn Fn(&[Item], usize) -> Option<Length>;

/// Non-whitespace siblings of `s..e`.
fn comps(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    let mut v = Vec::new();
    let mut i = s;
    let e = e.min(items.len());
    while i < e {
        if !items[i].is_ws() {
            v.push(i);
        }
        i = next_sibling(items, i).max(i + 1);
    }
    v
}

fn ident(it: &Item) -> Option<&str> {
    match it {
        Item::Token(Token::Ident(n)) => Some(n),
        _ => None,
    }
}

fn is_ident(it: &Item, name: &str) -> bool {
    ident(it).is_some_and(|n| n.eq_ignore_ascii_case(name))
}

fn function(items: &[Item], k: usize) -> Option<(&str, usize, usize)> {
    match items.get(k)? {
        Item::Block {
            kind: BlockKind::Function(n),
            end,
        } => Some((n, k + 1, (*end as usize).min(items.len()))),
        _ => None,
    }
}

/// Split the siblings `s..e` at top-level commas.
fn args(items: &[Item], s: usize, e: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = s;
    let mut i = s;
    while i < e {
        if matches!(items.get(i), Some(Item::Token(Token::Comma))) {
            out.push((start, i));
            start = i + 1;
        }
        i = next_sibling(items, i).max(i + 1);
    }
    out.push((start, e));
    out
}

fn breadth(items: &[Item], k: usize, len: LenFn<'_>) -> Option<TrackBreadth> {
    let it = items.get(k)?;
    if let Item::Token(Token::Dimension(n, u)) = it {
        if u.eq_ignore_ascii_case("fr") {
            // NaN and negative values are invalid.
            if n.value.is_nan() || n.value < 0.0 {
                return None;
            }
            let v = (n.value * 1024.0).round().min(1e9);
            return Some(TrackBreadth::Fr(v as u32));
        }
    }
    if let Some(n) = ident(it) {
        return match n.to_ascii_lowercase().as_str() {
            "auto" => Some(TrackBreadth::Auto),
            "min-content" => Some(TrackBreadth::MinContent),
            "max-content" => Some(TrackBreadth::MaxContent),
            _ => None,
        };
    }
    let l = len(items, k)?;
    // Negative track sizes are invalid (CSS Grid 1 §7.2.2).
    match l {
        Length::Px(v) | Length::Percent(v) if v < 0 => None,
        l => Some(TrackBreadth::Length(l)),
    }
}

/// `<track-size>` at `items[k]`.
fn track_size(items: &[Item], k: usize, len: LenFn<'_>) -> Option<TrackSize> {
    if let Some((name, s, e)) = function(items, k) {
        let name = name.to_ascii_lowercase();
        let a = args(items, s, e);
        match name.as_str() {
            "minmax" => {
                let [(s1, e1), (s2, e2)] = a.as_slice() else {
                    return None;
                };
                let (c1, c2) = (comps(items, *s1, *e1), comps(items, *s2, *e2));
                let ([k1], [k2]) = (c1.as_slice(), c2.as_slice()) else {
                    return None;
                };
                let min = breadth(items, *k1, len)?;
                let max = breadth(items, *k2, len)?;
                if matches!(min, TrackBreadth::Fr(_)) {
                    return None;
                }
                return Some(TrackSize { min, max });
            }
            "fit-content" => {
                let [(s1, e1)] = a.as_slice() else {
                    return None;
                };
                let c = comps(items, *s1, *e1);
                let [k1] = c.as_slice() else { return None };
                let l = len(items, *k1)?;
                return Some(TrackSize {
                    min: TrackBreadth::Auto,
                    max: TrackBreadth::FitContent(l),
                });
            }
            _ => {}
        }
    }
    match breadth(items, k, len)? {
        b @ TrackBreadth::Fr(_) => Some(TrackSize {
            min: TrackBreadth::Auto,
            max: b,
        }),
        b => Some(TrackSize { min: b, max: b }),
    }
}

/// A repeat count: an integer, or a math function giving one (`min(var(--n), 3)`).
fn repeat_count(items: &[Item], k: usize) -> Option<RepeatCount> {
    let it = items.get(k)?;
    if is_ident(it, "auto-fill") {
        return Some(RepeatCount::AutoFill);
    }
    if is_ident(it, "auto-fit") {
        return Some(RepeatCount::AutoFit);
    }
    let v = match it {
        Item::Token(Token::Number(n)) if n.is_integer => n.value,
        _ if crate::calc::is_math(items, k) => match crate::calc::eval(items, k, &|_, _| None)? {
            crate::calc::Calc::Num(n) => n.round(),
            crate::calc::Calc::Len { .. } => return None,
        },
        _ => return None,
    };
    (1.0..=f64::from(MAX_TRACKS))
        .contains(&v)
        .then_some(RepeatCount::Count(v as u16))
}

/// `none | <track-list> | <auto-track-list>` over `s..e` (CSS Grid 1 §7.2). `Some(empty)`
/// is `none`. At most one auto repeat, and then only fixed sizes (§7.2.3.2).
pub(crate) fn parse_tracks(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Arc<[TrackEntry]>> {
    let c = comps(items, s, e);
    if let [k] = c.as_slice() {
        if is_ident(&items[*k], "none") {
            return Some(no_tracks());
        }
    }
    let mut out: Vec<TrackEntry> = Vec::new();
    let mut count: u32 = 0;
    let mut auto_repeat = false;
    for &k in &c {
        // Line names are accepted and ignored.
        if matches!(
            items.get(k),
            Some(Item::Block {
                kind: BlockKind::Bracket,
                ..
            })
        ) {
            continue;
        }
        if let Some((name, fs, fe)) = function(items, k) {
            if name.eq_ignore_ascii_case("repeat") {
                let a = args(items, fs, fe);
                let [(s1, e1), (s2, e2)] = a.as_slice() else {
                    return None;
                };
                let cc = comps(items, *s1, *e1);
                let [ck] = cc.as_slice() else { return None };
                let n = repeat_count(items, *ck)?;
                let mut sizes = Vec::new();
                for k2 in comps(items, *s2, *e2) {
                    if matches!(
                        items.get(k2),
                        Some(Item::Block {
                            kind: BlockKind::Bracket,
                            ..
                        })
                    ) {
                        continue;
                    }
                    sizes.push(track_size(items, k2, len)?);
                }
                if sizes.is_empty() {
                    return None;
                }
                let reps = match n {
                    RepeatCount::Count(n) => u32::from(n),
                    _ => {
                        if auto_repeat {
                            return None;
                        }
                        auto_repeat = true;
                        1
                    }
                };
                count = count.saturating_add(reps.saturating_mul(sizes.len() as u32));
                out.push(TrackEntry::Repeat(n, Arc::from(sizes)));
                if count > MAX_TRACKS {
                    return None;
                }
                continue;
            }
        }
        out.push(TrackEntry::Single(track_size(items, k, len)?));
        count += 1;
        if count > MAX_TRACKS {
            return None;
        }
    }
    if out.is_empty() {
        return None;
    }
    if auto_repeat {
        // With an auto repeat every size must be fixed: a definite min or max breadth.
        let fixed = |t: &TrackSize| {
            matches!(t.min, TrackBreadth::Length(_)) || matches!(t.max, TrackBreadth::Length(_))
        };
        let ok = out.iter().all(|e| match e {
            TrackEntry::Single(t) => fixed(t),
            TrackEntry::Repeat(_, v) => v.iter().all(fixed),
        });
        if !ok {
            return None;
        }
    }
    Some(Arc::from(out))
}

/// `<track-size>+` for `grid-auto-columns` / `grid-auto-rows`.
pub(crate) fn parse_auto_tracks(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Arc<[TrackSize]>> {
    let c = comps(items, s, e);
    if c.is_empty() || c.len() > MAX_TRACKS as usize {
        return None;
    }
    let v = c
        .iter()
        .map(|&k| track_size(items, k, len))
        .collect::<Option<Vec<_>>>()?;
    Some(Arc::from(v))
}

/// `none | <string>+` (CSS Grid 1 §7.3). `Some(None)` is `none`.
pub(crate) fn parse_areas(items: &[Item], s: usize, e: usize) -> Option<Option<GridAreas>> {
    let c = comps(items, s, e);
    if let [k] = c.as_slice() {
        if is_ident(&items[*k], "none") {
            return Some(None);
        }
    }
    let mut grid: Vec<Vec<Option<String>>> = Vec::new();
    for &k in &c {
        let Item::Token(Token::String(text)) = &items[k] else {
            return None;
        };
        let row = area_row(text)?;
        if row.is_empty() || grid.first().is_some_and(|r| r.len() != row.len()) {
            return None;
        }
        grid.push(row);
        if grid.len() > MAX_TRACKS as usize {
            return None;
        }
    }
    let rows = grid.len();
    let cols = grid.first().map_or(0, Vec::len);
    if rows == 0 || cols > MAX_TRACKS as usize {
        return None;
    }
    // Each name must cover exactly the rectangle spanned by its cells.
    let mut areas: Vec<(Arc<str>, [u16; 4])> = Vec::new();
    for (r, row) in grid.iter().enumerate() {
        for (cidx, cell) in row.iter().enumerate() {
            let Some(name) = cell else { continue };
            if let Some((_, rect)) = areas.iter_mut().find(|(n, _)| &**n == name.as_str()) {
                rect[0] = rect[0].min(r as u16);
                rect[1] = rect[1].max(r as u16 + 1);
                rect[2] = rect[2].min(cidx as u16);
                rect[3] = rect[3].max(cidx as u16 + 1);
            } else {
                if areas.len() >= 4096 {
                    return None;
                }
                areas.push((
                    Arc::from(name.as_str()),
                    [r as u16, r as u16 + 1, cidx as u16, cidx as u16 + 1],
                ));
            }
        }
    }
    for (name, [r0, r1, c0, c1]) in &areas {
        let cells = usize::from(r1 - r0) * usize::from(c1 - c0);
        let mut count = 0usize;
        for row in grid.get(usize::from(*r0)..usize::from(*r1))? {
            for cell in row.get(usize::from(*c0)..usize::from(*c1))? {
                if cell.as_deref() != Some(&**name) {
                    return None;
                }
                count += 1;
            }
        }
        if count != cells {
            return None;
        }
    }
    Some(Some(GridAreas {
        rows: rows as u16,
        columns: cols as u16,
        areas: Arc::from(areas),
    }))
}

/// The cells of one `grid-template-areas` string: names, `None` for null cells (runs of
/// `.`); `None` for a trash token.
fn area_row(text: &str) -> Option<Vec<Option<String>>> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '.' {
            while chars.peek() == Some(&'.') {
                chars.next();
            }
            out.push(None);
        } else if c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
            let mut name = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_alphanumeric() || d == '-' || d == '_' || !d.is_ascii() {
                    name.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            out.push(Some(name));
        } else {
            return None;
        }
        if out.len() > MAX_TRACKS as usize {
            return None;
        }
    }
    Some(out)
}

/// `[ row | column ] || dense`.
pub(crate) fn parse_auto_flow(items: &[Item], s: usize, e: usize) -> Option<GridAutoFlow> {
    let c = comps(items, s, e);
    if c.is_empty() || c.len() > 2 {
        return None;
    }
    let mut flow = GridAutoFlow::default();
    let (mut dir, mut dense) = (false, false);
    for k in c {
        let n = ident(&items[k])?.to_ascii_lowercase();
        match n.as_str() {
            "row" | "column" if !dir => {
                dir = true;
                flow.column = n == "column";
            }
            "dense" if !dense => {
                dense = true;
                flow.dense = true;
            }
            _ => return None,
        }
    }
    Some(flow)
}

/// `<grid-line>` over `s..e` (CSS Grid 1 §8.3).
pub(crate) fn parse_line(items: &[Item], s: usize, e: usize) -> Option<GridLine> {
    let c = comps(items, s, e);
    let int = |k: usize| match items.get(k) {
        Some(Item::Token(Token::Number(n))) if n.is_integer => {
            Some(n.value.clamp(-f64::from(MAX_LINE), f64::from(MAX_LINE)) as i32)
        }
        _ => None,
    };
    let name = |k: usize| {
        ident(items.get(k)?)
            .filter(|n| {
                !["auto", "span", "inherit", "initial", "unset", "default"]
                    .iter()
                    .any(|r| n.eq_ignore_ascii_case(r))
            })
            .map(Arc::<str>::from)
    };
    match c.as_slice() {
        [k] if is_ident(&items[*k], "auto") => Some(GridLine::Auto),
        [k] => match int(*k) {
            Some(0) => None,
            Some(n) => Some(GridLine::Line(n)),
            None => name(*k).map(GridLine::Area),
        },
        [a, b] if is_ident(&items[*a], "span") || is_ident(&items[*b], "span") => {
            let other = if is_ident(&items[*a], "span") { *b } else { *a };
            match int(other) {
                Some(n) if n > 0 => Some(GridLine::Span(n as u16)),
                Some(_) => None,
                // `span <name>`: named lines are not supported; span one track.
                None => name(other).map(|_| GridLine::Span(1)),
            }
        }
        // `<integer> <name>`: the nth line named `name`; approximated as the integer.
        [a, b] => {
            let n = int(*a)
                .filter(|_| name(*b).is_some())
                .or_else(|| int(*b).filter(|_| name(*a).is_some()));
            match n {
                Some(n) if n != 0 => Some(GridLine::Line(n)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Split `s..e` at top-level `/` delimiters into at most `max` parts.
pub(crate) fn slash_parts(
    items: &[Item],
    s: usize,
    e: usize,
    max: usize,
) -> Option<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let mut start = s;
    let mut i = s;
    let e = e.min(items.len());
    while i < e {
        if matches!(items.get(i), Some(Item::Token(Token::Delim('/')))) {
            out.push((start, i));
            start = i + 1;
        }
        i = next_sibling(items, i).max(i + 1);
    }
    out.push((start, e));
    (out.len() <= max && out.iter().all(|&(a, b)| !comps(items, a, b).is_empty())).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax;

    fn any_len(items: &[Item], k: usize) -> Option<Length> {
        match items.get(k)? {
            Item::Token(Token::Dimension(n, u)) if &**u == "px" => {
                Some(Length::Px((n.value * 64.0) as i32))
            }
            Item::Token(Token::Percentage(n)) => Some(Length::Percent((n.value * 64.0) as i32)),
            Item::Token(Token::Number(n)) if n.value == 0.0 => Some(Length::Px(0)),
            _ => None,
        }
    }

    fn tracks(src: &str) -> Option<Arc<[TrackEntry]>> {
        let items = syntax::tokenize_items(src, 10_000, 100).0;
        parse_tracks(&items, 0, items.len(), &any_len)
    }

    #[test]
    fn track_lists() {
        let t = tracks("repeat(2, minmax(0, 1fr))").expect("valid");
        assert_eq!(
            &*t,
            &[TrackEntry::Repeat(
                RepeatCount::Count(2),
                Arc::from(vec![TrackSize {
                    min: TrackBreadth::Length(Length::Px(0)),
                    max: TrackBreadth::Fr(1024)
                }])
            )]
        );
        let t = tracks("[a] 56px [b] 1fr auto fit-content(40%)").expect("valid");
        assert_eq!(t.len(), 4);
        assert_eq!(
            t[1],
            TrackEntry::Single(TrackSize {
                min: TrackBreadth::Auto,
                max: TrackBreadth::Fr(1024)
            })
        );
        assert!(tracks("repeat(auto-fit, minmax(220px, 1fr))").is_some());
        assert_eq!(tracks("none").map(|t| t.len()), Some(0));
        assert!(tracks("repeat(min(4, 3), 1fr)").is_some());
    }

    #[test]
    fn invalid_track_lists() {
        for s in [
            "",
            "minmax(1fr, 2fr)",
            "-1px",
            "repeat(0, 1fr)",
            "repeat(auto-fill, 1fr)",
            "repeat(auto-fill, 10px) repeat(auto-fit, 10px)",
            "repeat(5000, 1px)",
            "subgrid",
            "1px foo",
        ] {
            assert!(tracks(s).is_none(), "{s}");
        }
    }

    #[test]
    fn areas() {
        let items = syntax::tokenize_items(r#""av num" "star star" ". name""#, 1000, 10).0;
        let a = parse_areas(&items, 0, items.len())
            .expect("valid")
            .expect("areas");
        assert_eq!((a.rows, a.columns), (3, 2));
        let star = a.areas.iter().find(|(n, _)| &**n == "star").expect("star");
        assert_eq!(star.1, [1, 2, 0, 2]);
        for bad in [r#""a b" "c""#, r#""a b" "b a""#, r#""a ! b""#] {
            let items = syntax::tokenize_items(bad, 1000, 10).0;
            assert!(parse_areas(&items, 0, items.len()).is_none(), "{bad}");
        }
    }

    #[test]
    fn lines() {
        let line = |s: &str| {
            let items = syntax::tokenize_items(s, 100, 10).0;
            parse_line(&items, 0, items.len())
        };
        assert_eq!(line("auto"), Some(GridLine::Auto));
        assert_eq!(line("-1"), Some(GridLine::Line(-1)));
        assert_eq!(line("span 2"), Some(GridLine::Span(2)));
        assert_eq!(line("2 span"), Some(GridLine::Span(2)));
        assert_eq!(line("hero"), Some(GridLine::Area(Arc::from("hero"))));
        assert_eq!(line("0"), None);
        assert_eq!(line("span 0"), None);
        assert_eq!(line("span auto"), None);
    }
}
