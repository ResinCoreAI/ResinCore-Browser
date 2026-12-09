//! Phase-3 properties (phase-3 design §6.1, §8, §9; WP-L0, acceptance §20.3 row L0): one test
//! per property for parse + compute + inherit, the shorthands, `display` inner types and
//! blockification, presentational hints and the form-control UA sheet.

use std::fmt::Debug;

use resincore_css::{
    AlignContent, AlignItems, AspectRatio, BorderCollapse, BorderStyle, CaptionSide, ComputedStyle,
    CssLimits, Cursor, Display, DisplayInside, EmptyCells, FlexBasis, FlexDirection, FlexWrap,
    Float, FontFamily, JustifyContent, Length, ListStyleType, MAX_FLEX_FACTOR, Origin, Overflow,
    PX, PointerEvents, Rgba, StyleEngine, StyleOptions, Styles, TableLayout, TextAlign,
    TextDecorationLine, TextWrapStyle, VerticalAlign, Viewport, WhiteSpace, parse_stylesheet,
};
use resincore_dom::{Document, NodeId};
use resincore_html::{ParseOptions, parse_str};

fn style_opts(html: &str, css: &str, options: StyleOptions) -> (Document, Styles) {
    let d = parse_str(html, &ParseOptions::default()).document;
    let mut engine = StyleEngine::new(Viewport::from_px(800, 600));
    engine.set_options(options);
    let (sheet, errors) = parse_stylesheet(css, Origin::Author, &CssLimits::default());
    assert!(errors.len() < 1000);
    engine.add_sheet(sheet);
    let styles = engine.style_document(&d);
    (d, styles)
}

fn by_id(d: &Document, id: &str) -> NodeId {
    let root = d.get(d.root()).expect("root");
    root.descendants()
        .find(|n| n.is_element() && n.attr(resincore_common::atoms::ID) == Some(id))
        .unwrap_or_else(|| panic!("no element #{id}"))
        .id()
}

fn get(d: &Document, s: &Styles, id: &str) -> ComputedStyle {
    s.get(by_id(d, id))
        .unwrap_or_else(|| panic!("#{id} has no style"))
        .clone()
}

/// Styles of `#p` and its child `#c` with the given declarations.
fn pc(parent: &str, child: &str) -> (ComputedStyle, ComputedStyle) {
    let html = "<!DOCTYPE html><body><div id=p><div id=c></div></div>";
    let css = format!("#p {{ {parent} }} #c {{ {child} }}");
    let (d, s) = style_opts(html, &css, StyleOptions::default());
    (get(&d, &s, "p"), get(&d, &s, "c"))
}

/// Parse + compute + inherit for one longhand:
/// - the initial value,
/// - every `(value, computed)` case,
/// - every invalid value is dropped (the earlier valid declaration stays),
/// - inheritance (by default, `inherit`, `initial`, `unset`).
fn check<T: PartialEq + Debug + Copy>(
    prop: &str,
    field: fn(&ComputedStyle) -> T,
    initial: T,
    cases: &[(&str, T)],
    invalid: &[&str],
    inherited: bool,
) {
    let (_, c) = pc("", "");
    assert_eq!(field(&c), initial, "{prop}: initial value");
    for (v, want) in cases {
        let (_, c) = pc("", &format!("{prop}: {v}"));
        assert_eq!(field(&c), *want, "{prop}: {v}");
        // Case-insensitive keywords.
        let (_, c) = pc("", &format!("{prop}: {}", v.to_ascii_uppercase()));
        if !v.contains("url(") {
            assert_eq!(
                field(&c),
                *want,
                "{prop}: {} (uppercase)",
                v.to_ascii_uppercase()
            );
        }
    }
    let (first, first_want) = cases[0];
    for bad in invalid {
        let (_, c) = pc("", &format!("{prop}: {first}; {prop}: {bad}"));
        assert_eq!(field(&c), first_want, "{prop}: `{bad}` must be invalid");
    }
    // Pick a case whose value differs from the initial one.
    let (v, want) = cases
        .iter()
        .find(|(_, w)| *w != initial)
        .copied()
        .unwrap_or((first, first_want));
    let decl = format!("{prop}: {v}");
    let (p, c) = pc(&decl, "");
    assert_eq!(field(&p), want, "{prop}: parent");
    assert_eq!(
        field(&c),
        if inherited { want } else { initial },
        "{prop}: inherited by default = {inherited}"
    );
    let (_, c) = pc(&decl, &format!("{prop}: inherit"));
    assert_eq!(field(&c), want, "{prop}: inherit");
    let (_, c) = pc(&decl, &format!("{prop}: initial"));
    assert_eq!(field(&c), initial, "{prop}: initial");
    let (_, c) = pc(&decl, &format!("{prop}: unset"));
    assert_eq!(
        field(&c),
        if inherited { want } else { initial },
        "{prop}: unset"
    );
}

const RED: Rgba = Rgba::new(255, 0, 0, 255);
const BLUE: Rgba = Rgba::new(0, 0, 255, 255);

#[test]
fn z_index() {
    check(
        "z-index",
        |s| s.z_index,
        None,
        &[
            ("5", Some(5)),
            ("auto", None),
            ("-3", Some(-3)),
            ("0", Some(0)),
            ("99999999999", Some(i32::MAX)),
        ],
        &["1.5", "1px", "foo", "1 2"],
        false,
    );
}

#[test]
fn opacity() {
    check(
        "opacity",
        |s| s.opacity,
        255,
        &[
            ("0.5", 128),
            ("1", 255),
            ("0", 0),
            ("2", 255),
            ("-1", 0),
            ("50%", 128),
            ("0.999", 254),
        ],
        &["1px", "auto", "none"],
        false,
    );
}

#[test]
fn vertical_align() {
    check(
        "vertical-align",
        |s| s.vertical_align,
        VerticalAlign::Baseline,
        &[
            ("middle", VerticalAlign::Middle),
            ("baseline", VerticalAlign::Baseline),
            ("sub", VerticalAlign::Sub),
            ("super", VerticalAlign::Super),
            ("text-top", VerticalAlign::TextTop),
            ("text-bottom", VerticalAlign::TextBottom),
            ("top", VerticalAlign::Top),
            ("bottom", VerticalAlign::Bottom),
            ("3px", VerticalAlign::Length(Length::Px(3 * PX))),
            ("-1em", VerticalAlign::Length(Length::Px(-16 * PX))),
            ("50%", VerticalAlign::Length(Length::Percent(50 * 64))),
        ],
        &["center", "auto", "left"],
        false,
    );
}

#[test]
fn text_decoration_color() {
    check(
        "text-decoration-color",
        |s| s.text_decoration_color,
        Rgba::BLACK,
        &[("red", RED), ("#00f", BLUE), ("currentcolor", Rgba::BLACK)],
        &["1px", "underline"],
        false,
    );
    // The initial value and `currentcolor` follow the element's own `color`.
    let (_, c) = pc("color: red", "");
    assert_eq!(c.text_decoration_color, RED);
    let (_, c) = pc("", "color: blue; text-decoration-color: currentcolor");
    assert_eq!(c.text_decoration_color, BLUE);
    let (_, c) = pc("text-decoration-color: red", "color: blue");
    assert_eq!(c.text_decoration_color, BLUE, "not inherited");
}

#[test]
fn flex_direction() {
    check(
        "flex-direction",
        |s| s.flex_direction,
        FlexDirection::Row,
        &[
            ("column", FlexDirection::Column),
            ("row", FlexDirection::Row),
            ("row-reverse", FlexDirection::RowReverse),
            ("column-reverse", FlexDirection::ColumnReverse),
        ],
        &["left", "wrap", "1"],
        false,
    );
}

#[test]
fn flex_wrap() {
    check(
        "flex-wrap",
        |s| s.flex_wrap,
        FlexWrap::Nowrap,
        &[
            ("wrap", FlexWrap::Wrap),
            ("nowrap", FlexWrap::Nowrap),
            ("wrap-reverse", FlexWrap::WrapReverse),
        ],
        &["auto", "row"],
        false,
    );
}

#[test]
fn flex_grow() {
    check(
        "flex-grow",
        |s| s.flex_grow,
        0,
        &[
            ("1", 1024),
            ("0.5", 512),
            ("2.25", 2304),
            ("0", 0),
            ("1e9", MAX_FLEX_FACTOR),
        ],
        &["-1", "1px", "auto"],
        false,
    );
}

#[test]
fn flex_shrink() {
    check(
        "flex-shrink",
        |s| s.flex_shrink,
        1024,
        &[("0", 0), ("1", 1024), ("3", 3072)],
        &["-1", "1px", "auto"],
        false,
    );
}

#[test]
fn flex_basis() {
    check(
        "flex-basis",
        |s| s.flex_basis,
        FlexBasis::Auto,
        &[
            ("10px", FlexBasis::Length(Length::Px(10 * PX))),
            ("auto", FlexBasis::Auto),
            ("content", FlexBasis::Content),
            ("min-content", FlexBasis::MinContent),
            ("max-content", FlexBasis::MaxContent),
            ("fit-content", FlexBasis::FitContent),
            ("50%", FlexBasis::Length(Length::Percent(50 * 64))),
            ("0", FlexBasis::Length(Length::Px(0))),
            ("2em", FlexBasis::Length(Length::Px(32 * PX))),
        ],
        &["-1px", "none", "1"],
        false,
    );
}

#[test]
fn justify_content() {
    check(
        "justify-content",
        |s| s.justify_content,
        JustifyContent::Normal,
        &[
            ("center", JustifyContent::Center),
            ("normal", JustifyContent::Normal),
            ("flex-start", JustifyContent::FlexStart),
            ("flex-end", JustifyContent::FlexEnd),
            ("space-between", JustifyContent::SpaceBetween),
            ("space-around", JustifyContent::SpaceAround),
            ("space-evenly", JustifyContent::SpaceEvenly),
            ("stretch", JustifyContent::Stretch),
            ("start", JustifyContent::Start),
            ("end", JustifyContent::End),
            ("left", JustifyContent::Left),
            ("right", JustifyContent::Right),
        ],
        &["baseline", "safe center", "auto"],
        false,
    );
}

#[test]
fn align_items() {
    check(
        "align-items",
        |s| s.align_items,
        AlignItems::Normal,
        &[
            ("center", AlignItems::Center),
            ("normal", AlignItems::Normal),
            ("stretch", AlignItems::Stretch),
            ("flex-start", AlignItems::FlexStart),
            ("flex-end", AlignItems::FlexEnd),
            ("baseline", AlignItems::Baseline),
            ("first baseline", AlignItems::Baseline),
            ("last baseline", AlignItems::LastBaseline),
            ("start", AlignItems::Start),
            ("end", AlignItems::End),
            ("self-start", AlignItems::SelfStart),
            ("self-end", AlignItems::SelfEnd),
        ],
        &["auto", "last-baseline", "space-between", "baseline last"],
        false,
    );
}

#[test]
fn align_self() {
    check(
        "align-self",
        |s| s.align_self,
        None,
        &[
            ("center", Some(AlignItems::Center)),
            ("auto", None),
            ("stretch", Some(AlignItems::Stretch)),
            ("last baseline", Some(AlignItems::LastBaseline)),
        ],
        &["space-around", "left"],
        false,
    );
}

#[test]
fn align_content() {
    check(
        "align-content",
        |s| s.align_content,
        AlignContent::Normal,
        &[
            ("space-between", AlignContent::SpaceBetween),
            ("normal", AlignContent::Normal),
            ("stretch", AlignContent::Stretch),
            ("center", AlignContent::Center),
            ("flex-start", AlignContent::FlexStart),
            ("flex-end", AlignContent::FlexEnd),
            ("space-around", AlignContent::SpaceAround),
            ("space-evenly", AlignContent::SpaceEvenly),
            ("last baseline", AlignContent::LastBaseline),
        ],
        &["self-start", "auto"],
        false,
    );
}

#[test]
fn order() {
    check(
        "order",
        |s| s.order,
        0,
        &[("3", 3), ("-2", -2), ("0", 0)],
        &["1.5", "auto", "1px"],
        false,
    );
}

#[test]
fn row_gap() {
    check(
        "row-gap",
        |s| s.row_gap,
        Length::Auto,
        &[
            ("10px", Length::Px(10 * PX)),
            ("normal", Length::Auto),
            ("5%", Length::Percent(5 * 64)),
        ],
        &["-1px", "auto"],
        false,
    );
    let (_, c) = pc("", "grid-row-gap: 2px");
    assert_eq!(c.row_gap, Length::Px(2 * PX), "legacy alias");
}

#[test]
fn column_gap() {
    check(
        "column-gap",
        |s| s.column_gap,
        Length::Auto,
        &[
            ("1em", Length::Px(16 * PX)),
            ("normal", Length::Auto),
            ("5%", Length::Percent(5 * 64)),
        ],
        &["-1px", "auto"],
        false,
    );
    let (_, c) = pc("", "grid-column-gap: 2px");
    assert_eq!(c.column_gap, Length::Px(2 * PX), "legacy alias");
}

#[test]
fn border_collapse() {
    check(
        "border-collapse",
        |s| s.border_collapse,
        BorderCollapse::Separate,
        &[
            ("collapse", BorderCollapse::Collapse),
            ("separate", BorderCollapse::Separate),
        ],
        &["auto", "none"],
        true,
    );
}

#[test]
fn border_spacing() {
    check(
        "border-spacing",
        |s| s.border_spacing,
        (0, 0),
        &[
            ("2px", (2 * PX, 2 * PX)),
            ("1px 3px", (PX, 3 * PX)),
            ("1em", (16 * PX, 16 * PX)),
            ("0", (0, 0)),
        ],
        &["-1px", "10%", "1px 2px 3px", "auto"],
        true,
    );
}

#[test]
fn table_layout() {
    check(
        "table-layout",
        |s| s.table_layout,
        TableLayout::Auto,
        &[("fixed", TableLayout::Fixed), ("auto", TableLayout::Auto)],
        &["none", "1px"],
        false,
    );
}

#[test]
fn caption_side() {
    check(
        "caption-side",
        |s| s.caption_side,
        CaptionSide::Top,
        &[("bottom", CaptionSide::Bottom), ("top", CaptionSide::Top)],
        &["left", "auto"],
        true,
    );
}

#[test]
fn empty_cells() {
    check(
        "empty-cells",
        |s| s.empty_cells,
        EmptyCells::Show,
        &[("hide", EmptyCells::Hide), ("show", EmptyCells::Show)],
        &["none", "auto"],
        true,
    );
}

#[test]
fn aspect_ratio() {
    let r = |auto, ratio| AspectRatio { auto, ratio };
    check(
        "aspect-ratio",
        |s| s.aspect_ratio,
        AspectRatio::AUTO,
        &[
            ("16 / 9", r(false, Some((16384, 9216)))),
            ("auto", AspectRatio::AUTO),
            ("2", r(false, Some((2048, 1024)))),
            ("auto 1/1", r(true, Some((1024, 1024)))),
            ("1/1 auto", r(true, Some((1024, 1024)))),
            ("1.5", r(false, Some((1536, 1024)))),
            ("0 / 1", r(false, None)),
        ],
        &["-1", "1 /", "auto auto", "1px", "1/2/3"],
        false,
    );
}

#[test]
fn cursor() {
    check(
        "cursor",
        |s| s.cursor,
        Cursor::Auto,
        &[
            ("pointer", Cursor::Pointer),
            ("auto", Cursor::Auto),
            ("text", Cursor::Text),
            ("default", Cursor::Default),
            ("none", Cursor::None),
            ("not-allowed", Cursor::NotAllowed),
            ("ew-resize", Cursor::EwResize),
            ("zoom-in", Cursor::ZoomIn),
            ("url(x.png), pointer", Cursor::Pointer),
            ("url(a.cur) 2 3, url(b.cur), move", Cursor::Move),
        ],
        &["url(x.png)", "pointer, text", "hand", "url(x) 1, wait"],
        true,
    );
    // Links get `cursor: pointer` from the UA sheet.
    let (d, s) = style_opts(
        "<a id=a href=x>l</a><a id=b>n</a>",
        "",
        StyleOptions::default(),
    );
    assert_eq!(get(&d, &s, "a").cursor, Cursor::Pointer);
    assert_eq!(get(&d, &s, "b").cursor, Cursor::Auto);
}

#[test]
fn pointer_events() {
    check(
        "pointer-events",
        |s| s.pointer_events,
        PointerEvents::Auto,
        &[("none", PointerEvents::None), ("auto", PointerEvents::Auto)],
        &["visiblePainted", "1"],
        true,
    );
}

#[test]
fn overflow_x() {
    check(
        "overflow-x",
        |s| s.overflow_x,
        Overflow::Visible,
        &[
            ("hidden", Overflow::Hidden),
            ("scroll", Overflow::Scroll),
            ("auto", Overflow::Auto),
            // `clip` with `overflow-y: visible`: neither scrolls, so no fix-up.
            ("clip", Overflow::Clip),
        ],
        &["none", "1px"],
        false,
    );
}

#[test]
fn overflow_y() {
    check(
        "overflow-y",
        |s| s.overflow_y,
        Overflow::Visible,
        &[
            ("hidden", Overflow::Hidden),
            ("scroll", Overflow::Scroll),
            ("auto", Overflow::Auto),
            ("clip", Overflow::Clip),
        ],
        &["none", "1px"],
        false,
    );
}

#[test]
fn overflow_axes_fix_up_and_single_value() {
    let ov = |decl: &str| {
        let (_, c) = pc("", decl);
        (c.overflow_x, c.overflow_y, c.overflow)
    };
    use Overflow::*;
    assert_eq!(ov("overflow: hidden"), (Hidden, Hidden, Hidden));
    assert_eq!(ov("overflow: hidden scroll"), (Hidden, Scroll, Visible));
    assert_eq!(ov("overflow: visible scroll"), (Auto, Scroll, Visible));
    assert_eq!(ov("overflow: clip auto"), (Hidden, Auto, Visible));
    assert_eq!(ov("overflow: clip visible"), (Clip, Visible, Visible));
    assert_eq!(ov("overflow-x: auto"), (Auto, Auto, Auto));
    assert_eq!(ov("overflow-x: hidden"), (Hidden, Auto, Visible));
    assert_eq!(
        ov("overflow: auto; overflow-y: hidden"),
        (Auto, Hidden, Visible)
    );
    // Invalid shorthands are dropped.
    assert_eq!(
        ov("overflow: hidden; overflow: a b"),
        (Hidden, Hidden, Hidden)
    );
    assert_eq!(
        ov("overflow: hidden; overflow: auto auto auto"),
        (Hidden, Hidden, Hidden)
    );
    // The UA `hr { overflow: hidden }` still gives the phase-2 single value.
    let (d, s) = style_opts("<hr id=h>", "", StyleOptions::default());
    assert_eq!(get(&d, &s, "h").overflow, Hidden);
}

#[test]
fn display_inside_and_blockification() {
    let disp = |decl: &str| {
        let (_, c) = pc("", decl);
        (c.display, c.display_inside)
    };
    use DisplayInside as I;
    assert_eq!(disp("display: flex"), (Display::Block, I::Flex));
    assert_eq!(
        disp("display: inline-flex"),
        (Display::InlineBlock, I::Flex)
    );
    assert_eq!(disp("display: grid"), (Display::Block, I::Grid));
    assert_eq!(disp("display: table"), (Display::Block, I::Table));
    assert_eq!(
        disp("display: inline-table"),
        (Display::InlineBlock, I::Table)
    );
    assert_eq!(disp("display: table-row"), (Display::Block, I::TableRow));
    assert_eq!(disp("display: table-cell"), (Display::Block, I::TableCell));
    assert_eq!(
        disp("display: table-header-group"),
        (Display::Block, I::TableHeaderGroup)
    );
    assert_eq!(
        disp("display: table-caption"),
        (Display::Block, I::TableCaption)
    );
    assert_eq!(disp("display: flow-root"), (Display::Block, I::FlowRoot));
    assert_eq!(disp("display: contents"), (Display::Block, I::Contents));
    assert_eq!(disp("display: block"), (Display::Block, I::Flow));
    assert_eq!(disp("display: inline"), (Display::Inline, I::Flow));
    assert_eq!(disp("display: none"), (Display::None, I::Flow));
    // Not inherited; `inherit` copies both parts.
    let (_, c) = pc("display: flex", "");
    assert_eq!(c.display_inside, I::Flow);
    let (_, c) = pc("display: inline-table", "display: inherit");
    assert_eq!(
        (c.display, c.display_inside),
        (Display::InlineBlock, I::Table)
    );
    // The child of a flex container that inherits `inline-flex` is a flex item: blockified.
    let (_, c) = pc("display: inline-flex", "display: inherit");
    assert_eq!((c.display, c.display_inside), (Display::Block, I::Flex));
    // Floated / absolutely positioned: inline-* blockify, internal table boxes become blocks.
    assert_eq!(
        disp("display: inline-flex; float: left"),
        (Display::Block, I::Flex)
    );
    assert_eq!(
        disp("display: table-cell; position: absolute"),
        (Display::Block, I::Flow)
    );
    // Flex and grid items are blockified.
    let (_, c) = pc("display: flex", "display: inline");
    assert_eq!((c.display, c.display_inside), (Display::Block, I::Flow));
    let (_, c) = pc("display: inline-grid", "display: inline-table");
    assert_eq!((c.display, c.display_inside), (Display::Block, I::Table));
    let (_, c) = pc("display: flex", "display: table-row");
    assert_eq!((c.display, c.display_inside), (Display::Block, I::Flow));
    let (_, c) = pc("display: flex", "display: none");
    assert_eq!(c.display, Display::None);
    let (_, c) = pc("display: flex; display: none", "display: inline");
    assert_eq!(c.display, Display::Inline, "no box, no flex items");
    // The UA table display types.
    let (d, s) = style_opts(
        "<table id=t><caption id=cap>c</caption><tbody id=b><tr id=r><td id=d>x</td></tr></tbody></table>",
        "",
        StyleOptions::default(),
    );
    assert_eq!(get(&d, &s, "t").display_inside, I::Table);
    assert_eq!(get(&d, &s, "cap").display_inside, I::TableCaption);
    assert_eq!(get(&d, &s, "b").display_inside, I::TableRowGroup);
    assert_eq!(get(&d, &s, "r").display_inside, I::TableRow);
    assert_eq!(get(&d, &s, "d").display_inside, I::TableCell);
}

#[test]
fn ua_table_rules() {
    let (d, s) = style_opts(
        "<table id=t><thead id=h><tr id=r1><th id=th>x</th></tr></thead><tr id=r2><td id=td>y</td></tr></table>",
        "#t { border-color: red }",
        StyleOptions::default(),
    );
    let t = get(&d, &s, "t");
    assert_eq!(t.border_spacing, (2 * PX, 2 * PX));
    assert_eq!(t.border_collapse, BorderCollapse::Separate);
    assert_eq!(get(&d, &s, "h").vertical_align, VerticalAlign::Middle);
    assert_eq!(get(&d, &s, "th").vertical_align, VerticalAlign::Middle);
    assert_eq!(
        get(&d, &s, "r1").border_color.top,
        RED,
        "row groups inherit"
    );
    assert_eq!(
        get(&d, &s, "td").border_spacing,
        (2 * PX, 2 * PX),
        "inherited"
    );
}

#[test]
fn flex_shorthand() {
    let flex = |v: &str| {
        let (_, c) = pc("", &format!("flex: {v}"));
        (c.flex_grow, c.flex_shrink, c.flex_basis)
    };
    let zero = FlexBasis::Length(Length::Px(0));
    assert_eq!(flex("none"), (0, 0, FlexBasis::Auto));
    assert_eq!(flex("auto"), (1024, 1024, FlexBasis::Auto));
    assert_eq!(flex("2"), (2048, 1024, zero));
    assert_eq!(
        flex("1 2 3px"),
        (1024, 2048, FlexBasis::Length(Length::Px(3 * PX)))
    );
    assert_eq!(
        flex("10px"),
        (1024, 1024, FlexBasis::Length(Length::Px(10 * PX)))
    );
    assert_eq!(flex("0 0 auto"), (0, 0, FlexBasis::Auto));
    assert_eq!(flex("1 0"), (1024, 0, zero));
    assert_eq!(flex("1 1 0"), (1024, 1024, zero));
    assert_eq!(flex("content 3"), (3072, 1024, FlexBasis::Content));
    assert_eq!(flex("initial"), (0, 1024, FlexBasis::Auto));
    // Invalid: three numbers with a non-zero basis, negative factors, two bases.
    let (_, c) = pc("", "flex: 5; flex: 1 2 3");
    assert_eq!(c.flex_grow, 5 * 1024);
    let (_, c) = pc("", "flex: 5; flex: -1");
    assert_eq!(c.flex_grow, 5 * 1024);
    let (_, c) = pc("", "flex: 5; flex: 1px 2px");
    assert_eq!(c.flex_grow, 5 * 1024);
    let (_, c) = pc("", "flex: 5; flex: 1 auto 2");
    assert_eq!(c.flex_grow, 5 * 1024, "factors must be adjacent");
    // Through var().
    let (_, c) = pc("--f: 3 2 4px", "flex: var(--f)");
    assert_eq!(
        (c.flex_grow, c.flex_shrink, c.flex_basis),
        (3072, 2048, FlexBasis::Length(Length::Px(4 * PX)))
    );
}

#[test]
fn flex_flow_shorthand() {
    let ff = |v: &str| {
        let (_, c) = pc("", &format!("flex-flow: {v}"));
        (c.flex_direction, c.flex_wrap)
    };
    assert_eq!(ff("column wrap"), (FlexDirection::Column, FlexWrap::Wrap));
    assert_eq!(
        ff("wrap-reverse row-reverse"),
        (FlexDirection::RowReverse, FlexWrap::WrapReverse)
    );
    assert_eq!(ff("wrap"), (FlexDirection::Row, FlexWrap::Wrap));
    assert_eq!(ff("column"), (FlexDirection::Column, FlexWrap::Nowrap));
    let (_, c) = pc("", "flex-flow: column; flex-flow: column row");
    assert_eq!(c.flex_direction, FlexDirection::Column, "invalid dropped");
}

#[test]
fn gap_shorthand() {
    let (_, c) = pc("", "gap: 1px 2px");
    assert_eq!(
        (c.row_gap, c.column_gap),
        (Length::Px(PX), Length::Px(2 * PX))
    );
    let (_, c) = pc("", "gap: 3px");
    assert_eq!(
        (c.row_gap, c.column_gap),
        (Length::Px(3 * PX), Length::Px(3 * PX))
    );
    let (_, c) = pc("", "gap: normal 10%");
    assert_eq!(
        (c.row_gap, c.column_gap),
        (Length::Auto, Length::Percent(640))
    );
    let (_, c) = pc("", "gap: 3px; gap: -1px");
    assert_eq!(c.row_gap, Length::Px(3 * PX));
}

#[test]
fn text_decoration_shorthand_sets_color() {
    let (_, c) = pc("", "text-decoration: underline red");
    assert_eq!(c.text_decoration_line, TextDecorationLine::UNDERLINE);
    assert_eq!(c.text_decoration_color, RED);
    let (_, c) = pc(
        "",
        "color: blue; text-decoration-color: red; text-decoration: underline",
    );
    assert_eq!(c.text_decoration_color, BLUE, "shorthand resets the color");
    let (_, c) = pc(
        "",
        "text-decoration: underline red; text-decoration: red blue underline",
    );
    assert_eq!(c.text_decoration_color, RED, "two colors are invalid");
}

#[test]
fn computed_style_stays_interned() {
    // Equal phase-3 values share a style group; different ones do not.
    let (d, s) = style_opts(
        "<div id=a></div><div id=b></div><div id=c></div>",
        "#a, #b { flex: 1; z-index: 2 } #c { flex: 2; z-index: 2 }",
        StyleOptions::default(),
    );
    let ida = s.style_id(by_id(&d, "a"));
    assert_eq!(ida, s.style_id(by_id(&d, "b")));
    assert_ne!(ida, s.style_id(by_id(&d, "c")));
}

// ------------------------------------------------------------------ presentational hints

const HINTS: StyleOptions = StyleOptions {
    presentational_hints: true,
    form_controls: false,
};

#[test]
fn presentational_hints_are_off_by_default() {
    let html = "<body id=b bgcolor=red text=blue><table id=t width=50 border=1><tr><td id=d bgcolor=red>x</td></tr></table>";
    let (d, s) = style_opts(html, "", StyleOptions::default());
    assert_eq!(get(&d, &s, "b").background_color, Rgba::TRANSPARENT);
    assert_eq!(get(&d, &s, "b").color, Rgba::BLACK);
    assert_eq!(get(&d, &s, "t").width, Length::Auto);
    assert_eq!(get(&d, &s, "t").border_width.top, 0);
    assert_eq!(get(&d, &s, "d").background_color, Rgba::TRANSPARENT);
}

#[test]
fn presentational_hints_body_and_font() {
    let html = r##"<body id=b bgcolor="#000033" text=chucknorris marginwidth=3 topmargin=4>
        <font id=f1 color="#FFCC00" size=-1 face="Arial, Helvetica, sans-serif">a</font>
        <font id=f2 size="+2">b</font><font id=f3 size=7>c</font>"##;
    let (d, s) = style_opts(html, "", HINTS);
    let b = get(&d, &s, "b");
    assert_eq!(b.background_color, Rgba::new(0, 0, 0x33, 255));
    assert_eq!(b.color, Rgba::new(0xC0, 0, 0, 255));
    assert_eq!(b.margin.left, Length::Px(3 * PX));
    assert_eq!(b.margin.right, Length::Px(3 * PX));
    assert_eq!(b.margin.top, Length::Px(4 * PX));
    assert_eq!(b.margin.bottom, Length::Px(8 * PX), "UA margin stays");
    let f1 = get(&d, &s, "f1");
    assert_eq!(f1.color, Rgba::new(255, 204, 0, 255));
    assert_eq!(f1.font_size, 13 * PX, "size=-1 is small");
    assert_eq!(
        &*f1.font_family,
        &[
            FontFamily::Named("Arial".into()),
            FontFamily::Named("Helvetica".into()),
            FontFamily::SansSerif
        ]
    );
    assert_eq!(get(&d, &s, "f2").font_size, 24 * PX, "+2 is x-large");
    assert_eq!(get(&d, &s, "f3").font_size, 48 * PX);
}

#[test]
fn presentational_hints_tables() {
    let html = r##"<table id=t width="95%" height=40 border=2 bordercolor="#336699" cellpadding=4 cellspacing=0 align=center bgcolor=silver>
        <tbody id=g valign=top><tr id=r bgcolor="#003366" align=right height=20>
        <td id=d1 width=150 valign=bottom nowrap>a</td><td id=d2 width=0 align=center>b</td></tr></tbody></table>
        <table id=t0 border=0><tr><td id=e>c</td></tr></table>
        <table id=tl align=left><tr><td>d</td></tr></table>"##;
    let (d, s) = style_opts(html, "", HINTS);
    let t = get(&d, &s, "t");
    assert_eq!(t.width, Length::Percent(95 * 64));
    assert_eq!(t.height, Length::Px(40 * PX));
    assert_eq!(t.border_width.top, 2 * PX);
    assert_eq!(t.border_style.left, BorderStyle::Outset);
    assert_eq!(t.border_color.right, Rgba::new(0x33, 0x66, 0x99, 255));
    assert_eq!(t.border_spacing, (0, 0));
    assert_eq!(t.margin.left, Length::Auto);
    assert_eq!(t.margin.right, Length::Auto);
    assert_eq!(t.background_color, Rgba::new(192, 192, 192, 255));
    assert_eq!(get(&d, &s, "g").vertical_align, VerticalAlign::Top);
    let r = get(&d, &s, "r");
    assert_eq!(r.background_color, Rgba::new(0, 0x33, 0x66, 255));
    assert_eq!(r.text_align, TextAlign::Right);
    assert_eq!(r.height, Length::Px(20 * PX));
    let d1 = get(&d, &s, "d1");
    assert_eq!(d1.width, Length::Px(150 * PX));
    assert_eq!(d1.vertical_align, VerticalAlign::Bottom);
    assert_eq!(d1.white_space, WhiteSpace::Nowrap);
    assert_eq!(d1.padding.top, Length::Px(4 * PX), "cellpadding");
    assert_eq!(d1.border_width.left, PX, "cells of a bordered table");
    assert_eq!(d1.border_style.left, BorderStyle::Inset);
    assert_eq!(d1.border_color.left, Rgba::new(0x33, 0x66, 0x99, 255));
    assert_eq!(d1.text_align, TextAlign::Right, "inherited from the row");
    let d2 = get(&d, &s, "d2");
    assert_eq!(d2.width, Length::Auto, "width=0 is ignored on cells");
    assert_eq!(d2.text_align, TextAlign::Center);
    assert_eq!(
        d2.vertical_align,
        VerticalAlign::Top,
        "inherited through the UA sheet"
    );
    // border=0: no table border, no cell borders.
    assert_eq!(get(&d, &s, "t0").border_width.top, 0);
    assert_eq!(get(&d, &s, "e").border_width.top, 0);
    assert_eq!(get(&d, &s, "tl").float, Float::Left);
}

#[test]
fn presentational_hints_replaced_and_misc() {
    let html = r#"<img id=i src=x width=200 height=150 border=1 hspace=10 vspace=5 align=right>
        <img id=j src=y align=middle width=50%>
        <hr id=h width=50% align=left size=5 noshade color=red>
        <br id=br clear=all>
        <ol id=o type=I><li id=l type=a>x</li></ol><ul id=u type=SQUARE></ul>
        <div id=dv align=center>c</div><p id=p align=justify>j</p><h2 id=h2 align=right>h</h2>"#;
    let (d, s) = style_opts(html, "", HINTS);
    let i = get(&d, &s, "i");
    assert_eq!(
        (i.width, i.height),
        (Length::Px(200 * PX), Length::Px(150 * PX))
    );
    assert_eq!(i.border_width.top, PX);
    assert_eq!(i.border_style.top, BorderStyle::Solid);
    assert_eq!(i.margin.left, Length::Px(10 * PX));
    assert_eq!(i.margin.top, Length::Px(5 * PX));
    assert_eq!(i.float, Float::Right);
    assert_eq!(i.display, Display::Block, "floated, so blockified");
    // Both attributes: `aspect-ratio: auto 200 / 150` (HTML §15.4.3).
    assert_eq!(
        i.aspect_ratio,
        AspectRatio {
            auto: true,
            ratio: Some((200 * AspectRatio::SCALE, 150 * AspectRatio::SCALE)),
        }
    );
    let j = get(&d, &s, "j");
    assert_eq!(j.vertical_align, VerticalAlign::Middle);
    assert_eq!(j.width, Length::Percent(50 * 64));
    assert_eq!(j.aspect_ratio, AspectRatio::AUTO, "one attribute: no ratio");
    let h = get(&d, &s, "h");
    assert_eq!(h.width, Length::Percent(50 * 64));
    assert_eq!(h.margin.left, Length::Px(0));
    assert_eq!(h.margin.right, Length::Auto);
    assert_eq!(h.height, Length::Px(3 * PX));
    assert_eq!(h.border_style.top, BorderStyle::Solid);
    assert_eq!(h.border_color.top, RED);
    assert_eq!(h.background_color, RED);
    assert_eq!(get(&d, &s, "br").clear, resincore_css::Clear::Both);
    assert_eq!(get(&d, &s, "o").list_style_type, ListStyleType::UpperRoman);
    assert_eq!(get(&d, &s, "l").list_style_type, ListStyleType::LowerAlpha);
    assert_eq!(get(&d, &s, "u").list_style_type, ListStyleType::Square);
    assert_eq!(get(&d, &s, "dv").text_align, TextAlign::Center);
    assert_eq!(get(&d, &s, "p").text_align, TextAlign::Justify);
    assert_eq!(get(&d, &s, "h2").text_align, TextAlign::Right);
}

#[test]
fn presentational_aspect_ratio_and_author_overrides() {
    let html = r#"<img id=a src=x width=1366 height=736>
        <img id=b src=x width=50% height=40>
        <img id=c src=x width=0 height=40>
        <video id=v width=320 height=180></video>
        <input id=n type=image width=30 height=10><input id=t width=30 height=10>
        <canvas id=k width=30 height=10></canvas>"#;
    let css = "img { max-width: 100%; height: auto } #c { aspect-ratio: 2 }";
    let (d, s) = style_opts(html, css, HINTS);
    let a = get(&d, &s, "a");
    // `height: auto` from the author beats the attribute; the ratio stays.
    assert_eq!((a.width, a.height), (Length::Px(1366 * PX), Length::Auto));
    assert_eq!(a.max_width, Length::Percent(100 * 64));
    let r = |w: u32, h: u32| AspectRatio {
        auto: true,
        ratio: Some((w * AspectRatio::SCALE, h * AspectRatio::SCALE)),
    };
    assert_eq!(a.aspect_ratio, r(1366, 736));
    assert_eq!(
        get(&d, &s, "b").aspect_ratio,
        AspectRatio::AUTO,
        "a percentage"
    );
    // A zero side gives no hint; the author's ratio applies.
    assert_eq!(
        get(&d, &s, "c").aspect_ratio,
        AspectRatio {
            auto: false,
            ratio: Some((2 * AspectRatio::SCALE, AspectRatio::SCALE)),
        }
    );
    assert_eq!(get(&d, &s, "v").aspect_ratio, r(320, 180));
    assert_eq!(get(&d, &s, "n").aspect_ratio, r(30, 10));
    let n = get(&d, &s, "n");
    assert_eq!(
        (n.width, n.height),
        (Length::Px(30 * PX), Length::Px(10 * PX))
    );
    assert_eq!(
        get(&d, &s, "t").width,
        Length::Auto,
        "a text input has no size hint"
    );
    assert_eq!(
        get(&d, &s, "t").aspect_ratio,
        AspectRatio::AUTO,
        "not an image input"
    );
    assert_eq!(get(&d, &s, "k").aspect_ratio, AspectRatio::AUTO);
    // Without hints nothing is mapped.
    let (d, s) = style_opts(html, "", StyleOptions::default());
    assert_eq!(get(&d, &s, "a").aspect_ratio, AspectRatio::AUTO);
    assert!(!s.presentational_hints());
    let (_, s) = style_opts(html, "", HINTS);
    assert!(s.presentational_hints());
}

#[test]
fn text_wrap_style_and_shorthand() {
    let html = r#"<h1 id=h>x<span id=s>y</span></h1><p id=p>z</p><div id=d>w</div>
        <div id=m>m</div><div id=bad>b</div><div id=st>s</div>"#;
    let css = "h1 { text-wrap: balance } p { text-wrap: pretty } #d { text-wrap-style: balance }
        #m { text-wrap: nowrap } #bad { text-wrap: balance; text-wrap: wobbly }
        #st { text-wrap: wrap stable }";
    let (d, s) = style_opts(html, css, HINTS);
    assert_eq!(get(&d, &s, "h").text_wrap_style, TextWrapStyle::Balance);
    assert_eq!(
        get(&d, &s, "s").text_wrap_style,
        TextWrapStyle::Balance,
        "inherited"
    );
    assert_eq!(get(&d, &s, "p").text_wrap_style, TextWrapStyle::Pretty);
    assert_eq!(get(&d, &s, "d").text_wrap_style, TextWrapStyle::Balance);
    assert_eq!(get(&d, &s, "m").text_wrap_style, TextWrapStyle::Auto);
    assert_eq!(get(&d, &s, "bad").text_wrap_style, TextWrapStyle::Balance);
    assert_eq!(get(&d, &s, "st").text_wrap_style, TextWrapStyle::Stable);
}

#[test]
fn presentational_hints_cascade_order() {
    // Hints are author level with specificity 0, before every author rule: any author rule
    // beats them, and they beat the UA sheet.
    let html = r#"<table id=t bordercolor=red><tr><td id=a bgcolor=red>x</td><td id=b bgcolor=red style="background-color: blue">y</td><td id=c bgcolor=red>z</td></tr></table>"#;
    let (d, s) = style_opts(html, "* { } td#c { background-color: blue }", HINTS);
    assert_eq!(get(&d, &s, "a").background_color, RED);
    assert_eq!(
        get(&d, &s, "b").background_color,
        BLUE,
        "style attribute wins"
    );
    assert_eq!(get(&d, &s, "c").background_color, BLUE, "author rule wins");
    assert_eq!(
        get(&d, &s, "t").border_color.top,
        RED,
        "beats UA `border-color: gray`"
    );
    let (d, s) = style_opts(
        r#"<table><tr><td id=a bgcolor=red>x</td></tr></table>"#,
        "* { background-color: blue }",
        HINTS,
    );
    assert_eq!(
        get(&d, &s, "a").background_color,
        BLUE,
        "even the universal selector"
    );
}

#[test]
fn presentational_hints_are_not_shared_between_elements() {
    // Same parent, same rules, different attributes: the style-sharing cache must not merge
    // them.
    let html =
        "<table><tr><td id=a width=10>x</td><td id=b width=20>y</td><td id=c>z</td></tr></table>";
    let (d, s) = style_opts(html, "", HINTS);
    assert_eq!(get(&d, &s, "a").width, Length::Px(10 * PX));
    assert_eq!(get(&d, &s, "b").width, Length::Px(20 * PX));
    assert_eq!(get(&d, &s, "c").width, Length::Auto);
}

#[test]
fn presentational_hints_ignore_non_html_and_junk() {
    let html = r#"<svg><rect id=r width=10 height=10 fill=red /></svg>
        <table id=t width=" junk" border="junk" cellspacing=-3><tr><td id=d>x</td></tr></table>
        <font id=f size="" color="" face=",,">x</font>"#;
    let (d, s) = style_opts(html, "", HINTS);
    assert_eq!(
        get(&d, &s, "r").width,
        Length::Auto,
        "SVG width is not a hint"
    );
    let t = get(&d, &s, "t");
    assert_eq!(t.width, Length::Auto);
    assert_eq!(t.border_width.top, PX, "unparsable border is 1");
    assert_eq!(
        t.border_spacing,
        (2 * PX, 2 * PX),
        "negative cellspacing ignored"
    );
    let f = get(&d, &s, "f");
    assert_eq!(f.font_size, 16 * PX);
    assert_eq!(f.color, Rgba::BLACK);
}

// ------------------------------------------------------------------ form controls

#[test]
fn form_control_sheet_is_opt_in() {
    let html = r#"<input id=i><input id=h type=HIDDEN><button id=b>go</button><textarea id=t></textarea><input id=c type=checkbox><select id=s></select>"#;
    let (d, s) = style_opts(html, "", StyleOptions::default());
    assert_eq!(get(&d, &s, "i").border_width.top, 0);
    assert_eq!(get(&d, &s, "h").display, Display::InlineBlock);
    let on = StyleOptions {
        presentational_hints: false,
        form_controls: true,
    };
    let (d, s) = style_opts(html, "", on);
    let i = get(&d, &s, "i");
    assert_eq!(i.border_width.top, 2 * PX);
    assert_eq!(i.border_style.top, BorderStyle::Inset);
    assert_eq!(i.background_color, Rgba::WHITE);
    assert_eq!(i.cursor, Cursor::Text);
    assert_eq!(i.font_size, 853, "13.333px");
    assert_eq!(
        get(&d, &s, "h").display,
        Display::None,
        "type=hidden, case-insensitive"
    );
    let b = get(&d, &s, "b");
    assert_eq!(b.text_align, TextAlign::Center);
    assert_eq!(b.border_style.top, BorderStyle::Outset);
    assert_eq!(b.cursor, Cursor::Default);
    let t = get(&d, &s, "t");
    assert_eq!(t.border_width.top, PX);
    assert_eq!(t.white_space, WhiteSpace::PreWrap);
    assert_eq!(t.overflow_y, Overflow::Auto);
    assert_eq!(get(&d, &s, "c").margin.left, Length::Px(4 * PX));
    assert_eq!(get(&d, &s, "s").border_style.top, BorderStyle::Solid);
    // Author rules still win over the UA control rules.
    let (d, s) = style_opts(html, "input { border-width: 0 }", on);
    assert_eq!(get(&d, &s, "i").border_width.top, 0);
}

// Phase-2 properties that phase-3 layout relies on (§6.1, §6.3): position (incl. `fixed` and
// `sticky`), the offsets, `visibility` (incl. `collapse`), `font-family`, `min-width: auto` and
// the `inline-block` display.

#[test]
fn position() {
    use resincore_css::Position as P;
    check(
        "position",
        |s| s.position,
        P::Static,
        &[
            ("relative", P::Relative),
            ("absolute", P::Absolute),
            ("fixed", P::Fixed),
            ("sticky", P::Sticky),
            ("static", P::Static),
        ],
        &["-webkit-sticky", "center", "1px", "absolute fixed"],
        false,
    );
}

#[test]
fn offsets() {
    type Side = (&'static str, fn(&ComputedStyle) -> Length);
    let sides: [Side; 4] = [
        ("top", |s| s.inset.top),
        ("right", |s| s.inset.right),
        ("bottom", |s| s.inset.bottom),
        ("left", |s| s.inset.left),
    ];
    for (prop, field) in sides {
        check(
            prop,
            field,
            Length::Auto,
            &[
                ("5px", Length::Px(5 * PX)),
                ("-2px", Length::Px(-2 * PX)),
                ("50%", Length::Percent(50 * 64)),
                ("0", Length::ZERO),
                ("auto", Length::Auto),
            ],
            &["none", "5", "1px 2px"],
            false,
        );
    }
}

#[test]
fn visibility() {
    use resincore_css::Visibility as V;
    check(
        "visibility",
        |s| s.visibility,
        V::Visible,
        &[
            ("hidden", V::Hidden),
            ("collapse", V::Collapse),
            ("visible", V::Visible),
        ],
        &["none", "0", "hidden collapse"],
        true,
    );
}

#[test]
fn font_family() {
    let fam = |c: &ComputedStyle| c.font_family.to_vec();
    let (_, init) = pc("", "");
    let initial = fam(&init);
    let (_, c) = pc("", "font-family: \"Foo  Bar\", Baz Qux, monospace");
    assert_eq!(
        fam(&c),
        vec![
            FontFamily::Named("Foo  Bar".into()),
            FontFamily::Named("Baz Qux".into()),
            FontFamily::Monospace
        ]
    );
    let (_, c) = pc("", "font-family: SERIF");
    assert_eq!(fam(&c), vec![FontFamily::Serif]);
    // Invalid lists are dropped.
    for bad in ["1px", "serif,", ", serif", "a, 2"] {
        let (_, c) = pc("", &format!("font-family: cursive; font-family: {bad}"));
        assert_eq!(
            fam(&c),
            vec![FontFamily::Cursive],
            "`{bad}` must be invalid"
        );
    }
    // Inherited.
    let (p, c) = pc("font-family: fantasy", "");
    assert_eq!(fam(&p), vec![FontFamily::Fantasy]);
    assert_eq!(fam(&c), vec![FontFamily::Fantasy]);
    let (_, c) = pc("font-family: fantasy", "font-family: inherit");
    assert_eq!(fam(&c), vec![FontFamily::Fantasy]);
    let (_, c) = pc("font-family: fantasy", "font-family: unset");
    assert_eq!(fam(&c), vec![FontFamily::Fantasy]);
    let (_, c) = pc("font-family: fantasy", "font-family: initial");
    assert_eq!(fam(&c), initial);
}

#[test]
fn min_width_auto_and_inline_block() {
    check(
        "min-width",
        |s| s.min_width,
        Length::Auto,
        &[("10px", Length::Px(10 * PX)), ("auto", Length::Auto)],
        &["none", "-1px"],
        false,
    );
    let (_, c) = pc("", "display: inline-block");
    assert_eq!(
        (c.display, c.display_inside),
        (Display::InlineBlock, DisplayInside::Flow)
    );
}

#[test]
fn intrinsic_size_keywords() {
    use resincore_css::SizeKeyword;
    let (_, c) = pc(
        "",
        "width: min-content; height: max-content; max-width: fit-content; min-height: min-content",
    );
    assert_eq!(c.width, Length::Auto);
    assert_eq!(c.size_keywords.width, Some(SizeKeyword::MinContent));
    assert_eq!(c.size_keywords.height, Some(SizeKeyword::MaxContent));
    assert_eq!(c.size_keywords.max_width, Some(SizeKeyword::FitContent));
    assert_eq!(c.size_keywords.min_height, Some(SizeKeyword::MinContent));
    assert_eq!(c.size_keywords.min_width, None);
    // A later length clears the keyword; keywords are not inherited.
    let (p, c) = pc("width: max-content", "width: min-content; width: 10px");
    assert_eq!(p.size_keywords.width, Some(SizeKeyword::MaxContent));
    assert_eq!(
        (c.width, c.size_keywords.width),
        (Length::Px(10 * PX), None)
    );
}

#[test]
fn static_block_level_of_absolute_boxes() {
    let (_, c) = pc("", "position: absolute");
    assert!(c.static_block_level);
    assert_eq!(c.display, Display::Block);
    let (_, c) = pc("", "position: absolute; display: inline");
    assert!(!c.static_block_level);
    assert_eq!(c.display, Display::Block);
    let (_, c) = pc("", "position: relative");
    assert!(!c.static_block_level);
}
