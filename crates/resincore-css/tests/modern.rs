//! Modern CSS values (modern-css design §3): math functions in lengths and the viewport-unit
//! variants.

use resincore_css::{
    ComputedStyle, CssLimits, Length, Origin, PX, StyleEngine, Styles, Viewport, parse_stylesheet,
};
use resincore_dom::{Document, NodeId};
use resincore_html::{ParseOptions, parse_str};

fn styled(css: &str) -> (Document, Styles) {
    let html = "<!DOCTYPE html><html style='font-size:10px'><body><div id=p style='font-size:20px'><div id=c></div></div>";
    let d = parse_str(html, &ParseOptions::default()).document;
    let mut engine = StyleEngine::new(Viewport::from_px(1000, 500));
    let (sheet, _) = parse_stylesheet(css, Origin::Author, &CssLimits::default());
    engine.add_sheet(sheet);
    let styles = engine.style_document(&d);
    (d, styles)
}

fn by_id(d: &Document, id: &str) -> NodeId {
    let root = d.get(d.root()).expect("root");
    root.descendants()
        .find(|n| n.is_element() && n.attr(resincore_common::atoms::ID) == Some(id))
        .expect("element")
        .id()
}

fn child(css: &str) -> ComputedStyle {
    let (d, s) = styled(&format!("#c {{ {css} }}"));
    s.get(by_id(&d, "c")).expect("style").clone()
}

fn px(v: f64) -> Length {
    Length::Px((v * PX as f64).round() as i32)
}

#[test]
fn calc_lengths() {
    assert_eq!(
        child("width: calc(100% - 20px)").width,
        Length::Calc(-20 * PX, 6400)
    );
    assert_eq!(child("width: calc(2em + 1rem)").width, px(50.0));
    assert_eq!(child("width: calc(50%)").width, Length::Percent(50 * 64));
    assert_eq!(child("width: calc(10vw / 2)").width, px(50.0));
    assert_eq!(child("margin-left: calc(-1 * 8px)").margin.left, px(-8.0));
    assert_eq!(child("padding: calc(1px + 2px) 0").padding.top, px(3.0));
    assert_eq!(child("gap: calc(1em / 4)").row_gap, px(5.0));
    // A negative result is clamped for a property without negative values.
    assert_eq!(child("width: calc(1px - 5px)").width, px(0.0));
}

#[test]
fn comparison_functions() {
    assert_eq!(child("width: min(1500px, 100vw)").width, px(1000.0));
    assert_eq!(child("width: max(10px, 2em)").width, px(40.0));
    assert_eq!(
        child("font-size: clamp(22px, 3vw, 34px)").font_size,
        30 * PX
    );
    assert_eq!(
        child("font-size: clamp(22px, 1vw, 34px)").font_size,
        22 * PX
    );
    assert_eq!(
        child("max-height: min(760px, 100dvh - 40px)").max_height,
        px(460.0)
    );
    // `em` in `font-size` is the parent's font size; percentages fold into px.
    assert_eq!(child("font-size: calc(1em + 50%)").font_size, 30 * PX);
    assert_eq!(
        child("line-height: calc(1em + 10%)").line_height,
        resincore_css::LineHeight::Px(22 * PX)
    );
}

#[test]
fn math_with_var() {
    let c = child("--gut: 16px; width: min(640px, calc(100vw - 2 * var(--gut)))");
    assert_eq!(c.width, px(640.0));
    let c = child("--p: 0.5; top: calc(var(--p, 0) * 100%)");
    assert_eq!(c.inset.top, Length::Percent(50 * 64));
}

#[test]
fn invalid_math_is_dropped_or_unset() {
    // Malformed at parse time: the earlier declaration stays.
    for bad in [
        "calc(1px+2px)",
        "calc(1px * 2px)",
        "calc(5)",
        "calc(1px / 0)",
        "clamp(1px, 2px)",
        "calc(1deg)",
    ] {
        let c = child(&format!("width: 7px; width: {bad}"));
        assert_eq!(c.width, px(7.0), "{bad}");
    }
    // Mixing percentages and lengths in a comparison is decided only at layout time, which
    // this engine does not do: invalid at computed-value time (`unset` → `auto`).
    let c = child("width: 7px; width: min(100%, 600px)");
    assert_eq!(c.width, Length::Auto);
}

#[test]
fn viewport_unit_variants() {
    for u in ["vh", "svh", "lvh", "dvh"] {
        assert_eq!(child(&format!("height: 10{u}")).height, px(50.0), "{u}");
    }
    for u in ["vw", "svw", "lvw", "dvw"] {
        assert_eq!(child(&format!("width: 10{u}")).width, px(100.0), "{u}");
    }
}

#[test]
fn nested_math_is_bounded() {
    let deep = format!("width: {}1px{}", "calc(".repeat(5000), ")".repeat(5000));
    let c = child(&format!("width: 3px; {deep}"));
    assert_eq!(c.width, px(3.0));
}

// ---------------------------------------------------------------- grid

use resincore_css::AlignItems;
use resincore_css::grid::{GridLine, RepeatCount, TrackBreadth, TrackEntry, TrackSize};

#[test]
fn grid_template_columns_compute_lengths() {
    let c = child("grid-template-columns: 2em minmax(0, 1fr) repeat(2, calc(10vw - 1rem))");
    assert_eq!(
        &*c.grid_template_columns,
        &[
            TrackEntry::Single(TrackSize {
                min: TrackBreadth::Length(px(40.0)),
                max: TrackBreadth::Length(px(40.0))
            }),
            TrackEntry::Single(TrackSize {
                min: TrackBreadth::Length(px(0.0)),
                max: TrackBreadth::Fr(1024)
            }),
            TrackEntry::Repeat(
                RepeatCount::Count(2),
                std::sync::Arc::from(vec![TrackSize {
                    min: TrackBreadth::Length(px(90.0)),
                    max: TrackBreadth::Length(px(90.0))
                }])
            ),
        ]
    );
    let c = child("grid-template-columns: 1px; grid-template-columns: repeat(auto-fill, 1fr)");
    assert_eq!(c.grid_template_columns.len(), 1, "invalid value dropped");
    let c = child("--n: 3; grid-template-columns: repeat(var(--n), 1fr)");
    assert!(matches!(
        &c.grid_template_columns[0],
        TrackEntry::Repeat(RepeatCount::Count(3), _)
    ));
}

#[test]
fn grid_placement_shorthands() {
    let c = child("grid-column: 1 / -1; grid-row: span 2");
    assert_eq!(c.grid_column, (GridLine::Line(1), GridLine::Line(-1)));
    assert_eq!(c.grid_row, (GridLine::Span(2), GridLine::Auto));
    let c = child("grid-area: 1 / 1 / 3");
    assert_eq!(c.grid_row, (GridLine::Line(1), GridLine::Line(3)));
    assert_eq!(c.grid_column, (GridLine::Line(1), GridLine::Auto));
    let c = child("grid-area: hero");
    let hero = GridLine::Area(std::sync::Arc::from("hero"));
    assert_eq!(c.grid_row, (hero.clone(), hero.clone()));
    assert_eq!(c.grid_column, (hero.clone(), hero));
    let c = child("grid-template-areas: 'a b' 'c c'");
    let areas = c.grid_template_areas.expect("areas");
    assert_eq!((areas.rows, areas.columns), (2, 2));
}

#[test]
fn place_shorthands() {
    let c = child("place-items: center");
    assert_eq!(
        (c.align_items, c.justify_items),
        (AlignItems::Center, AlignItems::Center)
    );
    let c = child("place-self: end start");
    assert_eq!(
        (c.align_self, c.justify_self),
        (Some(AlignItems::End), Some(AlignItems::Start))
    );
    let c = child("justify-items: right");
    assert_eq!(c.justify_items, AlignItems::End);
}

#[test]
fn multicol_properties() {
    use resincore_css::{ColumnFill, MAX_COLUMN_COUNT};
    assert_eq!(child("column-count: 3").column_count, Some(3));
    assert_eq!(child("column-count: 0").column_count, None);
    assert_eq!(child("column-count: -2").column_count, None);
    assert_eq!(child("column-count: 2.5").column_count, None);
    assert_eq!(
        child("column-count: 99999999").column_count,
        Some(MAX_COLUMN_COUNT)
    );
    assert_eq!(child("column-width: 10em").column_width, px(200.0));
    assert_eq!(child("column-width: -1px").column_width, Length::Auto);
    assert_eq!(child("column-width: 50%").column_width, Length::Auto);
    assert_eq!(child("column-fill: auto").column_fill, ColumnFill::Auto);
    assert_eq!(
        child("column-fill: balance-all").column_fill,
        ColumnFill::Balance
    );
    // `columns`: width || count, `auto` fills the other slot.
    let s = child("columns: 12em 2");
    assert_eq!((s.column_width, s.column_count), (px(240.0), Some(2)));
    let s = child("columns: 3 auto");
    assert_eq!((s.column_width, s.column_count), (Length::Auto, Some(3)));
    let s = child("columns: 100px");
    assert_eq!((s.column_width, s.column_count), (px(100.0), None));
    let s = child("columns: 0");
    assert_eq!((s.column_width, s.column_count), (px(0.0), None));
    // Invalid: two counts, two widths, three values; the declaration is dropped.
    for bad in ["columns: 2 3", "columns: 1px 2px", "columns: 1 2px auto"] {
        let s = child(&format!("columns: 5 7px; {bad}"));
        assert_eq!(
            (s.column_width, s.column_count),
            (px(7.0), Some(5)),
            "{bad}"
        );
    }
    // Not inherited.
    let (d, s) = styled("#p { column-count: 2 }");
    assert_eq!(s.get(by_id(&d, "c")).expect("style").column_count, None);
}

#[test]
fn grid_named_lines_and_shorthands() {
    use std::sync::Arc;
    let c =
        child("grid-template-columns: [full-start] 1fr [content-start] 2fr [content-end full-end]");
    assert_eq!(c.grid_template_columns.len(), 5);
    assert!(matches!(&c.grid_template_columns[4], TrackEntry::Names(n) if n.len() == 2));
    let c = child("grid-column: 2 col / span col");
    assert_eq!(
        c.grid_column,
        (
            GridLine::Named(Arc::from("col"), 2),
            GridLine::SpanNamed(Arc::from("col"), 1)
        )
    );

    // `grid-template` with areas: one row size per string (`auto` when omitted).
    let c = child(r#"grid-template: [top] "a a" 40px [mid] "b c" / 1fr 2fr"#);
    let areas = c.grid_template_areas.clone().expect("areas");
    assert_eq!((areas.rows, areas.columns), (2, 2));
    let rows: Vec<_> = c
        .grid_template_rows
        .iter()
        .filter(|e| !matches!(e, TrackEntry::Names(_)))
        .cloned()
        .collect();
    assert_eq!(
        rows,
        vec![
            TrackEntry::Single(TrackSize {
                min: TrackBreadth::Length(px(40.0)),
                max: TrackBreadth::Length(px(40.0))
            }),
            TrackEntry::Single(TrackSize::AUTO),
        ]
    );
    assert_eq!(c.grid_template_columns.len(), 2);

    // `grid`: a template, or auto-flow on one side.
    let c = child("grid-auto-flow: column; grid: 'x y' / 10px 20px");
    assert!(c.grid_template_areas.is_some());
    assert!(!c.grid_auto_flow.column, "grid resets the flow");
    let c = child("grid: auto-flow dense 30px / repeat(3, 1fr)");
    assert!(!c.grid_auto_flow.column && c.grid_auto_flow.dense);
    assert_eq!(c.grid_auto_rows.len(), 1);
    assert!(c.grid_template_rows.is_empty());
    assert_eq!(c.grid_template_columns.len(), 1);
    let c = child("grid: 100px 1fr / auto-flow");
    assert!(c.grid_auto_flow.column && !c.grid_auto_flow.dense);
    assert_eq!(c.grid_template_rows.len(), 2);
    let c = child("grid: none");
    assert!(c.grid_template_rows.is_empty() && c.grid_template_areas.is_none());
    // Invalid values drop the declaration.
    for bad in [
        "grid: auto-flow / auto-flow",
        "grid: 1px / dense",
        "grid: 'a' 'b c'",
        "grid-template: 'a' 10px 20px",
        "grid-template: [a] 'x' [b] [c]",
    ] {
        let c = child(&format!("grid-template-columns: 7px; {bad}"));
        assert_eq!(c.grid_template_columns.len(), 1, "{bad}");
    }
}
